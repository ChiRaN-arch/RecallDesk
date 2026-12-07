// D.2.2.A isolated reference. Reuses containment/loader, never embedding implementation.
use recalldesk_inference::{Cancellation, Error};
pub use recalldesk_worker::{CleanupOutcome, WorkerError};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::Path,
    time::Duration,
};
#[allow(dead_code)]
#[path = "../../src/native_loader.rs"]
mod native_loader;
#[allow(dead_code)]
#[path = "../../src/phase_timing.rs"]
mod phase_timing;
#[allow(dead_code)]
#[path = "../../../recalldesk-worker/src/supervisor.rs"]
mod supervisor;
mod trust;
#[allow(dead_code)]
#[path = "../../../recalldesk-worker/src/windows/mod.rs"]
mod windows;

const MAX: usize = 256 * 1024;
const MEMORY: u64 = 256 * 1024 * 1024;
const MODEL_SHA: &str = "b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21";
const INPUT_BYTES: usize = 3 * 128 * 8;
const OUTPUT_BYTES: usize = 128 * 384 * 4;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn frame_write(writer: &mut dyn Write, bytes: &[u8]) -> std::io::Result<()> {
    if bytes.len() > MAX {
        return Err(std::io::Error::other("reference frame too large"));
    }
    writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
    writer.write_all(bytes)?;
    writer.flush()
}
fn frame_read(reader: &mut dyn Read) -> std::io::Result<Vec<u8>> {
    let mut header = [0; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header) as usize;
    if length > MAX {
        return Err(std::io::Error::other("reference frame too large"));
    }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}
struct Protocol;
impl supervisor::WorkerProtocol for Protocol {
    type Error = std::io::Error;
    fn write_request(&self, writer: &mut dyn Write, bytes: &[u8], _: usize) -> std::io::Result<()> {
        frame_write(writer, bytes)
    }
    fn read_response(&self, reader: &mut dyn Read, _: usize) -> std::io::Result<Vec<u8>> {
        frame_read(reader)
    }
    fn is_disconnect(&self, error: &Self::Error) -> bool {
        matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe
        )
    }
}
struct NeverCancel;
impl supervisor::CancellationToken for NeverCancel {
    fn is_cancelled(&self) -> bool {
        false
    }
}

fn verified_model(path: &Path) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect();
    if bytes.len() != 23_046_789 || digest != MODEL_SHA {
        return Err("reference model identity rejected".into());
    }
    Ok(bytes)
}
fn valid_leaf(value: &str) -> bool {
    value
        .strip_prefix("recalldesk-reference-")
        .is_some_and(|rest| {
            !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit() || c == b'-')
        })
}
fn validate_input(request: &[u8]) -> Result<[Vec<i64>; 3]> {
    if request.len() != INPUT_BYTES {
        return Err("reference input size".into());
    }
    let values = request
        .as_chunks::<{ 128 * 8 }>()
        .0
        .iter()
        .map(|part| {
            part.as_chunks::<8>()
                .0
                .iter()
                .map(|v| i64::from_le_bytes(*v))
                .collect()
        })
        .collect::<Vec<Vec<i64>>>();
    let [ids, mask, types]: [Vec<i64>; 3] =
        values.try_into().map_err(|_| "reference tensor count")?;
    let active = mask.iter().take_while(|&&v| v == 1).count();
    if active < 2
        || mask[active..].iter().any(|&v| v != 0)
        || ids.iter().any(|&v| !(0..30_522).contains(&v))
        || types.iter().any(|&v| v != 0)
        || ids[0] != 101
        || ids[active - 1] != 102
        || ids[active..].iter().any(|&v| v != 0)
    {
        return Err("reference tensor contract".into());
    }
    Ok([ids, mask, types])
}

