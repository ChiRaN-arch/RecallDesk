//! Pinned MiniLM package preflight. This validates bytes only; it never creates
//! an ONNX session, executes tokenizer code, or loads native runtime code.

use crate::onnx_protobuf::{Proto, Value};
use crate::{
    Artifact, Cancellation, Error, ModelIdentity, ModelManifest, OfflineArtifactSource,
    PackagePolicy, ResourceAdmission, TokenizerContract, VerifiedPackage, verify_package,
};
use recalldesk_worker::resources::{ResourceAmounts, ResourceBytes, ResourceCategory};
use sha2::{Digest, Sha256};

const MODEL_REPOSITORY: &str = "sentence-transformers/all-MiniLM-L6-v2";
const MODEL_REVISION: &str = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41";
const MODEL_PATH: &str = "onnx/model_quint8_avx2.onnx";
const MODEL_BYTES: u64 = 23_046_789;
const MODEL_SHA256: &str = "b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21";
const MANIFEST: &[u8] = include_bytes!("../../../docs/minilm-manifest.json");
const MANIFEST_SHA256: &str = "812d371a280b8461ef7aec7a57e8da7f93179ab1e77f82abb4492145fa25aa7c";
const MAX_GRAPH_BYTES: usize = MODEL_BYTES as usize;
const MAX_NODES: usize = 2048;
const EXPECTED_NODES: usize = 975;
const MAX_TENSORS: usize = 16_384;
const MAX_TENSOR_RANK: usize = 8;
const MAX_TENSOR_ELEMENTS: u64 = 25_000_000;
const MAX_STRING_BYTES: usize = 4096;
const MAX_NODE_IO: usize = 64;

const ARTIFACTS: [(&str, u64, &str); 10] = [
    (MODEL_PATH, MODEL_BYTES, MODEL_SHA256),
    (
        "tokenizer.json",
        466_247,
        "be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037",
    ),
    (
        "tokenizer_config.json",
        350,
        "acb92769e8195aabd29b7b2137a9e6d6e25c476a4f15aa4355c233426c61576b",
    ),
    (
        "special_tokens_map.json",
        112,
        "303df45a03609e4ead04bc3dc1536d0ab19b5358db685b6f3da123d05ec200e3",
    ),
    (
        "vocab.txt",
        231_508,
        "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3",
    ),
    (
        "config.json",
        612,
        "953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41",
    ),
    (
        "modules.json",
        349,
        "84e40c8e006c9b1d6c122e02cba9b02458120b5fb0c87b746c41e0207cf642cf",
    ),
    (
        "1_Pooling/config.json",
        190,
        "4be450dde3b0273bb9787637cfbd28fe04a7ba6ab9d36ac48e92b11e350ffc23",
    ),
    (
        "README.md",
        10_502,
        "dcd602d2fd35c203a247304a06fec6654a12f7941b739f9221a064fe8dc3b7f0",
    ),
    (
        "legal/Apache-2.0.txt",
        10_280,
        "074e6e32c86a4c0ef8b3ed25b721ca23aca83df277cd88106ef7177c354615ff",
    ),
];

fn digest(hex: &str) -> [u8; 32] {
    let mut result = [0; 32];
    if hex.len() != 64 {
        return result;
    }
    for (index, byte) in result.iter_mut().enumerate() {
        let start = index * 2;
        let pair = &hex.as_bytes()[start..start + 2];
        let high = hex_nibble(pair[0]);
        let low = hex_nibble(pair[1]);
        let (Some(high), Some(low)) = (high, low) else {
            return [0; 32];
        };
        *byte = (high << 4) | low;
    }
    result
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Trusted contract copied from `docs/minilm-manifest.json`; equality is checked
/// field-for-field before the artifact source is opened.
pub fn pinned_manifest() -> ModelManifest {
    ModelManifest {
        identity: ModelIdentity {
            repository: MODEL_REPOSITORY.into(),
            immutable_revision: MODEL_REVISION.into(),
            manifest_version: 1,
            manifest_sha256: digest(MANIFEST_SHA256),
        },
        artifacts: ARTIFACTS
            .iter()
            .map(|(name, byte_len, sha256)| Artifact {
                name: (*name).into(),
                byte_len: *byte_len,
                sha256: digest(sha256),
            })
            .collect(),
        tokenizer: TokenizerContract {
            revision: MODEL_REVISION.into(),
            vocabulary_artifact: "vocab.txt".into(),
            vocabulary_size: 30_522,
            max_tokens: 128,
            query_prefix: String::new(),
            passage_prefix: String::new(),
        },
        dimensions: 384,
        pooling_revision: "attention-mask-mean-v1".into(),
        normalization_revision: "l2-v1".into(),
        runtime_compatibility: "ort-1.31.0-cpu-avx2".into(),
        license_notice: "Apache-2.0; include pinned README.md attribution and legal/Apache-2.0.txt"
            .into(),
    }
}

struct PinnedPolicy;
impl PackagePolicy for PinnedPolicy {
    fn permits(&self, manifest: &ModelManifest) -> bool {
        manifest == &pinned_manifest()
            && Sha256::digest(MANIFEST).as_slice() == digest(MANIFEST_SHA256)
    }
}

struct ModelBytesAdmission<'a>(&'a recalldesk_worker::resources::ResourceLedger);
impl ResourceAdmission for ModelBytesAdmission<'_> {
    type Lease = recalldesk_worker::resources::ResourceReservation;
    fn reserve(&self, bytes: u64) -> Result<Self::Lease, Error> {
        let amounts =
            ResourceAmounts::ZERO.with(ResourceCategory::ModelBytes, ResourceBytes(bytes));
        self.0
            .reserve(amounts)
            .map_err(|_| Error::ResourceExhausted)
    }
}

