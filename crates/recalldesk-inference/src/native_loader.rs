//! Fixed, debug-only Windows CPU runtime loader. This module is reached only in
//! the isolated inference worker; no path or executable is accepted over IPC.
use crate::{Cancellation, Error};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, OsStr},
    fs::File,
    io::Read,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::HMODULE,
    Security::Cryptography::{
        BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OBJECT_LENGTH, BCRYPT_SHA256_ALGORITHM,
        BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
        BCryptGetProperty, BCryptHashData, BCryptOpenAlgorithmProvider,
    },
    Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO,
        WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_UI_NONE,
        WinVerifyTrustEx,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
        GetFileInformationByHandle, OPEN_EXISTING,
    },
    System::{
        LibraryLoader::{
            AddDllDirectory, GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW, RemoveDllDirectory,
            SetDefaultDllDirectories,
        },
        ProcessStatus::EnumProcessModules,
        SystemInformation::GetSystemDirectoryW,
        Threading::GetCurrentProcess,
    },
};

const CORE: (&str, u64, &str) = (
    "onnxruntime.dll",
    17_253_176,
    "0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c",
);
const HELPER: (&str, u64, &str) = (
    "onnxruntime_providers_shared.dll",
    21_816,
    "e45d471ea2a842b268c51291b96d53568b0dae10807f43d1fb7dc0eb84e83723",
);

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}
fn rejected() -> Error {
    Error::ArtifactRejected
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn allowed_profile() -> bool {
    cfg!(debug_assertions)
        && cfg!(target_arch = "x86_64")
        && option_env!("RECALLDESK_INFERENCE_BUILD_PROFILE") == Some("debug")
}

fn source_directory() -> Result<PathBuf, Error> {
    if !allowed_profile() {
        return Err(Error::WorkerTrustRejected);
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or_else(rejected)?;
    Ok(workspace.join("target/onnxruntime-acquisition/extracted/win-x64"))
}

pub(crate) fn pinned_runtime_path() -> Result<PathBuf, Error> {
    Ok(source_directory()?.join(CORE.0))
}

/// Recheck module origins after session execution; the parent keeps the pinned
/// package handles locked until the worker is confirmed stopped.
pub(crate) fn audit_after_execution() -> Result<(), Error> {
    audit_after_execution_inner(None, false)
}

/// The reusable test worker still hashes both DLLs on every request. CNG only
/// changes the SHA-256 implementation; it does not reuse a prior trust result.
#[cfg(feature = "test-hooks")]
pub(crate) fn audit_after_reusable_execution() -> Result<(), Error> {
    audit_after_execution_inner(None, true)
}

#[cfg(feature = "test-hooks")]
pub(crate) fn audit_after_execution_profiled() -> Result<Vec<crate::phase_timing::Record>, Error> {
    let mut timings = AuditTimings::default();
    let timer = crate::phase_timing::Timer::start();
    audit_after_execution_inner(Some(&mut timings), true)?;
    let mut records = timings.records();
    records.push(timer.finish(crate::phase_timing::Phase::ModuleAudit));
    Ok(records)
}

#[derive(Default)]
struct AuditTimings {
    enumeration: u64,
    identity: u64,
    hash: u64,
    authenticode: u64,
}

impl AuditTimings {
    #[cfg(feature = "test-hooks")]
    fn records(self) -> Vec<crate::phase_timing::Record> {
        use crate::phase_timing::{Phase, Record};
        [
            (Phase::ModuleEnumeration, self.enumeration),
            (Phase::ModuleIdentity, self.identity),
            (Phase::ModuleHash, self.hash),
            (Phase::ModuleAuthenticode, self.authenticode),
        ]
        .into_iter()
        .map(|(phase, elapsed_ns)| Record { phase, elapsed_ns })
        .collect()
    }
}

fn audit_after_execution_inner(
    mut timings: Option<&mut AuditTimings>,
    cng_hash: bool,
) -> Result<(), Error> {
    let package = source_directory()?;
    verify_inventory(&package)?;
    let (core, core_id) = verify_file_with_audit(
        &package.join(CORE.0),
        (CORE.1, CORE.2),
        timings.as_deref_mut(),
        cng_hash,
    )?;
    let (helper, helper_id) = verify_file_with_audit(
        &package.join(HELPER.0),
        (HELPER.1, HELPER.2),
        timings.as_deref_mut(),
        cng_hash,
    )?;
    let result = audit_modules(
        &package,
        &system32()?,
        &std::env::current_exe().map_err(|_| rejected())?,
        Some((&core_id, &helper_id)),
        timings,
    );
    drop((core, helper));
    result
}

fn clean_path(path: &Path) -> bool {
    if !path.is_absolute()
        || !path.components().all(|c| {
            matches!(
                c,
                Component::Prefix(_) | Component::RootDir | Component::Normal(_)
            )
        })
    {
        return false;
    }
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    !units
        .split(|c| *c == b'\\' as u16 || *c == b'/' as u16)
        .any(|part| part == [b'.' as u16] || part == [b'.' as u16, b'.' as u16])
}

pub(crate) fn reparse_free(path: &Path) -> Result<(), Error> {
    if !clean_path(path) {
        return Err(rejected());
    }
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component.as_os_str());
        if !prefix.has_root() || matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        let meta = std::fs::symlink_metadata(&prefix).map_err(|_| rejected())?;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(rejected());
        }
    }
    Ok(())
}

