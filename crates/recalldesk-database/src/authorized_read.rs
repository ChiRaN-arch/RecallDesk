use crate::{Database, Error, ResourceBudget, Result};
use recalldesk_indexer::CancellationToken;
use rusqlite::OptionalExtension;
use std::{
    fs::{self, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct AuthorizedReadMetadata {
    pub file_id: i64,
    pub root_id: i64,
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<(i64, u32)>,
}

#[derive(Debug)]
pub struct AuthorizedRead {
    pub metadata: AuthorizedReadMetadata,
    pub bytes: Vec<u8>,
}

impl Database {
    pub fn read_authorized_file(
        &self,
        file_id: i64,
        root_id: i64,
        budget: &ResourceBudget,
        cancel: &CancellationToken,
    ) -> Result<AuthorizedRead> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        budget.validate()?;

        let (enabled, root_blob) = self
            .conn
            .query_row(
                "SELECT enabled,path FROM roots WHERE id=?1",
                [root_id],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?
            .ok_or(Error::UnauthorizedRoot)?;
        if !enabled {
            return Err(Error::UnauthorizedRoot);
        }
        let root_path = crate::decode_native_path(&root_blob)?;

        let member: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM memberships WHERE root_id=?1 AND file_id=?2)",
            rusqlite::params![root_id, file_id],
            |row| row.get(0),
        )?;
        if !member {
            return Err(Error::UnauthorizedRoot);
        }

        let path_blob: Option<Vec<u8>> = self
            .conn
            .query_row("SELECT path FROM files WHERE id=?1", [file_id], |row| {
                row.get(0)
            })
            .optional()?;
        let path_blob = path_blob.ok_or(Error::UnauthorizedRoot)?;
        let path = crate::decode_native_path(&path_blob)?;

        validate_authorized_path(&root_path, &path)?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }

        let before = fs::symlink_metadata(&path).map_err(Error::Io)?;
        validate_regular_file_metadata(&before)?;
        let size = before.len();
        budget.reject_input_size(size)?;

        let mut options = OpenOptions::new();
        options.read(true).write(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Foundation::GENERIC_READ;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            };
            options.access_mode(GENERIC_READ);
            options.share_mode(FILE_SHARE_READ);
            options.custom_flags(FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let mut file = options.open(&path).map_err(Error::Io)?;
        let opened = file.metadata().map_err(Error::Io)?;
        validate_regular_file_metadata(&opened)?;
        #[cfg(windows)]
        validate_opened_handle_containment(
            &file,
            &fs::canonicalize(&root_path).map_err(Error::Io)?,
        )?;
        #[cfg(windows)]
        let before_identity = file_identity_from_handle(&file)?;
        #[cfg(not(windows))]
        let before_identity = file_identity(&opened);
        #[cfg(windows)]
        let opened_identity_match = file_identity_from_handle(&file)? == before_identity;
        #[cfg(not(windows))]
        let opened_identity_match = file_identity(&opened) == before_identity;
        if !opened_identity_match
            || opened.len() != before.len()
            || modified_ns(&opened) != modified_ns(&before)
        {
            return Err(Error::Security(
                "file changed between authorization and opening",
            ));
        }

        let mut bytes = Vec::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let read = file.read(&mut buffer).map_err(Error::Io)?;
            if read == 0 {
                break;
            }
            if bytes.len().saturating_add(read) > budget.limits.max_input_bytes as usize {
                return Err(Error::ResourceLimit("input bytes"));
            }
            bytes.extend_from_slice(&buffer[..read]);
        }
        let after = file.metadata().map_err(Error::Io)?;
        validate_regular_file_metadata(&after)?;
        #[cfg(windows)]
        let after_identity_match = file_identity_from_handle(&file)? == before_identity;
        #[cfg(not(windows))]
        let after_identity_match = file_identity(&after) == before_identity;
        if !after_identity_match
            || after.len() != before.len()
            || modified_ns(&after) != modified_ns(&before)
            || bytes.len() as u64 != size
        {
            return Err(Error::Security(
                "file changed or was replaced during reading",
            ));
        }

        Ok(AuthorizedRead {
            metadata: AuthorizedReadMetadata {
                file_id,
                root_id,
                path,
                size,
                modified: {
                    let (s, ns) = crate::database::timestamp(after.modified().ok())?;
                    crate::database::decode_timestamp(s, ns)?
                },
            },
            bytes,
        })
    }
}

fn validate_authorized_path(root: &Path, path: &Path) -> Result<()> {
    if !root.is_absolute() || !path.is_absolute() {
        return Err(Error::InvalidInput("authorized paths must be absolute"));
    }
    let canonical_root = fs::canonicalize(root).map_err(Error::Io)?;
    let parent = path
        .parent()
        .ok_or(Error::InvalidInput("file needs a parent"))?;
    crate::authorization::validate_directory_chain(parent).map_err(Error::Io)?;
    if !path.starts_with(&canonical_root) {
        return Err(Error::UnauthorizedRoot);
    }
    let metadata = fs::symlink_metadata(path).map_err(Error::Io)?;
    validate_regular_file_metadata(&metadata)?;
    Ok(())
}

