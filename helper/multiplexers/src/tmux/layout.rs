//! tmux's layout strings: `csum,WxH,X,Y,PANE` for a pane, `csum,WxH,X,Y{...}` side by side, `[...]` stacked.
use crate::{Axis, Cell, Error, Id, Layout};

/// The layout, with tmux pane numbers turned into nodes by `pane`. The checksum must match.
pub fn parse(text: &[u8], pane: &mut dyn FnMut(u32) -> Option<Id>) -> Result<Layout, Error> {
    let (sum, body) = (
        text.get(..4).ok_or(Error::Malformed)?,
        text.get(5..).ok_or(Error::Malformed)?,
    );
    let sum = u16::from_str_radix(std::str::from_utf8(sum).map_err(|_| Error::Malformed)?, 16)
        .map_err(|_| Error::Malformed)?;
    let computed = body.iter().fold(0u16, |sum, byte| {
        sum.rotate_right(1).wrapping_add(u16::from(*byte))
    });
    if text[4] != b',' || sum != computed {
        return Err(Error::Malformed);
    }
    let mut reader = Reader { text: body, at: 0 };
    let layout = reader.node(pane, 0)?;
    let mut panes = layout.panes();
    panes.sort_unstable();
    if reader.at != body.len() || panes.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Error::Malformed);
    }
    Ok(layout)
}

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, byte: u8) -> bool {
        let taken = self.text.get(self.at) == Some(&byte);
        self.at += usize::from(taken);
        taken
    }
    fn number(&mut self) -> Result<u32, Error> {
        let digits = self.text[self.at..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let value = self.text[self.at..self.at + digits]
            .iter()
            .try_fold(0u32, |value, digit| {
                value.checked_mul(10)?.checked_add(u32::from(digit - b'0'))
            })
            .filter(|_| digits > 0)
            .ok_or(Error::Malformed)?;
        self.at += digits;
        Ok(value)
    }
    /// A size or offset in cells: tmux never has more than its largest window's (`SIDE`).
    fn size(&mut self) -> Result<u16, Error> {
        u16::try_from(self.number()?).ok().filter(|size| *size <= super::SIDE).ok_or(Error::Malformed)
    }
    fn node(&mut self, pane: &mut dyn FnMut(u32) -> Option<Id>, depth: usize) -> Result<Layout, Error> {
        let cols = self.size()?;
        if depth > 64 || !self.take(b'x') {
            return Err(Error::Malformed);
        }
        let rows = self.size()?;
        let x = if self.take(b',') {
            self.size()?
        } else {
            return Err(Error::Malformed);
        };
        let y = if self.take(b',') {
            self.size()?
        } else {
            return Err(Error::Malformed);
        };
        let cell = if self.take(b',') {
            Cell::Pane(pane(self.number()?).ok_or(Error::Malformed)?)
        } else {
            let (axis, close) = if self.take(b'{') {
                (Axis::Columns, b'}')
            } else if self.take(b'[') {
                (Axis::Rows, b']')
            } else {
                return Err(Error::Malformed);
            };
            let mut children = vec![self.node(pane, depth + 1)?];
            for _ in 0..self.text.len() {
                if !self.take(b',') {
                    break;
                }
                children.push(self.node(pane, depth + 1)?);
            }
            // SIDE bounds every coordinate and extent to 10,000, so endpoints fit u16.
            if children.len() < 2 || !self.take(close) || children.iter().any(|child| {
                child.x < x || child.y < y || child.x + child.cols > x + cols || child.y + child.rows > y + rows
            }) {
                return Err(Error::Malformed);
            }
            Cell::Split(axis, children)
        };
        Ok(Layout {
            x,
            y,
            cols,
            rows,
            cell,
        })
    }
}
