//! Bounded versioned inference wire protocol. Frames use an 8-byte little-endian header.
use crate::{
    Cancellation, Embeddings, Error, InferenceRuntime, Lifecycle, ModelIdentity, ModelManifest,
    TokenBatch,
};

pub const PROTOCOL_VERSION: u32 = 1;
pub const HEADER_BYTES: usize = 8;
pub const MAX_FRAME_BYTES: usize = 40 * 1024;
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Infer {
        request_id: u64,
        deadline_unix_ms: u64,
        model: ModelIdentity,
        batch: TokenBatch,
    },
    Cancel {
        request_id: u64,
    },
    Shutdown,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    Result {
        request_id: u64,
        embeddings: Embeddings,
    },
    Cancelled {
        request_id: u64,
    },
    Error {
        request_id: u64,
        code: u8,
    },
    Stopped,
}

/// Protocol state binds each response to the sole outstanding request and manifest.
pub struct ParentGuard {
    manifest: ModelManifest,
    pending: Option<(u64, u64, usize)>,
}
impl ParentGuard {
    pub fn new(manifest: ModelManifest) -> Result<Self, Error> {
        manifest.validate()?;
        Ok(Self {
            manifest,
            pending: None,
        })
    }
    pub fn begin(&mut self, id: u64, deadline: u64, batch_size: usize) -> Result<(), Error> {
        if id == 0 || deadline == 0 || self.pending.is_some() {
            return Err(Error::InvalidRequest("worker busy or request identity"));
        }
        if batch_size == 0 || batch_size > crate::MAX_BATCH {
            return Err(Error::InvalidRequest("batch size"));
        }
        self.pending = Some((id, deadline, batch_size));
        Ok(())
    }
    pub fn validate_response(
        &mut self,
        response: Response,
        now_ms: u64,
    ) -> Result<Response, Error> {
        let (id, deadline, batch_size) = self.pending.ok_or(Error::InvalidLifecycle)?;
        if now_ms > deadline {
            self.pending = None;
            return Err(Error::Cancelled);
        }
        let valid = match &response {
            Response::Result {
                request_id,
                embeddings,
            } => *request_id == id && embeddings.validate(&self.manifest, batch_size).is_ok(),
            Response::Cancelled { request_id } => *request_id == id,
            Response::Error { request_id, code } => *request_id == id && *code <= 7,
            Response::Stopped => false,
        };
        if !valid {
            self.pending = None;
            return Err(Error::IncompatibleModel);
        }
        self.pending = None;
        Ok(response)
    }
    pub fn manifest(&self) -> &ModelManifest {
        &self.manifest
    }
}

/// Deterministic bounded framing: payload codec is intentionally typed and rejects trailing bytes.
pub fn frame(payload: &[u8]) -> Result<Vec<u8>, Error> {
    if payload.is_empty() || payload.len() > MAX_FRAME_BYTES {
        return Err(Error::InvalidRequest("frame bound"));
    }
    let len = u32::try_from(payload.len()).map_err(|_| Error::ResourceExhausted)?;
    let mut out = Vec::new();
    out.try_reserve_exact(HEADER_BYTES + payload.len())
        .map_err(|_| Error::ResourceExhausted)?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}
pub fn unframe(data: &[u8]) -> Result<&[u8], Error> {
    if data.len() < HEADER_BYTES {
        return Err(Error::InvalidRequest("short frame"));
    }
    let n = u32::from_le_bytes(
        data[..4]
            .try_into()
            .map_err(|_| Error::InvalidRequest("header"))?,
    ) as usize;
    let version = u32::from_le_bytes(
        data[4..8]
            .try_into()
            .map_err(|_| Error::InvalidRequest("header"))?,
    );
    if version != PROTOCOL_VERSION
        || n == 0
        || n > MAX_FRAME_BYTES
        || data.len() != HEADER_BYTES + n
    {
        return Err(Error::InvalidRequest("invalid frame"));
    }
    Ok(&data[HEADER_BYTES..])
}