/// The caller retains this reservation while verified model/package bytes live.
pub struct VerifiedMiniLm(VerifiedPackage<recalldesk_worker::resources::ResourceReservation>);
impl VerifiedMiniLm {
    pub fn manifest(&self) -> &ModelManifest {
        self.0.manifest()
    }
    pub fn model_bytes(&self) -> Result<&[u8], Error> {
        self.0.artifact(MODEL_PATH).ok_or(Error::ArtifactRejected)
    }
    pub fn artifact(&self, path: &str) -> Option<&[u8]> {
        self.0.artifact(path)
    }

    /// Stage verified assets in the debug worker's controlled directory. The
    /// worker reopens and rehashes every file; this is not a production path.
    #[cfg(all(windows, feature = "onnx-runtime"))]
    pub(crate) fn stage_debug_package(&self, request_id: u64) -> Result<std::path::PathBuf, Error> {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/debug/recalldesk-minilm-package-{request_id}"
        ));
        let _ = std::fs::remove_dir_all(&root);
        for artifact in &self.manifest().artifacts {
            let path = root.join(&artifact.name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|_| Error::ArtifactRejected)?;
            }
            std::fs::write(
                path,
                self.artifact(&artifact.name)
                    .ok_or(Error::ArtifactRejected)?,
            )
            .map_err(|_| Error::ArtifactRejected)?;
        }
        std::fs::write(root.join("model.onnx"), self.model_bytes()?)
            .map_err(|_| Error::ArtifactRejected)?;
        Ok(root)
    }

    /// Reusable test worker staging never removes a prior session directory.
    /// A collision fails closed, preserving any quarantined owned fixture.
    #[cfg(all(
        windows,
        feature = "onnx-runtime",
        feature = "test-hooks",
        debug_assertions
    ))]
    pub(crate) fn stage_debug_package_reusable(
        &self,
        session_id: u64,
    ) -> Result<std::path::PathBuf, Error> {
        let debug = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug")
            .canonicalize()
            .map_err(|_| Error::ArtifactRejected)?;
        crate::native_loader::reparse_free(&debug)?;
        let root = debug.join(format!("recalldesk-minilm-package-{session_id}"));
        std::fs::create_dir(&root).map_err(|_| Error::ArtifactRejected)?;
        let stage = (|| {
            for artifact in &self.manifest().artifacts {
                let path = root.join(&artifact.name);
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|_| Error::ArtifactRejected)?;
                }
                std::fs::write(
                    path,
                    self.artifact(&artifact.name)
                        .ok_or(Error::ArtifactRejected)?,
                )
                .map_err(|_| Error::ArtifactRejected)?;
            }
            std::fs::write(root.join("model.onnx"), self.model_bytes()?)
                .map_err(|_| Error::ArtifactRejected)
        })();
        if let Err(error) = stage {
            return Err(if std::fs::remove_dir_all(&root).is_ok() {
                error
            } else {
                Error::CleanupUnconfirmed
            });
        }
        Ok(root)
    }

    #[cfg(all(windows, feature = "onnx-runtime"))]
    pub(crate) fn grant_debug_model_read(
        root: &std::path::Path,
        appcontainer_sid: &str,
    ) -> Result<(), Error> {
        if !valid_appcontainer_sid(appcontainer_sid) {
            return Err(Error::WorkerTrustRejected);
        }
        let model = root.join("model.onnx");
        let status = std::process::Command::new("icacls.exe")
            .arg(&model)
            .args(["/grant", &format!("*{appcontainer_sid}:R")])
            .status()
            .map_err(|_| Error::ArtifactRejected)?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::ArtifactRejected)
        }
    }

    #[cfg(all(windows, feature = "onnx-runtime"))]
    pub(crate) fn revoke_debug_model_read(
        root: &std::path::Path,
        appcontainer_sid: &str,
    ) -> Result<(), Error> {
        if !valid_appcontainer_sid(appcontainer_sid) {
            return Err(Error::CleanupUnconfirmed);
        }
        let model = root.join("model.onnx");
        let status = std::process::Command::new("icacls.exe")
            .arg(&model)
            .args(["/remove", &format!("*{appcontainer_sid}")])
            .status()
            .map_err(|_| Error::CleanupUnconfirmed)?;
        if status.success() {
            #[cfg(all(feature = "test-hooks", debug_assertions))]
            if crate::worker::minilm_sync_probe::model_sid_read_mask(&model, appcontainer_sid)?
                .is_some()
            {
                return Err(Error::CleanupUnconfirmed);
            }
            Ok(())
        } else {
            Err(Error::CleanupUnconfirmed)
        }
    }

    #[cfg(all(windows, feature = "onnx-runtime"))]
    pub(crate) fn cleanup_debug_package(root: &std::path::Path) -> Result<(), Error> {
        std::fs::remove_dir_all(root).map_err(|_| Error::CleanupUnconfirmed)
    }

    #[cfg(all(windows, feature = "onnx-runtime"))]
    pub(crate) fn cleanup_debug_package_for_sid(
        root: &std::path::Path,
        appcontainer_sid: &str,
    ) -> Result<(), Error> {
        Self::revoke_debug_model_read(root, appcontainer_sid)?;
        std::fs::remove_dir_all(root).map_err(|_| Error::CleanupUnconfirmed)
    }
}

