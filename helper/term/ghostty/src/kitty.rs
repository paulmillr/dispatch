//! Kitty graphics on libghostty-vt's side (its C API, kitty_graphics.h): every placement with its image and the geometry
//! Ghostty draws it with, in one form this crate's state is put in too; the replies it writes back. libghostty-vt needs
//! a PNG decoder from its embedder: the system's libpng (its simplified API, by dlopen) decodes for it, and the same
//! decoder (with zlib's `uncompress` for zlib data) turns this crate's image bytes into the pixels compared.

use std::ffi::{CString, c_char, c_ulong, c_void};
use std::sync::OnceLock;

unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn ghostty_terminal_set(terminal: *mut c_void, option: i32, value: *const c_void) -> i32;
    fn ghostty_terminal_get(terminal: *mut c_void, data: i32, out: *mut c_void) -> i32;
    fn ghostty_sys_set(option: i32, value: *const c_void) -> i32;
    fn ghostty_alloc(allocator: *const c_void, len: usize) -> *mut u8;
    fn ghostty_kitty_graphics_image(graphics: *mut c_void, id: u32) -> *const c_void;
    fn ghostty_kitty_graphics_image_get(image: *const c_void, data: i32, out: *mut c_void) -> i32;
    fn ghostty_kitty_graphics_get(graphics: *mut c_void, data: i32, out: *mut c_void) -> i32;
    fn ghostty_kitty_graphics_placement_iterator_new(allocator: *const c_void, out: *mut *mut c_void) -> i32;
    fn ghostty_kitty_graphics_placement_iterator_free(iterator: *mut c_void);
    fn ghostty_kitty_graphics_placement_next(iterator: *mut c_void) -> bool;
    fn ghostty_kitty_graphics_placement_get(iterator: *mut c_void, data: i32, out: *mut c_void) -> i32;
    fn ghostty_kitty_graphics_placement_render_info(iterator: *mut c_void, image: *const c_void, terminal: *mut c_void, out: *mut RenderInfo) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct RenderInfo {
    size: usize,
    pixel_width: u32,
    pixel_height: u32,
    grid_cols: u32,
    grid_rows: u32,
    viewport_col: i32,
    viewport_row: i32,
    viewport_visible: bool,
    source_x: u32,
    source_y: u32,
    source_width: u32,
    source_height: u32,
}

/// libpng's simplified API image (png.h, version 1).
#[repr(C)]
struct PngImage {
    opaque: *mut c_void,
    version: u32,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
    colormap_entries: u32,
    warning_or_error: u32,
    message: [u8; 64],
}

#[repr(C)]
struct SysImage {
    width: u32,
    height: u32,
    data: *mut u8,
    len: usize,
}

struct Libraries {
    begin: unsafe extern "C" fn(*mut PngImage, *const u8, usize) -> i32,
    finish: unsafe extern "C" fn(*mut PngImage, *const c_void, *mut u8, i32, *mut c_void) -> i32,
    free: unsafe extern "C" fn(*mut PngImage),
    uncompress: unsafe extern "C" fn(*mut u8, *mut c_ulong, *const u8, c_ulong) -> i32,
}

fn libraries() -> &'static Libraries {
    static LIBRARIES: OnceLock<Libraries> = OnceLock::new();
    LIBRARIES.get_or_init(|| {
        let symbol = |library: &str, name: &str| {
            // SAFETY: dlopen and dlsym as libc declares them; the names are libpng 1.6's and zlib's.
            unsafe {
                let handle = dlopen(CString::new(library).unwrap().as_ptr(), 2);
                assert!(!handle.is_null(), "{library} not found");
                let found = dlsym(handle, CString::new(name).unwrap().as_ptr());
                assert!(!found.is_null(), "{name} not in {library}");
                found
            }
        };
        // SAFETY: each symbol has the signature its library's header gives it.
        unsafe {
            Libraries {
                begin: std::mem::transmute(symbol("libpng16.so.16", "png_image_begin_read_from_memory")),
                finish: std::mem::transmute(symbol("libpng16.so.16", "png_image_finish_read")),
                free: std::mem::transmute(symbol("libpng16.so.16", "png_image_free")),
                uncompress: std::mem::transmute(symbol("libz.so.1", "uncompress")),
            }
        }
    })
}

