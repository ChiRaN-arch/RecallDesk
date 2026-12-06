//! Offline byte verification. No filesystem path or network API is accepted here.

use crate::{Artifact, Cancellation, Error, MAX_ARTIFACT_BYTES, ModelManifest, ResourceAdmission};
use sha2::{Digest, Sha256};
use std::io::Read;

/// The source must open an app-owned, already authorized immutable handle.
/// `name` is checked against the manifest before any bytes are accepted.
pub struct ArtifactStream {
    pub name: String,
    pub reader: Box<dyn Read>,
}

/// An implementation must reject symlinks/reparse points and user-controlled paths,
/// and must never fetch bytes from a network service.
pub trait OfflineArtifactSource {
    fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, Error>;
}

/// The policy compares every field against a trusted pinned manifest, not a
/// digest value claimed inside an untrusted manifest.
pub trait PackagePolicy {
    fn permits(&self, manifest: &ModelManifest) -> bool;
}

pub struct VerifiedArtifact {
    name: String,
    bytes: Vec<u8>,
}
impl VerifiedArtifact {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Retains the shared-ledger lease while verified bytes remain accessible.
pub struct VerifiedPackage<L> {
    manifest: ModelManifest,
    artifacts: Vec<VerifiedArtifact>,
    _lease: L,
}
impl<L> VerifiedPackage<L> {
    pub fn manifest(&self) -> &ModelManifest {
        &self.manifest
    }
    pub fn artifact(&self, name: &str) -> Option<&[u8]> {
        self.artifacts
            .iter()
            .find(|item| item.name == name)
            .map(VerifiedArtifact::bytes)
    }
}

fn read_verified(
    artifact: &Artifact,
    source: &impl OfflineArtifactSource,
    cancellation: &Cancellation,
) -> Result<VerifiedArtifact, Error> {
    cancellation.check()?;
    let mut stream = source.open(artifact)?;
    if stream.name != artifact.name {
        return Err(Error::ArtifactRejected);
    }
    let capacity = usize::try_from(artifact.byte_len).map_err(|_| Error::ResourceExhausted)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| Error::ResourceExhausted)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 8192];
    loop {
        cancellation.check()?;
        let read = stream
            .reader
            .read(&mut buffer)
            .map_err(|_| Error::ArtifactRejected)?;
        if read == 0 {
            break;
        }
        let next = bytes
            .len()
            .checked_add(read)
            .ok_or(Error::ResourceExhausted)?;
        if next > capacity {
            return Err(Error::ArtifactRejected);
        }
        hash.update(&buffer[..read]);
        bytes.extend_from_slice(&buffer[..read]);
    }
    cancellation.check()?;
    if bytes.len() != capacity || hash.finalize().as_slice() != artifact.sha256 {
        return Err(Error::ArtifactRejected);
    }
    Ok(VerifiedArtifact {
        name: artifact.name.clone(),
        bytes,
    })
}

/// Verifies only allowlisted model identities. No bytes escape on partial failure.
pub fn verify_package<A: ResourceAdmission>(
    manifest: ModelManifest,
    policy: &impl PackagePolicy,
    source: &impl OfflineArtifactSource,
    admission: &A,
    cancellation: &Cancellation,
) -> Result<VerifiedPackage<A::Lease>, Error> {
    manifest.validate()?;
    if !policy.permits(&manifest) {
        return Err(Error::ArtifactRejected);
    }
    cancellation.check()?;
    let total = manifest.artifacts.iter().try_fold(0u64, |sum, item| {
        sum.checked_add(item.byte_len)
            .ok_or(Error::ResourceExhausted)
    })?;
    let lease = admission.reserve(total)?;
    let mut artifacts = Vec::with_capacity(manifest.artifacts.len());
    for artifact in &manifest.artifacts {
        artifacts.push(read_verified(artifact, source, cancellation)?);
    }
    cancellation.check()?;
    Ok(VerifiedPackage {
        manifest,
        artifacts,
        _lease: lease,
    })
}

/// Pinned Windows CPU runtime; no execution provider or model is loaded here.
pub struct RuntimeSpec {
    pub version: String,
    pub artifact: Artifact,
}
pub trait RuntimePolicy {
    fn permits(&self, version: &str, sha256: &[u8; 32]) -> bool;
}
pub struct VerifiedRuntime<L> {
    artifact: VerifiedArtifact,
    _lease: L,
}
impl<L> VerifiedRuntime<L> {
    pub fn bytes(&self) -> &[u8] {
        self.artifact.bytes()
    }
}
impl RuntimeSpec {
    pub fn validate(&self) -> Result<(), Error> {
        if self.version != "1.31.0"
            || self.artifact.name != "onnxruntime.dll"
            || self.artifact.byte_len == 0
            || self.artifact.byte_len > MAX_ARTIFACT_BYTES
            || self.artifact.sha256 == [0; 32]
        {
            return Err(Error::InvalidManifest("runtime specification"));
        }
        Ok(())
    }
}

