//! Native upload names and the exact stored-path authority policy, independent of any wire format.
use std::path::{Path, PathBuf};
use std::{fs::File, io::{self, Write}, os::unix::fs::MetadataExt};
use messages::api::{ChatAttachment,ChatContent,ChatContentFile};
use json::Json;
use super::tool::text;
pub const LIMIT: u64 = 8 << 20;
pub const COUNT: usize = 10;
pub const DIRECTORY: &str = "attachments";
const IMAGES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

fn private(file: &File, directory: bool, uid: u32) -> io::Result<()> {
    let metadata = file.metadata()?;
    let kind = if directory { metadata.is_dir() } else { metadata.is_file() && metadata.nlink() == 1 };
    if !kind || metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

/// The original native upload effect: fresh private directory, exclusive file, pinned descriptors throughout.
pub fn put(root: &Path, folder: &str, raw: &str, data: &[u8],tape:&crate::tape::Tape,section:&str) -> io::Result<ChatAttachment> {
    use super::write::native;
    if data.is_empty() || data.len() as u64 > LIMIT { return Err(io::ErrorKind::InvalidInput.into()) }
    let name = clean(raw);
    let path = root.join(folder).join(&name);
    if !root.is_absolute() || path.to_str().and_then(|path| stored(root, path)).is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    use std::os::unix::ffi::OsStrExt;
    let args=crate::value::map(vec![("root",crate::value::bytes(root.as_os_str().as_bytes())),
        ("folder",crate::value::text(folder)),("name",crate::value::text(&name)),("bytes",crate::value::bytes(data))]).encoded();
    tape.call(section,"write",args,|| {
        unsafe extern "C" { fn getuid() -> u32; }
        // SAFETY: getuid has no arguments or ownership transfer.
        let uid = unsafe { getuid() };
        let parent = native::private(root)?;
        private(&parent, true, uid)?;
        native::mkdir(&parent, folder.as_ref(), 0o700)?;
        let result = (|| {
            let directory = native::folder(&parent, folder.as_ref())?;
            private(&directory, true, uid)?;
            let mut file = native::open(&directory, name.as_ref(), Some(0o600))?;
            if let Err(error) = file.write_all(data).and_then(|()| file.sync_all()) {
                let _ = native::remove(&directory, name.as_ref());
                return Err(error);
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = native::remove(&parent, folder.as_ref());
            return Err(error);
        }
        Ok(Vec::new())
    })?;
    Ok(ChatAttachment { path: path.as_os_str().as_bytes().to_vec(), name: shown(raw, &name),
        image: image(&name, data), size: data.len() as u64 })
}

/// `<home>/.dispatch/attachments` for the account's `Io::storage` (`<home>/.dispatch/state`).
pub fn root(storage: &Path) -> PathBuf {
    storage.parent().unwrap_or(storage).join(DIRECTORY)
}

/// Characters a stored name keeps; anything else becomes `_`. The name on the host is cosmetic
/// (the reply's `name` is what the app shows), and an agent gets it as a raw path: no shell
/// metacharacters, quotes, spaces, bidi or line separators.
fn plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// Characters a shown name drops: controls, bidi controls and line/paragraph separators.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}')
}

/// At most 255 bytes, the extension (up to 16 bytes) kept.
fn bounded(mut name: String) -> String {
    if name.len() > 255 {
        let extension = name.rsplit_once('.').map(|(_, ext)| ext).filter(|ext| ext.len() <= 16).unwrap_or("");
        let suffix = if extension.is_empty() { String::new() } else { format!(".{extension}") };
        let mut end = 255 - suffix.len();
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        name = format!("{}{suffix}", &name[..end]);
    }
    name
}

/// A stored name: the last path component without leading dots, every run of characters other
/// than `[A-Za-z0-9._-]` (spaces too) one `_`, at most 255 bytes (the extension kept);
/// `attachment` when nothing is left.
pub fn clean(raw: &str) -> String {
    let last = raw.rsplit('/').next().unwrap_or_default();
    let last = last.trim_matches(|c: char| c.is_whitespace() || hidden(c)).trim_start_matches('.');
    let mut name = String::with_capacity(last.len());
    let mut replaced = false;
    for c in last.chars() {
        if plain(c) {
            name.push(c);
            replaced = false;
        } else if !replaced {
            name.push('_');
            replaced = true;
        }
    }
    let name = bounded(name);
    if name.is_empty() { "attachment".into() } else { name }
}

/// The name the app shows for an upload: the last path component as the user had it, without
/// control, bidi or line separator characters, at most 255 bytes; `stored` (the stored name)
/// when nothing is left.
pub fn shown(raw: &str, stored: &str) -> String {
    let last = raw.rsplit('/').next().unwrap_or_default();
    let kept: String = last.chars().filter(|c| !hidden(*c)).collect();
    let name = bounded(kept.trim().to_owned());
    if name.is_empty() { stored.to_owned() } else { name }
}

/// Whether `head` (the file's first bytes) starts with a PNG, JPEG, GIF or WebP signature that
/// matches the name's extension.
pub fn image(name: &str, head: &[u8]) -> bool {
    let extension = name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "png" => head.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => head.starts_with(&[0xff, 0xd8, 0xff]),
        "gif" => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        "webp" => head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP",
        _ => false,
    }
}

/// Whether a name looks like an image to an agent (its extension only).
pub fn image_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| IMAGES.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

/// The folder and name of `path` when it is exactly `<root>/<32 lowercase hex>/<name>` with a
/// name `clean` keeps as it is; anything else (another root, `..`, more components) is None.
pub fn stored<'a>(root: &Path, path: &'a str) -> Option<(&'a str, &'a str)> {
    let rest = path.strip_prefix(root.to_str()?)?.strip_prefix('/')?;
    let (folder, name) = rest.split_once('/')?;
    (folder.len() == 32 && folder.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && clean(name) == name)
        .then_some((folder, name))
}


