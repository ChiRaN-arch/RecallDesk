//! Bounded inference contracts and debug-only synthetic shared-worker adapter.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub mod chunking;
pub mod minilm;
#[cfg(all(windows, feature = "onnx-runtime"))]
mod minilm_tensor;
mod onnx_protobuf;
mod provisioning;
pub mod synthetic_onnx;
pub mod tokenizer;
pub use provisioning::{
    ArtifactStream, OfflineArtifactSource, PackagePolicy, RuntimePolicy, RuntimeSpec,
    VerifiedArtifact, VerifiedPackage, VerifiedRuntime, verify_package, verify_runtime,
};

pub use recalldesk_worker::resources::{
    AggregateResourceLimits as ResourceLedgerLimits, ResourceAmounts, ResourceBytes,
    ResourceCategory, ResourceLedger, ResourceReservation,
};

/// Compile-time binding pin only; no ONNX session or DLL is loaded by this crate.
#[cfg(feature = "onnx-runtime")]
pub type PinnedOrtError = ort::Error;

pub const MAX_BATCH: usize = 8;
pub const MAX_TOKENS: usize = 256;
pub const MAX_DIMENSIONS: usize = 1024;
pub const MAX_ARTIFACTS: usize = 16;
pub const MAX_ARTIFACT_BYTES: u64 = 160 * 1024 * 1024;
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub mod phase_timing;
pub mod protocol;
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub mod reusable_protocol;
#[cfg(all(
    windows,
    feature = "onnx-runtime",
    feature = "test-hooks",
    debug_assertions
))]
#[doc(hidden)]
pub mod reusable_worker;
#[doc(hidden)]
pub mod worker;
pub use worker::{ManagedInferenceResult, SyntheticInferenceWorker};
#[cfg(all(windows, feature = "onnx-runtime"))]
mod native_loader;
#[cfg(all(windows, feature = "onnx-runtime"))]
mod native_tensor;
#[cfg(all(windows, feature = "onnx-runtime"))]
pub use worker::{ManagedMiniLmResult, ManagedNativeResult, NativeRuntimeWorker};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidManifest(&'static str),
    InvalidRequest(&'static str),
    InvalidEmbedding(&'static str),
    IncompatibleModel,
    ResourceExhausted,
    Cancelled,
    InvalidLifecycle,
    ArtifactRejected,
    WorkerTrustRejected,
    WorkerFailed,
    WorkerTimedOut,
    CleanupUnconfirmed,
}

/// Fixed synthetic-only manifest shared by the dedicated debug worker and its parent.
pub fn synthetic_manifest() -> ModelManifest {
    ModelManifest {
        identity: ModelIdentity {
            repository: "synthetic/model".into(),
            immutable_revision: "synthetic-r1".into(),
            manifest_version: 1,
            manifest_sha256: [1; 32],
        },
        artifacts: vec![Artifact {
            name: "synthetic-vocab.json".into(),
            byte_len: 1,
            sha256: [2; 32],
        }],
        tokenizer: TokenizerContract {
            revision: "synthetic-t1".into(),
            vocabulary_artifact: "synthetic-vocab.json".into(),
            vocabulary_size: 100,
            max_tokens: MAX_TOKENS,
            query_prefix: String::new(),
            passage_prefix: String::new(),
        },
        dimensions: 4,
        pooling_revision: "synthetic-p1".into(),
        normalization_revision: "synthetic-n1".into(),
        runtime_compatibility: "synthetic-only".into(),
        license_notice: "Synthetic fixture; no model artifact".into(),
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "inference: {self:?}")
    }
}
impl std::error::Error for Error {}

/// The trusted manifest source is outside this crate. A digest alone does not authenticate it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIdentity {
    pub repository: String,
    pub immutable_revision: String,
    pub manifest_version: u32,
    pub manifest_sha256: [u8; 32],
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    /// A normalized relative artifact path. No traversal or executable formats.
    pub name: String,
    pub byte_len: u64,
    pub sha256: [u8; 32],
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenizerContract {
    pub revision: String,
    pub vocabulary_artifact: String,
    pub vocabulary_size: u32,
    pub max_tokens: usize,
    pub query_prefix: String,
    pub passage_prefix: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelManifest {
    pub identity: ModelIdentity,
    pub artifacts: Vec<Artifact>,
    pub tokenizer: TokenizerContract,
    pub dimensions: usize,
    pub pooling_revision: String,
    pub normalization_revision: String,
    pub runtime_compatibility: String,
    pub license_notice: String,
}
fn valid_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:/".contains(&b))
}
fn valid_filename(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && !s.starts_with('/')
        && !s.ends_with('/')
        && !s.contains('\\')
        && s.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
}
impl ModelManifest {
    pub fn validate(&self) -> Result<(), Error> {
        if self.identity.manifest_version != 1
            || !valid_label(&self.identity.repository)
            || !valid_label(&self.identity.immutable_revision)
            || self.identity.manifest_sha256 == [0; 32]
            || !valid_label(&self.tokenizer.revision)
            || !valid_label(&self.pooling_revision)
            || !valid_label(&self.normalization_revision)
            || !valid_label(&self.runtime_compatibility)
            || self.license_notice.is_empty()
            || self.license_notice.len() > 4096
        {
            return Err(Error::InvalidManifest("identity or metadata"));
        }
        if self.dimensions == 0
            || self.dimensions > MAX_DIMENSIONS
            || self.tokenizer.max_tokens == 0
            || self.tokenizer.max_tokens > MAX_TOKENS
            || self.tokenizer.vocabulary_size < 2
            || self.tokenizer.vocabulary_size > 1_000_000
            || self.tokenizer.query_prefix.len() > 64
            || self.tokenizer.passage_prefix.len() > 64
            || self.tokenizer.query_prefix.chars().any(char::is_control)
            || self.tokenizer.passage_prefix.chars().any(char::is_control)
        {
            return Err(Error::InvalidManifest("shape or tokenizer limit"));
        }
        if self.artifacts.is_empty() || self.artifacts.len() > MAX_ARTIFACTS {
            return Err(Error::InvalidManifest("artifact count"));
        }
        let mut total = 0u64;
        let mut vocabulary_found = false;
        for (index, artifact) in self.artifacts.iter().enumerate() {
            if !valid_filename(&artifact.name)
                || artifact.byte_len == 0
                || artifact.sha256 == [0; 32]
                || self.artifacts[..index]
                    .iter()
                    .any(|prior| prior.name.eq_ignore_ascii_case(&artifact.name))
                || matches!(
                    artifact
                        .name
                        .rsplit('.')
                        .next()
                        .map(|ext| ext.to_ascii_lowercase())
                        .as_deref(),
                    Some("pkl" | "pickle" | "dll" | "exe" | "py")
                )
            {
                return Err(Error::InvalidManifest("artifact"));
            }
            total = total
                .checked_add(artifact.byte_len)
                .ok_or(Error::InvalidManifest("artifact size"))?;
            vocabulary_found |= artifact.name == self.tokenizer.vocabulary_artifact;
        }
        if total > MAX_ARTIFACT_BYTES || !vocabulary_found {
            return Err(Error::InvalidManifest("package or tokenizer artifact"));
        }
        Ok(())
    }
}

/// Implementations must verify exact length and SHA-256 against a trusted manifest before loading.
pub trait ArtifactVerifier {
    fn verify(&self, artifact: &Artifact) -> Result<(), Error>;
}
pub fn verify_artifacts(
    manifest: &ModelManifest,
    verifier: &impl ArtifactVerifier,
) -> Result<(), Error> {
    manifest.validate()?;
    for artifact in &manifest.artifacts {
        verifier.verify(artifact)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn check(&self) -> Result<(), Error> {
        if self.0.load(Ordering::Acquire) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// A lease is owned by the shared aggregate scheduler, including worker cleanup.
pub trait ResourceLease {}
pub trait ResourceAdmission {
    type Lease: ResourceLease;
    fn reserve(&self, bytes: u64) -> Result<Self::Lease, Error>;
}

impl ResourceLease for recalldesk_worker::resources::ResourceReservation {}
impl ResourceAdmission for recalldesk_worker::resources::ResourceLedger {
    type Lease = recalldesk_worker::resources::ResourceReservation;

    fn reserve(&self, bytes: u64) -> Result<Self::Lease, Error> {
        let amounts = recalldesk_worker::resources::ResourceAmounts::ZERO.with(
            recalldesk_worker::resources::ResourceCategory::IpcStaging,
            recalldesk_worker::resources::ResourceBytes(bytes),
        );
        self.reserve(amounts).map_err(|_| Error::ResourceExhausted)
    }
}

/// Keeps the caller's shared-ledger lease alive through validation and inference.
/// A native worker owner must retain its lease through confirmed cleanup.
pub fn infer_admitted<R: InferenceRuntime, A: ResourceAdmission>(
    runtime: &mut R,
    manifest: &ModelManifest,
    batch: &TokenBatch,
    admission: &A,
    cancellation: &Cancellation,
) -> Result<Embeddings, Error> {
    manifest.validate()?;
    batch.validate(&manifest.tokenizer)?;
    cancellation.check()?;
    let tokens = batch.token_ids.iter().try_fold(0u64, |sum, ids| {
        sum.checked_add(u64::try_from(ids.len()).map_err(|_| Error::ResourceExhausted)?)
            .ok_or(Error::ResourceExhausted)
    })?;
    let output = u64::try_from(batch.token_ids.len())
        .map_err(|_| Error::ResourceExhausted)?
        .checked_mul(u64::try_from(manifest.dimensions).map_err(|_| Error::ResourceExhausted)?)
        .and_then(|n| n.checked_mul(4))
        .ok_or(Error::ResourceExhausted)?;
    let bytes = tokens
        .checked_mul(4)
        .and_then(|n| n.checked_add(output))
        .ok_or(Error::ResourceExhausted)?;
    let _lease = admission.reserve(bytes)?;
    let result = runtime.infer(batch, cancellation)?;
    cancellation.check()?;
    result.validate(manifest, batch.token_ids.len())?;
    Ok(result)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenBatch {
    pub token_ids: Vec<Vec<u32>>,
}
impl TokenBatch {
    pub fn validate(&self, tokenizer: &TokenizerContract) -> Result<(), Error> {
        if self.token_ids.is_empty() || self.token_ids.len() > MAX_BATCH {
            return Err(Error::InvalidRequest("batch size"));
        }
        if self.token_ids.iter().any(|ids| {
            ids.is_empty()
                || ids.len() > tokenizer.max_tokens
                || ids
                    .iter()
                    .any(|id| *id == 0 || *id >= tokenizer.vocabulary_size)
        }) {
            return Err(Error::InvalidRequest("token sequence"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Embeddings {
    pub model: ModelIdentity,
    pub vectors: Vec<Vec<f32>>,
}
impl Embeddings {
    pub fn validate(&self, manifest: &ModelManifest, batch_size: usize) -> Result<(), Error> {
        if self.model != manifest.identity {
            return Err(Error::IncompatibleModel);
        }
        if self.vectors.len() != batch_size {
            return Err(Error::InvalidEmbedding("batch size"));
        }
        for vector in &self.vectors {
            if vector.len() != manifest.dimensions || vector.iter().any(|value| !value.is_finite())
            {
                return Err(Error::InvalidEmbedding("dimension or non-finite value"));
            }
            let norm = vector
                .iter()
                .map(|value| f64::from(*value) * f64::from(*value))
                .sum::<f64>();
            if !norm.is_finite() || norm <= 0.0 || (norm - 1.0).abs() > 0.01 {
                return Err(Error::InvalidEmbedding("normalization"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lifecycle {
    #[default]
    Unloaded,
    Ready,
    Busy,
}
pub trait InferenceRuntime {
    fn lifecycle(&self) -> Lifecycle;
    fn load(&mut self, manifest: ModelManifest, cancellation: &Cancellation) -> Result<(), Error>;
    fn infer(
        &mut self,
        batch: &TokenBatch,
        cancellation: &Cancellation,
    ) -> Result<Embeddings, Error>;
    fn unload(&mut self) -> Result<(), Error>;
}

/// Deterministic contract fixture; it makes no quality or model-compatibility claim.
#[derive(Default)]
pub struct SyntheticRuntime {
    manifest: Option<ModelManifest>,
    state: Lifecycle,
}
impl InferenceRuntime for SyntheticRuntime {
    fn lifecycle(&self) -> Lifecycle {
        self.state
    }
    fn load(&mut self, manifest: ModelManifest, cancellation: &Cancellation) -> Result<(), Error> {
        if self.state != Lifecycle::Unloaded {
            return Err(Error::InvalidLifecycle);
        }
        cancellation.check()?;
        manifest.validate()?;
        self.manifest = Some(manifest);
        self.state = Lifecycle::Ready;
        Ok(())
    }
    fn infer(
        &mut self,
        batch: &TokenBatch,
        cancellation: &Cancellation,
    ) -> Result<Embeddings, Error> {
        if self.state != Lifecycle::Ready {
            return Err(Error::InvalidLifecycle);
        }
        let manifest = self.manifest.as_ref().ok_or(Error::InvalidLifecycle)?;
        cancellation.check()?;
        batch.validate(&manifest.tokenizer)?;
        self.state = Lifecycle::Busy;
        let result = (|| {
            let mut vectors = Vec::with_capacity(batch.token_ids.len());
            for ids in &batch.token_ids {
                cancellation.check()?;
                let mut vector = vec![0.0f32; manifest.dimensions];
                let index = ids.iter().fold(0u64, |hash, id| {
                    hash.wrapping_mul(31).wrapping_add(u64::from(*id))
                }) % manifest.dimensions as u64;
                vector[index as usize] = 1.0;
                vectors.push(vector);
            }
            cancellation.check()?;
            let result = Embeddings {
                model: manifest.identity.clone(),
                vectors,
            };
            result.validate(manifest, batch.token_ids.len())?;
            Ok(result)
        })();
        self.state = Lifecycle::Ready;
        result
    }
    fn unload(&mut self) -> Result<(), Error> {
        if self.state != Lifecycle::Ready {
            return Err(Error::InvalidLifecycle);
        }
        self.manifest = None;
        self.state = Lifecycle::Unloaded;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Full;
    impl ResourceAdmission for Full {
        type Lease = TestLease;
        fn reserve(&self, _: u64) -> Result<TestLease, Error> {
            Err(Error::ResourceExhausted)
        }
    }
    struct TestLease;
    impl ResourceLease for TestLease {}
    fn manifest() -> ModelManifest {
        ModelManifest {
            identity: ModelIdentity {
                repository: "synthetic/model".into(),
                immutable_revision: "rev-1".into(),
                manifest_version: 1,
                manifest_sha256: [1; 32],
            },
            artifacts: vec![Artifact {
                name: "tokens.json".into(),
                byte_len: 4,
                sha256: [2; 32],
            }],
            tokenizer: TokenizerContract {
                revision: "tok-1".into(),
                vocabulary_artifact: "tokens.json".into(),
                vocabulary_size: 100,
                max_tokens: 4,
                query_prefix: String::new(),
                passage_prefix: String::new(),
            },
            dimensions: 4,
            pooling_revision: "pool-1".into(),
            normalization_revision: "l2-1".into(),
            runtime_compatibility: "synthetic-1".into(),
            license_notice: "synthetic fixture".into(),
        }
    }
    #[test]
    fn release_profile_denies_synthetic_worker_launch() {
        if !cfg!(debug_assertions) {
            assert_eq!(
                SyntheticInferenceWorker::infer(
                    &TokenBatch {
                        token_ids: vec![vec![1]],
                    },
                    &Cancellation::default(),
                    std::time::Duration::from_secs(1),
                )
                .err(),
                Some(Error::WorkerTrustRejected)
            );
        }
    }

    #[test]
    fn malformed_manifests_rejected() {
        let mut m = manifest();
        assert!(m.validate().is_ok());
        m.artifacts[0].name = "../escape".into();
        assert!(matches!(m.validate(), Err(Error::InvalidManifest(_))));
        m = manifest();
        m.artifacts.push(m.artifacts[0].clone());
        assert!(m.validate().is_err());
        m = manifest();
        m.artifacts[0].byte_len = u64::MAX;
        assert!(m.validate().is_err());
        m = manifest();
        m.tokenizer.max_tokens = MAX_TOKENS + 1;
        assert!(m.validate().is_err());
        m = manifest();
        m.artifacts[0].name = "MODEL.PKL".into();
        assert!(m.validate().is_err());
    }
    #[test]
    fn bad_vectors_and_identity_rejected() {
        let m = manifest();
        let mut result = Embeddings {
            model: m.identity.clone(),
            vectors: vec![vec![1.0, 0.0, 0.0, 0.0]],
        };
        assert!(result.validate(&m, 1).is_ok());
        result.vectors[0][0] = f32::NAN;
        assert!(matches!(
            result.validate(&m, 1),
            Err(Error::InvalidEmbedding(_))
        ));
        result.vectors[0] = vec![f32::INFINITY; 4];
        assert!(result.validate(&m, 1).is_err());
        result.vectors[0] = vec![0.0; 3];
        assert!(result.validate(&m, 1).is_err());
        result.vectors[0] = vec![0.0; 4];
        assert!(result.validate(&m, 1).is_err());
        result.vectors[0] = vec![1.0, 0.0, 0.0, 0.0];
        result.model.immutable_revision = "wrong".into();
        assert_eq!(result.validate(&m, 1), Err(Error::IncompatibleModel));
    }
    #[test]
    fn bounded_requests_and_resource_exhaustion() {
        let m = manifest();
        assert!(
            TokenBatch {
                token_ids: vec![vec![1]; MAX_BATCH + 1]
            }
            .validate(&m.tokenizer)
            .is_err()
        );
        assert!(
            TokenBatch {
                token_ids: vec![vec![1; 5]]
            }
            .validate(&m.tokenizer)
            .is_err()
        );
        assert!(
            TokenBatch {
                token_ids: vec![vec![100]]
            }
            .validate(&m.tokenizer)
            .is_err()
        );
        assert!(matches!(Full.reserve(1024), Err(Error::ResourceExhausted)));
        let mut runtime = SyntheticRuntime::default();
        let cancellation = Cancellation::default();
        runtime.load(m.clone(), &cancellation).unwrap();
        assert_eq!(
            infer_admitted(
                &mut runtime,
                &m,
                &TokenBatch {
                    token_ids: vec![vec![1]]
                },
                &Full,
                &cancellation
            ),
            Err(Error::ResourceExhausted)
        );
    }
    #[test]
    fn cancellation_and_lifecycle() {
        let mut runtime = SyntheticRuntime::default();
        let cancelled = Cancellation::default();
        cancelled.cancel();
        assert_eq!(runtime.load(manifest(), &cancelled), Err(Error::Cancelled));
        assert_eq!(runtime.lifecycle(), Lifecycle::Unloaded);
        let live = Cancellation::default();
        assert!(runtime.load(manifest(), &live).is_ok());
        assert_eq!(
            runtime.load(manifest(), &live),
            Err(Error::InvalidLifecycle)
        );
        assert_eq!(
            runtime.infer(
                &TokenBatch {
                    token_ids: vec![vec![1]]
                },
                &cancelled
            ),
            Err(Error::Cancelled)
        );
        assert_eq!(runtime.lifecycle(), Lifecycle::Ready);
        let batch = TokenBatch {
            token_ids: vec![vec![1, 2], vec![3]],
        };
        let first = runtime.infer(&batch, &live).unwrap();
        assert_eq!(first, runtime.infer(&batch, &live).unwrap());
        assert!(runtime.unload().is_ok());
        assert_eq!(runtime.unload(), Err(Error::InvalidLifecycle));
        assert_eq!(runtime.infer(&batch, &live), Err(Error::InvalidLifecycle));
    }
    #[test]
    fn verifier_rejection_stops_package() {
        struct Reject;
        impl ArtifactVerifier for Reject {
            fn verify(&self, _: &Artifact) -> Result<(), Error> {
                Err(Error::ArtifactRejected)
            }
        }
        assert_eq!(
            verify_artifacts(&manifest(), &Reject),
            Err(Error::ArtifactRejected)
        );
    }
}