/// Caller must supply a trusted, pinned runtime spec and retain returned bytes until load.
pub fn verify_runtime<A: ResourceAdmission>(
    spec: &RuntimeSpec,
    policy: &impl RuntimePolicy,
    source: &impl OfflineArtifactSource,
    admission: &A,
    cancellation: &Cancellation,
) -> Result<VerifiedRuntime<A::Lease>, Error> {
    spec.validate()?;
    if !policy.permits(&spec.version, &spec.artifact.sha256) {
        return Err(Error::ArtifactRejected);
    }
    cancellation.check()?;
    let lease = admission.reserve(spec.artifact.byte_len)?;
    let artifact = read_verified(&spec.artifact, source, cancellation)?;
    Ok(VerifiedRuntime {
        artifact,
        _lease: lease,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ModelIdentity, ResourceLease, TokenizerContract};
    use std::{cell::Cell, io::Cursor, rc::Rc};

    struct Admission {
        cap: u64,
        live: Rc<Cell<u32>>,
    }
    struct Lease(Rc<Cell<u32>>);
    impl ResourceLease for Lease {}
    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }
    impl ResourceAdmission for Admission {
        type Lease = Lease;
        fn reserve(&self, bytes: u64) -> Result<Lease, Error> {
            if bytes > self.cap {
                return Err(Error::ResourceExhausted);
            }
            self.live.set(self.live.get() + 1);
            Ok(Lease(self.live.clone()))
        }
    }
    struct ModelAllow(ModelManifest);
    impl PackagePolicy for ModelAllow {
        fn permits(&self, manifest: &ModelManifest) -> bool {
            manifest == &self.0
        }
    }
    struct Allow([u8; 32]);
    impl RuntimePolicy for Allow {
        fn permits(&self, version: &str, digest: &[u8; 32]) -> bool {
            version == "1.31.0" && digest == &self.0
        }
    }
    struct Source {
        name: String,
        bytes: Vec<u8>,
    }
    impl OfflineArtifactSource for Source {
        fn open(&self, _: &Artifact) -> Result<ArtifactStream, Error> {
            Ok(ArtifactStream {
                name: self.name.clone(),
                reader: Box::new(Cursor::new(self.bytes.clone())),
            })
        }
    }
    fn digest(bytes: &[u8]) -> [u8; 32] {
        Sha256::digest(bytes).into()
    }
    fn manifest() -> ModelManifest {
        ModelManifest {
            identity: ModelIdentity {
                repository: "synthetic/model".into(),
                immutable_revision: "rev-1".into(),
                manifest_version: 1,
                manifest_sha256: [7; 32],
            },
            artifacts: vec![Artifact {
                name: "tokens.json".into(),
                byte_len: 4,
                sha256: digest(b"data"),
            }],
            tokenizer: TokenizerContract {
                revision: "tok-1".into(),
                vocabulary_artifact: "tokens.json".into(),
                vocabulary_size: 10,
                max_tokens: 4,
                query_prefix: String::new(),
                passage_prefix: String::new(),
            },
            dimensions: 4,
            pooling_revision: "pool-1".into(),
            normalization_revision: "l2-1".into(),
            runtime_compatibility: "ort-1.31".into(),
            license_notice: "test".into(),
        }
    }
    fn admission(cap: u64) -> Admission {
        Admission {
            cap,
            live: Rc::new(Cell::new(0)),
        }
    }
    #[test]
    fn verified_bytes_hold_reservation() {
        let admission = admission(4);
        let package = verify_package(
            manifest(),
            &ModelAllow(manifest()),
            &Source {
                name: "tokens.json".into(),
                bytes: b"data".to_vec(),
            },
            &admission,
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(package.artifact("tokens.json"), Some(b"data".as_slice()));
        assert_eq!(admission.live.get(), 1);
        drop(package);
        assert_eq!(admission.live.get(), 0);
    }
    #[test]
    fn tamper_length_and_path_substitution_fail_closed() {
        let admission = admission(4);
        for (name, bytes) in [
            ("tokens.json", b"evil".as_slice()),
            ("tokens.json", b"dat".as_slice()),
            ("tokens.json", b"data!".as_slice()),
            ("other.json", b"data".as_slice()),
        ] {
            let source = Source {
                name: name.into(),
                bytes: bytes.to_vec(),
            };
            assert!(matches!(
                verify_package(
                    manifest(),
                    &ModelAllow(manifest()),
                    &source,
                    &admission,
                    &Cancellation::default()
                ),
                Err(Error::ArtifactRejected)
            ));
            assert_eq!(admission.live.get(), 0);
        }
    }
    #[test]
    fn unauthorized_malformed_and_exhausted_rejected_before_open() {
        let source = Source {
            name: "tokens.json".into(),
            bytes: b"data".to_vec(),
        };
        assert!(matches!(
            verify_package(
                manifest(),
                &ModelAllow({
                    let mut other = manifest();
                    other.identity.manifest_sha256 = [0; 32];
                    other
                }),
                &source,
                &admission(4),
                &Cancellation::default()
            ),
            Err(Error::ArtifactRejected)
        ));
        let mut forged = manifest();
        forged.artifacts[0].sha256 = [9; 32];
        assert!(matches!(
            verify_package(
                forged,
                &ModelAllow(manifest()),
                &source,
                &admission(4),
                &Cancellation::default()
            ),
            Err(Error::ArtifactRejected)
        ));
        let mut nested = manifest();
        nested.artifacts[0].name = "safe/path/tokens.json".into();
        nested.tokenizer.vocabulary_artifact = "safe/path/tokens.json".into();
        assert!(nested.validate().is_ok());
        for name in [
            "../tokens.json",
            "nested/../tokens.json",
            "nested//tokens.json",
            "/tokens.json",
            "nested\\tokens.json",
        ] {
            let mut malformed = manifest();
            malformed.artifacts[0].name = name.into();
            assert!(matches!(
                verify_package(
                    malformed,
                    &ModelAllow(manifest()),
                    &source,
                    &admission(4),
                    &Cancellation::default()
                ),
                Err(Error::InvalidManifest(_))
            ));
        }
        assert!(matches!(
            verify_package(
                manifest(),
                &ModelAllow(manifest()),
                &source,
                &admission(3),
                &Cancellation::default()
            ),
            Err(Error::ResourceExhausted)
        ));
    }
    #[test]
    fn cancellation_releases_reservation() {
        struct CancellingSource(Cancellation);
        impl OfflineArtifactSource for CancellingSource {
            fn open(&self, _: &Artifact) -> Result<ArtifactStream, Error> {
                self.0.cancel();
                Ok(ArtifactStream {
                    name: "tokens.json".into(),
                    reader: Box::new(Cursor::new(b"data".to_vec())),
                })
            }
        }
        let admission = admission(4);
        let cancellation = Cancellation::default();
        assert!(matches!(
            verify_package(
                manifest(),
                &ModelAllow(manifest()),
                &CancellingSource(cancellation.clone()),
                &admission,
                &cancellation
            ),
            Err(Error::Cancelled)
        ));
        assert_eq!(admission.live.get(), 0);
    }
    #[test]
    fn pinned_runtime_contract_and_integrity() {
        let spec = RuntimeSpec {
            version: "1.31.0".into(),
            artifact: Artifact {
                name: "onnxruntime.dll".into(),
                byte_len: 4,
                sha256: digest(b"data"),
            },
        };
        let admission = admission(4);
        let source = Source {
            name: "onnxruntime.dll".into(),
            bytes: b"data".to_vec(),
        };
        assert!(matches!(
            verify_runtime(
                &spec,
                &Allow([0; 32]),
                &source,
                &admission,
                &Cancellation::default()
            ),
            Err(Error::ArtifactRejected)
        ));
        let incompatible = RuntimeSpec {
            version: "1.30.0".into(),
            artifact: spec.artifact.clone(),
        };
        assert!(matches!(
            verify_runtime(
                &incompatible,
                &Allow(spec.artifact.sha256),
                &source,
                &admission,
                &Cancellation::default()
            ),
            Err(Error::InvalidManifest("runtime specification"))
        ));
        let runtime = verify_runtime(
            &spec,
            &Allow(spec.artifact.sha256),
            &source,
            &admission,
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(runtime.bytes(), b"data");
        assert_eq!(admission.live.get(), 1);
        drop(runtime);
        assert_eq!(admission.live.get(), 0);
        let missing = Source {
            name: "onnxruntime.dll".into(),
            bytes: Vec::new(),
        };
        assert!(matches!(
            verify_runtime(
                &spec,
                &Allow(spec.artifact.sha256),
                &missing,
                &admission,
                &Cancellation::default()
            ),
            Err(Error::ArtifactRejected)
        ));
        assert_eq!(admission.live.get(), 0);
        let bad = RuntimeSpec {
            version: "1.31.0".into(),
            artifact: Artifact {
                name: "other.dll".into(),
                ..spec.artifact
            },
        };
        assert!(matches!(bad.validate(), Err(Error::InvalidManifest(_))));
        let unsafe_path = RuntimeSpec {
            version: "1.31.0".into(),
            artifact: Artifact {
                name: "../onnxruntime.dll".into(),
                byte_len: 4,
                sha256: digest(b"data"),
            },
        };
        assert!(matches!(
            unsafe_path.validate(),
            Err(Error::InvalidManifest("runtime specification"))
        ));
    }
}
