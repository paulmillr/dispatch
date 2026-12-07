//! The app's terminal (Vendor/Term, Dispatch's Swift port of Ghostty) as a third column of `bench`: loaded from the
//! library `SWIFT_TERM` names (Vendor/Term/Sources/Term and `swift/Glue.swift` built as one module, helper/verify.md).

use crate::screen::State;
use std::ffi::{CStr, CString, c_char, c_void};

unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

/// The app's Swift terminal (Vendor/Term), through `swift/Glue.swift`'s C functions in the library `SWIFT_TERM` names.
pub struct Swift {
    pub new: unsafe extern "C" fn(u16, u16, isize) -> *mut c_void,
    pub free: unsafe extern "C" fn(*mut c_void),
    pub feed: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    pub resize: unsafe extern "C" fn(*mut c_void, u16, u16),
    state: unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> usize,
}

impl Swift {
    pub fn load() -> Option<Swift> {
        let path = CString::new(std::env::var("SWIFT_TERM").ok()?).unwrap();
        // SAFETY: dlopen and dlsym as libc declares them; each symbol has the signature Glue.swift gives it.
        unsafe {
            let library = dlopen(path.as_ptr(), 2);
            assert!(!library.is_null(), "SWIFT_TERM: {}", CStr::from_ptr(dlerror()).to_string_lossy());
            let symbol = |name: &str| {
                let found = dlsym(library, CString::new(name).unwrap().as_ptr());
                assert!(!found.is_null(), "SWIFT_TERM: no {name}");
                found
            };
            Some(Swift {
                new: std::mem::transmute(symbol("term_swift_new")),
                free: std::mem::transmute(symbol("term_swift_free")),
                feed: std::mem::transmute(symbol("term_swift_feed")),
                resize: std::mem::transmute(symbol("term_swift_resize")),
                state: std::mem::transmute(symbol("term_swift_state")),
            })
        }
    }

    /// The shown screen as Glue.swift writes it (`text`).
    pub fn text(&self, pane: *mut c_void) -> String {
        let mut out = vec![0u8; 1 << 16];
        // SAFETY: a pane `new` made; the function writes at most the length given and returns the length it needs.
        let length = unsafe { (self.state)(pane, out.as_mut_ptr(), out.len()) };
        assert!(length <= out.len());
        out.truncate(length);
        String::from_utf8(out).unwrap()
    }
}

/// A shown screen as text: a line per row (`w` or `.` for its wrap flag, its cells' text: an empty cell or a wide
/// character's second cell a space, a spacer nothing, trailing spaces dropped), then the cursor's column and row.
pub fn text(state: &State) -> String {
    let mut out = String::new();
    for (wrap, _, cells) in &state.rows {
        let line: String = cells.iter().filter(|cell| cell.wide != 3).map(|cell| if cell.wide == 2 || cell.text.is_empty() { " " } else { &cell.text }).collect();
        out += &format!("{}{}\n", if *wrap { 'w' } else { '.' }, line.trim_end_matches(' '));
    }
    out + &format!("{} {}\n", state.cursor.0, state.cursor.1)
}