/// Client-owned uploads use the same worker completion and raw native Tape boundary
/// as settings publication. A cancelled write that already started still finishes.
pub(super) struct Uploads {
    root:PathBuf,
    tape:crate::tape::Tape,
    section:String,
    work:Option<crate::parts::work::Worker<io::Result<ChatAttachment>>>,
    pending:std::collections::BTreeMap<u64,messages::api::ChatAttachmentPutParams>,
    closed:bool,
    joined:bool,
    failure:Option<io::Error>,
}
impl Uploads {
    pub fn new(root:PathBuf,tape:crate::tape::Tape,section:String)->Self {
        Self{root,tape,section,work:None,pending:Default::default(),closed:false,joined:false,failure:None}
    }
    pub fn start(&mut self,id:u64,params:messages::api::ChatAttachmentPutParams)->io::Result<()> {
        if self.closed{return Err(io::ErrorKind::BrokenPipe.into())}
        if self.pending.len()>=COUNT{return Err(io::ErrorKind::WouldBlock.into())}
        if self.work.is_none(){self.work=Some(crate::parts::work::Worker::new(1,COUNT,self.tape.clone(),format!("{}/worker",self.section))?);}
        let root=self.root.clone();let tape=self.tape.clone();let section=format!("{}/{id}",self.section);
        let request=params.clone();
        self.work.as_mut().unwrap().submit(id,move||upload(&root,request,&tape,&section))?;
        self.tape.call(&self.section,"start",params.encoded(),||Ok(Vec::new()))?;
        self.pending.insert(id,params);Ok(())
    }
    pub fn step(&mut self)->io::Result<Vec<(u64,io::Result<ChatAttachment>)>>{
        if let Some(error)=self.failure.take(){return Err(error)}
        if self.joined{return Ok(Vec::new())}
        let mut results=Vec::new();
        if let Some(work)=&mut self.work {work.drain_with(|done,_|results.push((done.id,done.value.unwrap_or_else(||Err(io::ErrorKind::Interrupted.into())))))?;}
        for (id,_) in &results {if self.pending.remove(id).is_none(){return Err(io::ErrorKind::InvalidData.into())}}
        Ok(results)
    }
    pub fn cancel(&mut self,id:u64){if let Some(work)=&mut self.work{if let Err(error)=work.cancel(id){self.failure.get_or_insert(error);}}}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.work.as_ref().and_then(|work|work.descriptor()).into_iter().collect()}
    pub fn close(&mut self){self.closed=true;if let Some(work)=&mut self.work{if let Err(error)=work.close(){self.failure.get_or_insert(error);}}}
    pub fn finish(&mut self)->io::Result<bool>{
        if let Some(error)=self.failure.take(){return Err(error)}
        if self.joined{return Ok(true)}
        if !self.closed{return Ok(false)}
        let joined=match self.work.as_mut().map_or(Ok(true),|work|work.finish()) {
            Ok(joined)=>joined,Err(error)=>{self.joined=true;return Err(error)},
        };
        if !self.pending.is_empty(){return Ok(false)}
        self.joined=joined;Ok(joined)
    }
}
fn upload(root:&Path,params:messages::api::ChatAttachmentPutParams,tape:&crate::tape::Tape,section:&str)->io::Result<ChatAttachment> {
    use std::io::Read;
    let random=tape.call(section,"folder",Vec::new(),|| {
        let mut bytes=vec![0;16];File::open("/dev/urandom")?.read_exact(&mut bytes)?;Ok(bytes)
    })?;
    if random.len()!=16{return Err(io::ErrorKind::InvalidData.into())}
    let folder=random.iter().map(|byte|format!("{byte:02x}")).collect::<String>();
    put(root,&folder,&params.name,&params.bytes,tape,section)
}