/// Synthetic worker adapter preserves cancellation checks and refuses bad state transitions.
pub fn handle_synthetic<R: InferenceRuntime>(
    runtime: &mut R,
    request: Request,
    manifest: &ModelManifest,
    cancel: &Cancellation,
    now_ms: u64,
) -> Result<Response, Error> {
    match request {
        Request::Infer {
            request_id,
            deadline_unix_ms,
            model,
            batch,
        } => {
            if request_id == 0 || now_ms > deadline_unix_ms || model != manifest.identity {
                return Err(Error::IncompatibleModel);
            }
            if runtime.lifecycle() != Lifecycle::Ready {
                return Err(Error::InvalidLifecycle);
            }
            let embeddings = runtime.infer(&batch, cancel)?;
            embeddings.validate(manifest, batch.token_ids.len())?;
            Ok(Response::Result {
                request_id,
                embeddings,
            })
        }
        Request::Cancel { .. } => {
            cancel.cancel();
            Err(Error::Cancelled)
        }
        Request::Shutdown => {
            runtime.unload()?;
            Ok(Response::Stopped)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Artifact, Lifecycle, SyntheticRuntime, TokenizerContract};
    fn manifest() -> ModelManifest {
        ModelManifest {
            identity: ModelIdentity {
                repository: "synthetic/model".into(),
                immutable_revision: "r1".into(),
                manifest_version: 1,
                manifest_sha256: [1; 32],
            },
            artifacts: vec![Artifact {
                name: "vocab.json".into(),
                byte_len: 1,
                sha256: [2; 32],
            }],
            tokenizer: TokenizerContract {
                revision: "t1".into(),
                vocabulary_artifact: "vocab.json".into(),
                vocabulary_size: 10,
                max_tokens: 4,
                query_prefix: String::new(),
                passage_prefix: String::new(),
            },
            dimensions: 4,
            pooling_revision: "p1".into(),
            normalization_revision: "n1".into(),
            runtime_compatibility: "rt1".into(),
            license_notice: "synthetic".into(),
        }
    }
    #[test]
    fn frame_rejects_versions_lengths_and_bounds() {
        let mut f = frame(b"abc").unwrap();
        assert_eq!(unframe(&f).unwrap(), b"abc");
        f[4] = 2;
        assert!(unframe(&f).is_err());
        let mut f = frame(b"abc").unwrap();
        f[0] = 4;
        assert!(unframe(&f).is_err());
        let f = frame(b"abc").unwrap();
        assert!(unframe(&f[..f.len() - 1]).is_err());
        assert!(frame(&vec![0; MAX_FRAME_BYTES + 1]).is_err());
        let mut f = frame(b"abc").unwrap();
        f.push(0);
        assert!(unframe(&f).is_err());
    }
    #[test]
    fn parent_binds_id_model_vector_count_and_state() {
        let m = manifest();
        let mut guard = ParentGuard::new(m.clone()).unwrap();
        guard.begin(4, 100, 2).unwrap();
        let e = Embeddings {
            model: m.identity.clone(),
            vectors: vec![vec![1.0, 0.0, 0.0, 0.0]; 2],
        };
        assert!(
            guard
                .validate_response(
                    Response::Result {
                        request_id: 5,
                        embeddings: e.clone()
                    },
                    50
                )
                .is_err()
        );
        guard.begin(4, 100, 2).unwrap();
        assert!(
            guard
                .validate_response(
                    Response::Result {
                        request_id: 4,
                        embeddings: Embeddings {
                            vectors: vec![e.vectors[0].clone()],
                            ..e.clone()
                        }
                    },
                    50
                )
                .is_err()
        );
        guard.begin(4, 100, 2).unwrap();
        assert!(
            guard
                .validate_response(
                    Response::Error {
                        request_id: 4,
                        code: 255
                    },
                    50
                )
                .is_err()
        );
        guard.begin(4, 100, 2).unwrap();
        assert_eq!(
            guard.validate_response(Response::Stopped, 50),
            Err(Error::IncompatibleModel)
        );
        assert_eq!(
            guard.validate_response(Response::Cancelled { request_id: 4 }, 50),
            Err(Error::InvalidLifecycle)
        );
    }
    #[test]
    fn synthetic_roundtrip_and_hostile_inputs() {
        let m = manifest();
        let mut rt = SyntheticRuntime::default();
        let c = Cancellation::default();
        rt.load(m.clone(), &c).unwrap();
        let req = Request::Infer {
            request_id: 9,
            deadline_unix_ms: 100,
            model: m.identity.clone(),
            batch: TokenBatch {
                token_ids: vec![vec![1], vec![2]],
            },
        };
        let Response::Result {
            request_id,
            embeddings,
        } = handle_synthetic(&mut rt, req, &m, &c, 50).unwrap()
        else {
            panic!("result expected")
        };
        assert_eq!(request_id, 9);
        embeddings.validate(&m, 2).unwrap();
        assert!(
            handle_synthetic(
                &mut rt,
                Request::Infer {
                    request_id: 10,
                    deadline_unix_ms: 40,
                    model: m.identity.clone(),
                    batch: TokenBatch {
                        token_ids: vec![vec![1]]
                    }
                },
                &m,
                &c,
                50
            )
            .is_err()
        );
        let mut wrong = m.identity.clone();
        wrong.immutable_revision = "forged".into();
        assert!(
            handle_synthetic(
                &mut rt,
                Request::Infer {
                    request_id: 11,
                    deadline_unix_ms: 100,
                    model: wrong,
                    batch: TokenBatch {
                        token_ids: vec![vec![1]]
                    }
                },
                &m,
                &c,
                50
            )
            .is_err()
        );
        assert!(
            handle_synthetic(
                &mut rt,
                Request::Infer {
                    request_id: 12,
                    deadline_unix_ms: 100,
                    model: m.identity.clone(),
                    batch: TokenBatch {
                        token_ids: vec![vec![10]]
                    }
                },
                &m,
                &c,
                50
            )
            .is_err()
        );
        assert!(
            handle_synthetic(
                &mut rt,
                Request::Infer {
                    request_id: 12,
                    deadline_unix_ms: 100,
                    model: m.identity.clone(),
                    batch: TokenBatch {
                        token_ids: vec![vec![1]; crate::MAX_BATCH + 1]
                    }
                },
                &m,
                &c,
                50
            )
            .is_err()
        );
        let _ = Lifecycle::Ready;
    }
    #[test]
    fn cancellation_deadline_and_lifecycle_fail_closed() {
        let m = manifest();
        let c = Cancellation::default();
        let mut rt = SyntheticRuntime::default();
        assert_eq!(
            handle_synthetic(&mut rt, Request::Shutdown, &m, &c, 0),
            Err(Error::InvalidLifecycle)
        );
        rt.load(m.clone(), &c).unwrap();
        c.cancel();
        assert_eq!(
            handle_synthetic(
                &mut rt,
                Request::Infer {
                    request_id: 1,
                    deadline_unix_ms: 9,
                    model: m.identity.clone(),
                    batch: TokenBatch {
                        token_ids: vec![vec![1]]
                    }
                },
                &m,
                &c,
                1
            ),
            Err(Error::Cancelled)
        );
        assert_eq!(
            handle_synthetic(&mut rt, Request::Cancel { request_id: 1 }, &m, &c, 1),
            Err(Error::Cancelled)
        );
    }
}
