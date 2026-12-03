use std::{ffi::OsStr, fs::Metadata};

#[cfg(windows)]
pub fn is_reparse(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
pub fn is_reparse(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
pub fn offline(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & (0x1000 | 0x40000 | 0x400000) != 0
}
#[cfg(not(windows))]
pub fn offline(_: &Metadata) -> bool {
    false
}

pub fn hidden(name: &OsStr, metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let _ = name;
        metadata.file_attributes() & 0x2 != 0
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::ffi::OsStrExt;
        let _ = metadata;
        name.as_bytes().starts_with(b".")
    }
}

pub fn component_eq(a: &OsStr, b: &OsStr) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}