/// Validated private uploads remain pinned until their accepted native handoff completes.
pub(super) struct Prepared {
    pub attachments:Vec<ChatAttachment>,
    _files:Vec<Box<dyn crate::parts::files::source::File>>,
}
pub(super) fn prepare(source:&dyn crate::parts::files::source::Io,owner:(&str,u64),root:&Path,values:&[Vec<u8>])->io::Result<Prepared>{
    if values.len()>COUNT{return Err(io::ErrorKind::InvalidInput.into())}
    let mut attachments=Vec::new();let mut files=Vec::new();
    for value in values {
        let path=std::str::from_utf8(value).map_err(|_|io::ErrorKind::InvalidInput)?;
        let (_,name)=stored(root,path).ok_or(io::ErrorKind::PermissionDenied)?;
        let file=source.open(owner,Path::new(path))?;let metadata=file.metadata()?;
        if !metadata.regular||metadata.size==0||metadata.size>LIMIT{return Err(io::ErrorKind::InvalidInput.into())}
        let mut head=[0;16];let length=file.read_at(&mut head,0)?;
        attachments.push(ChatAttachment{path:value.clone(),name:name.into(),image:image(name,&head[..length]),size:metadata.size});files.push(file);
    }
    Ok(Prepared{attachments,_files:files})
}
pub(super) fn fallback(text:&str,attachments:&[ChatAttachment])->String{
    let paths=attachments.iter().filter(|a|!a.image).map(|a|std::str::from_utf8(&a.path).unwrap()).collect::<Vec<_>>();
    if paths.is_empty(){text.into()}else if text.trim().is_empty(){paths.join("\n")}else{format!("{text}\n\n{}",paths.join("\n"))}
}

fn leading<'a>(root:&Path,text:&'a str)->Option<(&'a str,&'a str)> {
    text.strip_prefix(root.to_str()?)?.strip_prefix('/')?;
    for end in text.char_indices().filter_map(|(at,c)|(c.is_whitespace()||c=='/'||c=='[').then_some(at)).chain([text.len()]) {
        let (path,rest)=text.split_at(end);
        if stored(root,path).is_some() {return Some((path,rest))}
    }
    None
}

fn placeholder(text:&str)->Option<&str> {
    let tail=text.strip_prefix("[Image #")?;
    let digits=tail.bytes().take_while(u8::is_ascii_digit).count();
    tail[digits..].strip_prefix(']').filter(|_|digits>0)
}

fn lead<'a>(root:Option<&Path>,text:&'a str,images:usize)->(&'a str,Vec<&'a str>) {
    let (mut rest,mut count,mut paths)=(text,0,Vec::new());
    for _ in 0..=text.len() {
        let trimmed=rest.trim_start();
        if count<images && let Some(after)=placeholder(trimmed) {
            (rest,count)=(after,count+1);
        } else if let Some((path,after))=root.and_then(|root|leading(root,trimmed)) {
            paths.push(path);rest=after;
        } else {break}
    }
    (if count==0&&paths.is_empty() {text} else {rest.trim_start()},paths)
}

/// The trailing `fallback` path lines, after an empty line. With native images (`loose`) the empty line may be gone:
/// Claude Code takes a pasted image path out of the text (an `[Image #n]` before it), and the line break around it.
fn split<'a>(root:Option<&Path>,text:&'a str,loose:bool)->(&'a str,Vec<&'a str>) {
    let Some(root)=root else{return (text,Vec::new())};
    let lines=text.split('\n').collect::<Vec<_>>();
    let count=lines.iter().rev().take_while(|line|stored(root,line).is_some()).count();
    let start=lines.len()-count;
    let separated=start>=2&&lines[start-1].is_empty();
    if count==0 || (start>0&&!separated&&!loose) {return (text,Vec::new())}
    let kept=lines[..if separated{start-1}else{start}].iter().map(|line|line.len()+1).sum::<usize>();
    (&text[..kept.saturating_sub(1)],lines[start..].to_vec())
}