#[derive(Clone, PartialEq, Eq)]
struct Identity {
    volume: u32,
    index: u64,
    size: u64,
    modified: std::time::SystemTime,
}
fn identity(file: &File) -> Result<Identity, Error> {
    let metadata = file.metadata().map_err(|_| rejected())?;
    if !metadata.is_file() {
        return Err(rejected());
    }
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.nNumberOfLinks != 1
        || info.dwFileAttributes & 0x400 != 0
    {
        return Err(rejected());
    }
    Ok(Identity {
        volume: info.dwVolumeSerialNumber,
        index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        size: metadata.len(),
        modified: metadata.modified().map_err(|_| rejected())?,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DirectoryIdentity {
    volume: u32,
    index: u64,
}

fn directory_identity(file: &File) -> Result<DirectoryIdentity, Error> {
    let metadata = file.metadata().map_err(|_| rejected())?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if !metadata.is_dir()
        || unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & (0x10 | 0x400) != 0x10
    {
        return Err(rejected());
    }
    Ok(DirectoryIdentity {
        volume: info.dwVolumeSerialNumber,
        index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

pub(crate) fn open_locked(path: &Path) -> Result<File, Error> {
    if !clean_path(path)
        || std::fs::symlink_metadata(path)
            .map_err(|_| rejected())?
            .file_attributes()
            & 0x400
            != 0
    {
        return Err(rejected());
    }
    let name = wide(path.as_os_str());
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            0x80000000,
            FILE_SHARE_READ,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err(rejected());
    }
    let file = unsafe { File::from_raw_handle(handle) };
    if identity(&file)?.size == 0 {
        return Err(rejected());
    }
    Ok(file)
}

pub(crate) fn lock_directory(path: &Path) -> Result<File, Error> {
    let name = wide(path.as_os_str());
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err(rejected());
    }
    let file = unsafe { File::from_raw_handle(handle) };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & (0x10 | 0x400) != 0x10
    {
        return Err(rejected());
    }
    Ok(file)
}

/// Exclusive process-wide lease: a parent crash releases the handle, while a
/// live reusable session prevents another parent from treating its stage as
/// abandoned.
pub(crate) fn lock_reusable_root(root: &Path) -> Result<File, Error> {
    reparse_free(root)?;
    let path = root.join(".recalldesk-minilm-reuse.lock");
    let name = wide(path.as_os_str());
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            0xc0000000,
            0,
            ptr::null(),
            4,
            FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err(Error::ResourceExhausted);
    }
    let file = unsafe { File::from_raw_handle(handle) };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if !file.metadata().map_err(|_| rejected())?.is_file()
        || unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & 0x400 != 0
        || info.nNumberOfLinks != 1
    {
        return Err(rejected());
    }
    Ok(file)
}

pub(crate) struct ReusableStageLocks {
    stage: PathBuf,
    directory: File,
    directory_identity: DirectoryIdentity,
    model: File,
    model_identity: Identity,
    authorization_state: Option<(File, Identity)>,
}

impl ReusableStageLocks {
    pub(crate) fn verify(&self) -> Result<(), Error> {
        reparse_free(&self.stage)?;
        let current_directory = lock_directory(&self.stage)?;
        if directory_identity(&self.directory)? != self.directory_identity
            || directory_identity(&current_directory)? != self.directory_identity
        {
            return Err(rejected());
        }
        let model_path = self.stage.join("model.onnx");
        let current_model = open_locked(&model_path)?;
        if identity(&self.model)? != self.model_identity
            || identity(&current_model)? != self.model_identity
        {
            return Err(rejected());
        }
        if let Some((authorization, expected)) = &self.authorization_state {
            let current = open_locked(&self.stage.join(".recalldesk-authorization"))?;
            if identity(authorization)? != *expected || identity(&current)? != *expected {
                return Err(rejected());
            }
        }
        Ok(())
    }

    pub(crate) fn bind_authorization_state(&mut self) -> Result<(), Error> {
        let authorization = open_locked(&self.stage.join(".recalldesk-authorization"))?;
        let authorization_identity = identity(&authorization)?;
        self.authorization_state = Some((authorization, authorization_identity));
        self.verify()
    }

    pub(crate) fn verify_authorized(&self) -> Result<(), Error> {
        if self.authorization_state.is_none() {
            return Err(rejected());
        }
        self.verify()
    }

    #[cfg(test)]
    pub(crate) fn invalidate_for_test(&mut self) {
        self.model_identity.size = self.model_identity.size.saturating_add(1);
    }
}

pub(crate) fn lock_reusable_stage(stage: &Path) -> Result<ReusableStageLocks, Error> {
    reparse_free(stage)?;
    let directory = lock_directory(stage)?;
    let directory_identity = directory_identity(&directory)?;
    let model = open_locked(&stage.join("model.onnx"))?;
    let model_identity = identity(&model)?;
    let locks = ReusableStageLocks {
        stage: stage.to_owned(),
        directory,
        directory_identity,
        model,
        model_identity,
        authorization_state: None,
    };
    locks.verify()?;
    Ok(locks)
}

fn verify_inventory(directory: &Path) -> Result<(), Error> {
    let mut found_core = false;
    let mut found_helper = false;
    for entry in std::fs::read_dir(directory).map_err(|_| rejected())? {
        let entry = entry.map_err(|_| rejected())?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(rejected)?;
        if name == CORE.0 && !found_core {
            found_core = true;
        } else if name == HELPER.0 && !found_helper {
            found_helper = true;
        } else {
            return Err(rejected());
        }
    }
    if found_core && found_helper {
        Ok(())
    } else {
        Err(rejected())
    }
}

/// Parent-owned locks protect replaceable directories and DLLs through worker cleanup.
pub(crate) struct PreparedRuntime {
    _directories: Vec<File>,
    _artifacts: [File; 2],
}
pub(crate) fn prepare_parent(cancellation: &Cancellation) -> Result<PreparedRuntime, Error> {
    cancellation.check()?;
    let directory = source_directory()?;
    reparse_free(&directory)?;
    let system = system32()?;
    reparse_free(&system)?;
    let mut directories = Vec::new();
    let mut prefix = PathBuf::new();
    for component in directory.components() {
        prefix.push(component.as_os_str());
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        directories.push(lock_directory(&prefix)?);
    }
    reparse_free(&directory)?;
    verify_inventory(&directory)?;
    let (core, _) = verify_file_with_cancel(
        &directory.join(CORE.0),
        (CORE.1, CORE.2),
        Some(cancellation),
    )?;
    let (helper, _) = verify_file_with_cancel(
        &directory.join(HELPER.0),
        (HELPER.1, HELPER.2),
        Some(cancellation),
    )?;
    machine_amd64(&core)?;
    machine_amd64(&helper)?;
    verify_authenticode(&directory.join(CORE.0))?;
    verify_authenticode(&directory.join(HELPER.0))?;
    reparse_free(&directory)?;
    verify_inventory(&directory)?;
    cancellation.check()?;
    Ok(PreparedRuntime {
        _directories: directories,
        _artifacts: [core, helper],
    })
}

fn verify_file(path: &Path, expected: (u64, &str)) -> Result<(File, Identity), Error> {
    verify_file_with_cancel(path, expected, None)
}

fn verify_file_with_audit(
    path: &Path,
    expected: (u64, &str),
    timings: Option<&mut AuditTimings>,
    cng_hash: bool,
) -> Result<(File, Identity), Error> {
    verify_file_inner(path, expected, None, timings, cng_hash)
}

fn verify_file_with_cancel(
    path: &Path,
    expected: (u64, &str),
    cancellation: Option<&Cancellation>,
) -> Result<(File, Identity), Error> {
    verify_file_inner(path, expected, cancellation, None, false)
}

fn verify_file_inner(
    path: &Path,
    expected: (u64, &str),
    cancellation: Option<&Cancellation>,
    mut timings: Option<&mut AuditTimings>,
    cng_hash: bool,
) -> Result<(File, Identity), Error> {
    let identity_started = timings.as_ref().map(|_| std::time::Instant::now());
    let mut file = open_locked(path)?;
    let before = identity(&file)?;
    if let (Some(t), Some(identity_started)) = (timings.as_deref_mut(), identity_started) {
        t.identity = t.identity.saturating_add(
            identity_started
                .elapsed()
                .as_nanos()
                .min(u128::from(u64::MAX)) as u64,
        );
    }
    if before.size != expected.0 {
        return Err(rejected());
    }
    let hash_started = timings.as_ref().map(|_| std::time::Instant::now());
    let digest = if cng_hash {
        hash_file_cng(&mut file)?
    } else {
        let mut hash = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            if let Some(cancellation) = cancellation {
                cancellation.check()?;
            }
            let count = file.read(&mut buffer).map_err(|_| rejected())?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        hash.finalize().into()
    };
    if let (Some(t), Some(hash_started)) = (timings.as_deref_mut(), hash_started) {
        t.hash = t
            .hash
            .saturating_add(hash_started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
    }
    if let Some(cancellation) = cancellation {
        cancellation.check()?;
    }
    let identity_started = timings.as_ref().map(|_| std::time::Instant::now());
    let unchanged = identity(&file)? == before;
    if let (Some(t), Some(identity_started)) = (timings.as_deref_mut(), identity_started) {
        t.identity = t.identity.saturating_add(
            identity_started
                .elapsed()
                .as_nanos()
                .min(u128::from(u64::MAX)) as u64,
        );
    }
    if hex(&digest) != expected.1 || !unchanged {
        return Err(rejected());
    }
    let identity_started = timings.as_ref().map(|_| std::time::Instant::now());
    let reopened = open_locked(path)?;
    let unchanged = identity(&reopened)? == before;
    if let (Some(t), Some(identity_started)) = (timings, identity_started) {
        t.identity = t.identity.saturating_add(
            identity_started
                .elapsed()
                .as_nanos()
                .min(u128::from(u64::MAX)) as u64,
        );
    }
    if !unchanged {
        return Err(rejected());
    }
    Ok((file, before))
}

// Windows CNG is already a platform dependency. Streaming keeps the same
// bounded read and exact-byte comparison as the original per-request SHA-256.
fn hash_file_cng(file: &mut File) -> Result<[u8; 32], Error> {
    struct Algorithm(BCRYPT_ALG_HANDLE);
    impl Drop for Algorithm {
        fn drop(&mut self) {
            unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
        }
    }
    struct Hash(BCRYPT_HASH_HANDLE);
    impl Drop for Hash {
        fn drop(&mut self) {
            unsafe { BCryptDestroyHash(self.0) };
        }
    }
    let mut algorithm = ptr::null_mut();
    let opened = unsafe {
        BCryptOpenAlgorithmProvider(&mut algorithm, BCRYPT_SHA256_ALGORITHM, ptr::null(), 0)
    };
    if algorithm.is_null() {
        return Err(rejected());
    }
    let algorithm = Algorithm(algorithm);
    if opened != 0 {
        return Err(rejected());
    }
    let mut object_len = 0u32;
    let mut returned = 0u32;
    if unsafe {
        BCryptGetProperty(
            algorithm.0,
            BCRYPT_OBJECT_LENGTH,
            (&mut object_len as *mut u32).cast(),
            4,
            &mut returned,
            0,
        )
    } != 0
        || returned != 4
        || !(1..=4096).contains(&object_len)
    {
        return Err(rejected());
    }
    let mut object = vec![0u8; object_len as usize];
    let mut hash = ptr::null_mut();
    let created = unsafe {
        BCryptCreateHash(
            algorithm.0,
            &mut hash,
            object.as_mut_ptr(),
            object_len,
            ptr::null(),
            0,
            0,
        )
    };
    if hash.is_null() {
        return Err(rejected());
    }
    let hash = Hash(hash);
    if created != 0 {
        return Err(rejected());
    }
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|_| rejected())?;
        if count == 0 {
            break;
        }
        if unsafe { BCryptHashData(hash.0, buffer.as_ptr(), count as u32, 0) } != 0 {
            return Err(rejected());
        }
    }
    let mut digest = [0u8; 32];
    if unsafe { BCryptFinishHash(hash.0, digest.as_mut_ptr(), digest.len() as u32, 0) } != 0 {
        return Err(rejected());
    }
    Ok(digest)
}

fn machine_amd64(file: &File) -> Result<(), Error> {
    use std::os::windows::fs::FileExt;
    let mut bytes = [0u8; 4096];
    if file.seek_read(&mut bytes, 0).map_err(|_| rejected())? < 256 || &bytes[..2] != b"MZ" {
        return Err(rejected());
    }
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().map_err(|_| rejected())?) as usize;
    if pe + 26 > bytes.len()
        || &bytes[pe..pe + 4] != b"PE\0\0"
        || u16::from_le_bytes([bytes[pe + 4], bytes[pe + 5]]) != 0x8664
        || u16::from_le_bytes([bytes[pe + 24], bytes[pe + 25]]) != 0x20b
    {
        return Err(rejected());
    }
    Ok(())
}

fn module_path(module: HMODULE) -> Result<PathBuf, Error> {
    let mut buffer = vec![0u16; 32768];
    let len =
        unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(rejected());
    }
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len])))
}

