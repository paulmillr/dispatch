//! zstd at level 1 (Dispatch's vendored library, Vendor/Zstd, built by build.rs), the codec sync compresses datagram
//! bodies with (at a datagram's size its ratio is deflate's and it compresses bulk five times faster) and term its
//! scrollback's blocks. Frames without the magic number, checksum, content size or dictionary id (what carries them
//! guards or knows those). A compression and a decompression context (about 200 KB), kept by their user for as long as
//! it compresses.
//!
//! Calls into the C library, each with its buffers' true lengths.
#![allow(unsafe_code)]

/// Streaming capture/archive compression over this crate's vendored library.
pub mod stream;

use std::ffi::c_void;

unsafe extern "C" {
    fn ZSTD_createCCtx() -> *mut c_void;
    fn ZSTD_createDCtx() -> *mut c_void;
    fn ZSTD_freeCCtx(cctx: *mut c_void) -> usize;
    fn ZSTD_freeDCtx(dctx: *mut c_void) -> usize;
    fn ZSTD_CCtx_setParameter(cctx: *mut c_void, parameter: i32, value: i32) -> usize;
    fn ZSTD_DCtx_setParameter(dctx: *mut c_void, parameter: i32, value: i32) -> usize;
    fn ZSTD_compress2(cctx: *mut c_void, dst: *mut u8, capacity: usize, src: *const u8, size: usize) -> usize;
    fn ZSTD_decompressDCtx(dctx: *mut c_void, dst: *mut u8, capacity: usize, src: *const u8, size: usize) -> usize;
    fn ZSTD_compressBound(size: usize) -> usize;
    fn ZSTD_getErrorCode(code: usize) -> i32;
    fn ZSTD_isError(code: usize) -> u32;
}

/// zstd.h's parameter numbers and values.
const LEVEL: (i32, i32) = (100, 1);
const FORMAT: i32 = 10;
const CONTENT_SIZE: i32 = 200;
const CHECKSUM: i32 = 201;
const DICT_ID: i32 = 202;
const D_FORMAT: i32 = 1000;
const MAGICLESS: i32 = 1;

pub struct Zstd {
    c: *mut c_void,
    d: *mut c_void,
}

// SAFETY: Each instance owns two independent heap contexts. Only exclusive methods use them,
// and neither context is tied to the thread that allocated it.
unsafe impl Send for Zstd {}

impl Zstd {
    pub fn new() -> Zstd {
        // SAFETY: plain constructors; a null context (out of memory) is refused below.
        let (c, d) = unsafe { (ZSTD_createCCtx(), ZSTD_createDCtx()) };
        assert!(!c.is_null() && !d.is_null(), "zstd: no memory for its contexts");
        let set = [(LEVEL.0, LEVEL.1), (FORMAT, MAGICLESS), (CONTENT_SIZE, 0), (CHECKSUM, 0), (DICT_ID, 0)];
        for (parameter, value) in set {
            // SAFETY: `c` is a live compression context; the parameter numbers are zstd.h's.
            assert_eq!(unsafe { ZSTD_isError(ZSTD_CCtx_setParameter(c, parameter, value)) }, 0, "zstd parameter {parameter}");
        }
        // SAFETY: `d` is a live decompression context.
        assert_eq!(unsafe { ZSTD_isError(ZSTD_DCtx_setParameter(d, D_FORMAT, MAGICLESS)) }, 0, "zstd format");
        Zstd { c, d }
    }

    /// Appends `data` compressed.
    pub fn compress(&mut self, data: &[u8], out: &mut Vec<u8>) {
        // SAFETY: a pure function of a length.
        let bound = unsafe { ZSTD_compressBound(data.len()) };
        out.reserve(bound);
        let spare = out.spare_capacity_mut();
        // SAFETY: `spare` holds at least `bound` writable bytes, `data` its length; the context is ours alone (&mut).
        let n = unsafe { ZSTD_compress2(self.c, spare.as_mut_ptr().cast(), bound, data.as_ptr(), data.len()) };
        // SAFETY: as above.
        assert_eq!(unsafe { ZSTD_isError(n) }, 0, "zstd compress");
        // SAFETY: zstd wrote `n` bytes there.
        unsafe { out.set_len(out.len() + n) };
    }

    /// Appends `data` decompressed, at most `limit` bytes of it; None when it does not decompress within that.
    pub fn decompress(&mut self, data: &[u8], limit: usize, out: &mut Vec<u8>) -> Option<()> {
        // A limit is a ceiling, not a length hint. Reuse the caller's space and grow only on a short buffer.
        const DST_TOO_SMALL: i32 = 70; // zstd_errors.h
        let mut capacity = limit.min((out.capacity() - out.len()).max(64 << 10));
        loop {
            out.try_reserve(capacity).ok()?;
            let spare = out.spare_capacity_mut();
            // SAFETY: the reserved spare area holds capacity bytes and the context is exclusively borrowed.
            let n = unsafe { ZSTD_decompressDCtx(self.d, spare.as_mut_ptr().cast(), capacity, data.as_ptr(), data.len()) };
            // SAFETY: pure conversion of the result code.
            match unsafe { ZSTD_getErrorCode(n) } {
                0 => {
                    // SAFETY: zstd wrote n bytes into the spare area on success.
                    unsafe { out.set_len(out.len() + n) };
                    return Some(());
                }
                DST_TOO_SMALL if capacity < limit => capacity = limit.min(capacity.saturating_mul(2)),
                _ => return None,
            }
        }
    }
}

impl Drop for Zstd {
    fn drop(&mut self) {
        // SAFETY: both contexts were created by `new` and are freed once, here.
        unsafe {
            ZSTD_freeCCtx(self.c);
            ZSTD_freeDCtx(self.d);
        }
    }
}

#[test]
fn a_large_limit_only_reserves_space_as_needed() {
    let mut codec = Zstd::new();
    let mut data = Vec::new();
    codec.compress(&[42; 130_000], &mut data);
    let mut out = vec![1];
    assert!(codec.decompress(&data, 129_999, &mut out).is_none());
    assert_eq!(out, [1]);
    let mut out = vec![1];
    codec.decompress(&data, usize::MAX, &mut out).unwrap();
    assert_eq!(out.len(), 130_001);
    assert_eq!(out[0], 1);
    assert!(out.capacity() < 1 << 20);
}
