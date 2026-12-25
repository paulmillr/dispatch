//! Restore the screen and modes from correlated native tmux capture replies.
use super::Pane;
use mux::{Adapter,Body,Model,Out};
use std::collections::{BTreeMap,BTreeSet};
#[path="terminal.rs"] mod terminal;
const LIMIT:usize=32*1024*1024;
const COMMANDS:[&str;5]=[
    "capture-pane -p -e -C -N -J -t PANE -S -",
    "capture-pane -p -e -C -N -J -q -a -t PANE -S -",
    "capture-pane -p -e -C -N -t PANE -S \"#{cursor_y}\" -E \"#{cursor_y}\"",
    "display-message -p -t PANE \"pane_id=#{pane_id}|pane_width=#{pane_width}|pane_height=#{pane_height}|alternate_on=#{alternate_on}|alternate_saved_x=#{alternate_saved_x}|alternate_saved_y=#{alternate_saved_y}|cursor_x=#{cursor_x}|cursor_y=#{cursor_y}|cursor_shape=#{cursor_shape}|cursor_blinking=#{cursor_blinking}|origin_flag=#{origin_flag}|pane_private_modes=#{pane_private_modes}|scroll_region_upper=#{scroll_region_upper}|scroll_region_lower=#{scroll_region_lower}|pane_tabs=#{pane_tabs}|cursor_flag=#{cursor_flag}|insert_flag=#{insert_flag}|keypad_cursor_flag=#{keypad_cursor_flag}|keypad_flag=#{keypad_flag}|wrap_flag=#{wrap_flag}|mouse_standard_flag=#{mouse_standard_flag}|mouse_button_flag=#{mouse_button_flag}|mouse_any_flag=#{mouse_any_flag}|mouse_utf8_flag=#{mouse_utf8_flag}|mouse_sgr_flag=#{mouse_sgr_flag}|bracket_paste_flag=#{bracket_paste_flag}|pane_key_mode=#{pane_key_mode}\"",
    "capture-pane -p -P -C -t PANE",
];
/// Both live buffers together take about 32 MiB at this many cells per control client.
const SOURCE_CELLS: usize = 1 << 21;

#[derive(Default)]
struct Grids {
    cells: usize,
    held: BTreeMap<u16, usize>,
}

impl Grids {
    fn reserve(&mut self, id: u16, cols: u16, rows: u16, panes: &BTreeMap<u16, Pane>) -> Result<(), String> {
        // Account for a program switching to 132 columns without asking tmux for a resize.
        let cells = (usize::from(cols.max(132)) * usize::from(rows)).min(term::MAX_CELLS);
        let before = self.held.get(&id).copied().unwrap_or(0);
        if self.cells - before + cells > SOURCE_CELLS {
            // Leased panes still count after they leave the model, until Native actually drops them.
            self.held.retain(|pane, _| panes.contains_key(pane));
            self.cells = self.held.values().sum();
        }
        let total = self.cells - self.held.get(&id).copied().unwrap_or(0) + cells;
        if total > SOURCE_CELLS { return Err("tmux pane grids exceed the control client's cell limit".into()) }
        self.held.insert(id, cells);
        self.cells = total;
        Ok(())
    }
}

struct Pending {pane:u16,key:String,first:u64,parts:Vec<Vec<u8>>,error:Option<String>}
#[derive(Default)]
pub(super) struct Capture {grids:Grids,pending:Vec<Pending>,filters:BTreeMap<u16,terminal::Filter>,ready:BTreeSet<u16>,
    /// Slow connection mode (Native::hold): the panes this control client paused (tmux 3.2's `refresh-client -A
    /// '%N:pause'`: tmux sends it none of their output from then on), the commands that asked (by their reply's serial:
    /// the pane, and whether it paused it), and whether this tmux refused a pause (older than 3.2: none is paused again).
    paused:BTreeSet<u16>,asked:BTreeMap<u64,(u16,bool)>,refused:bool,
    /// Panes continued whose capture replaces their history too: what they printed while paused never came.
    repaint:BTreeSet<u16>,
    /// Panes on the alternate screen whose terminal took a new size, captured again (`resized`).
    resized:BTreeSet<u16>,
}
impl Capture {
    /// A reattached client keeps the terminals of its previous connection.
    pub fn reconnect(&mut self) {
        *self = Self { grids: std::mem::take(&mut self.grids), ..Default::default() };
    }

