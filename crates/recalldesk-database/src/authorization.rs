use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

/// Best-effort checks before canonicalization, not a handle-based security sandbox.
pub(crate) fn validate_directory_chain(path: &Path) -> io::Result<()> {
    validate_directory_chain_with_cancel(path, None)
}

pub(crate) fn validate_directory_chain_with_cancel(
    path: &Path,
    cancel: Option<&recalldesk_indexer::CancellationToken>,
) -> io::Result<()> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "directory must be absolute without parent components",
        ));
    }
    let mut current = PathBuf::new();
    for component in path.components() {
        if cancel.is_some_and(|token| token.is_cancelled()) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "directory validation cancelled",
            ));
        }
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_)) {
            continue;
        }
        let metadata = fs::symlink_metadata(&current)?;
        let linked = metadata.file_type().is_symlink();
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::MetadataExt;
            linked || metadata.file_attributes() & 0x400 != 0
        };
        if linked || !metadata.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "directory chain contains a link, reparse point, or non-directory",
            ));
        }
    }
    Ok(())
}