fn validate_regular_file_metadata(metadata: &fs::Metadata) -> Result<()> {
    if !metadata.is_file() {
        return Err(Error::InvalidInput(
            "authorized identity must refer to a regular file",
        ));
    }
    if metadata.file_type().is_symlink() {
        return Err(Error::Security("authorized file is a symbolic link"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() > 1 {
            return Err(Error::Security("authorized file is a hardlink alias"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let attributes = metadata.file_attributes();
        if attributes & 0x400 != 0 {
            return Err(Error::Security(
                "authorized file is a Windows reparse point",
            ));
        }
        if attributes & 0x1000 != 0 || attributes & 0x400000 != 0 {
            return Err(Error::Security(
                "authorized file is an offline cloud placeholder",
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(windows)]
    volume: u32,
    #[cfg(windows)]
    index_high: u32,
    #[cfg(windows)]
    index_low: u32,
    #[cfg(windows)]
    size_high: u32,
    #[cfg(windows)]
    size_low: u32,
    #[cfg(windows)]
    links: u32,
    #[cfg(windows)]
    attributes: u32,
    #[cfg(windows)]
    last_write_low: u32,
    #[cfg(windows)]
    last_write_high: u32,
    #[cfg(not(any(unix, windows)))]
    len: u64,
}

#[cfg(any(unix, not(any(unix, windows))))]
fn file_identity(metadata: &fs::Metadata) -> FileIdentity {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        FileIdentity {
            dev: metadata.dev(),
            ino: metadata.ino(),
        }
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        FileIdentity {
            volume: 0,
            index_high: 0,
            index_low: 0,
            size_high: 0,
            size_low: 0,
            links: 0,
            attributes: 0,
            last_write_low: 0,
            last_write_high: 0,
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        FileIdentity {
            len: metadata.len(),
        }
    }
}

fn modified_ns(metadata: &fs::Metadata) -> Option<i128> {
    metadata.modified().ok().and_then(|time| {
        let duration = time.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(duration.as_secs() as i128 * 1_000_000_000 + duration.subsec_nanos() as i128)
    })
}

#[cfg(windows)]
fn file_identity_from_handle(file: &fs::File) -> Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT,
        GetFileInformationByHandle,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION {
        dwFileAttributes: 0,
        ftCreationTime: Default::default(),
        ftLastAccessTime: Default::default(),
        ftLastWriteTime: Default::default(),
        dwVolumeSerialNumber: 0,
        nFileSizeHigh: 0,
        nFileSizeLow: 0,
        nNumberOfLinks: 0,
        nFileIndexHigh: 0,
        nFileIndexLow: 0,
    };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(Error::Security("could not validate opened file identity"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Error::Security("opened file is a Windows reparse point"));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_OFFLINE != 0 {
        return Err(Error::Security(
            "opened file is an offline cloud placeholder",
        ));
    }
    if info.nNumberOfLinks > 1 {
        return Err(Error::Security("opened file is a hardlink alias"));
    }
    Ok(FileIdentity {
        volume: info.dwVolumeSerialNumber,
        index_high: info.nFileIndexHigh,
        index_low: info.nFileIndexLow,
        size_high: info.nFileSizeHigh,
        size_low: info.nFileSizeLow,
        links: info.nNumberOfLinks,
        attributes: info.dwFileAttributes,
        last_write_low: info.ftLastWriteTime.dwLowDateTime,
        last_write_high: info.ftLastWriteTime.dwHighDateTime,
    })
}

#[cfg(windows)]
fn validate_opened_handle_containment(file: &fs::File, root: &Path) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

    let mut buffer = vec![0u16; 32768];
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    };
    if length == 0 || length as usize >= buffer.len() {
        return Err(Error::Security("could not verify opened file containment"));
    }
    buffer.truncate(length as usize);
    let final_path = String::from_utf16_lossy(&buffer);
    let final_path = if let Some(path) = final_path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{path}")
    } else if let Some(path) = final_path.strip_prefix(r"\\?\") {
        path.to_string()
    } else {
        final_path
    };
    let root_text = root.to_string_lossy();
    let root_text = if let Some(path) = root_text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{path}")
    } else if let Some(path) = root_text.strip_prefix(r"\\?\") {
        path.to_string()
    } else {
        root_text.into_owned()
    };
    if !Path::new(&final_path).starts_with(Path::new(&root_text)) {
        return Err(Error::Security(
            "opened file is outside the authorized root",
        ));
    }
    Ok(())
}