fn system32() -> Result<PathBuf, Error> {
    let mut buffer = vec![0u16; 32768];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(rejected());
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len]));
    Ok(path)
}

fn same_path(a: &Path, b: &Path) -> bool {
    fn normalized(path: &Path) -> String {
        let value = path.to_string_lossy();
        value
            .strip_prefix(r"\\?\")
            .unwrap_or(&value)
            .replace('/', "\\")
            .to_ascii_lowercase()
    }
    normalized(a) == normalized(b)
}

#[derive(Debug, PartialEq, Eq)]
enum ModuleOrigin {
    PackageCore,
    PackageHelper,
    System,
    Worker,
}
fn module_origin(
    path: &Path,
    package: &Path,
    system: &Path,
    worker: &Path,
) -> Result<ModuleOrigin, Error> {
    if same_path(path, worker) {
        return Ok(ModuleOrigin::Worker);
    }
    let parent = path.parent().ok_or_else(rejected)?;
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(rejected)?;
    if same_path(parent, package) {
        if name.eq_ignore_ascii_case(CORE.0) {
            Ok(ModuleOrigin::PackageCore)
        } else if name.eq_ignore_ascii_case(HELPER.0) {
            Ok(ModuleOrigin::PackageHelper)
        } else {
            Err(rejected())
        }
    } else if same_path(parent, system) {
        Ok(ModuleOrigin::System)
    } else {
        Err(rejected())
    }
}

fn require_runtime_version(version: &str, api_available: bool) -> Result<(), Error> {
    if version == "1.31.0" && ort::sys::ORT_API_VERSION == 31 && api_available {
        Ok(())
    } else {
        Err(Error::IncompatibleModel)
    }
}

fn verify_authenticode(path: &Path) -> Result<(), Error> {
    let file = open_locked(path)?;
    let name = wide(path.as_os_str());
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: name.as_ptr(),
        hFile: file.as_raw_handle(),
        pgKnownSubject: ptr::null_mut(),
    };
    let mut data: WINTRUST_DATA = unsafe { std::mem::zeroed() };
    data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous.pFile = &mut info;
    data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    if unsafe { WinVerifyTrustEx(ptr::null_mut(), &mut action, &mut data) } != 0 {
        return Err(rejected());
    }
    Ok(())
}

