//! Pinned file operations shared with `files_native::unix`.
use std::{fs::File, io, path::Path};

pub use files_native::unix::{
    EEXIST, ESTALE, O_CLOEXEC, O_DIRECTORY, O_NOFOLLOW, O_NONBLOCK, exchange, exists, flock,
    folder, mkdir, open, pinned, publish, remove, unreplacing,
};

/// Pin the parent once; guarded transactions reject a symlink, plain IO accepts path aliases.
pub fn directory(path: &Path, expected: super::Expected) -> io::Result<File> {
    files_native::unix::directory(path, expected != super::Expected::Any)
}

pub fn private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::MetadataExt;
    let file = match pinned(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = private(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            match mkdir(&parent, name, 0o700) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            folder(&parent, name)?
        }
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if metadata.uid() != unsafe { files_native::unix::getuid() } || metadata.mode() & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}