#[cfg(all(windows, feature = "onnx-runtime"))]
fn valid_appcontainer_sid(value: &str) -> bool {
    value.len() <= 128
        && value.strip_prefix("S-1-15-2-").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix.split('-').all(|component| {
                    !component.is_empty() && component.bytes().all(|b| b.is_ascii_digit())
                })
        })
}

#[cfg(feature = "onnx-runtime")]
pub(crate) fn verify_staged_model(bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() != MODEL_BYTES as usize
        || Sha256::digest(bytes).as_slice() != digest(MODEL_SHA256)
    {
        return Err(Error::ArtifactRejected);
    }
    validate_graph(bytes)
}

/// Runtime AVX2 detection; the artifact is unavailable on any other target.
pub fn current_cpu_supports_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

fn require_avx2(supported: bool) -> Result<(), Error> {
    if supported {
        Ok(())
    } else {
        Err(Error::IncompatibleModel)
    }
}

/// Verifies the complete pinned package and graph before returning model bytes.
/// The model-category reservation is acquired by `verify_package` before its
/// first artifact allocation, and remains owned by the returned value.
pub fn prepare(
    source: &impl OfflineArtifactSource,
    ledger: &recalldesk_worker::resources::ResourceLedger,
    cancellation: &Cancellation,
) -> Result<VerifiedMiniLm, Error> {
    prepare_with_cpu(source, ledger, cancellation, current_cpu_supports_avx2())
}

fn prepare_with_cpu(
    source: &impl OfflineArtifactSource,
    ledger: &recalldesk_worker::resources::ResourceLedger,
    cancellation: &Cancellation,
    supports_avx2: bool,
) -> Result<VerifiedMiniLm, Error> {
    require_avx2(supports_avx2)?;
    let package = verify_package(
        pinned_manifest(),
        &PinnedPolicy,
        source,
        &ModelBytesAdmission(ledger),
        cancellation,
    )?;
    validate_graph(
        package
            .artifact(MODEL_PATH)
            .ok_or(Error::ArtifactRejected)?,
    )?;
    cancellation.check()?;
    Ok(VerifiedMiniLm(package))
}

// The graph parser below accepts only bounded protobuf fields and the inspected
// MiniLM contract. It does not use ONNX Runtime or allocate from graph sizes.
fn bytes(value: Value<'_>) -> Result<&[u8], Error> {
    if let Value::Bytes(bytes) = value {
        Ok(bytes)
    } else {
        Err(Error::ArtifactRejected)
    }
}
fn number(value: Value<'_>) -> Result<u64, Error> {
    if let Value::Varint(number) = value {
        Ok(number)
    } else {
        Err(Error::ArtifactRejected)
    }
}
fn string(value: Value<'_>) -> Result<&[u8], Error> {
    let data = bytes(value)?;
    if data.len() > MAX_STRING_BYTES || std::str::from_utf8(data).is_err() {
        return Err(Error::ArtifactRejected);
    }
    Ok(data)
}

#[derive(Default)]
struct ValueSummary {
    int64: bool,
    float32: bool,
    batch_sequence: bool,
    hidden_384: bool,
}
fn value_info(raw: &[u8]) -> Result<(&[u8], ValueSummary), Error> {
    let mut name = None;
    let mut type_proto = None;
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 if name.is_none() => name = Some(string(field.value)?),
            2 if type_proto.is_none() => type_proto = Some(bytes(field.value)?),
            3 => {
                string(field.value)?;
            }
            4 => {
                metadata(field.value)?;
            }
            _ => return Err(Error::ArtifactRejected),
        }
    }
    let name = name.ok_or(Error::ArtifactRejected)?;
    let (element_type, shape) = type_proto_summary(type_proto.ok_or(Error::ArtifactRejected)?)?;
    let batch_sequence = shape.as_ref().is_some_and(|dims| {
        dims.as_slice() == [Dimension::DynamicBatch, Dimension::DynamicSequence]
    });
    let hidden_384 = shape.as_ref().is_some_and(|dims| {
        dims.as_slice()
            == [
                Dimension::DynamicBatch,
                Dimension::DynamicSequence,
                Dimension::Static(384),
            ]
    });
    Ok((
        name,
        ValueSummary {
            int64: element_type == 7,
            float32: element_type == 1,
            batch_sequence,
            hidden_384,
        },
    ))
}