fn audit_modules(
    package: &Path,
    system: &Path,
    worker: &Path,
    package_ids: Option<(&Identity, &Identity)>,
    mut timings: Option<&mut AuditTimings>,
) -> Result<(), Error> {
    let mut modules = [ptr::null_mut(); 512];
    let mut needed = 0u32;
    let enumeration_started = timings.as_ref().map(|_| std::time::Instant::now());
    if unsafe {
        EnumProcessModules(
            GetCurrentProcess(),
            modules.as_mut_ptr(),
            std::mem::size_of_val(&modules) as u32,
            &mut needed,
        )
    } == 0
        || needed as usize > std::mem::size_of_val(&modules)
    {
        return Err(rejected());
    }
    if let (Some(t), Some(enumeration_started)) = (timings.as_deref_mut(), enumeration_started) {
        t.enumeration = t.enumeration.saturating_add(
            enumeration_started
                .elapsed()
                .as_nanos()
                .min(u128::from(u64::MAX)) as u64,
        );
    }
    for module in modules
        .iter()
        .take(needed as usize / std::mem::size_of::<HMODULE>())
    {
        let path_started = timings.as_ref().map(|_| std::time::Instant::now());
        let canonical = module_path(*module)?;
        if let (Some(t), Some(path_started)) = (timings.as_deref_mut(), path_started) {
            t.enumeration = t
                .enumeration
                .saturating_add(path_started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
        }
        // Reparse-free ancestry is checked and held by the parent broker.
        let name = canonical
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(rejected)?;
        match module_origin(&canonical, package, system, worker)? {
            ModuleOrigin::Worker => {}
            ModuleOrigin::PackageCore | ModuleOrigin::PackageHelper => {
                let (core_id, helper_id) = package_ids.ok_or_else(rejected)?;
                let expected = if name.eq_ignore_ascii_case(CORE.0) {
                    core_id
                } else {
                    helper_id
                };
                let identity_started = timings.as_ref().map(|_| std::time::Instant::now());
                let module_file = open_locked(&canonical)?;
                let unchanged = &identity(&module_file)? == expected;
                if let (Some(t), Some(identity_started)) =
                    (timings.as_deref_mut(), identity_started)
                {
                    t.identity = t.identity.saturating_add(
                        identity_started
                            .elapsed()
                            .as_nanos()
                            .min(u128::from(u64::MAX)) as u64,
                    );
                }
                if !unchanged {
                    return Err(rejected());
                }
                let auth_started = timings.as_ref().map(|_| std::time::Instant::now());
                verify_authenticode(&canonical)?;
                if let (Some(t), Some(auth_started)) = (timings.as_deref_mut(), auth_started) {
                    t.authenticode = t.authenticode.saturating_add(
                        auth_started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
                    );
                }
            }
            ModuleOrigin::System => {
                if [
                    "msvcp140.dll",
                    "msvcp140_1.dll",
                    "vcruntime140.dll",
                    "vcruntime140_1.dll",
                ]
                .iter()
                .any(|n| name.eq_ignore_ascii_case(n))
                {
                    let auth_started = timings.as_ref().map(|_| std::time::Instant::now());
                    verify_authenticode(&canonical)?;
                    if let (Some(t), Some(auth_started)) = (timings.as_deref_mut(), auth_started) {
                        t.authenticode = t.authenticode.saturating_add(
                            auth_started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

struct Library(HMODULE);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::FreeLibrary(self.0);
        }
    }
}
fn load(path: &Path) -> Result<Library, Error> {
    let wide = wide(path.as_os_str());
    let handle = unsafe {
        LoadLibraryExW(
            wide.as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if handle.is_null() {
        Err(rejected())
    } else {
        Ok(Library(handle))
    }
}

/// Initializes the exact ORT 1.31 API and creates/releases one environment.
/// No model, session, or execution provider is created.
pub(crate) fn initialize() -> Result<(), Error> {
    let directory = source_directory()?;
    // The parent verified and locked this exact directory before launch.
    let package = directory;
    verify_inventory(&package)?;
    let core_path = package.join(CORE.0);
    let helper_path = package.join(HELPER.0);
    let (core_file, core_id) = verify_file(&core_path, (CORE.1, CORE.2))?;
    let (helper_file, helper_id) = verify_file(&helper_path, (HELPER.1, HELPER.2))?;
    machine_amd64(&core_file)?;
    machine_amd64(&helper_file)?;
    verify_authenticode(&core_path)?;
    verify_authenticode(&helper_path)?;
    let system = system32()?;
    let worker = std::env::current_exe().map_err(|_| rejected())?;
    audit_modules(&package, &system, &worker, None, None)?;
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } == 0 {
        return Err(rejected());
    }
    let wide_dir = wide(package.as_os_str());
    let cookie = unsafe { AddDllDirectory(wide_dir.as_ptr()) };
    if cookie.is_null() {
        return Err(rejected());
    }
    struct DirectoryCookie(*mut std::ffi::c_void);
    impl Drop for DirectoryCookie {
        fn drop(&mut self) {
            unsafe {
                RemoveDllDirectory(self.0);
            }
        }
    }
    let _cookie = DirectoryCookie(cookie);
    verify_inventory(&package)?;
    // Locked handles deny writes and rename/delete while the loader resolves paths.
    if identity(&core_file)? != core_id
        || identity(&helper_file)? != helper_id
        || identity(&open_locked(&core_path)?)? != core_id
        || identity(&open_locked(&helper_path)?)? != helper_id
    {
        return Err(rejected());
    }
    let _helper = load(&helper_path)?;
    verify_inventory(&package)?;
    let core = load(&core_path)?;
    if identity(&open_locked(&module_path(core.0)?)?)? != core_id {
        return Err(rejected());
    }
    audit_modules(
        &package,
        &system,
        &worker,
        Some((&core_id, &helper_id)),
        None,
    )?;
    verify_inventory(&package)?;
    let get_base =
        unsafe { GetProcAddress(core.0, c"OrtGetApiBase".as_ptr().cast()) }.ok_or_else(rejected)?;
    let get_base: unsafe extern "system" fn() -> *const ort::sys::OrtApiBase =
        unsafe { std::mem::transmute(get_base) };
    let base = unsafe { get_base().as_ref() }.ok_or_else(rejected)?;
    let version_ptr = unsafe { (base.GetVersionString)() };
    if version_ptr.is_null() {
        return Err(Error::IncompatibleModel);
    }
    let version = unsafe { CStr::from_ptr(version_ptr) }
        .to_str()
        .map_err(|_| rejected())?;
    let api = unsafe { (base.GetApi)(ort::sys::ORT_API_VERSION).as_ref() };
    require_runtime_version(version, api.is_some())?;
    let api = api.ok_or(Error::IncompatibleModel)?;
    let mut env = ptr::null_mut();
    let status = unsafe {
        (api.CreateEnv)(
            ort::sys::OrtLoggingLevel::ORT_LOGGING_LEVEL_ERROR,
            c"RecallDesk".as_ptr(),
            &mut env,
        )
    };
    if !status.0.is_null() {
        unsafe {
            (api.ReleaseStatus)(status.0);
        }
        return Err(rejected());
    }
    if env.is_null() {
        return Err(rejected());
    }
    unsafe {
        (api.ReleaseEnv)(env);
    }
    audit_modules(
        &package,
        &system,
        &worker,
        Some((&core_id, &helper_id)),
        None,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reusable_cng_hash_matches_sha2_across_read_boundaries() {
        let path =
            std::env::temp_dir().join(format!("recalldesk-cng-boundaries-{}", std::process::id()));
        for len in [0, 1, 65535, 65536, 65537, 2_000_003] {
            let bytes: Vec<u8> = (0..len).map(|index| (index % 251) as u8).collect();
            std::fs::write(&path, &bytes).unwrap();
            let mut file = File::open(&path).unwrap();
            let expected: [u8; 32] = Sha256::digest(&bytes).into();
            assert_eq!(hash_file_cng(&mut file).unwrap(), expected);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reusable_cng_hash_rejects_read_errors() {
        let path =
            std::env::temp_dir().join(format!("recalldesk-cng-read-error-{}", std::process::id()));
        std::fs::write(&path, b"unreadable through this handle").unwrap();
        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert!(hash_file_cng(&mut file).is_err());
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reusable_fast_audit_rejects_same_size_tampering_and_identity_change() {
        let path =
            std::env::temp_dir().join(format!("recalldesk-cng-adversarial-{}", std::process::id()));
        let alternate = path.with_extension("link");
        let original = vec![0x51; 131_073];
        std::fs::write(&path, &original).unwrap();
        let expected = hex(&Sha256::digest(&original));
        let (locked, _) =
            verify_file_with_audit(&path, (original.len() as u64, &expected), None, true).unwrap();
        assert!(std::fs::write(&path, vec![0x52; original.len()]).is_err());
        drop(locked);
        std::fs::write(&path, vec![0x52; original.len()]).unwrap();
        assert!(
            verify_file_with_audit(&path, (original.len() as u64, &expected), None, true,).is_err()
        );
        std::fs::write(&path, &original).unwrap();
        std::fs::hard_link(&path, &alternate).unwrap();
        assert!(
            verify_file_with_audit(&path, (original.len() as u64, &expected), None, true,).is_err()
        );
        std::fs::remove_file(alternate).unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reusable_module_audit_rejects_an_unexpected_loaded_dll() {
        let package = source_directory().unwrap();
        let system = system32().unwrap();
        let worker = std::env::current_exe().unwrap();
        audit_modules(&package, &system, &worker, None, None).unwrap();
        let fixture = std::env::temp_dir().join(format!(
            "recalldesk-unexpected-module-{}",
            std::process::id()
        ));
        std::fs::create_dir(&fixture).unwrap();
        let foreign = fixture.join("rd-unexpected.dll");
        std::fs::copy(system.join("version.dll"), &foreign).unwrap();
        let library = load(&foreign).unwrap();
        assert!(audit_modules(&package, &system, &worker, None, None).is_err());
        drop(library);
        std::fs::remove_file(foreign).unwrap();
        std::fs::remove_dir(fixture).unwrap();
    }
    #[test]
    fn unsafe_paths_and_missing_artifacts_fail_closed() {
        assert!(!clean_path(Path::new("onnxruntime.dll")));
        assert!(!clean_path(Path::new("C:\\a\\..\\onnxruntime.dll")));
        let temp = std::env::temp_dir().join("recalldesk-missing-native-artifact");
        assert!(verify_file(&temp, (CORE.1, CORE.2)).is_err());
    }
    #[test]
    fn exact_size_hash_and_machine_are_required() {
        let temp =
            std::env::temp_dir().join(format!("recalldesk-native-loader-{}", std::process::id()));
        std::fs::write(&temp, b"MZbad").unwrap();
        assert!(verify_file(&temp, (CORE.1, CORE.2)).is_err());
        let (file, _) = verify_file(&temp, (5, &hex(&Sha256::digest(b"MZbad")))).unwrap();
        assert!(machine_amd64(&file).is_err());
        drop(file);
        std::fs::remove_file(temp).unwrap();
    }
    #[test]
    fn release_profile_denies_native_loading() {
        if !allowed_profile() {
            assert!(matches!(
                source_directory(),
                Err(Error::WorkerTrustRejected)
            ));
        }
    }
    #[test]
    fn opened_artifact_cannot_be_replaced_and_hardlinks_are_rejected() {
        let path =
            std::env::temp_dir().join(format!("recalldesk-native-lock-{}", std::process::id()));
        let alternate = path.with_extension("link");
        let bytes = b"locked fixture";
        std::fs::write(&path, bytes).unwrap();
        let digest = hex(&Sha256::digest(bytes));
        let (locked, _) = verify_file(&path, (bytes.len() as u64, &digest)).unwrap();
        assert!(std::fs::write(&path, b"replacement").is_err());
        assert!(std::fs::rename(&path, &alternate).is_err());
        drop(locked);
        std::fs::hard_link(&path, &alternate).unwrap();
        assert!(verify_file(&path, (bytes.len() as u64, &digest)).is_err());
        std::fs::remove_file(&alternate).unwrap();
        std::fs::remove_file(&path).unwrap();
    }
    #[test]
    fn module_origin_rejects_dependency_substitution() {
        let package = Path::new("C:\\pinned\\cpu");
        let system = Path::new("C:\\Windows\\System32");
        let worker = Path::new("C:\\worker\\recalldesk-inference-worker.exe");
        assert_eq!(
            module_origin(&package.join(CORE.0), package, system, worker).ok(),
            Some(ModuleOrigin::PackageCore)
        );
        assert_eq!(
            module_origin(&package.join(HELPER.0), package, system, worker).ok(),
            Some(ModuleOrigin::PackageHelper)
        );
        assert!(
            module_origin(
                Path::new("C:\\worker\\MSVCP140.dll"),
                package,
                system,
                worker
            )
            .is_err()
        );
        assert!(
            module_origin(
                Path::new("C:\\pinned\\cpu\\onnxruntime_providers_cuda.dll"),
                package,
                system,
                worker
            )
            .is_err()
        );
        assert_eq!(
            module_origin(&system.join("MSVCP140.dll"), package, system, worker).ok(),
            Some(ModuleOrigin::System)
        );
    }
    #[test]
    fn incompatible_versions_and_missing_api_are_denied() {
        assert_eq!(require_runtime_version("1.31.0", true), Ok(()));
        assert_eq!(
            require_runtime_version("1.30.0", true),
            Err(Error::IncompatibleModel)
        );
        assert_eq!(
            require_runtime_version("1.31.1", true),
            Err(Error::IncompatibleModel)
        );
        assert_eq!(
            require_runtime_version("1.31.0", false),
            Err(Error::IncompatibleModel)
        );
    }
}
