//! A terminal as a pure state machine (README.md): pty output in, screen state, replies and events out; the state's
//! changes since a version as self-contained units and a replica that applies them in any order; a renderer that turns
//! one state into another as bytes; the encoders for user input.

pub mod base64;
mod cell;
mod clipboard;
mod colors;
mod control;
mod degrade;
mod dnd;
pub mod frames;
mod graphics;
use messages::sha256 as hash;
mod image;
mod input;
mod kitty;
mod notes;
mod osc;
mod parse;
mod pins;
mod place;
mod print;
mod prompt;
mod render;
mod resize;
mod scrollback;
mod status;
mod screen;
mod sync;
mod term;
mod unicode;
mod vector;
mod wire;

pub use clipboard::{answer, offer};
pub use cell::{Attr, CLUSTER, Cell, Color, DEFAULT, Line, Link, Prompt, Semantic, Style, Underline, Wide, flag};
pub use input::{Action, Alt, Button, Key, KeyEvent, Keyboard, Modes, Mods, Mouse, MouseEvents, MouseFormat, Pad, focus, key, mouse, paste};
pub use degrade::degrade;
pub use graphics::{At, Format, Image, Placement};
pub use notes::{Note, Scanner};
pub use hash::{Hash, hash};
pub use resize::{grid, MAX_SIDE, MAX_CELLS};
pub use render::{Target, osc_text, render, selection};
pub use sync::{Activity, Ask, Click, Content, Display, Drops, Event, Frame, Meta, Need, Operation, Paste, Pointer, Progress, Record, Replica, Row, STATUS, Shape, Snapshot, Status, Step, Unit, View};
pub use term::{Answers, Colors, Config, Profile, Term};

#[cfg(test)]
mod fixture;

#[cfg(test)]
#[path = "ingestion.test.rs"]
mod ingestion_tests;

#[cfg(test)]
#[path = "fuzz.test.rs"]
mod fuzz_tests;
