/// Native synthetic worker launch policy. Release extraction stays disabled until
/// the packaged executable and its runtime libraries have verified trust evidence.
use crate::IpcError;
use std::path::{Component, Path, PathBuf};

/// Controlled environment: clears all inherited environment variables and
/// supplies only SystemRoot and WINDIR on Windows.
pub(crate) fn controlled_environment(command: &mut std::process::Command) -> Result<(), IpcError> {
    command.env_clear();
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
        let mut buffer = [0u16; 32768];
        let size =
            unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        if size == 0 || size >= buffer.len() {
            return Err(IpcError::Io);
        }
        let directory = std::ffi::OsString::from_wide(&buffer[..size]);
        command
            .env("SystemRoot", &directory)
            .env("WINDIR", &directory);
    }
    Ok(())
}

/// Windows resource containment only; no filesystem or network sandbox.
pub(crate) struct VerifiedWorker {
    pub(crate) path: PathBuf,
    pub(crate) directory: PathBuf,
    file: std::fs::File,
    identity: FileIdentity,
}

#[derive(PartialEq, Eq)]
struct FileIdentity {
    length: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(windows)]
    volume: Option<u32>,
    #[cfg(windows)]
    index: Option<u64>,
}

impl FileIdentity {
    fn from_file(file: &std::fs::File) -> Result<Self, IpcError> {
        let metadata = file.metadata().map_err(|_| IpcError::Io)?;
        #[cfg(windows)]
        let (volume, index) = {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
            };
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(IpcError::Io);
            }
            (
                info.dwVolumeSerialNumber,
                (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            )
        };
        Ok(Self {
            length: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(windows)]
            volume: Some(volume),
            #[cfg(windows)]
            index: Some(index),
        })
    }
}

fn clean_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path.components().all(|part| {
            matches!(
                part,
                Component::Prefix(_) | Component::RootDir | Component::Normal(_)
            )
        })
}

fn no_links(path: &Path) -> Result<(), IpcError> {
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component.as_os_str());
        if matches!(component, Component::Prefix(_)) || !prefix.has_root() {
            continue;
        }
        let metadata = std::fs::symlink_metadata(&prefix).map_err(|_| IpcError::Io)?;
        if metadata.file_type().is_symlink() {
            return Err(IpcError::Io);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(IpcError::Io);
            }
        }
    }
    Ok(())
}

impl VerifiedWorker {
    pub(crate) fn development(path: &Path) -> Result<Self, IpcError> {
        // No production trust is conferred by this path. Cargo's local debug
        // output is the only implicit root supported by this native prototype.
        if !development_allowed() {
            return Err(IpcError::Io);
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("debug");
        let root = std::fs::canonicalize(root).map_err(|_| IpcError::Io)?;
        Self::within(path, &root)
    }

    fn within(path: &Path, root: &Path) -> Result<Self, IpcError> {
        let expected = if cfg!(windows) {
            "recalldesk-extractor-worker.exe"
        } else {
            "recalldesk-extractor-worker"
        };
        if !clean_absolute(path)
            || !clean_absolute(root)
            || path.file_name() != Some(std::ffi::OsStr::new(expected))
        {
            return Err(IpcError::Io);
        }
        no_links(path)?;
        if std::fs::canonicalize(path.parent().ok_or(IpcError::Io)?).map_err(|_| IpcError::Io)?
            != root
        {
            return Err(IpcError::Io);
        }
        let file = std::fs::File::open(path).map_err(|_| IpcError::Io)?;
        let metadata = file.metadata().map_err(|_| IpcError::Io)?;
        if !metadata.is_file()
            || std::fs::symlink_metadata(path)
                .map_err(|_| IpcError::Io)?
                .file_type()
                .is_symlink()
        {
            return Err(IpcError::Io);
        }
        let identity = FileIdentity::from_file(&file)?;
        Ok(Self {
            path: path.to_owned(),
            directory: root.to_owned(),
            file,
            identity,
        })
    }

    pub(crate) fn identity_unchanged(&self) -> Result<(), IpcError> {
        no_links(&self.path)?;
        let current = std::fs::File::open(&self.path).map_err(|_| IpcError::Io)?;
        if FileIdentity::from_file(&current)? != self.identity
            || FileIdentity::from_file(&self.file)? != self.identity
        {
            return Err(IpcError::Io);
        }
        Ok(())
    }
}

fn development_allowed() -> bool {
    cfg!(debug_assertions) && option_env!("RECALLDESK_EXTRACTOR_BUILD_PROFILE") == Some("debug")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_uncontrolled_paths_and_production_policy() {
        assert!(
            VerifiedWorker::within(
                Path::new("recalldesk-extractor-worker.exe"),
                Path::new("C:\\trusted")
            )
            .is_err()
        );
        assert!(
            VerifiedWorker::within(
                Path::new("C:\\elsewhere\\recalldesk-extractor-worker.exe"),
                Path::new("C:\\trusted")
            )
            .is_err()
        );
        assert!(
            !cfg!(debug_assertions)
                || VerifiedWorker::development(Path::new("recalldesk-extractor-worker.exe"))
                    .is_err()
        );
    }

    #[test]
    fn production_requires_unimplemented_trust_evidence() {
        if option_env!("RECALLDESK_EXTRACTOR_BUILD_PROFILE") != Some("debug") {
            assert!(!development_allowed());
            assert!(
                VerifiedWorker::development(Path::new("recalldesk-extractor-worker.exe")).is_err()
            );
        }
    }

    #[test]
    fn controlled_root_regular_file_and_replacement() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let name = if cfg!(windows) {
            "recalldesk-extractor-worker.exe"
        } else {
            "recalldesk-extractor-worker"
        };
        let path = root.join(name);
        assert!(VerifiedWorker::within(&path, &root).is_err());
        std::fs::create_dir(&path).unwrap();
        assert!(VerifiedWorker::within(&path, &root).is_err());
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, b"synthetic worker identity").unwrap();
        let verified = VerifiedWorker::within(&path, &root).unwrap();
        assert!(verified.identity_unchanged().is_ok());
        std::fs::write(&path, b"changed synthetic identity bytes").unwrap();
        assert!(verified.identity_unchanged().is_err());
    }

    #[test]
    fn controlled_command_does_not_inherit_sentinel() {
        let mut command = std::process::Command::new("ignored");
        command.env("RECALLDESK_SYNTHETIC_SECRET", "sentinel");
        controlled_environment(&mut command).unwrap();
        assert!(
            !command
                .get_envs()
                .any(|(key, _)| key == "RECALLDESK_SYNTHETIC_SECRET")
        );
    }

    #[cfg(windows)]
    #[test]
    fn rejects_synthetic_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let target = root.join("target.exe");
        std::fs::write(&target, b"synthetic").unwrap();
        let link = root.join("recalldesk-extractor-worker.exe");
        if std::os::windows::fs::symlink_file(&target, &link).is_ok() {
            assert!(VerifiedWorker::within(&link, &root).is_err());
        }
    }
}
