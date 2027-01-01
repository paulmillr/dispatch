//! A read-only look into a key-value table of an SQLite database that another program has open in WAL mode (Grok 2.0's
//! `session.sqlite`): a key's value through the table's unique index, from the file and the committed frames of its log
//! beside it. Nothing is locked, written or made, and no shared memory is opened: what a checkpoint moves while it is read
//! is seen afterwards (`unchanged`), and the reader looks again. The format: https://sqlite.org/fileformat2.html.
use state::Source;
use std::{cell::RefCell, collections::BTreeMap, io};

/// The deepest tree, the longest value and the longest log read.
const DEPTH: usize = 24;
const VALUE: usize = 64 << 20;
const LOG: u64 = 1 << 30;
const HEADER: usize = 32;
const FRAME: usize = 24;

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("Grok's database cannot be read: {why}"))
}

fn u16_at(bytes: &[u8], at: usize) -> io::Result<usize> {
    Ok(u16::from_be_bytes(bytes.get(at..at + 2).and_then(|part| part.try_into().ok()).ok_or_else(|| invalid("a cut page"))?).into())
}
fn u32_at(bytes: &[u8], at: usize) -> io::Result<u32> {
    Ok(u32::from_be_bytes(bytes.get(at..at + 4).and_then(|part| part.try_into().ok()).ok_or_else(|| invalid("a cut page"))?))
}
/// SQLite's own variable integer, and where the next byte is.
fn varint(bytes: &[u8], mut at: usize) -> io::Result<(u64, usize)> {
    let mut value = 0u64;
    for index in 0..9 {
        let byte = *bytes.get(at).ok_or_else(|| invalid("a cut number"))?;
        at += 1;
        if index == 8 {
            return Ok((value << 8 | u64::from(byte), at));
        }
        value = value << 7 | u64::from(byte & 127);
        if byte < 128 {
            break;
        }
    }
    Ok((value, at))
}

fn read(file: &dyn Source, offset: u64, length: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; length];
    let mut at = 0;
    while at < length {
        match file.read_at(&mut bytes[at..], offset + at as u64) {
            Ok(0) => break,
            Ok(count) => at += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    bytes.truncate(at);
    Ok(bytes)
}

/// Where the log's committed frames have each page. Kept between reads: a log that only grew is read on from its last
/// commit. What lies past that is another program's change still being made: SQLite writes such frames again in place.
#[derive(Clone, Default)]
pub struct Log {
    header: Vec<u8>,
    size: usize,
    /// The checksum after the last commit, and where that ends.
    sum: (u32, u32),
    end: u64,
    pages: BTreeMap<u32, u64>,
}

impl Log {
    fn checksum(little: bool, sum: (u32, u32), bytes: &[u8]) -> (u32, u32) {
        bytes.chunks_exact(8).fold(sum, |(a, b), pair| {
            let word = |part: &[u8]| {
                let part = [part[0], part[1], part[2], part[3]];
                if little { u32::from_le_bytes(part) } else { u32::from_be_bytes(part) }
            };
            let a = a.wrapping_add(word(&pair[..4])).wrapping_add(b);
            (a, b.wrapping_add(word(&pair[4..])).wrapping_add(a))
        })
    }

    /// Takes in what the log has since the last time. Whether any of `read`, pages taken from the file itself, is in it now.
    fn update(&mut self, log: Option<&dyn Source>, size: usize, used: &[u32]) -> io::Result<bool> {
        let header = log.map_or(Ok(Vec::new()), |log| read(log, 0, HEADER))?;
        let valid = header.len() == HEADER && u32_at(&header, 0)? & !1 == 0x377f_0682;
        if self.header != header {
            *self = Self { header: header.clone(), size, end: HEADER as u64, ..Self::default() };
            if valid {
                let little = header[3] & 1 == 0;
                self.sum = Self::checksum(little, (0, 0), &header[..24]);
                if u32_at(&header, 8)? as usize != size || self.sum != (u32_at(&header, 24)?, u32_at(&header, 28)?) {
                    return Err(invalid("its log is not its own"));
                }
            }
        }
        let (Some(log), true) = (log, valid) else { return Ok(false) };
        let (little, step, mut changed) = (header[3] & 1 == 0, FRAME + size, false);
        let (mut at, mut sum, mut open) = (self.end, self.sum, Vec::new());
        'log: loop {
            if at > LOG {
                return Err(invalid("its log is too long"));
            }
            let chunk = read(log, at, step * 64)?;
            for frame in chunk.chunks_exact(step) {
                if frame[8..16] != header[16..24] {
                    break 'log;
                }
                sum = Self::checksum(little, Self::checksum(little, sum, &frame[..8]), &frame[FRAME..]);
                if sum != (u32_at(frame, 16)?, u32_at(frame, 20)?) {
                    break 'log;
                }
                open.push((u32_at(frame, 0)?, at + FRAME as u64));
                at += step as u64;
                // Not zero: the last frame of a commit.
                if u32_at(frame, 4)? != 0 {
                    (self.sum, self.end) = (sum, at);
                    for (page, at) in open.drain(..) {
                        changed |= used.contains(&page);
                        self.pages.insert(page, at);
                    }
                }
            }
            if chunk.len() < step * 64 {
                break;
            }
        }
        Ok(changed)
    }
}

