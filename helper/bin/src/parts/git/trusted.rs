use std::{os::unix::fs::MetadataExt,path::{Path,PathBuf}};
pub(super) fn trusted(name: &str, directories: &[PathBuf], administrators: bool) -> Option<PathBuf> {
    unsafe extern "C" { fn getuid() -> u32; }
    let uid = unsafe { getuid() };
    let owner = |owner: u32| owner == 0 || owner == uid || (administrators && administrator(owner));
    let unwritable = |mode: u32, group: u32| {
        mode & 0o002 == 0 && (mode & 0o020 == 0 || (administrators && cfg!(target_os = "macos") && matches!(group, 0 | 80)))
    };
    for directory in directories.iter().filter(|part| part.is_absolute()) {
        let Ok(candidate) = std::fs::canonicalize(directory.join(name)) else { continue };
        let Ok(metadata) = std::fs::metadata(&candidate) else { continue };
        let executable = metadata.is_file()
            && owner(metadata.uid())
            && unwritable(metadata.mode(), metadata.gid())
            && metadata.mode() & 0o111 != 0;
        let directories = candidate.parent().into_iter().flat_map(Path::ancestors).all(|path| {
            std::fs::metadata(path).is_ok_and(|metadata| {
                metadata.is_dir() && owner(metadata.uid()) && unwritable(metadata.mode(), metadata.gid())
            })
        });
        if executable && directories {
            return Some(candidate);
        }
    }
    None
}

/// Whether the account `uid` is in macOS's admin group (80), primary or not.
#[cfg(target_os = "macos")]
fn administrator(uid: u32) -> bool {
    use std::ffi::c_char;
    #[repr(C)]
    struct Passwd {
        name: *mut c_char,
        password: *mut c_char,
        uid: u32,
        gid: u32,
        change: i64,
        class: *mut c_char,
        gecos: *mut c_char,
        home: *mut c_char,
        shell: *mut c_char,
        expire: i64,
    }
    unsafe extern "C" {
        fn getpwuid_r(uid: u32, entry: *mut Passwd, bytes: *mut c_char, length: usize, result: *mut *mut Passwd) -> i32;
        fn getgrouplist(name: *const c_char, base: i32, groups: *mut i32, count: *mut i32) -> i32;
    }
    let mut entry = std::mem::MaybeUninit::<Passwd>::zeroed();
    let mut bytes = vec![0 as c_char; 16_384];
    let mut result = std::ptr::null_mut();
    // SAFETY: the record and its strings live in `entry` and `bytes` for the rest of this function.
    let status = unsafe { getpwuid_r(uid, entry.as_mut_ptr(), bytes.as_mut_ptr(), bytes.len(), &mut result) };
    if status != 0 || result.is_null() {
        return false;
    }
    let entry = unsafe { entry.assume_init() };
    if entry.name.is_null() {
        return false;
    }
    let mut groups = vec![0i32; 256];
    let mut count = groups.len() as i32;
    // SAFETY: `name` is the record's terminated string; `groups` holds `count` entries.
    let found = unsafe { getgrouplist(entry.name, entry.gid as i32, groups.as_mut_ptr(), &mut count) };
    found == 0 && groups[..count.clamp(0, 256) as usize].contains(&80)
}

#[cfg(not(target_os = "macos"))]
fn administrator(_: u32) -> bool {
    false
}