    pub fn pane<'a>(&mut self, panes: &'a mut BTreeMap<u16, Pane>, id: u16, native: &mux::Pane, resize: bool) -> Result<&'a mut Pane, String> {
        let (cols, rows) = crate::parts::pty::grid(native.cols, native.rows);
        if resize || !panes.contains_key(&id) {
            self.grids.reserve(id, cols, rows, panes)?;
        }
        let pane = panes.entry(id).or_insert_with(|| Pane::external(native.tty.clone(), cols, rows));
        if resize {
            pane.tty.clone_from(&native.tty);
            let d = pane.term.display();
            if (d.cols, d.rows) != (cols, rows) {
                pane.queue.extend(pane.reflow.resize(&mut pane.term, cols, rows));
                // tmux tells a new size apart from the output drawn for it, so a full-screen program's redraw can be fed
                // at the size before, and tmux drops other rows than a terminal does. The program then draws only what it
                // changes, over rows out of place, for good: tmux's own screen replaces them.
                if pane.term.display().alt && self.ready.remove(&id) { self.resized.insert(id); }
            }
        }
        Ok(pane)
    }

    /// Pauses the panes `held` names and continues the others it paused, each continued one captured again (`start`).
    pub fn window(&mut self,adapter:&mut mux::tmux::Tmux,model:&Model,held:&BTreeSet<u16>,out:&mut Vec<Out>){
        if !adapter.ready(){return}
        self.paused.retain(|id|model.node(*id).is_some());self.repaint.retain(|id|model.node(*id).is_some());
        for (&id,node) in model.nodes(){
            if !matches!(node.body,Body::Pane(_)){continue}
            let Some(key)=adapter.key(id).filter(|key|key.starts_with('%'))else{continue};
            let pause=held.contains(&id)&&!self.refused;
            if pause==self.paused.contains(&id){continue}
            let action=if pause{"pause"}else{"continue"};
            adapter.request(format!("refresh-client -A {}",mux::tmux::quote(&format!("{key}:{action}"))),out);
            self.asked.insert(adapter.sequence(),(id,pause));
            if pause{self.paused.insert(id);}else{self.paused.remove(&id);self.ready.remove(&id);self.repaint.insert(id);}
        }
    }
    /// A reply to a pause or continue (`window`): true if it was one (it is this alone's). A refused pause leaves its
    /// pane unpaused, and no pane is paused for this client again.
    pub fn asked(&mut self,serial:u64,result:&Result<Vec<u8>,Vec<u8>>)->bool{
        let Some((pane,pause))=self.asked.remove(&serial)else{return false};
        if let (true,Err(error))=(pause,result){
            note!("dispatch-helper: tmux did not pause a pane for Slow connection mode: {}",String::from_utf8_lossy(error));
            self.refused=true;self.paused.remove(&pane);
        }
        true
    }
    /// A pane waits to be captured after a new size.
    pub fn resized(&self)->bool{!self.resized.is_empty()}
    pub fn start(&mut self,adapter:&mut mux::tmux::Tmux,model:&Model,out:&mut Vec<Out>){
        if !adapter.ready(){return}
        self.filters.retain(|id,_|model.node(*id).is_some());
        self.ready.retain(|id|model.node(*id).is_some());self.resized.retain(|id|model.node(*id).is_some());
        for (&id,node) in model.nodes(){
            if !matches!(node.body,Body::Pane(_))||self.ready.contains(&id)||self.pending.iter().any(|p|p.pane==id){continue}
            let Some(key)=adapter.key(id)else{continue};let key=key.to_owned();let first=adapter.sequence()+1;
            for command in COMMANDS{adapter.request(command.replace("PANE",&mux::tmux::quote(&key)),out);}
            self.pending.push(Pending{pane:id,key,first,parts:Vec::new(),error:None});
        }
    }
    /// Called at each control line, before later output is allowed to overtake its screen restore.
    pub fn reply(&mut self,serial:u64,result:Result<Vec<u8>,Vec<u8>>,model:&Model,panes:&mut BTreeMap<u16,Pane>)->Result<(),String>{
        let Some(at)=self.pending.iter().position(|p|serial>=p.first&&serial<p.first+COMMANDS.len() as u64)else{return Ok(())};
        let pending=&mut self.pending[at];
        match result{Ok(bytes)=>pending.parts.push(bytes),Err(error)=>{pending.parts.push(Vec::new());pending.error=Some(String::from_utf8_lossy(&error).into_owned());}}
        if serial+1!=pending.first+COMMANDS.len() as u64{return Ok(())}
        let pending=self.pending.remove(at);
        let Some(node)=model.node(pending.pane)else{return Ok(())};let Body::Pane(native)=&node.body else{return Ok(())};
        if pending.parts.len()!=COMMANDS.len(){return Err("tmux screen capture lost a command receipt".into())}
        // What failed is this pane's capture, never its control client's: a pane closed meanwhile ("can't find pane") or a
        // reply that does not read leaves it without a restored screen (its output still comes), and nothing else.
        let (pane,key,parts)=(pending.pane,&pending.key,&pending.parts);
        let restored=(||->Result<(),String>{
            if let Some(error)=pending.error.clone(){return Err(error)}
            let text=std::str::from_utf8(&parts[3]).map_err(|_|"tmux pane state is not UTF-8")?.trim_end_matches('\n');
            let state=text.split('|').map(|entry|entry.split_once('=').map(|(k,v)|(k.to_owned(),v.to_owned())).ok_or("tmux pane state is malformed")).collect::<Result<BTreeMap<_,_>,_>>()?;
            if state.get("pane_id")!=Some(key){return Err("tmux pane identity changed during capture".into())}
            if ["pane_width","pane_height"].map(|k|state.get(k).and_then(|v|v.parse::<u16>().ok()))!=[Some(native.cols),Some(native.rows)]{
                // A subsequent model snapshot will retry with the actual dimensions; never publish a stale screen.
                return Ok(())
            }
            // Only its size changed: its terminal keeps all but the alternate screen. One that left it meanwhile shows its
            // primary screen, which went on by its output.
            let preserve=self.resized.remove(&pane)&&!self.repaint.contains(&pane);
            if preserve&&(state.get("alternate_on").map(String::as_str)!=Some("1")||!panes.get(&pane).is_some_and(|p|p.term.display().alt)){
                self.ready.insert(pane);return Ok(())
            }
            let mut restore=terminal::Snapshot{screen:rows(&parts[0])?,saved:rows(&parts[1])?,cursor:rows(&parts[2])?.into_iter().next().unwrap_or_default(),state,preserve}.bytes(LIMIT)?;
            // A pane continued after a pause: its whole history comes again, so the one it had goes first (ED 3).
            if self.repaint.remove(&pane){restore.splice(0..0,*b"\x1b[3J");}
            let mut filter=terminal::Filter::new(LIMIT);
            let bytes=decode(&parts[4],false)?;
            restore.extend_from_slice(&filter.feed(&bytes)?);
            let entry=self.pane(panes,pane,native,false)?;
            // Reconstructed state is an observation, so terminal query replies must never be sent to the agent.
            let _=entry.term.feed(&restore);
            self.filters.insert(pane,filter);self.ready.insert(pane);Ok(())
        })();
        if let Err(error)=restored{note!("dispatch-helper: tmux pane {key} screen capture: {error}");self.resized.remove(&pane);self.ready.insert(pane);}
        Ok(())
    }
    /// Each pane's output into its terminal. Output a pane's filter refuses (an escape sequence past its limit) is that
    /// pane's: its filter starts over, the control client goes on.
    pub fn output(&mut self,model:&mut Model,panes:&mut BTreeMap<u16,Pane>)->Result<(),String>{
        for event in model.events(){if let mux::Event::Output(id,bytes)=event{
            let Some(node)=model.node(id)else{continue};let Body::Pane(native)=&node.body else{continue};
            let pane=self.pane(panes,id,native,false)?;
            if pane.process.is_some(){continue}
            let filter=self.filters.entry(id).or_insert_with(||terminal::Filter::new(LIMIT));
            match filter.feed(&bytes){
                Ok(output)=>{let _=pane.term.feed(&output);},
                Err(error)=>{note!("dispatch-helper: tmux pane output: {error:?}");*filter=terminal::Filter::new(LIMIT);},
            }
        }}
        Ok(())
    }
}
/// A capture's rows from its reply: the reply's lines joined by newlines, none after the last (mux::tmux receipts), so a
/// trailing newline is an empty last row (a screen's blank bottom row), never a terminator.
fn rows(bytes:&[u8])->Result<Vec<Vec<u8>>,String>{
    if bytes.is_empty(){return Ok(Vec::new())}
    bytes.split(|b|*b==b'\n').map(|row|decode(row,true)).collect()
}
// capture-pane -C escapes a literal slash twice; control notifications only use octal escapes.
fn decode(data:&[u8],capture:bool)->Result<Vec<u8>,String>{
    let mut output=Vec::new();let mut rest=data;
    for _ in 0..data.len(){
        if rest.is_empty(){break}
        if rest[0]==b'\\'{
            if capture&&rest.get(1)==Some(&b'\\'){output.push(b'\\');rest=&rest[2..];}
            else{
                let digits=rest.get(1..4).filter(|p|p.iter().all(|b|(b'0'..=b'7').contains(b))).ok_or("invalid tmux octal escape")?;
                let value=digits.iter().fold(0u16,|v,b|v*8+u16::from(*b-b'0'));
                output.push(u8::try_from(value).map_err(|_|"invalid tmux octal escape")?);rest=&rest[4..];
            }
        }
        let end=rest.iter().position(|b|*b==b'\\').unwrap_or(rest.len());output.extend_from_slice(&rest[..end]);rest=&rest[end..];
    }Ok(output)
}
#[cfg(test)]
#[path="capture.test.rs"]
mod tests;
