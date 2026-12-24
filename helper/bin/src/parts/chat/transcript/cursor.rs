//! An opaque page cursor retains the original file identity and bounded append anchors.
use crate::parts::files::source::{File,Metadata};
use std::{io,sync::atomic::AtomicBool};

#[derive(Clone)]
pub(super) struct Cursor {
    pub metadata:Metadata,
    pub position:u64,
    owner:[u8;32],
    prefix:[u8;32],
    tail:[u8;32],
    pub(super) selection:Option<String>,
    pub(super) leaf:Option<String>,
    pub(super) origin:[u8;32],
}

fn hex(bytes:&[u8])->String {bytes.iter().map(|byte|format!("{byte:02x}")).collect()}
fn hash(text:&str)->Option<[u8;32]> {
    bytes(text)?.try_into().ok()
}
fn bytes(text:&str)->Option<Vec<u8>> {
    if text.len()%2!=0{return None}
    text.as_bytes().chunks_exact(2).map(|chunk|u8::from_str_radix(std::str::from_utf8(chunk).ok()?,16).ok()).collect()
}
fn owner(key:&super::Key)->[u8;32] {
    let mut bytes=Vec::new();
    for part in [key.harness.as_bytes(),&key.path,key.session.as_bytes()] {
        bytes.extend((part.len() as u64).to_le_bytes());bytes.extend(part);
    }
    messages::sha256::hash(&bytes)
}

impl Cursor {
    pub fn new(key:&super::Key,file:&dyn File,metadata:Metadata,stop:&AtomicBool)->io::Result<Self> {
        let length=metadata.size.min(256) as usize;
        let prefix=super::super::paging::read(file,0,length,stop)?;
        let tail=super::super::paging::read(file,metadata.size-length as u64,length,stop)?;
        if file.metadata()?!=metadata {
            return Err(io::Error::other("Transcript changed while opening its snapshot"))
        }
        let mut cursor=Self{position:metadata.size,metadata,owner:owner(key),
            prefix:messages::sha256::hash(&prefix),tail:messages::sha256::hash(&tail),selection:None,leaf:key.leaf.clone().flatten(),origin:[0;32]};
        cursor.origin=messages::sha256::hash(cursor.text(0).as_bytes());
        Ok(cursor)
    }

    pub fn read(key:&super::Key,text:&str)->io::Result<Self> {
        let invalid=||io::Error::new(io::ErrorKind::InvalidInput,"Invalid transcript cursor");
        let fields:Vec<_>=text.split(':').collect();
        if fields.len()!=12{return Err(invalid())}
        let cursor=Self{metadata:Metadata{regular:true,
            device:fields[0].parse().map_err(|_|invalid())?,inode:fields[1].parse().map_err(|_|invalid())?,
            size:fields[2].parse().map_err(|_|invalid())?,modified:fields[3].parse().map_err(|_|invalid())?,
            changed:fields[4].parse().map_err(|_|invalid())?},
            position:fields[5].parse().map_err(|_|invalid())?,owner:hash(fields[6]).ok_or_else(invalid)?,
            prefix:hash(fields[7]).ok_or_else(invalid)?,tail:hash(fields[8]).ok_or_else(invalid)?,
            selection:if fields[9].is_empty(){None}else{Some(String::from_utf8(bytes(fields[9]).ok_or_else(invalid)?).map_err(|_|invalid())?)},
            leaf:if fields[10].is_empty(){None}else{Some(String::from_utf8(bytes(fields[10]).ok_or_else(invalid)?).map_err(|_|invalid())?)},
            origin:hash(fields[11]).ok_or_else(invalid)?};
        if cursor.owner!=owner(key)||cursor.position>cursor.metadata.size{return Err(invalid())}
        Ok(cursor)
    }

    pub fn text(&self,position:u64)->String {
        let m=&self.metadata;
        format!("{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",m.device,m.inode,m.size,m.modified,m.changed,
            position,hex(&self.owner),hex(&self.prefix),hex(&self.tail),self.selection.as_ref().map(|id|hex(id.as_bytes())).unwrap_or_default(),self.leaf.as_ref().map(|id|hex(id.as_bytes())).unwrap_or_default(),hex(&self.origin))
    }
    pub fn generation(&self)->String {
        hex(&self.origin)
    }

    pub fn check(&self,file:&dyn File,now:&Metadata,stop:&AtomicBool)->io::Result<()> {
        let old=&self.metadata;
        if super::super::paging::follows(old,now) {
            let length=old.size.min(256) as usize;
            let prefix=super::super::paging::read(file,0,length,stop)?;
            let tail=super::super::paging::read(file,old.size-length as u64,length,stop)?;
            if messages::sha256::hash(&prefix)==self.prefix&&messages::sha256::hash(&tail)==self.tail {
                return Ok(())
            }
        }
        Err(io::Error::new(io::ErrorKind::InvalidData,"Transcript page belongs to a changed file"))
    }
}
