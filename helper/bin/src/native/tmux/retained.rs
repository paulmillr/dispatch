//! Hidden native panes and remembered views have separate lifetimes (the original tmux retained controller).
use super::{Source,api};
use mux::{Adapter,Body,Model};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone)]
pub(super) struct Selection {pub node:u16,pub body:Body,pub target:Option<String>,pub session:String,pub panes:BTreeSet<String>}
pub(super) struct View {pub selection:Selection,pub tree:api::MuxTree}
#[derive(Default)]
pub(super) struct Retained {pub hidden:BTreeSet<String>,pub views:BTreeMap<u16,View>}

impl Retained {
    pub(super) fn retain(&mut self,model:&mut Model,mut keep:impl FnMut(&View,&BTreeSet<String>)->bool){
        self.views.retain(|id,view|{if keep(view,&self.hidden){true}else{model.remove(*id);false}});
    }
}

impl Source {
    pub(super) fn selection(&self,node:u16,model:&Model)->Result<Selection,String>{
        if let Some(view)=self.retained.views.get(&node){return Ok(view.selection.clone())}
        let body=model.node(node).ok_or("the tmux node is no longer available")?.body.clone();
        if !matches!(body,Body::Pane(_)|Body::Window(_)|Body::Session(_)){return Err("the tmux node has no retained work".into())}
        let panes=model.nodes().iter().filter(|(_,n)|matches!(n.body,Body::Pane(_))).filter_map(|(&id,_)|{
            let mut at=Some(id);
            for _ in 0..5{let current=at?;if current==node{return self.adapter.key(id).map(str::to_owned)}at=model.node(current)?.parent;}
            None
        }).collect::<BTreeSet<_>>();
        if panes.is_empty(){return Err("the tmux node has no native panes".into())}
        Ok(Selection{node,body,target:self.adapter.key(node).map(str::to_owned),session:self.adapter.native_session().ok_or("the native tmux session is not known")?.into(),panes})
    }
    pub(super) fn visible(&self,id:u16)->bool{self.adapter.key(id).is_none_or(|key|!self.retained.hidden.contains(key))}
    pub(super) fn remember(&mut self,selection:&Selection,model:&mut Model){
        // Never the model's last ids (mux Model::create): with half the room a native terminal leaves gone, nothing is
        // hidden or kept (the selection stays shown).
        if model.free()<=mux::native::ROOM/2{return}
        self.retained.retain(model,|view,hidden|!view.selection.panes.is_disjoint(hidden)||view.selection.panes.is_disjoint(&selection.panes));
        let remembered=self.retained.views.values().filter(|v|v.selection.session==selection.session).flat_map(|v|v.selection.panes.iter().cloned()).collect::<BTreeSet<_>>();
        let panes=selection.panes.difference(&remembered).cloned().collect::<BTreeSet<_>>();
        self.retained.hidden.extend(selection.panes.iter().cloned());
        if panes.is_empty(){return}
        self.serial=self.serial.checked_add(1).expect("tmux retained identity exhausted");
        let mut body=selection.body.clone();
        match &mut body{
            Body::Session(value)=>{value.detached=true;value.windows.clear();value.active=None;},
            Body::Window(value)=>{value.detached=true;value.layout=None;value.active=None;},
            Body::Pane(value)=>{value.detached=true;value.agent=None;value.chat=None;},
            _=>unreachable!("admitted retained kind"),
        }
        let Some(id)=model.try_create(&format!("tmux:{}:retained:{}",self.backend,self.serial),body.clone(),mux::native::ROOM/2) else {return};
        let target=selection.target.clone();let mut tree=api::MuxTree::default();
        let alerts=|flags|api::MuxAlerts{activity:flags&mux::ACTIVITY!=0,bell:flags&mux::BELL!=0,attention:flags&mux::ATTENTION!=0,..Default::default()};
        match body{
            Body::Session(value)=>tree.sessions.push(api::MuxSession{id,name:value.name,detached:true,target,..Default::default()}),
            Body::Window(value)=>tree.detached.push(api::MuxWindow{id,name:value.name,renamed:value.renamed,zoomed:value.zoomed,alerts:alerts(value.flags),detached:true,target,..Default::default()}),
            Body::Pane(value)=>tree.detached.push(api::MuxWindow{id,name:value.title.clone(),detached:true,collapsed:true,target:target.clone(),panes:vec![api::MuxPane{id:selection.node,title:value.title,directory:(!value.directory.is_empty()&&value.directory.len()<=crate::parts::MUX_DIRECTORY).then(||value.directory.into_bytes()),cols:value.cols,rows:value.rows,alerts:alerts(value.flags),detached:true,target,..Default::default()}],..Default::default()}),
            _=>unreachable!("admitted retained kind"),
        }
        self.retained.views.insert(id,View{selection:Selection{panes,..selection.clone()},tree});
    }
    pub(super) fn restored(&mut self,selection:&Selection,model:&mut Model,forget:bool){
        for key in &selection.panes{self.retained.hidden.remove(key);}
        if forget{
            for view in self.retained.views.values_mut().filter(|view|view.selection.session==selection.session){view.selection.panes.retain(|pane|!selection.panes.contains(pane));}
            self.retained.retain(model,|view,_|!view.selection.panes.is_empty());
        }else{self.retained.retain(model,|view,hidden|!view.selection.panes.is_disjoint(hidden)||(view.selection.session==selection.session&&!view.selection.panes.is_disjoint(&selection.panes)));}
    }
}
