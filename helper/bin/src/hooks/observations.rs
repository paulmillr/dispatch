//! Recorded observations retain identity checks and secret equality without retaining a capability.
use super::*;
use crate::{process::{Credentials,Snapshot},tape::Tape,value::{self,View}};

#[derive(Default)]
pub(super) struct Observations {pub tape:Tape,tokens:crate::io::Secrets}
fn invalid()->io::Error{io::ErrorKind::InvalidData.into()}
impl Observations {
    pub fn token(&self,secret:&[u8])->Vec<u8>{
        self.tokens.token(secret)
    }
    pub fn sample(&self,section:&str,pid:u32)->io::Result<Snapshot>{
        let bytes=self.tape.call(section,"process",value::unsigned(pid.into()).encoded(),||{
            let p=crate::process::raw(pid)?;
            Ok(crate::process::encode(&p))
        })?;
        crate::process::decode(&bytes)
    }
    pub fn uid(&self)->io::Result<u32>{
        let bytes=self.tape.call("native/hooks","uid",value::null().encoded(),||Ok(value::unsigned(crate::process::uid().into()).encoded()))?;
        value::view(&value::read(&bytes)?).unsigned().ok_or_else(invalid)?.try_into().map_err(|_|invalid())
    }
    pub fn identity(&self,section:&str,pid:u32,uid:u32)->io::Result<api::SshProcess>{
        let before=self.sample(section,pid)?;if before.uid!=uid{return Err(io::ErrorKind::PermissionDenied.into())}
        if !self.sample(section,pid)?.same(&before){return Err(io::ErrorKind::NotFound.into())}Ok(before.process)
    }
    pub fn descendant(&self,section:&str,source:&api::SshProcess,owner:&api::SshProcess,uid:u32)->io::Result<bool>{
        let mut chain=BTreeMap::new();
        if !crate::process::descendant_with(source,owner,uid,|pid|{let sample=self.sample(section,pid)?;chain.insert(pid,sample.clone());Ok(sample)})?{return Ok(false)}
        // Walk the validated chain in parent order; the sampler also prechecks the owner.
        let mut pid=source.pid;
        for _ in 0..chain.len(){
            let sample=chain.get(&pid).ok_or_else(invalid)?;
            if sample.tty!=0&&sample.tty!=u32::MAX as u64{return Ok(sample.tty==chain[&owner.pid].tty)}
            if pid==owner.pid{break}pid=sample.parent;
        }
        Ok(false)
    }
    /// Projection applies only to the journal copy. The live request keeps its original capability.
    pub fn frame(&self,envelope:&Envelope)->io::Result<Vec<u8>>{
        #[cfg(feature="capture")]
        let public=captures::public_envelope(envelope,None)?;
        #[cfg(not(feature="capture"))]
        let public=envelope.clone();
        let token=match envelope {
            Envelope::Call(call) if call.part==commands::ChatIngest::PART&&call.command==commands::ChatIngest::ID=>{
                let params=api::ChatIngestParams::decode(&call.params).ok_or_else(invalid)?;Some(self.token(&params.capability))
            },
            Envelope::Call(call) if call.part==commands::MuxStartup::PART&&call.command==commands::MuxStartup::ID=>{
                let params=api::MuxStartupParams::decode(&call.params).ok_or_else(invalid)?;Some(self.token(&params.capability))
            },
            Envelope::Call(call) if call.part==commands::MuxClaimed::PART&&call.command==commands::MuxClaimed::ID=>{
                let params=api::MuxClaimedParams::decode(&call.params).ok_or_else(invalid)?;Some(self.token(&params.capability))
            },_=>None,
        };
        let mut bytes=Vec::new();public.write(&mut bytes);
        Ok(value::map(vec![("envelope",value::bytes(&bytes)),("capability",token.as_deref().map_or_else(value::null,value::bytes))]).encoded())
    }
    pub fn envelope(row:View<'_>)->io::Result<Envelope>{
        let raw=row.get("envelope").and_then(View::bytes).ok_or_else(invalid)?;
        let mut envelope=Envelope::decode(raw).ok_or_else(invalid)?;
        if let Some(token)=row.get("capability").and_then(View::bytes){
            let Envelope::Call(call)=&mut envelope else{return Err(invalid())};
            match (call.part,call.command){
                (commands::ChatIngest::PART,commands::ChatIngest::ID)=>{let mut params=api::ChatIngestParams::decode(&call.params).ok_or_else(invalid)?;params.capability=token.to_vec();call.params=params.encoded();},
                (commands::MuxStartup::PART,commands::MuxStartup::ID)=>{let mut params=api::MuxStartupParams::decode(&call.params).ok_or_else(invalid)?;params.capability=token.to_vec();call.params=params.encoded();},
                (commands::MuxClaimed::PART,commands::MuxClaimed::ID)=>{let mut params=api::MuxClaimedParams::decode(&call.params).ok_or_else(invalid)?;params.capability=token.to_vec();call.params=params.encoded();},
                _=>return Err(invalid()),
            }
        }
        Ok(envelope)
    }
    pub fn credentials(&self,section:&str,fd:&crate::io::Descriptor)->io::Result<Credentials>{
        let bytes=self.tape.call(section,"credentials",value::null().encoded(),||{let c=crate::process::credentials(fd.host()?)?;Ok(value::map(vec![("uid",value::unsigned(c.uid.into())),("pid",value::unsigned(c.pid.into()))]).encoded())})?;
        let owned=value::read(&bytes)?;let v=value::view(&owned);
        Ok(Credentials{uid:v.get("uid").and_then(View::unsigned).ok_or_else(invalid)?.try_into().map_err(|_|invalid())?,pid:v.get("pid").and_then(View::unsigned).ok_or_else(invalid)?.try_into().map_err(|_|invalid())?})
    }
}