pub struct Store<'a> {
    file: &'a dyn Source,
    log: Option<&'a dyn Source>,
    index: Log,
    size: usize,
    usable: usize,
    pages: RefCell<BTreeMap<u32, Vec<u8>>>,
    /// Pages read from the file itself.
    plain: RefCell<Vec<u32>>,
}

impl<'a> Store<'a> {
    /// The database as its last commit left it. `index`: what an earlier read kept of its log.
    pub fn open(file: &'a dyn Source, log: Option<&'a dyn Source>, mut index: Log) -> io::Result<Self> {
        let header = read(file, 0, 100)?;
        // All of a new database can still be in its log, which says the size of its pages too.
        let size = if header.starts_with(b"SQLite format 3\0") && header.len() == 100 { u16_at(&header, 16)? } else if header.is_empty() {
            log.map_or(Ok(Vec::new()), |log| read(log, 0, HEADER)).and_then(|header| u32_at(&header, 8))? as usize
        } else {
            return Err(invalid("it is no SQLite database"));
        };
        let size = if size == 1 { 65_536 } else { size };
        if !(512..=65_536).contains(&size) || !size.is_power_of_two() {
            return Err(invalid("its pages have no size"));
        }
        if index.size != size {
            index = Log::default();
        }
        index.update(log, size, &[])?;
        let mut store = Self { file, log, index, size, usable: size, pages: Default::default(), plain: Default::default() };
        // The newest first page: the file's own can be from before the database had any table.
        let first = store.page(1)?;
        store.usable = size - usize::from(first[20]);
        if !first.starts_with(b"SQLite format 3\0") || store.usable < 480 || u32_at(&first, 56)? != 1 {
            return Err(invalid("its text is not UTF-8"));
        }
        Ok(store)
    }

    /// Whether everything read since `open` was one state of the database: no page taken from the file was changed since,
    /// and the log was not begun again. Gives back what it knows of the log.
    pub fn unchanged(mut self) -> io::Result<(bool, Log)> {
        let header = self.index.header.clone();
        let changed = self.index.update(self.log, self.size, &self.plain.borrow())?;
        Ok((!changed && header == self.index.header, self.index))
    }

    fn page(&self, number: u32) -> io::Result<Vec<u8>> {
        if let Some(page) = self.pages.borrow().get(&number) {
            return Ok(page.clone());
        }
        let page = match (self.index.pages.get(&number), self.log) {
            (Some(at), Some(log)) => read(log, *at, self.size)?,
            _ => {
                let at = u64::from(number.checked_sub(1).ok_or_else(|| invalid("a page without a number"))?) * self.size as u64;
                self.plain.borrow_mut().push(number);
                read(self.file, at, self.size)?
            }
        };
        if page.len() != self.size {
            return Err(invalid("a page is missing"));
        }
        self.pages.borrow_mut().insert(number, page.clone());
        Ok(page)
    }

    /// A page's kind, its cells' places and, of an inner page, its last child.
    fn cells(&self, number: u32, page: &[u8]) -> io::Result<(u8, Vec<usize>, u32)> {
        let start = if number == 1 { 100 } else { 0 };
        let kind = page[start];
        let inner = matches!(kind, 2 | 5);
        if !inner && !matches!(kind, 10 | 13) {
            return Err(invalid("a page of no known kind"));
        }
        let first = start + if inner { 12 } else { 8 };
        let cells = (0..u16_at(page, start + 3)?).map(|cell| u16_at(page, first + cell * 2)).collect::<io::Result<_>>()?;
        Ok((kind, cells, if inner { u32_at(page, start + 8)? } else { 0 }))
    }

    /// A cell's content from `at`, with what of it is on pages of its own.
    fn content(&self, page: &[u8], at: usize, length: u64, index: bool) -> io::Result<Vec<u8>> {
        let length = usize::try_from(length).ok().filter(|length| *length <= VALUE).ok_or_else(|| invalid("a value is too long"))?;
        let most = if index { (self.usable - 12) * 64 / 255 - 23 } else { self.usable - 35 };
        let least = (self.usable - 12) * 32 / 255 - 23;
        let here = if length <= most { length } else {
            let here = least + (length - least) % (self.usable - 4);
            if here <= most { here } else { least }
        };
        let mut content = page.get(at..at + here).ok_or_else(|| invalid("a cut value"))?.to_vec();
        let mut next = if here < length { u32_at(page, at + here)? } else { 0 };
        while content.len() < length {
            let page = self.page(next)?;
            let part = (length - content.len()).min(self.usable - 4);
            content.extend(&page[4..4 + part]);
            next = u32_at(&page, 0)?;
        }
        Ok(content)
    }