/// A PNG's pixels as 8-bit RGBA (libpng), with its size.
pub fn png(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let libraries = libraries();
    let mut image = PngImage { opaque: std::ptr::null_mut(), version: 1, width: 0, height: 0, format: 0, flags: 0, colormap_entries: 0, warning_or_error: 0, message: [0; 64] };
    // SAFETY: the simplified API's sequence: begin (fills the size), finish into a buffer of the size asked, free.
    unsafe {
        if (libraries.begin)(&mut image, data.as_ptr(), data.len()) == 0 {
            return None;
        }
        image.format = 3; // PNG_FORMAT_RGBA
        let mut out = vec![0u8; image.width as usize * image.height as usize * 4];
        let done = (libraries.finish)(&mut image, std::ptr::null(), out.as_mut_ptr(), 0, std::ptr::null_mut());
        (libraries.free)(&mut image);
        (done != 0).then_some((image.width, image.height, out))
    }
}

/// zlib data inflated (zlib's uncompress), at most `limit` bytes.
pub fn inflate(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut size = limit.min(1 << 16).max(1);
    loop {
        let mut out = vec![0u8; size];
        let mut length = size as c_ulong;
        // SAFETY: zlib's uncompress with an output buffer of `length` bytes.
        let status = unsafe { (libraries().uncompress)(out.as_mut_ptr(), &mut length, data.as_ptr(), data.len() as c_ulong) };
        match status {
            0 => {
                out.truncate(length as usize);
                return Some(out);
            }
            -5 if size < limit => size = (size * 4).min(limit), // Z_BUF_ERROR: a larger buffer
            _ => return None,
        }
    }
}

unsafe extern "C" fn decode(_userdata: *mut c_void, allocator: *const c_void, data: *const u8, len: usize, out: *mut SysImage) -> bool {
    // SAFETY: the library's arguments as sys.h describes them.
    unsafe {
        let Some((width, height, pixels)) = png(std::slice::from_raw_parts(data, len)) else { return false };
        let buffer = ghostty_alloc(allocator, pixels.len());
        if buffer.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), buffer, pixels.len());
        *out = SysImage { width, height, data: buffer, len: pixels.len() };
        true
    }
}

/// Kitty graphics on (PNG through libpng; 64 MiB per screen, as this crate's `Config::IMAGES`).
pub fn enable(terminal: *mut c_void) {
    // SAFETY: the option as sys.h declares it.
    unsafe { ghostty_sys_set(1, decode as *const c_void) };
    limit(terminal, 64 << 20);
}

/// The image storage limit per screen.
pub fn limit(terminal: *mut c_void, bytes: u64) {
    // SAFETY: as above.
    unsafe { assert_eq!(ghostty_terminal_set(terminal, 15, (&bytes as *const u64).cast()), 0) };
}

/// A placement as both sides give it: what the program set (image id, placement id, virtual, z, cell offset, source
/// rectangle and columns/rows as given), where it shows (the viewport's column and row, None off the screen or virtual),
/// the cells and pixels it takes, the source rectangle drawn, and its image (size, pixels' hash).
#[derive(Clone, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub struct Shown {
    pub image: u32,
    pub placement: u32,
    pub at: Option<(i32, i32)>,
    pub virtual_: bool,
    pub z: i32,
    pub offset: (u32, u32),
    pub given: [u32; 6],
    pub grid: (u32, u32),
    pub pixels: (u32, u32),
    pub source: [u32; 4],
    pub picture: (u32, u32, u64),
}

/// FNV-1a: pixels compared by a hash.
pub fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3))
}

