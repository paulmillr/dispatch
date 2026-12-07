use super::{Active, Call, Driver, Failure, Host, Mapper, Purpose, Stage};
use crate::{Adapter, Axis, Body, Cell, Id, Layout, Model, Out, control::Context, json::Value};
use std::collections::BTreeMap;

/// Resolve queued operations against the latest confirmed native identities.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    Create { parent: Id, axis: Axis, cwd: Option<String>, command: Option<Vec<String>>, env: BTreeMap<String,String> },
    Rename { node: Id, name: String },
    Kill(Id), Focus(Id),
    Move { node: Id, parent: Id, before: Option<Id>, name: Option<String>, axis: Axis },
    Zoom { pane: Id, enabled: bool },
    /// A window's divider (preorder number in its layout) to a share of its split, as `layout.set_split_ratio` takes it.
    Ratio { window: Id, divider: u32, ratio: f64 },
    /// A pane's history to `offset` rows back from the bottom, as `pane.scroll` takes it (a scrollbar's place).
    Seek { pane: Id, offset: u64 },
    /// A pane a Move into the backend took out of its split, back as that tab in its workspace (upstream 2dc162c9
    /// actions.rs Place::Restore): the tab rebuilt from its terminals' pane moves while nothing it came from changed.
    Restore(Id),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mutation { Done, Created { node: Id, pane: Id } }
#[derive(Clone, Debug)]
pub(super) struct Check { plan: Plan, kind: &'static str, key: String, before: Vec<Id> }
#[derive(Clone, Debug)]
pub(super) struct Receipt { check: Check, terminal: Option<String>, pane: Option<String> }
#[derive(Debug)]
pub(super) enum Continuation {
    Split { parent: Id, axis: Axis },
    Workspace { launch: Plan },
    Cleanup { workspace: Id, pane: Id },
    Finish,
}

pub(super) fn uncertain() -> Failure { fail("uncertain", "The Herdr command could not be confirmed.") }
fn fail(code:&str,message:&str)->Failure { Failure {code:code.into(),message:message.into()} }
fn expired()->Failure { fail("expired","This Herdr terminal is no longer available.") }
fn kind(model:&Model,id:Id)->Result<&'static str,Failure> {
    match model.node(id).map(|n|&n.body) {Some(Body::Backend(_))=>Ok("backend"),Some(Body::Session(_))=>Ok("workspace"),Some(Body::Window(_))=>Ok("tab"),Some(Body::Pane(_))=>Ok("pane"),_=>Err(expired())}
}
fn window(model:&Model,id:Id)->Option<Id> {
    let node=model.node(id)?;match &node.body {Body::Window(_)=>Some(id),Body::Pane(_)=>node.parent,_=>None}
}
fn session(model:&Model,id:Id)->Option<Id> {
    if matches!(model.node(id)?.body,Body::Session(_)){Some(id)}else{model.node(window(model,id)?)?.parent}
}