#[derive(Debug, PartialEq, Eq)]
enum Dimension {
    DynamicBatch,
    DynamicSequence,
    DynamicOther,
    Static(u64),
}
fn type_proto_summary(raw: &[u8]) -> Result<(u64, Option<Vec<Dimension>>), Error> {
    let mut tensor_type = None;
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 if tensor_type.is_none() => tensor_type = Some(bytes(field.value)?),
            6 => {
                string(field.value)?;
            }
            _ => return Err(Error::ArtifactRejected),
        }
    }
    let mut elem = None;
    let mut shape = None;
    let mut reader = Proto::new(tensor_type.ok_or(Error::ArtifactRejected)?);
    while let Some(field) = reader.next()? {
        match field.number {
            1 if elem.is_none() => elem = Some(number(field.value)?),
            2 if shape.is_none() => shape = Some(shape_proto(bytes(field.value)?)?),
            _ => return Err(Error::ArtifactRejected),
        }
    }
    if let Some(dims) = &shape
        && (dims.len() > MAX_TENSOR_RANK
            || dims
                .iter()
                .any(|d| matches!(d, Dimension::Static(n) if *n > MAX_TENSOR_ELEMENTS)))
    {
        return Err(Error::ArtifactRejected);
    }
    Ok((elem.ok_or(Error::ArtifactRejected)?, shape))
}
fn shape_proto(raw: &[u8]) -> Result<Vec<Dimension>, Error> {
    let mut dims = Vec::new();
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 if dims.len() < MAX_TENSOR_RANK => dims.push(dimension(bytes(field.value)?)?),
            _ => return Err(Error::ArtifactRejected),
        }
    }
    Ok(dims)
}
fn dimension(raw: &[u8]) -> Result<Dimension, Error> {
    let mut result = None;
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 if result.is_none() => result = Some(Dimension::Static(number(field.value)?)),
            2 if result.is_none() => {
                result = Some(match string(field.value)? {
                    b"batch_size" => Dimension::DynamicBatch,
                    b"sequence_length" => Dimension::DynamicSequence,
                    _ => Dimension::DynamicOther,
                });
            }
            3 => {
                string(field.value)?;
            }
            _ => return Err(Error::ArtifactRejected),
        }
    }
    result.ok_or(Error::ArtifactRejected)
}

fn metadata(value: Value<'_>) -> Result<(), Error> {
    let mut reader = Proto::new(bytes(value)?);
    let mut key = false;
    let mut val = false;
    while let Some(field) = reader.next()? {
        match field.number {
            1 if !key => {
                string(field.value)?;
                key = true;
            }
            2 if !val => {
                string(field.value)?;
                val = true;
            }
            _ => return Err(Error::ArtifactRejected),
        }
    }
    if key && val {
        Ok(())
    } else {
        Err(Error::ArtifactRejected)
    }
}

fn packed_varints(raw: &[u8]) -> Result<u64, Error> {
    let mut offset = 0usize;
    let mut count = 0u64;
    while offset < raw.len() {
        let mut done = false;
        for index in 0..10 {
            let byte = *raw.get(offset).ok_or(Error::ArtifactRejected)?;
            offset += 1;
            if index == 9 && byte > 1 {
                return Err(Error::ArtifactRejected);
            }
            if byte & 0x80 == 0 {
                done = true;
                break;
            }
        }
        if !done {
            return Err(Error::ArtifactRejected);
        }
        count = count.checked_add(1).ok_or(Error::ArtifactRejected)?;
    }
    Ok(count)
}

fn allowed_operator(name: &[u8]) -> bool {
    const OPS: &[&[u8]] = &[
        b"Add",
        b"Cast",
        b"Concat",
        b"Constant",
        b"ConstantOfShape",
        b"DequantizeLinear",
        b"Div",
        b"DynamicQuantizeLinear",
        b"Equal",
        b"Erf",
        b"Expand",
        b"Gather",
        b"MatMulInteger",
        b"Mul",
        b"Pow",
        b"ReduceMean",
        b"Reshape",
        b"Shape",
        b"Slice",
        b"Softmax",
        b"Sqrt",
        b"Sub",
        b"Transpose",
        b"Unsqueeze",
        b"Where",
    ];
    OPS.contains(&name)
}

fn node(raw: &[u8]) -> Result<(), Error> {
    let mut op = None;
    let mut domain = b"".as_slice();
    let mut attrs = 0usize;
    let mut io_count = 0usize;
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 | 2 => {
                if io_count >= MAX_NODE_IO {
                    return Err(Error::ArtifactRejected);
                }
                string(field.value)?;
                io_count += 1;
            }
            3 => {
                string(field.value)?;
            }
            4 if op.is_none() => op = Some(string(field.value)?),
            5 if attrs < 128 => {
                attribute(bytes(field.value)?)?;
                attrs += 1;
            }
            6 => {
                string(field.value)?;
            }
            7 => domain = string(field.value)?,
            8 => {
                string(field.value)?;
            }
            9 => {
                metadata(field.value)?;
            }
            _ => return Err(Error::ArtifactRejected),
        }
    }
    if !domain.is_empty() && domain != b"ai.onnx" {
        return Err(Error::ArtifactRejected);
    }
    if !allowed_operator(op.ok_or(Error::ArtifactRejected)?) {
        return Err(Error::ArtifactRejected);
    }
    Ok(())
}

