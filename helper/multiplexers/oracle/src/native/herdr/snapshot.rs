//! Independent native reference retained from Git 57d58c2a84e110f29a6104001beec10cd0365614, `helper/multiplexers/herdr/src/native.rs`.
//! Original source SHA256 066a8b3c12ad69be37afebc182aa6eb882dc7bd49f6e04e70e6ef68f14b73be5.
use super::*;
pub fn field<'a>(v: &'a Json, key: &str) -> Result<&'a Json, Error> {
    v.get(key)
        .ok_or_else(|| error(format!("Missing herdr field {key}.")))
}
pub fn text(v: &Json, key: &str) -> Result<String, Error> {
    field(v, key)?
        .text()
        .map(str::to_owned)
        .ok_or_else(|| error(format!("Invalid herdr field {key}.")))
}
pub(super) fn optional(v: &Json, key: &str) -> Result<Option<String>, Error> {
    match v
        .get(key)
        .filter(|v| !matches!(v,Json::Null))
    {
        Some(v) => v
            .text()
            .map(|s| Some(s.into()))
            .ok_or_else(|| error(format!("Invalid herdr field {key}."))),
        None => Ok(None),
    }
}
fn list<T>(
    v: &Json,
    key: &str,
    read: impl Fn(&Json) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    field(v, key)?
        .list()
        .ok_or_else(|| error(format!("Invalid herdr array {key}.")))?
        .iter().map(read)
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
impl Rect {
    pub(super) fn grid(&self) -> Option<Grid> {
        let grid = (self.width as u16,self.height as u16);
        (grid.0 > 0 && grid.1 > 0 && f64::from(grid.0) == self.width
            && f64::from(grid.1) == self.height).then_some(grid)
    }
    fn read(v: &Json) -> Result<Self, Error> {
        let n = |k| {
            number(field(v,k)?)
                .ok_or_else(|| error("Invalid herdr rectangle."))
        };
        Ok(Self {
            x: n("x")?,
            y: n("y")?,
            width: n("width")?,
            height: n("height")?,
        })
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    pub key: String,
    pub label: String,
    pub active: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub key: String,
    pub parent: String,
    pub label: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Pane {
    pub key: String,
    pub terminal: String,
    pub parent: String,
    pub cwd: Option<String>,
    /// The foreground process's directory: what herdr's own new panes follow.
    pub foreground: Option<String>,
    pub title: Option<String>,
    pub label: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    pub key: String,
    pub direction: String,
    pub ratio: f64,
    pub rect: Rect,
}
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub key: String,
    pub focus: String,
    pub area: Rect,
    pub panes: Vec<(String, Rect)>,
    pub zoomed: Option<bool>,
    pub splits: Option<Vec<Divider>>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub focus: [Option<String>; 3],
    pub workspaces: Vec<Workspace>,
    pub tabs: Vec<Tab>,
    pub panes: Vec<Pane>,
    pub layouts: Vec<View>,
}
impl Snapshot {
    pub fn read(v: &Json) -> Result<Self, Error> {
        Ok(Self {
            focus: [
                optional(v, "focused_workspace_id")?,
                optional(v, "focused_tab_id")?,
                optional(v, "focused_pane_id")?,
            ],
            workspaces: list(v, "workspaces", |w| {
                Ok(Workspace {
                    key: text(w, "workspace_id")?,
                    label: text(w, "label")?,
                    active: text(w, "active_tab_id")?,
                })
            })?,
            tabs: list(v, "tabs", |t| {
                Ok(Tab {
                    key: text(t, "tab_id")?,
                    parent: text(t, "workspace_id")?,
                    label: text(t, "label")?,
                })
            })?,
            panes: list(v, "panes", |p| {
                Ok(Pane {
                    key: text(p, "pane_id")?,
                    terminal: text(p, "terminal_id")?,
                    parent: text(p, "tab_id")?,
                    cwd: optional(p, "cwd")?,
                    foreground: optional(p, "foreground_cwd")?,
                    title: optional(p, "title")?,
                    label: optional(p, "label")?,
                })
            })?,
            layouts: list(v, "layouts", |l| {
                Ok(View {
                    key: text(l, "tab_id")?,
                    focus: text(l, "focused_pane_id")?,
                    area: Rect::read(field(l, "area")?)?,
                    panes: list(l, "panes", |p| {
                        Ok((text(p, "pane_id")?, Rect::read(field(p, "rect")?)?))
                    })?,
                    zoomed: l
                        .get("zoomed")
                        .filter(|v| !matches!(v,Json::Null))
                        .map(|v| {
                            boolean(v)
                                .ok_or_else(|| error("Invalid herdr zoom state."))
                        })
                        .transpose()?,
                    splits: l
                        .get("splits")
                        .filter(|v| !matches!(v,Json::Null))
                        .map(|_| {
                            list(l, "splits", |d| {
                                Ok(Divider {
                                    key: text(d, "id")?,
                                    direction: text(d, "direction")?,
                                    ratio: number(field(d,"ratio")?)
                                        .ok_or_else(|| error("Invalid herdr split ratio."))?,
                                    rect: Rect::read(field(d, "rect")?)?,
                                })
                            })
                        })
                        .transpose()?,
                })
            })?,
        })
    }
}