    /// A record's columns, each its type and its bytes.
    fn columns(record: &[u8]) -> io::Result<Vec<(u64, &[u8])>> {
        let (header, mut at) = varint(record, 0)?;
        let (header, mut columns) = (usize::try_from(header).map_err(|_| invalid("a cut record"))?, Vec::new());
        let mut body = header;
        while at < header {
            let (kind, next) = varint(record, at)?;
            let length = match kind { 0 | 8 | 9 => 0, 1..=4 => kind, 5 => 6, 6 | 7 => 8, 12.. => (kind - 12) / 2, _ => return Err(invalid("a column of no known type")) };
            let end = usize::try_from(length).ok().and_then(|length| body.checked_add(length)).ok_or_else(|| invalid("a cut record"))?;
            columns.push((kind, record.get(body..end).ok_or_else(|| invalid("a cut record"))?));
            (at, body) = (next, end);
        }
        Ok(columns)
    }

    fn integer((kind, bytes): (u64, &[u8])) -> io::Result<i64> {
        match kind {
            8 => Ok(0),
            9 => Ok(1),
            1..=6 => Ok(bytes.iter().fold(if bytes[0] > 127 { -1 } else { 0 }, |value, byte| value << 8 | i64::from(*byte))),
            _ => Err(invalid("a column is no number")),
        }
    }

    /// The first page of the table `name`, and of the index its unique key has.
    pub fn table(&self, name: &str) -> io::Result<Table> {
        let (mut rows, mut pending, mut seen) = (Vec::new(), vec![1], 0);
        while let Some(number) = pending.pop() {
            seen += 1;
            if seen > 64 {
                return Err(invalid("its list of tables is too long"));
            }
            let page = self.page(number)?;
            let (kind, cells, last) = self.cells(number, &page)?;
            for at in cells {
                if kind == 5 {
                    pending.push(u32_at(&page, at)?);
                } else {
                    let (length, at) = varint(&page, at)?;
                    rows.push(self.content(&page, varint(&page, at)?.1, length, false)?);
                }
            }
            if kind == 5 {
                pending.push(last);
            }
        }
        let root = |kind: &str| rows.iter().find_map(|row| {
            let columns = Self::columns(row).ok()?;
            (columns.len() >= 4 && columns[0].1 == kind.as_bytes() && columns[2].1 == name.as_bytes())
                .then(|| u32::try_from(Self::integer(columns[3]).ok()?).ok())?
        });
        Ok(Table { rows: root("table").ok_or_else(|| invalid("a table is missing"))?, keys: root("index").ok_or_else(|| invalid("a table has no index"))? })
    }

    /// The value `key` has in `table`.
    pub fn get(&self, table: Table, key: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(row) = self.row(table, key)? else { return Ok(None) };
        let mut number = table.rows;
        for _ in 0..DEPTH {
            let page = self.page(number)?;
            let (kind, cells, last) = self.cells(number, &page)?;
            number = last;
            for at in cells {
                if kind == 5 {
                    if row <= varint(&page, at + 4)?.0 as i64 {
                        number = u32_at(&page, at)?;
                        break;
                    }
                } else {
                    let (length, at) = varint(&page, at)?;
                    let (id, at) = varint(&page, at)?;
                    if id as i64 == row {
                        let record = self.content(&page, at, length, false)?;
                        return Ok(Self::columns(&record)?.get(1).map(|(_, value)| value.to_vec()));
                    }
                }
            }
            if kind != 5 {
                return Ok(None);
            }
        }
        Err(invalid("a tree is too deep"))
    }

    fn row(&self, table: Table, key: &str) -> io::Result<Option<i64>> {
        let mut number = table.keys;
        for _ in 0..DEPTH {
            let page = self.page(number)?;
            let (kind, cells, last) = self.cells(number, &page)?;
            let inner = kind == 2;
            // The first cell whose key is not before this one.
            let (mut low, mut high) = (0, cells.len());
            while low < high {
                let middle = (low + high) / 2;
                let (length, at) = varint(&page, cells[middle] + if inner { 4 } else { 0 })?;
                let record = self.content(&page, at, length, true)?;
                let columns = Self::columns(&record)?;
                let [(_, found), row] = columns[..] else { return Err(invalid("an index is not one of a key")) };
                match found.cmp(key.as_bytes()) {
                    std::cmp::Ordering::Equal => return Self::integer(row).map(Some),
                    std::cmp::Ordering::Less => low = middle + 1,
                    std::cmp::Ordering::Greater => high = middle,
                }
            }
            if !inner {
                return Ok(None);
            }
            number = cells.get(low).map_or(Ok(last), |at| u32_at(&page, *at))?;
        }
        Err(invalid("a tree is too deep"))
    }
}

/// Where a table's rows and its keys begin.
#[derive(Clone, Copy)]
pub struct Table {
    rows: u32,
    keys: u32,
}

#[cfg(test)]
#[path = "store.test.rs"]
mod tests;