/// libghostty-vt's placements on its active screen, sorted.
pub fn ghostty(terminal: *mut c_void) -> Vec<Shown> {
    let mut out = Vec::new();
    // SAFETY: the C API as kitty_graphics.h declares it; handles borrowed until the next mutating call (none here).
    unsafe {
        let mut graphics: *mut c_void = std::ptr::null_mut();
        if ghostty_terminal_get(terminal, 30, (&mut graphics as *mut *mut c_void).cast()) != 0 || graphics.is_null() {
            return out;
        }
        let mut iterator: *mut c_void = std::ptr::null_mut();
        assert_eq!(ghostty_kitty_graphics_placement_iterator_new(std::ptr::null(), &mut iterator), 0);
        assert_eq!(ghostty_kitty_graphics_get(graphics, 1, (&mut iterator as *mut *mut c_void).cast()), 0);
        while ghostty_kitty_graphics_placement_next(iterator) {
            let get = |data: i32| {
                let mut value = 0u32;
                ghostty_kitty_graphics_placement_get(iterator, data, (&mut value as *mut u32).cast());
                value
            };
            let mut virtual_ = false;
            ghostty_kitty_graphics_placement_get(iterator, 3, (&mut virtual_ as *mut bool).cast());
            let image = ghostty_kitty_graphics_image(graphics, get(1));
            let image_get = |data: i32| {
                let mut value = 0u32;
                ghostty_kitty_graphics_image_get(image, data, (&mut value as *mut u32).cast());
                value
            };
            let (mut pointer, mut length): (*const u8, usize) = (std::ptr::null(), 0);
            ghostty_kitty_graphics_image_get(image, 7, (&mut pointer as *mut *const u8).cast());
            ghostty_kitty_graphics_image_get(image, 8, (&mut length as *mut usize).cast());
            let pixels = if pointer.is_null() { 0 } else { fnv(std::slice::from_raw_parts(pointer, length)) };
            let mut info = RenderInfo { size: size_of::<RenderInfo>(), ..RenderInfo::default() };
            ghostty_kitty_graphics_placement_render_info(iterator, image, terminal, &mut info);
            out.push(Shown {
                image: get(1),
                placement: get(2),
                at: info.viewport_visible.then_some((info.viewport_col, info.viewport_row)),
                virtual_,
                z: get(12) as i32,
                offset: (get(4), get(5)),
                given: [get(6), get(7), get(8), get(9), get(10), get(11)],
                grid: (info.grid_cols, info.grid_rows),
                pixels: (info.pixel_width, info.pixel_height),
                source: [info.source_x, info.source_y, info.source_width, info.source_height],
                picture: (image_get(3), image_get(4), pixels),
            });
        }
        ghostty_kitty_graphics_placement_iterator_free(iterator);
    }
    out.sort();
    out
}

impl Shown {
    /// One line of a transcript: image id, placement id, column and row (`-` when not on the screen), virtual, z, cell
    /// offset, the source rectangle and columns/rows as given, grid size, pixel size, source rectangle drawn, image size.
    pub fn line(&self) -> String {
        let at = self.at.map_or("- -".into(), |(x, y)| format!("{x} {y}"));
        let numbers = |values: &[u32]| values.iter().map(u32::to_string).collect::<Vec<_>>().join(" ");
        format!("placement {} {} {at} {} {} {} {} {} {} {} {} {} {} {} {}", self.image, self.placement, u8::from(self.virtual_), self.z,
            self.offset.0, self.offset.1, numbers(&self.given), self.grid.0, self.grid.1, self.pixels.0, self.pixels.1, numbers(&self.source),
            self.picture.0, self.picture.1)
    }
}

/// The kitty graphics replies among `bytes` (each `ESC _ G ... ESC \`), as text.
pub fn replies(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.match_indices("\x1b_G").map(|(at, _)| &text[at..at + text[at..].find("\x1b\\").map_or(text.len() - at, |end| end + 2)]).collect()
}

/// This crate's placements on the screen shown, in the same form: the image's pixels decoded from the bytes the
/// terminal keeps (PNG by libpng to RGBA, zlib data by zlib; raw RGB stays RGB, as libghostty-vt keeps it).
pub fn mine(term: &dispatch_protocol_term::Term) -> Vec<Shown> {
    use dispatch_protocol_term::{At, Format};
    let snapshot = term.snapshot();
    let display = &snapshot.frame.display;
    let mut out: Vec<Shown> = snapshot.placements[usize::from(display.alt)].iter().map(|placement| {
        let (cols, rows) = placement.cells(display.cell);
        let at = snapshot.at(placement).filter(|(x, y)| {
            i64::from(*y) + i64::from(rows) > 0 && *y < i32::from(display.rows) && i64::from(*x) + i64::from(cols) > 0 && *x < i32::from(display.cols)
        });
        let image = &placement.image;
        let bytes = term.blob(&image.hash).expect("a placement's bytes");
        // Bytes this crate took without looking inside that zlib or libpng refuse: no pixels.
        let raw = if image.zlib { inflate(&bytes, 64 << 20).unwrap_or_default() } else { bytes.to_vec() };
        let pixels = if image.format == Format::Png { png(&raw).map_or(Vec::new(), |png| png.2) } else { raw };
        Shown {
            image: image.id,
            placement: placement.placement,
            at,
            virtual_: placement.at == At::Virtual,
            z: placement.z,
            offset: placement.offset,
            given: [placement.crop[0], placement.crop[1], placement.crop[2], placement.crop[3], placement.size.0, placement.size.1],
            grid: (cols, rows),
            pixels: placement.pixels(display.cell),
            source: placement.drawn(),
            picture: (image.width, image.height, fnv(&pixels)),
        }
    }).collect();
    out.sort();
    out
}