fn child(leaf: &str) -> Result<()> {
    require_contained_child()?;
    if !valid_leaf(leaf) {
        return Err("reference stage name".into());
    }
    let request = frame_read(&mut std::io::stdin().lock())?;
    let path = std::env::current_exe()?
        .parent()
        .ok_or("reference executable parent")?
        .join(leaf)
        .join("model.onnx");
    if request == b"read-denial" {
        if std::fs::read(path.with_file_name("read-control"))? != b"reference-read-control-v1" {
            return Err("reference denial positive control".into());
        }
        match std::fs::read(&path) {
            Err(error) if error.raw_os_error() == Some(5) => {
                frame_write(&mut std::io::stdout().lock(), b"control-ok:model-denied:5")?;
                return Ok(());
            }
            _ => return Err("reference model unexpectedly readable without SID grant".into()),
        }
    }
    let [ids, mask, types] = validate_input(&request)?;
    native_loader::initialize().map_err(|e| format!("reference runtime init: {e:?}"))?;
    let model = verified_model(&path)?;
    // Independent session invocation: no minilm_tensor, worker inference or Rust pooling call.
    let environment =
        ort::init_from(native_loader::pinned_runtime_path().map_err(|e| format!("{e:?}"))?)?
            .with_telemetry(false)
            .build()?;
    let mut session = ort::session::Session::builder(&environment)?
        .with_execution_providers([ort::ep::CPU::default().build()])?
        .with_intra_threads(1)?
        .with_parallel_execution(false)?
        .with_optimization_level(ort::session::builder::GraphOptimizationLevel::Disable)?
        .with_memory_pattern(false)?
        .commit_from_memory(&model)?;
    let ids = ort::value::Tensor::from_array(([1usize, 128], ids))?;
    let mask = ort::value::Tensor::from_array(([1usize, 128], mask))?;
    let types = ort::value::Tensor::from_array(([1usize, 128], types))?;
    let output = session.run(
        ort::inputs!["input_ids" => &ids, "attention_mask" => &mask, "token_type_ids" => &types],
    )?;
    let (shape, values) = output["last_hidden_state"].try_extract_tensor::<f32>()?;
    if shape.as_ref() != [1, 128, 384]
        || values.len() != 128 * 384
        || values.iter().any(|v| !v.is_finite())
    {
        return Err("reference output contract".into());
    }
    let bytes = values
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<_>>();
    native_loader::audit_after_execution().map_err(|e| format!("reference module audit: {e:?}"))?;
    frame_write(&mut std::io::stdout().lock(), &bytes)?;
    Ok(())
}

fn require_contained_child() -> Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{Security::*, System::Threading::*};
    let mut raw = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err("reference child token unavailable".into());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut container = 0u32;
    let mut returned = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenIsAppContainer,
            (&mut container as *mut u32).cast(),
            4,
            &mut returned,
        )
    } == 0
        || container != 1
    {
        return Err("reference child requires AppContainer; no uncontained execution".into());
    }
    use windows_sys::Win32::System::JobObjects::*;
    let mut policy: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&mut policy as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&policy) as u32,
            std::ptr::null_mut(),
        )
    } == 0
        || policy.ProcessMemoryLimit != MEMORY as usize
        || policy.JobMemoryLimit != MEMORY as usize
        || policy.BasicLimitInformation.ActiveProcessLimit != 1
    {
        return Err("reference child Job Object limits rejected".into());
    }
    let flags = policy.BasicLimitInformation.LimitFlags;
    let required = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_JOB_MEMORY;
    if flags & required != required
        || flags & (JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK) != 0
    {
        return Err("reference child job containment rejected".into());
    }
    Ok(())
}

fn acl(path: &Path, sid: &str, grant: bool) -> Result<()> {
    if !sid.starts_with("S-1-15-2-")
        || !sid
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'-' || b == b'S')
    {
        return Err("reference AppContainer SID".into());
    }
    let status = if grant {
        std::process::Command::new("icacls.exe")
            .arg(path)
            .args(["/grant", &format!("*{sid}:R")])
            .output()?
    } else {
        std::process::Command::new("icacls.exe")
            .arg(path)
            .args(["/remove:g", &format!("*{sid}")])
            .output()?
    };
    if !status.status.success() {
        return Err("reference model ACL operation failed".into());
    }
    Ok(())
}