/// A harness's user message as history shows it: `shown` (its text, an `[Image]` line per native image) without the
/// leading `[Image #n]` placeholders (one per native image at most) and stored paths, nor the trailing `fallback` path
/// lines; a block per native image (the harness keeps only its data), then one per stored path.
pub(super) fn project(root:&Path,source:Option<&Json>,shown:&str)->(String,Vec<ChatContent>) {
    project_with(root,source,shown,str::to_owned)
}

pub(super) fn project_with(root:&Path,source:Option<&Json>,shown:&str,normalize:impl Fn(&str)->String)->(String,Vec<ChatContent>) {
    let blocks=source.and_then(Json::list).unwrap_or_default();
    let images=blocks.iter().filter(|block|text(block,"type")==Some("image")).count();
    let body=if images==0 {shown.to_owned()} else {
        blocks.iter().filter(|block|text(block,"type")==Some("text")).filter_map(|block|text(block,"text")).map(normalize).collect::<Vec<_>>().join("\n")
    };
    let (kept,files)=typed(Some(root),&body,&vec![None;images]);
    // Without a native image or an exact stored path, preserve the producer's text byte for byte.
    (if files.is_empty() {shown.into()} else {kept},files)
}

/// The typed text and attachments, without generated image placeholders or exact stored paths.
/// With no root, native images are projected without stripping any path from the text.
pub(super) fn typed(root:Option<&Path>,text:&str,images:&[Option<String>])->(String,Vec<ChatContent>) {
    let (rest,before)=lead(root,text,images.len());
    let (kept,after)=split(root,rest,!images.is_empty());
    let mut files=images.iter().map(|path|ChatContent::File(ChatContentFile {
        image:true,path:path.as_ref().map(|path|path.as_bytes().to_vec()),
        name:path.as_deref().and_then(|path|path.rsplit('/').next()).map(str::to_owned),
    })).collect::<Vec<_>>();
    files.extend(before.into_iter().chain(after).map(|path| {
        let name=path.rsplit('/').next().unwrap_or_default();
        ChatContent::File(ChatContentFile {image:image_name(name),path:Some(path.as_bytes().to_vec()),name:Some(name.into())})
    }));
    (kept.into(),files)
}

/// Preparation belongs to accepted operations, independently of any viewer subscription.
pub(super) struct Preparation {
    source:std::sync::Arc<dyn crate::parts::files::source::Io>,root:PathBuf,tape:crate::tape::Tape,section:String,
    work:Option<crate::parts::work::Worker<io::Result<Prepared>>>,closed:bool,
}
impl Preparation {
    pub fn new(source:std::sync::Arc<dyn crate::parts::files::source::Io>,root:PathBuf,tape:crate::tape::Tape,section:String)->Self{Self{source,root,tape,section,work:None,closed:false}}
    pub fn start(&mut self,attachments:Vec<Vec<u8>>)->io::Result<u64>{
        if self.closed{return Err(io::ErrorKind::BrokenPipe.into())}
        if self.work.is_none(){self.work=Some(crate::parts::work::Worker::new(1,COUNT,self.tape.clone(),self.section.clone())?);}
        let id=self.source.sequence();let source=self.source.clone();let root=self.root.clone();let section=self.section.clone();
        self.work.as_mut().unwrap().submit(id,move||prepare(source.as_ref(),(&section,id),&root,&attachments))?;Ok(id)
    }
    pub fn step(&mut self)->io::Result<Vec<(u64,io::Result<Prepared>)>>{
        let mut results=Vec::new();if let Some(work)=&mut self.work{work.drain(|done|results.push((done.id,done.value.unwrap_or_else(||Err(io::ErrorKind::Interrupted.into())))))?;}Ok(results)
    }
    pub fn cancel(&mut self,id:u64)->io::Result<bool>{self.work.as_mut().map_or(Ok(false),|work|work.cancel(id))}
    pub fn descriptors(&self)->Vec<(crate::io::Descriptor,bool)>{self.work.as_ref().and_then(|work|work.descriptor()).into_iter().collect()}
    pub fn close(&mut self)->io::Result<()>{self.closed=true;if let Some(work)=&mut self.work{work.close()?;}Ok(())}
    pub fn finish(&mut self)->io::Result<bool>{if !self.closed{return Ok(false)}self.work.as_mut().map_or(Ok(true),|work|work.finish())}
}

#[cfg(test)]
#[path = "attachments.test.rs"]
mod tests;
