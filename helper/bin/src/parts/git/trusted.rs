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
    unsafe extern "C" {
        fn getgrouplist(name: *const c_char, base: i32, groups: *mut i32, count: *mut i32) -> i32;
    }
    crate::process::lookup_passwd(uid, 16_384, false, |entry| {
        if entry.name.is_null() {
            return Ok(false);
        }
        let mut groups = vec![0i32; 256];
        let mut count = groups.len() as i32;
        // SAFETY: `name` is the record's terminated string; `groups` holds `count` entries.
        let found = unsafe { getgrouplist(entry.name, entry.gid as i32, groups.as_mut_ptr(), &mut count) };
        Ok(found == 0 && groups[..count.clamp(0, 256) as usize].contains(&80))
    })
    .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn administrator(_: u32) -> bool {
    false
}