fn parent() -> Result<()> {
    let cancellation = Cancellation::default();
    let _runtime = native_loader::prepare_parent(&cancellation)
        .map_err(|e| format!("reference parent runtime: {e:?}"))?;
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or("workspace")?;
    let model = verified_model(&workspace.join("target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2/onnx/model_quint8_avx2.onnx"))?;
    let mut stdin = std::io::stdin().lock();
    for sequence in 0..24 {
        let request = frame_read(&mut stdin)?;
        validate_input(&request)?;
        let leaf = format!("recalldesk-reference-{}-{sequence}", std::process::id());
        let stage = workspace.join("target/debug/examples").join(&leaf);
        std::fs::create_dir(&stage)?; // Never adopt existing storage.
        let canonical = stage.canonicalize()?;
        let expected_parent = workspace.join("target/debug/examples").canonicalize()?;
        if canonical.parent() != Some(expected_parent.as_path()) {
            return Err("reference stage containment".into());
        }
        let path = stage.join("model.onnx");
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?
            .write_all(&model)?;
        if sequence == 0 {
            denial_probe(&leaf, &path)?;
        }
        let worker = supervisor::OwnedWorker::launch_debug(
            trust::VerifiedWorker::reference_debug()
                .map_err(|e| format!("reference trust: {e:?}"))?,
            &["--reference-child".into(), leaf.into()],
            MEMORY,
        );
        let mut worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                return Err(format!("reference launch failed; stage retained: {error:?}").into());
            }
        };
        let sid = worker.appcontainer_sid().to_owned();
        let outcome = (|| -> Result<Vec<u8>> {
            acl(&path, &sid, true)?;
            worker
                .exchange(
                    request,
                    supervisor::TransportLimits {
                        max_request_bytes: MAX,
                        max_response_bytes: MAX,
                    },
                    &NeverCancel,
                    Duration::from_secs(60),
                    Protocol,
                )
                .map_err(|e| format!("reference exchange: {e:?}").into())
        })();
        let reaped = worker.shutdown().is_confirmed();
        if !reaped {
            return Err("reference cleanup unconfirmed; stage quarantined".into());
        }
        acl(&path, &sid, false)?;
        std::fs::remove_file(&path)?;
        std::fs::remove_dir(&canonical)?; // Exact verified, owned synthetic stage only.
        let bytes = outcome?;
        if bytes.len() != OUTPUT_BYTES {
            return Err("reference response size".into());
        }
        eprintln!(
            "reference sample {}: AppContainer={sid}; memory={MEMORY}; revoked; reaped; stage removed",
            sequence + 1
        );
        frame_write(&mut std::io::stdout().lock(), &bytes)?;
    }
    let mut extra = [0; 1];
    if stdin.read(&mut extra)? != 0 {
        return Err("reference sample cap".into());
    }
    Ok(())
}

fn denial_probe(leaf: &str, model: &Path) -> Result<()> {
    let control = model.with_file_name("read-control");
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&control)?
        .write_all(b"reference-read-control-v1")?;
    let mut worker = supervisor::OwnedWorker::launch_debug(
        trust::VerifiedWorker::reference_debug()
            .map_err(|e| format!("reference probe trust: {e:?}"))?,
        &["--reference-child".into(), leaf.into()],
        MEMORY,
    )
    .map_err(|e| format!("reference probe launch: {e:?}"))?;
    let sid = worker.appcontainer_sid().to_owned();
    let outcome = (|| -> Result<Vec<u8>> {
        acl(&control, &sid, true)?;
        worker
            .exchange(
                b"read-denial".to_vec(),
                supervisor::TransportLimits {
                    max_request_bytes: MAX,
                    max_response_bytes: MAX,
                },
                &NeverCancel,
                Duration::from_secs(15),
                Protocol,
            )
            .map_err(|e| format!("reference denial probe: {e:?}").into())
    })();
    if !worker.shutdown().is_confirmed() {
        return Err("reference probe cleanup unconfirmed; stage quarantined".into());
    }
    acl(&control, &sid, false)?;
    std::fs::remove_file(&control)?;
    if outcome? != b"control-ok:model-denied:5" {
        return Err("reference denial probe failed".into());
    }
    eprintln!(
        "reference denial: same-directory positive control passed; model access denied:5; AppContainer={sid}; revoked; reaped"
    );
    Ok(())
}

fn main() {
    let result = (|| -> Result<()> {
        if !cfg!(debug_assertions)
            || option_env!("RECALLDESK_INFERENCE_BUILD_PROFILE") != Some("debug")
            || !std::is_x86_feature_detected!("avx2")
        {
            return Err("reference requires Windows x64 debug AVX2".into());
        }
        if unsafe {
            windows_sys::Win32::System::LibraryLoader::SetDefaultDllDirectories(
                windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        } == 0
        {
            return Err("reference DLL search policy".into());
        }
        let args = std::env::args().skip(1).collect::<Vec<_>>();
        match args.as_slice() {
            [] => parent(),
            [mode, leaf] if mode == "--reference-child" => child(leaf),
            _ => Err("reference arguments rejected".into()),
        }
    })();
    if let Err(error) = result {
        if std::env::args().nth(1).as_deref() == Some("--reference-child") {
            let message = format!("reference-child-error:{error}");
            let _ = frame_write(&mut std::io::stdout().lock(), message.as_bytes());
        }
        eprintln!("reference: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    #[test]
    fn stage_and_protocol_bounds_fail_closed() {
        for leaf in [
            "",
            "../model",
            "recalldesk-reference-1/2",
            "recalldesk-reference-",
        ] {
            assert!(!valid_leaf(leaf));
        }
        assert!(valid_leaf("recalldesk-reference-123-4"));
        assert!(frame_read(&mut ((MAX as u32 + 1).to_le_bytes().as_slice())).is_err());
        assert!(validate_input(&[0; INPUT_BYTES]).is_err());
        assert!(validate_input(&[0; 8]).is_err());
    }
}
