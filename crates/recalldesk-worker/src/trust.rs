//! Native synthetic worker executable trust. Release launch stays disabled until
//! packaged executables and runtime libraries have verified trust evidence.
use crate::WorkerError;
use std::path::{Component, Path, PathBuf};

/// Variables permitted in a cleared worker environment.
pub fn controlled_environment() -> Result<Vec<(&'static str, std::ffi::OsString)>, WorkerError> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
        let mut buffer = [0u16; 32768];
        let size =
            unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        if size == 0 || size >= buffer.len() {
            return Err(WorkerError::LaunchFailed);
        }
        let directory = std::ffi::OsString::from_wide(&buffer[..size]);
        Ok(vec![
            ("SystemRoot", directory.clone()),
            ("WINDIR", directory),
        ])
    }
    #[cfg(not(windows))]
    Ok(Vec::new())
}

/// Windows resource containment only; no filesystem or network sandbox.
pub struct VerifiedWorker {
    path: PathBuf,
    canonical_path: PathBuf,
    directory: PathBuf,
    file: std::fs::File,
    identity: ExecutableIdentity,
}

/// Identity captured from an open executable handle. Fields are not caller supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExecutableIdentity {
    length: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(windows)]
    volume: Option<u32>,
    #[cfg(windows)]
    index: Option<u64>,
}

impl ExecutableIdentity {
    fn validate(self) -> Result<Self, WorkerError> {
        if self.length == 0 {
            return Err(WorkerError::TrustRejected);
        }
        #[cfg(windows)]
        if self.volume.is_some() != self.index.is_some() {
            return Err(WorkerError::TrustRejected);
        }
        Ok(self)
    }

    fn from_file(file: &std::fs::File) -> Result<Self, WorkerError> {
        let metadata = file.metadata().map_err(|_| WorkerError::TrustRejected)?;
        #[cfg(windows)]
        let (volume, index) = {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
            };
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(WorkerError::TrustRejected);
            }
            (
                info.dwVolumeSerialNumber,
                (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            )
        };
        Self {
            length: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(windows)]
            volume: Some(volume),
            #[cfg(windows)]
            index: Some(index),
        }
        .validate()
    }
}

fn clean_absolute(path: &Path) -> bool {
    path.is_absolute()
        && !has_dot_segments(path)
        && path.components().all(|part| {
            matches!(
                part,
                Component::Prefix(_) | Component::RootDir | Component::Normal(_)
            )
        })
}

#[cfg(windows)]
fn has_dot_segments(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    units
        .split(|unit| *unit == b'\\' as u16 || *unit == b'/' as u16)
        .any(|part| part == [b'.' as u16] || part == [b'.' as u16, b'.' as u16])
}

#[cfg(not(windows))]
fn has_dot_segments(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str()
        .as_bytes()
        .split(|byte| *byte == b'/')
        .any(|part| part == b"." || part == b"..")
}

fn validate_exact_child(path: &Path, root: &Path, basename: &str) -> Result<(), WorkerError> {
    if !clean_absolute(path)
        || !clean_absolute(root)
        || path.file_name() != Some(std::ffi::OsStr::new(basename))
        || path
            .parent()
            .and_then(|parent| std::fs::canonicalize(parent).ok())
            .as_deref()
            != Some(root)
    {
        return Err(WorkerError::TrustRejected);
    }
    Ok(())
}

fn no_links(path: &Path) -> Result<(), WorkerError> {
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component.as_os_str());
        if matches!(component, Component::Prefix(_)) || !prefix.has_root() {
            continue;
        }
        let metadata =
            std::fs::symlink_metadata(&prefix).map_err(|_| WorkerError::TrustRejected)?;
        if metadata.file_type().is_symlink() {
            return Err(WorkerError::TrustRejected);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(WorkerError::TrustRejected);
            }
        }
    }
    Ok(())
}

impl VerifiedWorker {
    /// Resolve only the fixed Cargo debug output for the extractor worker.
    pub fn extractor_debug() -> Result<Self, WorkerError> {
        Self::debug_worker("recalldesk-extractor-worker")
    }

    /// Resolve only the fixed Cargo debug output for the synthetic inference worker.
    pub fn inference_debug() -> Result<Self, WorkerError> {
        Self::debug_worker("recalldesk-inference-worker")
    }

