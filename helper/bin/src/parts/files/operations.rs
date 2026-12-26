//! Generated Files commands sent directly to the physical filesystem worker.
use super::*;
impl Files {
    pub(super) fn operation(&mut self,call:u64,command:u16,params:&[u8])->Result<bool,String> {
        if !matches!(command,commands::FilesSummary::ID|commands::FilesWrite::ID|commands::FilesSave::ID|commands::FilesPack::ID|commands::FilesPackDrop::ID|commands::FilesUnpackOpen::ID|commands::FilesUnpackWrite::ID|commands::FilesUnpackClose::ID|commands::FilesMkdir::ID|commands::FilesMove::ID|commands::FilesRemove::ID) {return Ok(false)}
        let Some(api::Command::Files(value))=api::Command::read(PART,command,params) else {return Err("files operation params do not read".into())};
        let budget=match &value {
            api::command::Files::Pack(p)=>self.packs.pack(&p.transfer)?,
            api::command::Files::PackDrop(p)=>{self.packs.dropping(&p.transfer)?;u64::MAX},
            _=>u64::MAX,
        };
        let transfer=match &value {
            api::command::Files::Pack(p)=>Some((p.transfer.clone(),true)),
            api::command::Files::PackDrop(p)=>Some((p.transfer.clone(),false)),
            _=>None,
        };
        let id=self.native.run(native::Request::Operation(value,budget));
        if let Some((transfer,pack))=transfer {if pack{self.packs.packed(id,transfer)}else{self.packs.dropped(id,transfer)}}
        self.operations.insert(id,(call,command));Ok(true)
    }
}