fn attribute(raw: &[u8]) -> Result<(), Error> {
    let mut kind = None;
    let mut name = false;
    let mut value_kind = None;
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 if !name => {
                string(field.value)?;
                name = true;
            }
            2 => {
                if let Value::Fixed32 = field.value {
                    set_attr_value_kind(&mut value_kind, 1)?;
                } else {
                    return Err(Error::ArtifactRejected);
                }
            }
            3 => {
                number(field.value)?;
                set_attr_value_kind(&mut value_kind, 2)?;
            }
            4 => {
                string(field.value)?;
                set_attr_value_kind(&mut value_kind, 3)?;
            }
            5 => {
                tensor(bytes(field.value)?)?;
                set_attr_value_kind(&mut value_kind, 4)?;
            }
            6 | 11 | 22 | 23 => return Err(Error::ArtifactRejected), // Nested graphs/sparse values are outside the pin.
            7 => {
                let valid = match field.value {
                    Value::Bytes(packed) => packed.len() % 4 == 0,
                    Value::Fixed32 => true,
                    _ => false,
                };
                if !valid {
                    return Err(Error::ArtifactRejected);
                }
                set_attr_value_kind(&mut value_kind, 6)?;
            }
            8 => {
                match field.value {
                    Value::Varint(value) => {
                        let _ = value;
                    }
                    Value::Bytes(packed) => {
                        packed_varints(packed)?;
                    }
                    _ => return Err(Error::ArtifactRejected),
                }
                set_attr_value_kind(&mut value_kind, 7)?;
            }
            9 => {
                string(field.value)?;
                set_attr_value_kind(&mut value_kind, 8)?;
            }
            10 => {
                tensor(bytes(field.value)?)?;
                set_attr_value_kind(&mut value_kind, 9)?;
            }
            13 => {
                string(field.value)?;
            }
            20 if kind.is_none() => kind = Some(number(field.value)?),
            21 => {
                string(field.value)?;
                return Err(Error::ArtifactRejected);
            }
            _ => return Err(Error::ArtifactRejected),
        }
    }
    let kind = kind.ok_or(Error::ArtifactRejected)?;
    if !name || value_kind != Some(kind) {
        return Err(Error::ArtifactRejected);
    }
    Ok(())
}

fn set_attr_value_kind(slot: &mut Option<u64>, value: u64) -> Result<(), Error> {
    if matches!(*slot, None | Some(6..=9)) && (slot.is_none() || *slot == Some(value)) {
        *slot = Some(value);
        Ok(())
    } else {
        Err(Error::ArtifactRejected)
    }
}

fn tensor(raw: &[u8]) -> Result<(), Error> {
    let mut dims = Vec::new();
    let mut dtype = None;
    let mut raw_data = None;
    let mut typed_count = 0u64;
    let mut typed_field = None;
    let mut name_seen = false;
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 => match field.value {
                Value::Varint(n) if dims.len() < MAX_TENSOR_RANK => dims.push(n),
                Value::Bytes(packed) if packed.len() < 128 => {
                    let mut offset = 0usize;
                    while offset < packed.len() {
                        let mut value = 0u64;
                        let mut done = false;
                        for index in 0..10 {
                            let byte = *packed.get(offset).ok_or(Error::ArtifactRejected)?;
                            offset += 1;
                            if index == 9 && byte > 1 {
                                return Err(Error::ArtifactRejected);
                            }
                            value |= u64::from(byte & 0x7f) << (index * 7);
                            if byte & 0x80 == 0 {
                                done = true;
                                break;
                            }
                        }
                        if !done {
                            return Err(Error::ArtifactRejected);
                        }
                        dims.push(value);
                    }
                    if dims.len() > MAX_TENSOR_RANK {
                        return Err(Error::ArtifactRejected);
                    }
                }
                _ => return Err(Error::ArtifactRejected),
            },
            2 if dtype.is_none() => dtype = Some(number(field.value)?),
            3 => return Err(Error::ArtifactRejected), // Tensor segment encoding.
            4 | 5 | 7 | 10 | 11 => {
                if typed_field.is_some_and(|previous| previous != field.number) {
                    return Err(Error::ArtifactRejected);
                }
                typed_field = Some(field.number);
                typed_count = typed_count
                    .checked_add(match field.value {
                        Value::Bytes(packed) => {
                            if field.number == 4 && packed.len() % 4 == 0 {
                                (packed.len() / 4) as u64
                            } else if field.number == 10 && packed.len() % 8 == 0 {
                                (packed.len() / 8) as u64
                            } else if field.number == 5 || field.number == 7 || field.number == 11 {
                                packed_varints(packed)?
                            } else {
                                return Err(Error::ArtifactRejected);
                            }
                        }
                        Value::Fixed32 if field.number == 4 => 1,
                        Value::Fixed64 if field.number == 10 => 1,
                        Value::Varint(_) if matches!(field.number, 5 | 7 | 11) => 1,
                        _ => return Err(Error::ArtifactRejected),
                    })
                    .ok_or(Error::ArtifactRejected)?;
            }
            6 => return Err(Error::ArtifactRejected), // String tensors are not in the contract.
            8 if !name_seen => {
                string(field.value)?;
                name_seen = true;
            }
            9 if raw_data.is_none() => raw_data = Some(bytes(field.value)?),
            12 => {
                string(field.value)?;
            }
            13 => return Err(Error::ArtifactRejected), // external_data
            14 if number(field.value)? == 0 => {}
            14 => return Err(Error::ArtifactRejected),
            16 => {
                metadata(field.value)?;
            }
            _ => return Err(Error::ArtifactRejected),
        }
    }
    let dtype = dtype.ok_or(Error::ArtifactRejected)?;
    let mut elements = 1u64;
    for dim in dims {
        if dim > MAX_TENSOR_ELEMENTS {
            return Err(Error::ArtifactRejected);
        }
        elements = elements.checked_mul(dim).ok_or(Error::ArtifactRejected)?;
        if elements > MAX_TENSOR_ELEMENTS {
            return Err(Error::ArtifactRejected);
        }
    }
    let width = match dtype {
        1 | 6 | 12 => 4,
        2 | 3 | 9 => 1,
        4 | 5 | 10 | 16 => 2,
        7 | 11 | 13 => 8,
        _ => return Err(Error::ArtifactRejected),
    };
    let expected_bytes = elements.checked_mul(width).ok_or(Error::ArtifactRejected)?;
    if let Some(raw) = raw_data {
        if raw.len() as u64 != expected_bytes || typed_count != 0 {
            return Err(Error::ArtifactRejected);
        }
    } else {
        let expected_field = match dtype {
            1 => 4,
            7 => 7,
            11 => 10,
            13 => 11,
            2 | 3 | 4 | 5 | 6 | 9 | 10 | 12 | 16 => 5,
            _ => return Err(Error::ArtifactRejected),
        };
        if typed_count != elements || typed_field != Some(expected_field) {
            return Err(Error::ArtifactRejected);
        }
    }
    Ok(())
}