impl<T> Driver<T> {
    pub fn submit<E:From<Host>>(&mut self,call:u64,plan:Plan,map:fn(Result<Mutation,Failure>)->T,state:&mut impl Context<T,E>) {
        self.enqueue(Call{id:call,plan,map:Mapper::Mutation(map),continuation:None,outcome:None,relocation:None},state);
    }
    pub fn rename<E:From<Host>>(&mut self,call:u64,node:Id,name:&str,map:fn(Result<(),Failure>)->T,state:&mut impl Context<T,E>) {
        self.enqueue(Call{id:call,plan:Plan::Rename{node,name:name.into()},map:Mapper::Unit(map),continuation:None,outcome:None,relocation:None},state);
    }
    fn enqueue<E:From<Host>>(&mut self,call:Call<T>,state:&mut impl Context<T,E>) {
        assert!(!self.calls.iter().any(|q|q.id==call.id)&&self.active.as_ref().is_none_or(|a|a.call.id!=call.id),"duplicate queued Herdr command");
        if self.ended {state.finish(call.id,call.map.apply(Err(fail("ended","Herdr source ended."))));return}
        self.calls.push_back(call);self.pump(state);
    }
    fn key(&self,id:Id,model:&Model)->Result<String,Failure> {
        (if kind(model,id)?=="pane"{self.adapter.name(id).map(str::to_owned)}else{self.adapter.key(id).map(str::to_owned)}).ok_or_else(expired)
    }
    fn prepare(&self,plan:&Plan,model:&Model)->Result<(String,String,Check),Failure> {
        let quote=super::super::quote;
        let target=|node|->Result<(&'static str,String,String),Failure>{let kind=kind(model,node)?;let key=self.key(node,model)?;Ok((kind,format!(r#""{kind}_id":{}"#,quote(&key)),key))};
        let (method,params,kind,key)=match plan {
            Plan::Rename{node,name}=>{
                if name.is_empty()||name.len()>256||name.chars().any(char::is_control){return Err(fail("herdr","Invalid Herdr label."))}
                let (kind,params,key)=target(*node)?;(format!("{kind}.rename"),format!(r#"{params},"label":{}"#,quote(name)),kind,key)
            },
            Plan::Restore(_)=>return Err(uncertain()),
            Plan::Kill(node)|Plan::Focus(node)=>{let (kind,params,key)=target(*node)?;(format!("{kind}.{}",if matches!(plan,Plan::Kill(_)){"close"}else{"focus"}),params,kind,key)},
            Plan::Seek{pane,offset}=>{let ("pane",params,key)=target(*pane)? else{return Err(expired())};("pane.scroll".into(),format!(r#"{params},"offset_from_bottom":{offset}"#),"pane",key)},
            Plan::Zoom{pane,enabled}=>{let (_,params,key)=target(*pane)?;("pane.zoom".into(),format!(r#"{params},"mode":"{}""#,if *enabled{"on"}else{"off"}),"pane",key)},
            Plan::Ratio{window,divider,ratio}=>{
                // herdr names a split by its 0/1 route from the root; the divider number is that split's preorder place.
                fn route(l:&Layout,left:&mut u32,path:&mut Vec<bool>)->Option<Vec<bool>>{
                    let Cell::Split(_,children)=&l.cell else{return None};if *left==0{return Some(path.clone())}*left-=1;
                    for (index,child) in children.iter().enumerate(){path.push(index>0);if let Some(found)=route(child,left,path){return Some(found)}path.pop();}None
                }
                let (kind,params,key)=target(*window)?;
                let Some(Body::Window(w))=model.node(*window).map(|n|&n.body)else{return Err(expired())};
                let path=w.layout.as_ref().and_then(|l|route(l,&mut divider.clone(),&mut Vec::new())).filter(|_|ratio.is_finite()).ok_or_else(||fail("expired","This Herdr divider is no longer available."))?;
                ("layout.set_split_ratio".into(),format!(r#"{params},"path":[{}],"ratio":{}"#,path.iter().map(bool::to_string).collect::<Vec<_>>().join(","),ratio.clamp(0.1,0.9)),kind,key)
            },
            Plan::Create{parent,axis,cwd,command,env}=>{
                let container=kind(model,*parent)?;let mut root=Vec::new();
                if let Some(cwd)=cwd{root.push(format!(r#""cwd":{}"#,quote(cwd)));}
                root.push(format!(r#""env":{{{}}}"#,env.iter().map(|(k,v)|format!("{}:{}",quote(k),quote(v))).collect::<Vec<_>>().join(",")));
                let (method,created,params)=if let Some(argv)=command {
                    if container!="workspace"{return Err(fail("unsupported","A command launch currently requires a Herdr workspace."))}
                    if argv.is_empty(){return Err(fail("herdr","An empty launch command is invalid."))}
                    let leaf=format!(r#"{{"type":"pane",{},"command":[{}]}}"#,root.join(","),argv.iter().map(|s|quote(s)).collect::<Vec<_>>().join(","));
                    ("layout.apply","tab",format!(r#""workspace_id":{},"root":{leaf},"focus":true"#,quote(&self.key(*parent,model)?)))
                }else{
                    let (method,created)=match container {
                        "backend"=>("workspace.create","workspace"),
                        "workspace"=>{root.push(format!(r#""workspace_id":{}"#,quote(&self.key(*parent,model)?)));("tab.create","tab")},
                        "tab"|"pane"=>{
                            let pane=if container=="pane"{*parent}else{let Some(Body::Window(w))=model.node(*parent).map(|n|&n.body)else{return Err(expired())};w.active.ok_or_else(expired)?};
                            root.push(format!(r#""target_pane_id":{},"direction":"{}""#,quote(&self.key(pane,model)?),if *axis==Axis::Columns{"right"}else{"down"}));("pane.split","pane")
                        },_=>return Err(expired()),
                    };root.push(r#""focus":true"#.into());(method,created,root.join(","))
                };
                (method.into(),params,created,String::new())
            },
            Plan::Move{node,parent,before,name,axis}=>{
                let (source,params,key)=target(*node)?;let destination=kind(model,*parent)?;
                if source=="pane" {
                    let label=name.as_ref().map(|n|format!(r#", "label":{}"#,quote(n))).unwrap_or_default();
                    let dest=match destination {
                        "backend"=>format!(r#"{{"type":"new_workspace"{label}}}"#),
                        "workspace"=>format!(r#"{{"type":"new_tab","workspace_id":{}{label}}}"#,quote(&self.key(*parent,model)?)),
                        "tab"|"pane"=>{
                            let tab=window(model,*parent).ok_or_else(expired)?;
                            let target=before.or_else(||if destination=="pane"{Some(*parent)}else{match &model.node(tab)?.body{Body::Window(w)=>w.active,_=>None}});
                            format!(r#"{{"type":"tab","tab_id":{},"split":"{}"{}}}"#,quote(&self.key(tab,model)?),if *axis==Axis::Columns{"right"}else{"down"},target.map(|id|self.key(id,model).map(|key|format!(r#", "target_pane_id":{}"#,quote(&key)))).transpose()?.unwrap_or_default())
                        },_=>return Err(expired()),
                    };
                    ("pane.move".into(),format!(r#"{params},"destination":{dest},"focus":false"#),source,key)
                }else{
                    let children=match model.node(*parent).map(|n|&n.body){Some(Body::Backend(b)) if source=="workspace"=>&b.sessions,Some(Body::Session(s)) if source=="tab"=>&s.windows,_=>return Err(fail("unsupported","Moving a complete Herdr tab between workspaces requires a retained layout relocation."))};
                    if model.node(*node).and_then(|n|n.parent)!=Some(*parent){return Err(fail("unsupported","A Herdr container cannot be reordered into a different parent."))}
                    let index=before.map(|id|children.iter().position(|n|*n==id).ok_or_else(expired)).transpose()?.unwrap_or(children.len());
                    (format!("{source}.move"),format!(r#"{params},"insert_index":{index}"#),source,key)
                }
            },
        };
        Ok((method,params,Check{plan:plan.clone(),kind,key,before:model.nodes().keys().copied().collect()}))
    }
    pub(super) fn pump<E:From<Host>>(&mut self,state:&mut impl Context<T,E>) {
        if !self.ready||self.ended||self.active.is_some(){return}
        for _ in 0..self.calls.len(){
            let mut call=self.calls.pop_front().expect("Herdr queue changed");
            if let Plan::Create{parent,axis,cwd,command:Some(argv),env}=&call.plan {
                match kind(state.model(),*parent) {
                    Ok("tab"|"pane")=>{
                        let Some(workspace)=session(state.model(),*parent)else{state.finish(call.id,call.map.apply(Err(expired())));continue};
                        call.continuation=Some(Continuation::Split{parent:*parent,axis:*axis});
                        call.plan=Plan::Create{parent:workspace,axis:*axis,cwd:cwd.clone(),command:Some(argv.clone()),env:env.clone()};
                    },
                    Ok("backend")=>{
                        call.continuation=Some(Continuation::Workspace{launch:call.plan.clone()});
                        call.plan=Plan::Create{parent:*parent,axis:*axis,cwd:cwd.clone(),command:None,env:env.clone()};
                    },_=>{},
                }
            }
            let snapshot=crate::json::parse(&self.snapshot).ok();
            let snapshot=snapshot.as_ref().and_then(|j|j.root().get("result")?.get("snapshot"));
            if call.relocation.is_none() && (matches!(call.plan,Plan::Restore(_))||matches!(&call.plan,Plan::Move{node,parent,..} if kind(state.model(),*node)==Ok("tab") && state.model().node(*node).and_then(|n|n.parent)!=Some(*parent))) {
                let after=self.adapter.requests;
                self.active=Some(Active{call,stage:Stage::Prepare{after}});self.ready=false;
                let mut outgoing=Vec::new();self.adapter.snapshot(&mut outgoing);self.flush(outgoing,state);return
            }
            let prepared=if let Some(relocation)=&mut call.relocation {
                let result=snapshot.ok_or_else(uncertain).and_then(|snapshot|{
                    match relocation.next(snapshot){Ok(next)=>Ok(next),Err(error)=>{relocation.retreat(snapshot,error)?;relocation.next(snapshot).map_err(|reason|Failure{code:"uncertain".into(),message:reason.message})}}
                });
                match result {
                    Ok(Some((method,params,kind)))=>Ok((method,params,Check{plan:call.plan.clone(),kind,key:String::new(),before:Vec::new()})),
                    result=>{self.adapter.pin=None;let result=result.and_then(|_|snapshot.ok_or_else(uncertain).and_then(|snapshot|relocation.finished(snapshot)));if result.is_ok(){let _=self.adapter.detach(state.model(),relocation.node,false);}state.finish(call.id,call.map.apply(result));continue},
                }
            }else{
                // A pane moved out of its split into a workspace of its own keeps where it came from (upstream Place::Extract).
                if let Plan::Move{node,parent,..}=&call.plan&&kind(state.model(),*node)==Ok("pane")&&kind(state.model(),*parent)==Ok("backend"){
                    match snapshot.ok_or_else(uncertain).and_then(|snapshot|Origin::capture(snapshot,self.adapter.key(*node).ok_or_else(expired)?)){
                        Ok(origin)=>self.extracting=origin.map(|origin|(call.id,origin)),
                        Err(error)=>{state.finish(call.id,call.map.apply(Err(error)));continue},
                    }
                }
                self.prepare(&call.plan,state.model())
            };
            let(method,params,check)=match prepared{Ok(value)=>value,Err(error)=>{state.finish(call.id,call.map.apply(Err(error)));continue}};
            let bytes=format!(r#"{{"id":"command:{}","method":"{method}","params":{{{params}}}}}"#,call.id).into_bytes();
            let token=self.issue(bytes,Purpose::Mutation,state);
            self.active=Some(Active{call,stage:Stage::Reply{token,check}});self.ready=false;return
        }
    }
    pub(super) fn answer<E:From<Host>>(&mut self,token:u64,value:Option<Value>,outgoing:&mut Vec<Out>,_state:&mut impl Context<T,E>) {
        let active=self.active.as_mut().expect("Herdr mutation has no active command");
        let Stage::Reply{token:expected,check}=&active.stage else{panic!("Herdr mutation reply arrived after its outcome")};
        assert_eq!(*expected,token,"Herdr mutation reply belongs to another command");
        let parse=||->Result<Receipt,Failure>{
            let value=value.ok_or_else(uncertain)?;
            if value.get("id").and_then(Value::str)!=Some(format!("command:{}",active.call.id).as_str()){return Err(uncertain())}
            if let Some(error)=value.get("error"){return Err(Failure{code:error.get("code").and_then(Value::str).ok_or_else(uncertain)?.into(),message:error.get("message").and_then(Value::str).ok_or_else(uncertain)?.into()})}
            let result=value.get("result").ok_or_else(uncertain)?;let ty=result.get("type").and_then(Value::str).ok_or_else(uncertain)?;
            if active.call.relocation.is_some(){if ty!=check.kind{return Err(uncertain())}return Ok(Receipt{check:check.clone(),terminal:None,pane:None})}
            let mut pane_key=None;
            let terminal=match &check.plan {
                Plan::Create{command,..}=>{
                    let expected=if command.is_some(){"layout_apply"}else{match check.kind{"workspace"=>"workspace_created","tab"=>"tab_created",_=>"pane_info"}};
                    if ty!=expected{return Err(uncertain())}
                    let pane=result.get("root_pane").or_else(||result.get("pane")).or_else(||result.get("layout")?.get("root")).ok_or_else(uncertain)?;
                    pane_key=Some(pane.get("pane_id").and_then(Value::str).ok_or_else(uncertain)?.into());
                    pane.get("terminal_id").and_then(Value::str).map(str::to_owned)
                },
                Plan::Kill(_)=>{if ty!="ok"{return Err(uncertain())}None},
                Plan::Restore(_)=>return Err(uncertain()),
                Plan::Zoom{..}=>{if ty!="pane_zoom"{return Err(uncertain())}None},
                Plan::Ratio{..}=>{if ty!="layout_split_ratio_set"{return Err(uncertain())}None},
                // No recorded pane.scroll reply names its type: any result is done, as upstream took it.
                Plan::Seek{..}=>None,
                Plan::Move{..}=>{
                    if ty!=match check.kind{"workspace"=>"workspace_list","tab"=>"tab_list",_=>"pane_move"}{return Err(uncertain())}
                    if check.kind=="tab" {
                        let tabs=result.get("tabs").filter(|v|v.kind()==crate::json::Kind::Array).ok_or_else(uncertain)?.array();
                        let mut keys=std::collections::BTreeSet::new();
                        for tab in tabs {if !keys.insert(tab.get("tab_id").and_then(Value::str).ok_or_else(uncertain)?){return Err(uncertain())}}
                        if !keys.contains(check.key.as_str()){return Err(uncertain())}
                    }
                    None
                },
                Plan::Rename{..}|Plan::Focus(_)=>{
                    if ty!=format!("{}_info",check.kind){return Err(uncertain())}
                    let object=result.get(check.kind).ok_or_else(uncertain)?;
                    if object.get(&format!("{}_id",check.kind)).and_then(Value::str)!=Some(check.key.as_str()){return Err(uncertain())}
                    if let Plan::Rename{name,..}=&check.plan{if object.get("label").and_then(Value::str)!=Some(name.as_str()){return Err(uncertain())}}
                    None
                },
            };Ok(Receipt{check:check.clone(),terminal,pane:pane_key})
        };
        let result=parse();active.stage=Stage::Snapshot{after:self.adapter.requests,result};self.adapter.snapshot(outgoing);
    }
    pub(super) fn confirmed<E>(&mut self,serial:u64,state:&mut impl Context<T,E>) {
        if let Some(Active{stage:Stage::Prepare{after},..})=&self.active {
            if serial<=*after{return}
            let mut active=self.active.take().expect("prepared relocation owner");
            let snapshot=crate::json::parse(&self.snapshot).ok();
            let result=snapshot.as_ref().and_then(|j|j.root().get("result")?.get("snapshot")).ok_or_else(uncertain)
                .and_then(|snapshot|match active.call.plan{
                    Plan::Restore(pane)=>{
                        let origin=self.adapter.key(pane).and_then(|terminal|self.origins.remove(terminal)).ok_or_else(||fail("expired","No original Herdr layout is retained."))?;
                        let window=self.adapter.id(&origin.tab).ok_or_else(expired)?;origin.relocation(window,snapshot).map(Some)
                    },
                    _=>Relocation::capture(&active.call.plan,snapshot,&self.adapter,state.model()),
                });
            match result {
                Ok(relocation)=>{if let Some(relocation)=&relocation{self.adapter.pin=Some((relocation.node,relocation.shape.first().into()));}active.call.relocation=relocation;self.calls.push_front(active.call);},
                Err(error)=>state.finish(active.call.id,active.call.map.apply(Err(error))),
            }
            return
        }
        let Some(active)=&self.active else{return};let Stage::Snapshot{after,result}=&active.stage else{return};if serial<=*after{return}
        let result=result.clone();
        if self.active.as_ref().is_some_and(|active|active.call.relocation.is_some()) {
            let mut active=self.active.take().expect("confirmed relocation");
            let snapshot=crate::json::parse(&self.snapshot).ok();
            let result=snapshot.as_ref().and_then(|j|j.root().get("result")?.get("snapshot")).ok_or_else(uncertain).and_then(|snapshot|{
                let relocation=active.call.relocation.as_mut().expect("relocation owner");
                match relocation.accept(snapshot,result.clone().map(|_|())){Ok(())=>Ok(()),Err(error)=>relocation.retreat(snapshot,error)}
            });
            match result{Ok(())=>self.calls.push_front(active.call),Err(error)=>{self.adapter.pin=None;state.finish(active.call.id,active.call.map.apply(Err(error)));}}
            return
        }
        let result=result.clone().and_then(|receipt|self.validate(&receipt,state.model()));
        let extracting=self.extracting.take().filter(|(call,_)|self.active.as_ref().is_some_and(|active|active.call.id==*call));
        let result=match extracting{None=>result,Some((_,mut origin))=>result.and_then(|mutation|{
            let snapshot=crate::json::parse(&self.snapshot).map_err(|_|uncertain())?;
            origin.confirm(snapshot.root().get("result").and_then(|r|r.get("snapshot")).ok_or_else(uncertain)?)?;
            self.origins.insert(origin.terminal.clone(),origin);Ok(mutation)
        })};
        if let Ok(Mutation::Created{node,pane})=result {
            let active=self.active.as_mut().expect("confirmed command");
            let continuation=active.call.continuation.take();
            match continuation {
                Some(Continuation::Split{parent,axis})=>{
                    active.call.plan=Plan::Move{node:pane,parent,before:None,name:None,axis};active.call.outcome=Some(Mutation::Created{node:pane,pane});active.call.continuation=Some(Continuation::Finish);
                },
                Some(Continuation::Workspace{mut launch})=>{
                    if let Plan::Create{parent,..}=&mut launch{*parent=node;}
                    active.call.plan=launch;active.call.continuation=Some(Continuation::Cleanup{workspace:node,pane});
                },
                Some(Continuation::Cleanup{workspace,pane:initial})=>{
                    active.call.plan=Plan::Kill(initial);active.call.outcome=Some(Mutation::Created{node:workspace,pane});active.call.continuation=Some(Continuation::Finish);
                },
                None=>{self.complete(Ok(Mutation::Created{node,pane}),state);return},
                Some(Continuation::Finish)=>unreachable!("final operation cannot create a pane"),
            }
            let active=self.active.take().expect("continuing command");self.calls.push_front(active.call);return
        }
        let result=result.map(|result|self.active.as_mut().and_then(|a|a.call.outcome.take()).unwrap_or(result));self.complete(result,state);
    }
    fn validate(&self,receipt:&Receipt,model:&Model)->Result<Mutation,Failure>{
        let exists=|id|model.node(id).is_some_and(|n|n.parent.is_some());
        let valid=match &receipt.check.plan {
            Plan::Create{parent,..}=>{
                let pane=if let Some(terminal)=&receipt.terminal{self.adapter.id(terminal)}else{self.adapter.names.iter().find_map(|(id,key)|(Some(key)==receipt.pane.as_ref()).then_some(*id))}.ok_or_else(uncertain)?;
                if receipt.check.before.contains(&pane){return Err(uncertain())}
                let node=match receipt.check.kind{"workspace"=>session(model,pane),"tab"=>window(model,pane),_=>Some(pane)}.ok_or_else(uncertain)?;
                let attached=match kind(model,*parent)?{"backend"=>model.node(node).and_then(|n|n.parent)==Some(*parent),"workspace"=>session(model,pane)==Some(*parent),_=>window(model,pane)==window(model,*parent)};
                return if attached&&exists(pane){Ok(Mutation::Created{node,pane})}else{Err(uncertain())}
            },
            Plan::Kill(node)=>!exists(*node),
            Plan::Restore(_)=>false,
            Plan::Ratio{window,..}=>exists(*window),
            Plan::Seek{pane,..}=>exists(*pane),
            Plan::Rename{node,name}=>match model.node(*node).map(|n|&n.body){Some(Body::Session(s))=>s.name==*name,Some(Body::Window(w))=>w.name==*name,Some(Body::Pane(p))=>p.title==*name,_=>false},
            Plan::Focus(node)=>{
                let mut child=*node;let mut valid=exists(child);
                for _ in 0..4{let Some(parent)=model.node(child).and_then(|n|n.parent)else{break};valid&=match model.node(parent).map(|n|&n.body){Some(Body::Backend(b))=>b.active==Some(child),Some(Body::Session(s))=>s.active==Some(child),Some(Body::Window(w))=>w.active==Some(child),_=>true};child=parent;}
                valid
            },
            Plan::Zoom{pane,enabled}=>window(model,*pane).and_then(|id|model.node(id)).is_some_and(|n|matches!(&n.body,Body::Window(w) if w.zoomed==*enabled)),
            Plan::Move{node,parent,before,..}=>{
                if !exists(*node){false}else if receipt.check.kind=="pane"{match kind(model,*parent)?{"backend"=>session(model,*node).and_then(|id|model.node(id)?.parent)==Some(*parent),"workspace"=>session(model,*node)==Some(*parent),_=>window(model,*node)==window(model,*parent)}}else{
                    let children=match model.node(*parent).map(|n|&n.body){Some(Body::Backend(b))=>Some(&b.sessions),Some(Body::Session(s))=>Some(&s.windows),_=>None};
                    children.is_some_and(|ids|before.map_or(ids.last()==Some(node),|before|ids.iter().position(|id|id==node).zip(ids.iter().position(|id|*id==before)).is_some_and(|(a,b)|a+1==b)))
                }
            },
        };if valid{Ok(Mutation::Done)}else{Err(uncertain())}
    }
    pub(super) fn complete<E>(&mut self,result:Result<Mutation,Failure>,state:&mut impl Context<T,E>){let active=self.active.take().expect("completed Herdr command missing");if let Plan::Seek{pane,..}=&active.call.plan{self.adapter.sought(*pane);}if active.call.relocation.is_some(){self.adapter.pin=None;}state.finish(active.call.id,active.call.map.apply(result));}
}

#[derive(Clone, Debug, PartialEq)]
enum Shape { Leaf(String), Split(String,f64,Box<Shape>,Box<Shape>) }
fn rows<'a>(value:Value<'a>,key:&str)->crate::json::Items<'a>{value.get(key).map(Value::array).unwrap_or_default()}
fn text(value:Value<'_>,key:&str)->Result<String,Failure>{value.get(key).and_then(Value::str).map(str::to_owned).ok_or_else(uncertain)}
fn pane<'a>(state:Value<'a>,terminal:&str)->Option<Value<'a>>{rows(state,"panes").find(|p|p.get("terminal_id").and_then(Value::str)==Some(terminal))}
fn tab<'a>(state:Value<'a>,key:&str)->Option<Value<'a>>{rows(state,"tabs").find(|t|t.get("tab_id").and_then(Value::str)==Some(key))}
impl Shape {
    fn read(state:Value<'_>,key:&str)->Result<Self,Failure>{
        let layout=rows(state,"layouts").find(|l|l.get("tab_id").and_then(Value::str)==Some(key)).ok_or_else(expired)?;
        fn branch(state:Value<'_>,layout:Value<'_>,path:&mut Vec<bool>,index:&mut usize)->Result<Shape,Failure>{
            if path.len()>=64{return Err(fail("herdr","Herdr layout is too deep."))}
            let split=rows(layout,"splits").find(|s|s.get("id").and_then(Value::str).and_then(super::super::split_path).as_ref()==Some(path));
            if let Some(split)=split{
                let direction=text(split,"direction")?;let ratio=split.get("ratio").and_then(Value::f64).filter(|r|r.is_finite()&&*r>0.0&&*r<1.0).ok_or_else(uncertain)?;
                if !["right","down"].contains(&direction.as_str()){return Err(uncertain())}
                path.push(false);let first=branch(state,layout,path,index)?;*path.last_mut().unwrap()=true;let second=branch(state,layout,path,index)?;path.pop();
                Ok(Shape::Split(direction,ratio,Box::new(first),Box::new(second)))
            }else{
                let entry=rows(layout,"panes").nth(*index).ok_or_else(uncertain)?;*index+=1;let key=text(entry,"pane_id")?;
                let p=rows(state,"panes").find(|p|p.get("pane_id").and_then(Value::str)==Some(&key)&&p.get("tab_id").and_then(Value::str)==layout.get("tab_id").and_then(Value::str)).ok_or_else(expired)?;
                Ok(Shape::Leaf(text(p,"terminal_id")?))
            }
        }
        let mut index=0;let tree=branch(state,layout,&mut Vec::new(),&mut index)?;if index!=rows(layout,"panes").count(){return Err(uncertain())}Ok(tree)
    }
    fn first(&self)->&str{match self{Self::Leaf(t)=>t,Self::Split(_,_,a,_)=>a.first()}}
    fn without(&self,terminal:&str)->Option<Self>{match self{Self::Leaf(t)=>(t!=terminal).then(||self.clone()),Self::Split(d,r,a,b)=>match(a.without(terminal),b.without(terminal)){(Some(a),Some(b))=>Some(Self::Split(d.clone(),*r,Box::new(a),Box::new(b))),(a,b)=>a.or(b)}}}
    fn moves(&self,out:&mut Vec<(String,Option<(String,String,f64)>)>){if let Self::Split(d,r,a,b)=self{out.push((b.first().into(),Some((a.first().into(),d.clone(),*r))));a.moves(out);b.moves(out)}}
    fn plan(&self)->Vec<(String,Option<(String,String,f64)>)>{let mut out=vec![(self.first().into(),None)];self.moves(&mut out);out}
}
#[derive(Clone,Debug)]
enum Target {Workspace(String),Tab(String,usize)}
/// Where a pane moved out of its split into a workspace of its own came from (upstream actions.rs Origin): that tab,
/// its workspace and label, the split it was in, what stayed there and the tab the pane went to.
#[derive(Debug)]
pub(super) struct Origin {terminal:String,tab:String,workspace:String,label:String,tree:Shape,remaining:Option<Shape>,destination:Option<String>}
impl Origin {
    /// None for a pane alone in its tab: moving it takes no split apart.
    fn capture(state:Value<'_>,terminal:&str)->Result<Option<Self>,Failure>{
        let key=text(pane(state,terminal).ok_or_else(expired)?,"tab_id")?;
        if rows(state,"panes").filter(|p|p.get("tab_id").and_then(Value::str)==Some(&key)).count()<=1{return Ok(None)}
        let original=tab(state,&key).ok_or_else(expired)?;
        Ok(Some(Self{terminal:terminal.into(),workspace:text(original,"workspace_id")?,label:text(original,"label")?,tree:Shape::read(state,&key)?,tab:key,remaining:None,destination:None}))
    }
    /// The move took the pane out and left the rest of its split as it was.
    fn confirm(&mut self,state:Value<'_>)->Result<(),Failure>{
        let destination=pane(state,&self.terminal).and_then(|p|p.get("tab_id")).and_then(Value::str).filter(|key|*key!=self.tab).ok_or_else(||fail("herdr","The Herdr terminal did not leave its original tab."))?.to_owned();
        let remaining=Shape::read(state,&self.tab)?;
        if self.tree.without(&self.terminal).as_ref()!=Some(&remaining){return Err(fail("expired","The original Herdr layout changed during extraction."))}
        (self.remaining,self.destination)=(Some(remaining),Some(destination));Ok(())
    }
    /// The original tab rebuilt as `window` (its node) in a new tab of its workspace, while what it came from is as the
    /// extraction left it; otherwise the terminal stays separate.
    fn relocation(self,window:Id,state:Value<'_>)->Result<Relocation,Failure>{
        let kept=tab(state,&self.tab).is_some_and(|t|t.get("workspace_id").and_then(Value::str)==Some(&self.workspace))
            &&pane(state,&self.terminal).and_then(|p|p.get("tab_id")).and_then(Value::str)==self.destination.as_deref()&&Shape::read(state,&self.tab).ok()==self.remaining;
        if !kept{return Err(fail("expired","The original Herdr layout changed; the terminal stays separate."))}
        if self.tree.plan().iter().any(|(terminal,_)|pane(state,terminal).is_none()){return Err(fail("expired","An original Herdr terminal exited."))}
        // usize::MAX: the new tab stays where herdr puts it (upstream reorders nothing).
        Ok(Relocation::new(window,self.tree,self.label,None,Target::Tab(self.workspace.clone(),usize::MAX),(self.workspace,usize::MAX,Vec::new())))
    }
}
#[derive(Clone,Debug)]
enum Step {Zoom(String,bool),Move(String,Option<(String,String,f64)>),Check,Order,Focus(String)}
#[derive(Debug)]
pub(super) struct Relocation {
    node:Id,shape:Shape,label:String,zoomed:Option<String>,target:Target,origin:(String,usize,Vec<String>),
    steps:std::collections::VecDeque<Step>,current:Option<Step>,from:Option<String>,tab:Option<String>,failure:Option<Failure>,
}
impl Relocation {
    fn new(node:Id,shape:Shape,label:String,zoomed:Option<String>,target:Target,origin:(String,usize,Vec<String>))->Self{
        let mut steps:std::collections::VecDeque<_>=zoomed.clone().map(|t|Step::Zoom(t,false)).into_iter().collect();
        steps.extend(shape.plan().into_iter().map(|(t,s)|Step::Move(t,s)));steps.extend([Step::Check,Step::Order]);steps.extend(zoomed.clone().map(|t|Step::Zoom(t,true)));steps.extend(origin.2.iter().cloned().map(Step::Focus));
        Self{node,shape,label,zoomed,target,origin,steps,current:None,from:None,tab:None,failure:None}
    }
    fn capture(plan:&Plan,state:Value<'_>,adapter:&super::super::Herdr,model:&Model)->Result<Option<Self>,Failure>{
        let Plan::Move{node,parent,before,name,..}=plan else{return Ok(None)};
        if kind(model,*node)?!="tab"||model.node(*node).and_then(|n|n.parent)==Some(*parent){return Ok(None)}
        let key=adapter.key(*node).ok_or_else(expired)?;let original=tab(state,key).ok_or_else(expired)?;let workspace=text(original,"workspace_id")?;
        let target=match kind(model,*parent)?{
            "backend"=>Target::Workspace(name.clone().unwrap_or(text(original,"label")?)),
            "workspace"=>{let key=adapter.key(*parent).ok_or_else(expired)?.to_owned();let tabs=rows(state,"tabs").filter(|t|t.get("workspace_id").and_then(Value::str)==Some(&key)).collect::<Vec<_>>();let index=before.map(|id|adapter.key(id).and_then(|key|tabs.iter().position(|t|t.get("tab_id").and_then(Value::str)==Some(key))).ok_or_else(expired)).transpose()?.unwrap_or(tabs.len());Target::Tab(key,index)},
            _=>return Err(fail("unsupported","A Herdr window moves into a workspace or a new space.")),
        };
        if matches!(&target,Target::Workspace(label)if label.len()>256||label.chars().any(char::is_control)){return Err(fail("herdr","Invalid Herdr label."))}
        let view=rows(state,"layouts").find(|v|v.get("tab_id").and_then(Value::str)==Some(key)).ok_or_else(expired)?;
        let terminal=|key:&str|rows(state,"panes").find(|p|p.get("pane_id").and_then(Value::str)==Some(key)).and_then(|p|p.get("terminal_id")).and_then(Value::str).map(str::to_owned);
        let focus=text(view,"focused_pane_id")?;let zoomed=if view.get("zoomed").and_then(Value::bool).unwrap_or(false){Some(terminal(&focus).ok_or_else(expired)?)}else{None};
        let mut focuses=[Some(focus.as_str()),state.get("focused_pane_id").and_then(Value::str)].into_iter().flatten().filter_map(terminal).collect::<Vec<_>>();focuses.dedup();
        let index=rows(state,"tabs").filter(|t|t.get("workspace_id").and_then(Value::str)==Some(&workspace)).position(|t|t.get("tab_id").and_then(Value::str)==Some(key)).ok_or_else(expired)?;
        Ok(Some(Self::new(*node,Shape::read(state,key)?,text(original,"label")?,zoomed,target,(workspace,index,focuses))))
    }
    fn next(&mut self,state:Value<'_>)->Result<Option<(String,String,&'static str)>,Failure>{
        let quote=super::super::quote;
        for _ in 0..=self.steps.len(){
            let Some(step)=self.steps.pop_front()else{return Ok(None)};
            let request=match &step{
                Step::Zoom(t,on)=>{let p=pane(state,t).ok_or_else(expired)?;("pane.zoom",format!(r#""pane_id":{},"mode":"{}""#,quote(&text(p,"pane_id")?),if *on{"on"}else{"off"}),"pane_zoom")},
                Step::Move(t,split)=>{
                    let p=pane(state,t).ok_or_else(expired)?;self.from=Some(text(p,"tab_id")?);
                    let destination=if let Some((beside,direction,ratio))=split{
                        let beside=pane(state,beside).filter(|p|p.get("tab_id").and_then(Value::str)==self.tab.as_deref()).ok_or_else(expired)?;
                        format!(r#"{{"type":"tab","tab_id":{},"target_pane_id":{},"split":{},"ratio":{ratio}}}"#,quote(self.tab.as_deref().ok_or_else(uncertain)?),quote(&text(beside,"pane_id")?),quote(direction))
                    }else{match &self.target{Target::Workspace(label)=>format!(r#"{{"type":"new_workspace","label":{},"tab_label":{}}}"#,quote(label),quote(&self.label)),Target::Tab(workspace,_)=>format!(r#"{{"type":"new_tab","workspace_id":{},"label":{}}}"#,quote(workspace),quote(&self.label))}};
                    ("pane.move",format!(r#""pane_id":{},"destination":{destination},"focus":false"#,quote(&text(p,"pane_id")?)),"pane_move")
                },
                Step::Check=>{if self.tab.as_deref().and_then(|key|Shape::read(state,key).ok()).as_ref()!=Some(&self.shape){return Err(fail("herdr","The Herdr layout did not move exactly."))}continue},
                Step::Order=>{
                    let(Target::Tab(workspace,index),Some(key))=(&self.target,self.tab.as_ref())else{continue};
                    let tabs=rows(state,"tabs").filter(|t|t.get("workspace_id").and_then(Value::str)==Some(workspace)).filter_map(|t|t.get("tab_id").and_then(Value::str)).collect::<Vec<_>>();
                    let index=(*index).min(tabs.len().saturating_sub(1));let at=tabs.iter().position(|t|*t==key).ok_or_else(expired)?;if at==index{continue}
                    ("tab.move",format!(r#""tab_id":{},"insert_index":{}"#,quote(key),if at<index{index+1}else{index}),"tab_list")
                },
                Step::Focus(t)=>{let Some(p)=pane(state,t)else{continue};let key=text(p,"pane_id")?;if state.get("focused_pane_id").and_then(Value::str)==Some(&key){continue}("pane.focus",format!(r#""pane_id":{}"#,quote(&key)),"pane_info")},
            };
            self.current=Some(step);return Ok(Some((request.0.into(),request.1,request.2)))
        }
        unreachable!("finite relocation step queue")
    }
    fn accept(&mut self,state:Value<'_>,result:Result<(),Failure>)->Result<(),Failure>{
        if let Some(Step::Move(terminal,split))=&self.current{
            let landed=pane(state,terminal).and_then(|p|p.get("tab_id").and_then(Value::str)).filter(|key|{
                if let Some(tab)=&self.tab{*key==tab}else{self.from.as_deref()!=Some(*key)&&tab(state,key).is_some_and(|t|match &self.target{Target::Workspace(_)=>t.get("workspace_id").and_then(Value::str)!=Some(&self.origin.0),Target::Tab(workspace,_)=>t.get("workspace_id").and_then(Value::str)==Some(workspace)})}
            });
            if landed.is_some(){self.tab=landed.map(str::to_owned)}
            result?;if landed.is_none(){return Err(fail("herdr","A Herdr pane did not move."))}let _=split;
        }else{result?}
        self.current=None;Ok(())
    }
    fn retreat(&mut self,state:Value<'_>,reason:Failure)->Result<(),Failure>{
        let(alive,gone):(Vec<_>,Vec<_>)=self.shape.plan().into_iter().map(|(t,_)|t).partition(|t|pane(state,t).is_some());
        let whole=self.tab.is_some()&&alive.iter().all(|t|pane(state,t).and_then(|p|p.get("tab_id").and_then(Value::str))==self.tab.as_deref());
        if self.failure.is_some()||whole{return Err(Failure{code:"uncertain".into(),message:reason.message})}
        let zoomed=self.zoomed.clone().filter(|t|alive.contains(t));
        if self.tab.is_none(){self.steps=zoomed.map(|t|Step::Zoom(t,true)).into_iter().collect();self.current=None}else{
            let shape=gone.iter().try_fold(self.shape.clone(),|tree,t|tree.without(t)).ok_or_else(||reason.clone())?;
            *self=Self::new(self.node,shape,self.label.clone(),zoomed,Target::Tab(self.origin.0.clone(),self.origin.1),self.origin.clone());
        }
        self.failure=Some(reason);Ok(())
    }
    fn finished(&mut self,state:Value<'_>)->Result<Mutation,Failure>{
        let key=self.tab.as_deref().or_else(||pane(state,self.shape.first()).and_then(|p|p.get("tab_id")).and_then(Value::str)).ok_or_else(uncertain)?;
        let view=rows(state,"layouts").find(|v|v.get("tab_id").and_then(Value::str)==Some(key)).ok_or_else(uncertain)?;
        if Shape::read(state,key)?!=self.shape||tab(state,key).and_then(|t|t.get("label")).and_then(Value::str)!=Some(&self.label)||view.get("zoomed").and_then(Value::bool)!=Some(self.zoomed.is_some()){return Err(uncertain())}
        if let Target::Tab(workspace,index)=&self.target{
            let tabs=rows(state,"tabs").filter(|t|t.get("workspace_id").and_then(Value::str)==Some(workspace)).collect::<Vec<_>>();
            if tabs.iter().position(|t|t.get("tab_id").and_then(Value::str)==Some(key))!=Some((*index).min(tabs.len().saturating_sub(1))){return Err(uncertain())}
        }
        match self.failure.take(){None=>Ok(Mutation::Done),Some(mut reason)=>{if reason.code=="uncertain"{reason.code="herdr".into()}Err(reason)}}
    }
}
