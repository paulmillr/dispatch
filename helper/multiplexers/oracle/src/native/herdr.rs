//! Independent Herdr snapshot, native topology and frame references; no helper runtime or app-protocol model.
use super::{error,Error};
use codegen::json::Json;
use messages::api::MuxAxis as Axis;
use std::collections::BTreeMap;
mod snapshot;
mod graph;
mod decoder;
mod base64;
pub use snapshot::*;
use snapshot::optional;
pub use graph::Graph;
pub use decoder::Decoder;
use base64::decode;
type Grid=(u16,u16);
#[derive(Clone,Copy,PartialEq,Eq)]
enum Role {Workspace,Tab,Terminal}
pub struct Node {id:u64,pub key:String,parent:Option<u64>,role:Role}
pub struct Layout {container:u64,full:Split,focus:Option<u64>}
enum Split {Leaf(u64),Branch {children:Vec<(u32,Split)>}}
fn boolean(value:&Json)->Option<bool>{if let Json::Bool(value)=value{Some(*value)}else{None}}
fn unsigned(value:&Json)->Option<u64>{match value {Json::Number(value)=>u64::try_from(*value).ok(),Json::Decimal(value)=>value.parse().ok(),_=>None}}
fn number(value:&Json)->Option<f64>{match value {Json::Number(value)=>Some(*value as f64),Json::Decimal(value)=>value.parse().ok(),_=>None}}
