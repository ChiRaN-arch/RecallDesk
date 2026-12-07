//! Fixed executable trust for this developer-only example. Production trust is untouched.
use crate::WorkerError;
pub use recalldesk_worker::trust::controlled_environment;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_SHARE_READ, GetFileInformationByHandle,
};

pub struct VerifiedWorker {
    path: PathBuf,
    directory: PathBuf,
    _file: File,
    digest: Vec<u8>,
    identity: (u32, u64, u64),
}

type OpenedExecutable = (File, (u32, u64, u64), Vec<u8>);

fn open(path: &Path) -> Result<OpenedExecutable, WorkerError> {
    let reject = || WorkerError::TrustRejected;
    let mut prefix = PathBuf::new();
    for component in path.components() {
        if matches!(component, Component::CurDir | Component::ParentDir) {
            return Err(reject());
        }
        prefix.push(component);
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        if std::fs::symlink_metadata(&prefix)
            .map_err(|_| reject())?
            .file_attributes()
            & 0x400
            != 0
        {
            return Err(reject());
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|_| reject())?;
    let meta = file.metadata().map_err(|_| reject())?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(reject());
    }
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.nNumberOfLinks != 1
    {
        return Err(reject());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|_| reject())?;
    let identity = (
        info.dwVolumeSerialNumber,
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        meta.len(),
    );
    Ok((file, identity, Sha256::digest(bytes).to_vec()))
}

impl VerifiedWorker {
    pub fn reference_debug() -> Result<Self, WorkerError> {
        if !cfg!(debug_assertions)
            || option_env!("RECALLDESK_INFERENCE_BUILD_PROFILE") != Some("debug")
        {
            return Err(WorkerError::TrustRejected);
        }
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .ok_or(WorkerError::TrustRejected)?
            .join("target/debug/examples");
        let path = directory.join("semantic_reference_worker.exe");
        let (file, identity, digest) = open(&path)?;
        let source = std::fs::read(directory.join("semantic_reference.exe"))
            .map_err(|_| WorkerError::TrustRejected)?;
        if digest != Sha256::digest(source).as_slice() {
            return Err(WorkerError::TrustRejected);
        }
        Ok(Self {
            path,
            directory: directory
                .canonicalize()
                .map_err(|_| WorkerError::TrustRejected)?,
            _file: file,
            identity,
            digest,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn identity_unchanged(&self) -> Result<(), WorkerError> {
        let (_, identity, digest) = open(&self.path)?;
        if identity == self.identity && digest == self.digest {
            Ok(())
        } else {
            Err(WorkerError::TrustRejected)
        }
    }
    // Shared test-hook launcher cannot use this example to authorize extractor paths.
    #[cfg(feature = "test-hooks")]
    pub fn extractor_debug() -> Result<Self, WorkerError> {
        Err(WorkerError::TrustRejected)
    }
    #[cfg(feature = "test-hooks")]
    pub fn canonical_path(&self) -> &Path {
        &self.path
    }
}