fn opset(raw: &[u8]) -> Result<(), Error> {
    let mut domain = b"".as_slice();
    let mut version = None;
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 => domain = string(field.value)?,
            2 if version.is_none() => version = Some(number(field.value)?),
            _ => return Err(Error::ArtifactRejected),
        }
    }
    if (domain.is_empty() || domain == b"ai.onnx") && version == Some(14) {
        Ok(())
    } else {
        Err(Error::ArtifactRejected)
    }
}

#[derive(Default)]
struct GraphState {
    nodes: usize,
    tensors: usize,
    inputs: u8,
    outputs: u8,
}
fn graph(raw: &[u8]) -> Result<GraphState, Error> {
    let mut state = GraphState::default();
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 if state.nodes < MAX_NODES => {
                node(bytes(field.value)?)?;
                state.nodes += 1;
            }
            2 => {
                string(field.value)?;
            }
            5 if state.tensors < MAX_TENSORS => {
                tensor(bytes(field.value)?)?;
                state.tensors += 1;
            }
            10 => {
                string(field.value)?;
            }
            11 => {
                let (name, spec) = value_info(bytes(field.value)?)?;
                let (bit, valid) = match name {
                    b"input_ids" => (1, spec.int64 && spec.batch_sequence),
                    b"attention_mask" => (2, spec.int64 && spec.batch_sequence),
                    b"token_type_ids" => (4, spec.int64 && spec.batch_sequence),
                    _ => return Err(Error::ArtifactRejected),
                };
                if !valid || state.inputs & bit != 0 {
                    return Err(Error::ArtifactRejected);
                }
                state.inputs |= bit;
            }
            12 => {
                let (name, spec) = value_info(bytes(field.value)?)?;
                if name != b"last_hidden_state"
                    || !spec.float32
                    || !spec.hidden_384
                    || state.outputs != 0
                {
                    return Err(Error::ArtifactRejected);
                }
                state.outputs = 1;
            }
            13 => {
                value_info(bytes(field.value)?)?;
            }
            16 => {
                metadata(field.value)?;
            }
            _ => return Err(Error::ArtifactRejected), // Reject sparse tensors/quantization annotations/unknown fields.
        }
    }
    if state.nodes == EXPECTED_NODES && state.inputs == 7 && state.outputs == 1 {
        Ok(state)
    } else {
        Err(Error::ArtifactRejected)
    }
}

