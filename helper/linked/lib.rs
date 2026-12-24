//! The iPhone app's helper: helper/bin's C entry (`dispatch_helper_send` and `_close` come from it) started with
//! ssh.open's in-process transport, the only one a build without local processes has.
use helper::surface::Entry;
use std::ffi::{c_char, c_void};

// The same capture C interface the Mac links separately; one Rust library on iOS, including Rust std once.
extern crate captures as _;

/// Starts the helper in this process (helper/protocol/swift's `Helper.linked()`), recording under `capture` (NULL: none); see
/// dispatch_helper.h.
///
/// # Safety
/// `capture` is NULL or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_helper_open(receive: extern "C" fn(*mut c_void, *const u8, usize), context: *mut c_void, capture: *const c_char) -> *mut Entry {
    // SAFETY: the caller's contract above.
    unsafe { helper::surface::entry(receive, context, capture, ssh::provider()) }
}

/// The `start`-th helper start (from 0) of the recorded case in folder `case` (NUL-terminated), served to the app as its
/// helper (helper/protocol/swift's `Helper.replayed`): the replay crate's peer, as replay-peer serves the Mac's app. Where the
/// app left the recording is dispatch_helper_close's message. Test builds only.
///
/// # Safety
/// `case` is NUL-terminated.
#[cfg(feature = "capture")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dispatch_replay_open(receive: extern "C" fn(*mut c_void, *const u8, usize), context: *mut c_void, case: *const c_char, start: u64) -> *mut Entry {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: the caller's contract above.
    let case = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { std::ffi::CStr::from_ptr(case) }.to_bytes()));
    let Ok(start) = usize::try_from(start) else { return std::ptr::null_mut() };
    helper::surface::serving(receive, context, move |input, output| {
        let end = std::os::unix::net::UnixStream::from(std::os::fd::OwnedFd::from(output.try_clone()?));
        replay::peer::serve_observed(&case, start, input, output, ssh::pure,
            Some(Box::new(move || interop::sys::eof(std::os::fd::AsFd::as_fd(&end)))))
    })
}

#[cfg(all(test, feature = "capture"))]
#[path = "lib.test.rs"]
mod tests;
