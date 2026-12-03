use std::{ffi::OsString, path::PathBuf, time::SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    RegularFile,
}

/// Metadata for a regular file, obtained without opening its contents.
#[derive(Debug, Clone)]
pub struct FileMetadata {
    pub path: PathBuf,
    pub file_name: OsString,
    pub extension: Option<OsString>,
    pub parent: Option<PathBuf>,
    pub size: u64,
    pub file_type: FileKind,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub hidden: bool,
    pub read_only: bool,
    pub origin_root: PathBuf,
}
