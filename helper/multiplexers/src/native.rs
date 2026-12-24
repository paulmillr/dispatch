//! No multiplexer: one pty owns one window and pane, in its own or a shared session. Its output is the pane's output; the
//! caller owns the pty and does what the `Out`s say.
use crate::{
    Adapter, Backend, Body, Cell, Channel, Command, Error, Id, Layout, Model, Out, Pane, Session,
    Window,
};

/// Ids a native terminal leaves free after its own three (the caller checks before it starts one: `Model::create`): for
/// the backends and retained views that come after.
pub const ROOM: usize = 1024;

#[derive(Debug)]
pub struct Native {
    backend: Id,
    session: Option<Id>,
    /// The pty's name (the pane's key; the window's and session's add `/window`, `/session`).
    key: String,
    cols: u16,
    rows: u16,
    /// Session, window, pane once started.
    nodes: Option<[Id; 3]>,
}

impl Native {
    /// A pty named `key` (unique within `backend`, its session's place), of this size when it starts.
    pub fn new(backend: Id, session: Option<Id>, key: &str, cols: u16, rows: u16) -> Self {
        Self {
            backend,
            session,
            key: key.into(),
            cols,
            rows,
            nodes: None,
        }
    }
}

impl Adapter for Native {
    fn start(&mut self, model: &mut Model, _out: &mut Vec<Out>) {
        let (cols, rows) = (self.cols, self.rows);
        let key = &self.key;
        let pane = Pane {
            cols,
            rows,
            ..Pane::default()
        };
        let pane = model.create(key, Body::Pane(pane));
        let layout = Layout {
            x: 0,
            y: 0,
            cols,
            rows,
            cell: Cell::Pane(pane),
        };
        let window = Window {
            active: Some(pane),
            layout: Some(layout),
            ..Window::default()
        };
        let window = model.create(&format!("{key}/window"), Body::Window(window));
        let session = if let Some(session) = self.session {
            assert!(matches!(model.node(session),Some(node) if node.parent==Some(self.backend)&&matches!(node.body,Body::Session(_))),"native session belongs to its backend");
            model.edit(session, |session: &mut Session| {
                session.windows.push(window);
                session.active = Some(window);
            });
            session
        } else {
            model.create(&format!("{key}/session"), Body::Session(Session {
                active: Some(window), windows: vec![window], ..Session::default()
            }))
        };
        model.edit(self.backend, |backend: &mut Backend| {
            if !backend.sessions.contains(&session) { backend.sessions.push(session); }
            backend.active = Some(session);
        });
        self.nodes = Some([session, window, pane]);
    }
    fn receive(
        &mut self,
        model: &mut Model,
        channel: Channel,
        data: &[u8],
        _out: &mut Vec<Out>,
    ) -> Result<(), Error> {
        let pane = self
            .nodes
            .map(|[_, _, pane]| pane)
            .filter(|pane| channel == Channel::Pane(*pane))
            .ok_or(Error::Unknown)?;
        model.output(pane).extend_from_slice(data);
        Ok(())
    }
    fn sent(&mut self, _channel: Channel, _line: &[u8]) {}
    fn command(
        &mut self,
        model: &mut Model,
        command: Command,
        out: &mut Vec<Out>,
    ) -> Result<(), Error> {
        let [session, window, pane] = self.nodes.ok_or(Error::Unknown)?;
        let ours = |id: Id| [session, window, pane].contains(&id);
        match command {
            Command::Input { pane: id, bytes } if id == pane => {
                out.push(Out::Write(Channel::Pane(pane), bytes.to_vec()))
            }
            Command::Resize { id, cols, rows } if ours(id) => {
                out.push(Out::Resize { pane, cols, rows });
                model.resize(pane, cols, rows);
                let layout = Layout {
                    x: 0,
                    y: 0,
                    cols,
                    rows,
                    cell: Cell::Pane(pane),
                };
                model.set(window, |w: &mut Window| &mut w.layout, Some(layout));
            }
            Command::Rename { id, name } if ours(id) => model.update(id, |body| match body {
                Body::Session(Session { name: old, .. })
                | Body::Window(Window { name: old, .. }) => *old = name.into(),
                Body::Pane(Pane { title, .. }) => *title = name.into(),
                Body::Root(_) | Body::Backend(_) => {}
            }),
            Command::Close(id) if ours(id) => {
                out.push(Out::Close(pane));
                model.remove(if self.session.is_some() { window } else { session });
                self.nodes = None;
            }
            Command::Focus(id) | Command::Attach { pane: id, .. } | Command::Detach(id)
                if ours(id) => {}
            Command::Create { .. } | Command::Split { .. } | Command::Scroll { .. } => return Err(Error::Unsupported),
            _ => return Err(Error::Unknown),
        }
        Ok(())
    }
    fn key(&self, _id: Id) -> Option<&str> {
        None
    }
    fn id(&self, _key: &str) -> Option<Id> {
        None
    }
}

#[cfg(test)]
#[path = "native.test.rs"]
mod tests;