fn validate_graph(raw: &[u8]) -> Result<(), Error> {
    if raw.is_empty() || raw.len() > MAX_GRAPH_BYTES {
        return Err(Error::ArtifactRejected);
    }
    let mut graph_bytes = None;
    let mut opsets = 0usize;
    let mut ir_version = None;
    let mut reader = Proto::new(raw);
    while let Some(field) = reader.next()? {
        match field.number {
            1 if ir_version.is_none() => ir_version = Some(number(field.value)?),
            2 | 3 | 4 | 6 => {
                string(field.value)?;
            }
            5 => {
                number(field.value)?;
            }
            7 if graph_bytes.is_none() => graph_bytes = Some(bytes(field.value)?),
            8 if opsets == 0 => {
                opset(bytes(field.value)?)?;
                opsets += 1;
            }
            14 => {
                metadata(field.value)?;
            }
            _ => return Err(Error::ArtifactRejected),
        }
    }
    if ir_version != Some(7) || opsets != 1 {
        return Err(Error::ArtifactRejected);
    }
    graph(graph_bytes.ok_or(Error::ArtifactRejected)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(windows, feature = "onnx-runtime"))]
    #[test]
    fn appcontainer_sid_validation_rejects_injection_and_non_appcontainer_values() {
        assert!(valid_appcontainer_sid("S-1-15-2-123-456"));
        assert!(!valid_appcontainer_sid("S-1-15-2-123-abc"));
        assert!(!valid_appcontainer_sid("S-1-5-18"));
        assert!(!valid_appcontainer_sid("S-1-15-2-123\\model.onnx"));
        assert!(!valid_appcontainer_sid("S-1-15-2-"));
    }
    use crate::{ResourceLedger, ResourceLedgerLimits};

    #[test]
    fn pinned_contract_matches_manifest_and_model_ledger_category() {
        let manifest = pinned_manifest();
        assert!(manifest.validate().is_ok());
        assert_eq!(manifest.artifacts.len(), 10);
        assert_eq!(manifest.artifacts[0].name, MODEL_PATH);
        assert_eq!(manifest.artifacts[0].byte_len, MODEL_BYTES);
        assert_eq!(
            manifest.artifacts.iter().map(|a| a.byte_len).sum::<u64>(),
            23_766_939
        );
        assert_eq!(manifest.identity.immutable_revision, MODEL_REVISION);
        assert_eq!(Sha256::digest(MANIFEST).as_slice(), digest(MANIFEST_SHA256));
        let mut altered = manifest.clone();
        altered.artifacts[0].byte_len -= 1;
        assert!(!PinnedPolicy.permits(&altered));

        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let admission = ModelBytesAdmission(&ledger);
        let lease = admission.reserve(1024).unwrap();
        assert_eq!(
            ledger
                .snapshot()
                .unwrap()
                .current
                .get(ResourceCategory::ModelBytes)
                .0,
            1024
        );
        drop(lease);
        assert_eq!(
            ledger
                .snapshot()
                .unwrap()
                .current
                .get(ResourceCategory::ModelBytes)
                .0,
            0
        );

        let mut low_limits = ResourceLedgerLimits::default();
        low_limits.categories = low_limits
            .categories
            .with(ResourceCategory::ModelBytes, ResourceBytes(1));
        let denied_ledger = ResourceLedger::new(low_limits).unwrap();
        let denied_source = CountingSource(std::cell::Cell::new(0));
        assert_eq!(
            prepare_with_cpu(
                &denied_source,
                &denied_ledger,
                &Cancellation::default(),
                true
            )
            .err(),
            Some(Error::ResourceExhausted)
        );
        assert_eq!(denied_source.0.get(), 0);

        let failed_source = CountingSource(std::cell::Cell::new(0));
        assert_eq!(
            prepare_with_cpu(&failed_source, &ledger, &Cancellation::default(), true).err(),
            Some(Error::ArtifactRejected)
        );
        assert_eq!(failed_source.0.get(), 1);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    fn runtime_cpu_gate_matches_detected_feature_and_rejects_false() {
        assert_eq!(current_cpu_supports_avx2(), {
            #[cfg(target_arch = "x86_64")]
            {
                std::is_x86_feature_detected!("avx2")
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                false
            }
        });
        assert_eq!(require_avx2(false), Err(Error::IncompatibleModel));
        assert_eq!(require_avx2(true), Ok(()));
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let source = CountingSource(std::cell::Cell::new(0));
        assert_eq!(
            prepare_with_cpu(&source, &ledger, &Cancellation::default(), false).err(),
            Some(Error::IncompatibleModel)
        );
        assert_eq!(source.0.get(), 0);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    fn inspected_contract_graph_is_accepted_and_mutated_contracts_rejected() {
        assert!(validate_graph(&contract_graph("Add", 14, true, true)).is_ok());
        assert!(validate_graph(&contract_graph("CustomOp", 14, true, true)).is_err());
        assert!(validate_graph(&contract_graph("Add", 13, true, true)).is_err());
        assert!(validate_graph(&contract_graph("Add", 14, false, true)).is_err());
        assert!(validate_graph(&contract_graph("Add", 14, true, false)).is_err());
        let mut unbounded_symbol = contract_graph("Add", 14, true, true);
        let symbol = b"batch_size";
        let offset = unbounded_symbol
            .windows(symbol.len())
            .position(|window| window == symbol)
            .unwrap();
        unbounded_symbol[offset..offset + symbol.len()].copy_from_slice(b"batch_badd");
        assert!(validate_graph(&unbounded_symbol).is_err());
        let custom_domain =
            var_message(&[string_field(4, b"Add").1, string_field(7, b"com.vendor").1]);
        assert!(node(&custom_domain).is_err());
    }

    #[test]
    fn tensor_attributes_are_bounded_and_external_or_nested_data_rejected() {
        let valid_tensor = var_message(&[
            embedded(1, &[1]).1,
            scalar(2, 1).1,
            string_field(8, b"scale").1,
            embedded(9, &1.0f32.to_le_bytes()).1,
        ]);
        let valid_attribute = var_message(&[
            string_field(1, b"value").1,
            embedded(5, &valid_tensor).1,
            scalar(20, 4).1,
        ]);
        assert!(attribute(&valid_attribute).is_ok());
        let external_tensor = var_message(&[
            embedded(1, &[1]).1,
            scalar(2, 1).1,
            string_field(8, b"scale").1,
            embedded(13, &[]).1,
            scalar(14, 1).1,
        ]);
        assert!(tensor(&external_tensor).is_err());
        assert!(attribute(&var_message(&[embedded(6, &[]).1, scalar(20, 5).1])).is_err());
    }

    #[test]
    fn malformed_nested_lengths_and_overlarge_graphs_fail_closed() {
        assert!(validate_graph(&[]).is_err());
        assert!(validate_graph(&[0xff; 16]).is_err());
        assert!(validate_graph(&vec![0; MAX_GRAPH_BYTES + 1]).is_err());
        assert!(validate_graph(&[0x3a, 0xff, 0xff, 0xff, 0xff, 0x0f]).is_err());
        assert!(matches!(
            prepare(
                &RejectSource,
                &ResourceLedger::new(ResourceLedgerLimits::default()).unwrap(),
                &Cancellation::default()
            ),
            Err(Error::ArtifactRejected) | Err(Error::IncompatibleModel)
        ));
    }

    #[test]
    #[ignore = "requires the developer-acquired, ignored MiniLM package"]
    fn acquired_package_hashes_graph_contract_and_model_lease_validate_offline() {
        use std::{fs::File, path::PathBuf};

        struct LocalSource(PathBuf);
        impl OfflineArtifactSource for LocalSource {
            fn open(&self, artifact: &Artifact) -> Result<crate::ArtifactStream, Error> {
                let path = self.0.join(&artifact.name);
                let file = File::open(path).map_err(|_| Error::ArtifactRejected)?;
                Ok(crate::ArtifactStream {
                    name: artifact.name.clone(),
                    reader: Box::new(file),
                })
            }
        }

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let source = LocalSource(root);
        let verified = prepare(&source, &ledger, &Cancellation::default())
            .unwrap_or_else(|error| panic!("package preparation failed: {error:?}"));
        assert_eq!(verified.model_bytes().unwrap().len() as u64, MODEL_BYTES);
        assert_eq!(
            ledger
                .snapshot()
                .unwrap()
                .current
                .get(ResourceCategory::ModelBytes)
                .0,
            23_766_939
        );
        let tokenizer = crate::tokenizer::MiniLmTokenizer::from_verified(
            &verified,
            &ledger,
            &Cancellation::default(),
        )
        .unwrap();
        let encoded = tokenizer
            .encode("Hello, world!", &Cancellation::default())
            .unwrap();
        assert_eq!(encoded, [101, 7592, 1010, 2088, 999, 102]);
        let batch = tokenizer
            .encode_batch(&["Hello, world!", ""], &ledger, &Cancellation::default())
            .unwrap();
        assert_eq!(batch.input_ids[0][..6], encoded[..]);
        assert_eq!(batch.input_ids[0].len(), 128);
        assert_eq!(batch.attention_mask[1][..2], [1, 1]);
        assert!(batch.attention_mask[1][2..].iter().all(|value| *value == 0));
        drop(batch);
        drop(tokenizer);
        drop(verified);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    struct RejectSource;
    impl OfflineArtifactSource for RejectSource {
        fn open(&self, _: &Artifact) -> Result<crate::ArtifactStream, Error> {
            Err(Error::ArtifactRejected)
        }
    }
    struct CountingSource(std::cell::Cell<usize>);
    impl OfflineArtifactSource for CountingSource {
        fn open(&self, _: &Artifact) -> Result<crate::ArtifactStream, Error> {
            self.0.set(self.0.get() + 1);
            Err(Error::ArtifactRejected)
        }
    }

    fn varint(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        while value >= 0x80 {
            out.push((value as u8) | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
        out
    }
    fn field_key(number: u32, wire: u8) -> Vec<u8> {
        varint((u64::from(number) << 3) | u64::from(wire))
    }
    fn blob(bytes: &[u8]) -> Vec<u8> {
        let mut out = varint(bytes.len() as u64);
        out.extend_from_slice(bytes);
        out
    }
    fn scalar(number: u32, value: u64) -> (u32, Vec<u8>) {
        let mut encoded = field_key(number, 0);
        encoded.extend(varint(value));
        (number, encoded)
    }
    fn embedded(number: u32, value: &[u8]) -> (u32, Vec<u8>) {
        let mut encoded = field_key(number, 2);
        encoded.extend(blob(value));
        (number, encoded)
    }
    fn string_field(number: u32, value: &[u8]) -> (u32, Vec<u8>) {
        embedded(number, value)
    }
    fn var_message(fields: &[Vec<u8>]) -> Vec<u8> {
        fields.iter().flatten().copied().collect()
    }
    fn value_info(name: &[u8], elem: u64, dimensions: &[Option<u64>]) -> Vec<u8> {
        let mut shape = Vec::new();
        for (index, dim) in dimensions.iter().enumerate() {
            let encoded = match dim {
                Some(n) => scalar(1, *n).1,
                None => {
                    string_field(
                        2,
                        match index {
                            0 => b"batch_size",
                            1 => b"sequence_length",
                            _ => b"dynamic",
                        },
                    )
                    .1
                }
            };
            shape.extend(embedded(1, &var_message(&[encoded])).1);
        }
        let tensor_type = var_message(&[scalar(1, elem).1, embedded(2, &shape).1]);
        let type_proto = var_message(&[embedded(1, &tensor_type).1]);
        var_message(&[string_field(1, name).1, embedded(2, &type_proto).1])
    }
    fn contract_graph(
        operator: &str,
        opset_version: u64,
        inputs: bool,
        output_shape: bool,
    ) -> Vec<u8> {
        let mut graph = Vec::new();
        for index in 0..EXPECTED_NODES {
            let input_name = if index == 0 {
                "input_ids".to_owned()
            } else {
                format!("node_{}", index - 1)
            };
            let output_name = if index + 1 == EXPECTED_NODES {
                "last_hidden_state".to_owned()
            } else {
                format!("node_{index}")
            };
            let n = var_message(&[
                string_field(1, input_name.as_bytes()).1,
                string_field(2, output_name.as_bytes()).1,
                string_field(3, format!("node_{index}").as_bytes()).1,
                string_field(4, operator.as_bytes()).1,
            ]);
            graph.extend(embedded(1, &n).1);
        }
        if inputs {
            for name in [
                b"input_ids".as_slice(),
                b"attention_mask",
                b"token_type_ids",
            ] {
                graph.extend(embedded(11, &value_info(name, 7, &[None, None])).1);
            }
        }
        let dims = if output_shape {
            vec![None, None, Some(384)]
        } else {
            vec![None, Some(384)]
        };
        graph.extend(embedded(12, &value_info(b"last_hidden_state", 1, &dims)).1);
        let opset = var_message(&[scalar(2, opset_version).1]);
        var_message(&[scalar(1, 7).1, embedded(7, &graph).1, embedded(8, &opset).1])
    }
}