    fn debug_worker(stem: &str) -> Result<Self, WorkerError> {
        // No production trust is conferred by this path. Cargo's local debug
        // output is the only implicit root supported by this native prototype.
        if !development_allowed() {
            return Err(WorkerError::TrustRejected);
        }
        let native_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .ok_or(WorkerError::TrustRejected)?
            .join("target")
            .join("debug");
        let root = std::fs::canonicalize(&native_root).map_err(|_| WorkerError::TrustRejected)?;
        let basename = if cfg!(windows) {
            format!("{stem}.exe")
        } else {
            stem.to_owned()
        };
        Self::within(&native_root.join(basename), &root)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn canonical_path(&self) -> &Path {
        &self.canonical_path
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn within(path: &Path, root: &Path) -> Result<Self, WorkerError> {
        let basename = path
            .file_name()
            .ok_or(WorkerError::TrustRejected)?
            .to_string_lossy();
        if basename != "recalldesk-extractor-worker.exe"
            && basename != "recalldesk-extractor-worker"
            && basename != "recalldesk-inference-worker.exe"
            && basename != "recalldesk-inference-worker"
        {
            return Err(WorkerError::TrustRejected);
        }
        validate_exact_child(path, root, &basename)?;
        no_links(path)?;
        let canonical_parent =
            std::fs::canonicalize(path.parent().ok_or(WorkerError::TrustRejected)?)
                .map_err(|_| WorkerError::TrustRejected)?;
        if canonical_parent != root {
            return Err(WorkerError::TrustRejected);
        }
        let file = std::fs::File::open(path).map_err(|_| WorkerError::TrustRejected)?;
        let metadata = file.metadata().map_err(|_| WorkerError::TrustRejected)?;
        if !metadata.is_file()
            || std::fs::symlink_metadata(path)
                .map_err(|_| WorkerError::TrustRejected)?
                .file_type()
                .is_symlink()
        {
            return Err(WorkerError::TrustRejected);
        }
        let identity = ExecutableIdentity::from_file(&file)?;
        let canonical_path = std::fs::canonicalize(path).map_err(|_| WorkerError::TrustRejected)?;
        Ok(Self {
            path: path.to_owned(),
            canonical_path,
            directory: root.to_owned(),
            file,
            identity,
        })
    }

    pub fn identity_unchanged(&self) -> Result<(), WorkerError> {
        no_links(&self.path)?;
        let current = std::fs::File::open(&self.path).map_err(|_| WorkerError::TrustRejected)?;
        if ExecutableIdentity::from_file(&current)? != self.identity
            || ExecutableIdentity::from_file(&self.file)? != self.identity
        {
            return Err(WorkerError::TrustRejected);
        }
        Ok(())
    }
}

fn development_allowed() -> bool {
    cfg!(debug_assertions) && option_env!("RECALLDESK_WORKER_BUILD_PROFILE") == Some("debug")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_validation_rejects_empty_and_partial_native_ids() {
        let valid = ExecutableIdentity {
            length: 1,
            modified: None,
            #[cfg(windows)]
            volume: Some(1),
            #[cfg(windows)]
            index: Some(2),
        };
        assert!(valid.validate().is_ok());
        assert_eq!(
            ExecutableIdentity { length: 0, ..valid }.validate(),
            Err(WorkerError::TrustRejected)
        );
        #[cfg(windows)]
        assert_eq!(
            ExecutableIdentity {
                index: None,
                ..valid
            }
            .validate(),
            Err(WorkerError::TrustRejected)
        );
    }

    #[test]
    fn exact_child_rejects_dot_components_and_other_basenames() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let name = if cfg!(windows) {
            "recalldesk-extractor-worker.exe"
        } else {
            "recalldesk-extractor-worker"
        };
        std::fs::create_dir(root.join("sub")).unwrap();
        let dotted = if cfg!(windows) {
            format!("{}\\sub\\..\\{name}", root.display())
        } else {
            format!("{}/sub/../{name}", root.display())
        };
        assert_eq!(
            validate_exact_child(Path::new(&dotted), &root, name),
            Err(WorkerError::TrustRejected)
        );
        assert_eq!(
            validate_exact_child(&root.join("other-worker.exe"), &root, name),
            Err(WorkerError::TrustRejected)
        );
        assert_eq!(
            validate_exact_child(Path::new(name), &root, name),
            Err(WorkerError::TrustRejected)
        );
    }

    #[test]
    fn open_handle_detects_same_length_metadata_change() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let name = if cfg!(windows) {
            "recalldesk-extractor-worker.exe"
        } else {
            "recalldesk-extractor-worker"
        };
        let path = root.join(name);
        std::fs::write(&path, b"identity").unwrap();
        let verified = VerifiedWorker::within(&path, &root).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
            .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            verified.identity.length
        );
        assert_eq!(
            verified.identity_unchanged(),
            Err(WorkerError::TrustRejected)
        );
    }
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
        if !development_allowed() {
            assert!(VerifiedWorker::extractor_debug().is_err());
        }
    }

    #[test]
    fn production_requires_unimplemented_trust_evidence() {
        if option_env!("RECALLDESK_WORKER_BUILD_PROFILE") != Some("debug") {
            assert!(!development_allowed());
            assert!(VerifiedWorker::extractor_debug().is_err());
            assert!(VerifiedWorker::inference_debug().is_err());
        }
    }

    #[test]
    fn inference_worker_resolver_rejects_unrelated_executable() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let path = root.join(if cfg!(windows) {
            "recalldesk-inference-worker.exe"
        } else {
            "recalldesk-inference-worker"
        });
        std::fs::write(&path, b"synthetic inference fixture").unwrap();
        let verified = VerifiedWorker::within(&path, &root).unwrap();
        assert_eq!(verified.path(), path);
        assert!(VerifiedWorker::within(&root.join("untrusted-worker.exe"), &root).is_err());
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
        std::fs::write(&path, b"").unwrap();
        assert!(VerifiedWorker::within(&path, &root).is_err());
        std::fs::write(&path, b"synthetic worker identity").unwrap();
        let verified = VerifiedWorker::within(&path, &root).unwrap();
        assert!(verified.identity_unchanged().is_ok());
        std::fs::write(&path, b"changed synthetic identity bytes").unwrap();
        assert_eq!(
            verified.identity_unchanged(),
            Err(WorkerError::TrustRejected)
        );
        assert_ne!(
            ExecutableIdentity::from_file(&verified.file).unwrap(),
            verified.identity
        );
    }

    #[test]
    fn controlled_command_does_not_inherit_sentinel() {
        let variables = controlled_environment().unwrap();
        assert!(
            variables
                .iter()
                .all(|(key, _)| ["SystemRoot", "WINDIR"].contains(key))
        );
        #[cfg(windows)]
        assert_eq!(variables.len(), 2);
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
