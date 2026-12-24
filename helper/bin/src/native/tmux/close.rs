//! Prompt close on an independent server: fresh idle work ends, busy work is retained.
use super::{Tmux,api,Pane};
use crate::process::observed::Observed;
use mux::Adapter;
use crate::process::idle::Worker;
use std::collections::BTreeMap;

enum Phase { Before(u64),Read(Vec<(u64,api::SshProcess)>),After(u64) }
pub(super) struct Inspection {
    phase:Phase,selection:super::retained::Selection,members:Vec<(u16,mux::tmux::Process)>,
    server:Option<(api::SshProcess,String)>,idle:bool,error:Option<String>,
}
impl Inspection {
    pub(super) fn drain(&mut self,worker:&mut Worker)->bool{
        let Phase::Read(checks)=&mut self.phase else{return true};
        checks.retain(|(token,identity)|{
            let Some(result)=worker.take(*token)else{return true};
            self.idle&=result.is_ok_and(|(sample,idle)|idle&&sample.process==*identity);false
        });checks.is_empty()
    }
}

impl Tmux {
    pub fn idle(&mut self,model:&mux::Model,panes:&mut BTreeMap<u16,Pane>,worker:&mut Worker){
        for (&origin,source) in &mut self.sources {
            if !source.active{
                if let Some(inspection)=source.pending.front_mut().and_then(|p|p.inspection.as_mut()){
                    if inspection.drain(worker){source.pending.front_mut().expect("ended close").inspection=None;}
                }continue
            }
            if !source.adapter.ready(){continue}
            let Some(pending)=source.pending.front()else{continue};
            let api::command::Mux::Dismiss(params)=&pending.request else{continue};
            let params=params.clone();let call=pending.call;let started=pending.inspection.is_some();let error=pending.error.clone();let mut outgoing=Vec::new();
            let result=(||->Result<Option<bool>,String>{
                if let Some(error)=error{
                    if let Some(inspection)=source.pending.front_mut().and_then(|p|p.inspection.as_mut()){
                        if !inspection.drain(worker){return Ok(None)}
                    }return Err(error)
                }
                if params.force&&!params.check{return Ok(Some(true))}
                if model.node(params.node).is_some_and(|n|matches!(n.body,mux::Body::Session(_))){return Ok(Some(false))}
                if !started{
                    let selection=source.selection(params.node,model)?;
                    let start=source.adapter.sequence();
                    source.adapter.refresh(&mut outgoing);
                    let refresh=source.adapter.sequence();
                    let pending=source.pending.front_mut().expect("admitted close");pending.start=start;pending.line=refresh;
                    pending.inspection=Some(Inspection{
                        phase:Phase::Before(refresh),selection,members:Vec::new(),server:None,idle:true,error:None,
                    });
                    return Ok(None)
                }
                let mut inspection=source.pending.front_mut().expect("admitted close").inspection.take().expect("started close inspection");
                let decision=match &mut inspection.phase {
                    Phase::Before(sequence) if source.adapter.completed(*sequence)=>{
                        inspection.selection=source.selection(params.node,model)?;
                        inspection.server=source.endpoint.as_ref().map(|e|(e.server.clone(),e.path.clone()));
                        inspection.idle=inspection.server.is_some();
                        // Each pane's process is sampled now, under the verified server: a pane new since the last periodic
                        // sample is judged by its actual process, not taken as busy.
                        let observed=Observed::new(self.tape.clone().expect("initialized tmux"),format!("native/tmux/{origin}/dismiss/{call}"));
                        let mut checks=Vec::new();
                        for key in &inspection.selection.panes {
                            let Some(id)=source.adapter.id(key)else{inspection.idle=false;continue};
                            let Some(tuple)=source.adapter.process(id)else{inspection.idle=false;continue};
                            inspection.members.push((id,tuple));
                            let Some(identity)=inspection.server.as_ref().and_then(|(server,_)|observed.member(server,tuple.pid).ok()).map(|shell|shell.process)else{inspection.idle=false;continue};
                            let token=worker.id();match worker.submit(token,identity.clone()){
                                Ok(())=>checks.push((token,identity)),Err(error)=>{inspection.error=Some(error.to_string());},
                            }
                        }
                        inspection.phase=Phase::Read(checks);None
                    },
                    Phase::Read(_)=>{
                        if inspection.drain(worker){
                            source.adapter.refresh(&mut outgoing);let sequence=source.adapter.sequence();
                            source.pending.front_mut().expect("admitted close").line=sequence;inspection.phase=Phase::After(sequence);
                        }
                        None
                    },
                    Phase::After(sequence) if source.adapter.completed(*sequence)=>{
                        if let Some(error)=&inspection.error{return Err(error.clone())}
                        let selected=source.selection(params.node,model)?;
                        let valid=selected.session==inspection.selection.session&&selected.panes==inspection.selection.panes
                            &&source.endpoint.as_ref().map(|e|(e.server.clone(),e.path.clone()))==inspection.server
                            &&inspection.members.iter().all(|(id,tuple)|source.adapter.process(*id).is_some_and(|current|
                                (current.pid,current.server,current.client)==(tuple.pid,tuple.server,tuple.client)));
                        Some(inspection.idle&&valid)
                    },_=>None,
                };
                source.pending.front_mut().expect("admitted close").inspection=Some(inspection);
                Ok(decision)
            })();
            match result {
                Err(error)=>{let pending=source.pending.pop_front().expect("refused close");super::answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Error(error));},
                Ok(Some(idle))=>{
                    // A check closes nothing: it says whether the work is idle (herdr's check answers alike).
                    let reply=if params.check{api::MuxDismissed{closed:idle,confirmation:!idle,detached:false}}
                        else{api::MuxDismissed{closed:true,confirmation:false,detached:!idle}};
                    if params.check{let pending=source.pending.pop_front().expect("checked close");super::answer(&mut self.finished,(pending.owner,pending.call,pending.cancelled),api::Outcome::Ok(reply.encoded()));}
                    else{
                        let pending=source.pending.front_mut().expect("planned close");
                        pending.request=if idle{api::command::Mux::Kill(api::MuxKillParams{node:params.node})}
                            else{api::command::Mux::Detach(api::MuxDetachParams{node:params.node,detached:true})};
                        pending.dismiss=Some(reply);pending.inspection=None;pending.line=0;
                    }
                },Ok(None)=>{},
            }
            if let Err(why)=Self::write(origin,source,outgoing,panes){source.end(why);}
        }
    }
}
