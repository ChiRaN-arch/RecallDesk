//! Bounded versioned inference wire protocol. Frames use an 8-byte little-endian header.
use crate::{
    Cancellation, Embeddings, Error, InferenceRuntime, Lifecycle, ModelIdentity, ModelManifest,
    TokenBatch,
};
use std::io::{Read, Write};

pub const PROTOCOL_VERSION: u32 = 1;
pub const HEADER_BYTES: usize = 8;
/// Bounded IPC payload cap: accommodates one unpooled MiniLM output
/// (`128 * 384 * sizeof(f32)`) while remaining far below staging limits.
pub const MAX_FRAME_BYTES: usize = 256 * 1024;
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

struct Encoder(Vec<u8>);
impl Encoder {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let length = u32::try_from(bytes.len()).map_err(|_| Error::ResourceExhausted)?;
        self.0.extend_from_slice(&length.to_le_bytes());
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn string(&mut self, value: &str) -> Result<(), Error> {
        self.bytes(value.as_bytes())
    }
    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn identity(&mut self, value: &ModelIdentity) -> Result<(), Error> {
        self.string(&value.repository)?;
        self.string(&value.immutable_revision)?;
        self.u32(value.manifest_version);
        self.0.extend_from_slice(&value.manifest_sha256);
        Ok(())
    }
}

struct Decoder<'a> {
    bytes: &'a [u8],
    offset: usize,
}
impl<'a> Decoder<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or(Error::InvalidRequest("wire overflow"))?;
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or(Error::InvalidRequest("truncated payload"))?;
        self.offset = end;
        Ok(value)
    }
    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(
            self.take(4)?
                .try_into()
                .map_err(|_| Error::InvalidRequest("integer"))?,
        ))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(
            self.take(8)?
                .try_into()
                .map_err(|_| Error::InvalidRequest("integer"))?,
        ))
    }
    fn bytes(&mut self, maximum: usize) -> Result<&'a [u8], Error> {
        let length = usize::try_from(self.u32()?).map_err(|_| Error::ResourceExhausted)?;
        if length > maximum {
            return Err(Error::InvalidRequest("field limit"));
        }
        self.take(length)
    }
    fn string(&mut self) -> Result<String, Error> {
        String::from_utf8(self.bytes(128)?.to_vec())
            .map_err(|_| Error::InvalidRequest("string utf8"))
    }
    fn identity(&mut self) -> Result<ModelIdentity, Error> {
        let repository = self.string()?;
        let immutable_revision = self.string()?;
        let manifest_version = self.u32()?;
        let manifest_sha256 = self
            .take(32)?
            .try_into()
            .map_err(|_| Error::InvalidRequest("model digest"))?;
        Ok(ModelIdentity {
            repository,
            immutable_revision,
            manifest_version,
            manifest_sha256,
        })
    }
}

pub fn encode_request(request: &Request) -> Result<Vec<u8>, Error> {
    let mut payload_size = 1usize;
    match request {
        Request::Infer { model, batch, .. } => {
            if batch.token_ids.is_empty() || batch.token_ids.len() > crate::MAX_BATCH {
                return Err(Error::InvalidRequest("batch limit"));
            }
            validate_wire_identity(model)?;
            payload_size = checked_size(payload_size, 8 + 8 + identity_wire_size(model) + 4)?;
            for sequence in &batch.token_ids {
                if sequence.is_empty() || sequence.len() > crate::MAX_TOKENS {
                    return Err(Error::InvalidRequest("token sequence limit"));
                }
                payload_size = checked_size(payload_size, 4 + sequence.len() * 4)?;
            }
        }
        Request::Cancel { .. } => payload_size = checked_size(payload_size, 8)?,
        Request::Shutdown => {}
    }
    if payload_size > MAX_FRAME_BYTES {
        return Err(Error::InvalidRequest("request frame limit"));
    }
    let mut out = Encoder::new();
    out.0
        .try_reserve_exact(payload_size)
        .map_err(|_| Error::ResourceExhausted)?;
    match request {
        Request::Infer {
            request_id,
            deadline_unix_ms,
            model,
            batch,
        } => {
            out.0.push(1);
            out.u64(*request_id);
            out.u64(*deadline_unix_ms);
            out.identity(model)?;
            out.u32(u32::try_from(batch.token_ids.len()).map_err(|_| Error::ResourceExhausted)?);
            for sequence in &batch.token_ids {
                out.u32(u32::try_from(sequence.len()).map_err(|_| Error::ResourceExhausted)?);
                for token in sequence {
                    out.u32(*token);
                }
            }
        }
        Request::Cancel { request_id } => {
            out.0.push(2);
            out.u64(*request_id);
        }
        Request::Shutdown => out.0.push(3),
    }
    if out.0.is_empty() || out.0.len() > MAX_FRAME_BYTES {
        return Err(Error::InvalidRequest("request frame limit"));
    }
    Ok(out.0)
}

pub fn decode_request(bytes: &[u8]) -> Result<Request, Error> {
    if bytes.is_empty() || bytes.len() > MAX_FRAME_BYTES {
        return Err(Error::InvalidRequest("request payload limit"));
    }
    let mut input = Decoder { bytes, offset: 0 };
    let request = match input.u8()? {
        1 => {
            let request_id = input.u64()?;
            let deadline_unix_ms = input.u64()?;
            let model = input.identity()?;
            let count = input.u32()? as usize;
            if count == 0 || count > crate::MAX_BATCH {
                return Err(Error::InvalidRequest("batch limit"));
            }
            let mut token_ids = Vec::new();
            token_ids
                .try_reserve_exact(count)
                .map_err(|_| Error::ResourceExhausted)?;
            for _ in 0..count {
                let length = input.u32()? as usize;
                if length == 0 || length > crate::MAX_TOKENS {
                    return Err(Error::InvalidRequest("token limit"));
                }
                let mut sequence = Vec::new();
                sequence
                    .try_reserve_exact(length)
                    .map_err(|_| Error::ResourceExhausted)?;
                for _ in 0..length {
                    sequence.push(input.u32()?);
                }
                token_ids.push(sequence);
            }
            Request::Infer {
                request_id,
                deadline_unix_ms,
                model,
                batch: TokenBatch { token_ids },
            }
        }
        2 => Request::Cancel {
            request_id: input.u64()?,
        },
        3 => Request::Shutdown,
        _ => return Err(Error::InvalidRequest("request tag")),
    };
    if input.offset != bytes.len() {
        return Err(Error::InvalidRequest("trailing request bytes"));
    }
    Ok(request)
}

pub fn encode_response(response: &Response) -> Result<Vec<u8>, Error> {
    let mut payload_size = 1usize;
    match response {
        Response::Result { embeddings, .. } => {
            validate_wire_identity(&embeddings.model)?;
            if embeddings.vectors.is_empty() || embeddings.vectors.len() > crate::MAX_BATCH {
                return Err(Error::InvalidEmbedding("vector count limit"));
            }
            payload_size =
                checked_size(payload_size, 8 + identity_wire_size(&embeddings.model) + 4)?;
            for vector in &embeddings.vectors {
                if vector.is_empty() || vector.len() > crate::MAX_DIMENSIONS {
                    return Err(Error::InvalidEmbedding("dimension limit"));
                }
                payload_size = checked_size(payload_size, 4 + vector.len() * 4)?;
            }
        }
        Response::Cancelled { .. } => payload_size = checked_size(payload_size, 8)?,
        Response::Error { .. } => payload_size = checked_size(payload_size, 9)?,
        Response::Stopped => {}
    }
    if payload_size > MAX_FRAME_BYTES {
        return Err(Error::InvalidEmbedding("response frame limit"));
    }
    let mut out = Encoder::new();
    out.0
        .try_reserve_exact(payload_size)
        .map_err(|_| Error::ResourceExhausted)?;
    match response {
        Response::Result {
            request_id,
            embeddings,
        } => {
            out.0.push(1);
            out.u64(*request_id);
            out.identity(&embeddings.model)?;
            out.u32(u32::try_from(embeddings.vectors.len()).map_err(|_| Error::ResourceExhausted)?);
            for vector in &embeddings.vectors {
                out.u32(u32::try_from(vector.len()).map_err(|_| Error::ResourceExhausted)?);
                for value in vector {
                    out.0.extend_from_slice(&value.to_bits().to_le_bytes());
                }
            }
        }
        Response::Cancelled { request_id } => {
            out.0.push(2);
            out.u64(*request_id);
        }
        Response::Error { request_id, code } => {
            out.0.push(3);
            out.u64(*request_id);
            out.0.push(*code);
        }
        Response::Stopped => out.0.push(4),
    }
    if out.0.is_empty() || out.0.len() > MAX_FRAME_BYTES {
        return Err(Error::InvalidEmbedding("response frame limit"));
    }
    Ok(out.0)
}

fn checked_size(current: usize, addition: usize) -> Result<usize, Error> {
    current
        .checked_add(addition)
        .ok_or(Error::ResourceExhausted)
}

fn validate_wire_identity(identity: &crate::ModelIdentity) -> Result<(), Error> {
    if identity.repository.len() > 128 || identity.immutable_revision.len() > 128 {
        return Err(Error::InvalidRequest("model identity field limit"));
    }
    Ok(())
}

fn identity_wire_size(identity: &crate::ModelIdentity) -> usize {
    4 + identity.repository.len() + 4 + identity.immutable_revision.len() + 4 + 32
}

pub fn decode_response(bytes: &[u8]) -> Result<Response, Error> {
    if bytes.is_empty() || bytes.len() > MAX_FRAME_BYTES {
        return Err(Error::InvalidRequest("response payload limit"));
    }
    let mut input = Decoder { bytes, offset: 0 };
    let response = match input.u8()? {
        1 => {
            let request_id = input.u64()?;
            let model = input.identity()?;
            let count = input.u32()? as usize;
            if count == 0 || count > crate::MAX_BATCH {
                return Err(Error::InvalidEmbedding("vector count limit"));
            }
            let mut vectors = Vec::new();
            vectors
                .try_reserve_exact(count)
                .map_err(|_| Error::ResourceExhausted)?;
            for _ in 0..count {
                let dimensions = input.u32()? as usize;
                if dimensions == 0 || dimensions > crate::MAX_DIMENSIONS {
                    return Err(Error::InvalidEmbedding("dimension limit"));
                }
                let mut vector = Vec::new();
                vector
                    .try_reserve_exact(dimensions)
                    .map_err(|_| Error::ResourceExhausted)?;
                for _ in 0..dimensions {
                    vector.push(f32::from_bits(input.u32()?));
                }
                vectors.push(vector);
            }
            Response::Result {
                request_id,
                embeddings: Embeddings { model, vectors },
            }
        }
        2 => Response::Cancelled {
            request_id: input.u64()?,
        },
        3 => Response::Error {
            request_id: input.u64()?,
            code: input.u8()?,
        },
        4 => Response::Stopped,
        _ => return Err(Error::InvalidRequest("response tag")),
    };
    if input.offset != bytes.len() {
        return Err(Error::InvalidRequest("trailing response bytes"));
    }
    Ok(response)
}

pub fn write_frame(writer: &mut impl Write, payload: &[u8]) -> Result<(), Error> {
    writer
        .write_all(&frame(payload)?)
        .map_err(|_| Error::InvalidRequest("worker pipe write"))
}

pub fn read_frame(reader: &mut (impl Read + ?Sized)) -> Result<Vec<u8>, Error> {
    let mut header = [0u8; HEADER_BYTES];
    reader
        .read_exact(&mut header)
        .map_err(|_| Error::InvalidRequest("worker pipe read"))?;
    let length = u32::from_le_bytes(header[..4].try_into().unwrap_or([0; 4])) as usize;
    let version = u32::from_le_bytes(header[4..].try_into().unwrap_or([0; 4]));
    if version != PROTOCOL_VERSION || length == 0 || length > MAX_FRAME_BYTES {
        return Err(Error::InvalidRequest("worker frame header"));
    }
    let mut payload = Vec::new();
    payload
        .try_reserve_exact(length)
        .map_err(|_| Error::ResourceExhausted)?;
    payload.resize(length, 0);
    reader
        .read_exact(&mut payload)
        .map_err(|_| Error::InvalidRequest("worker frame truncated"))?;
    Ok(payload)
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
    fn binary_protocol_codecs_roundtrip_and_reject_trailing_data() {
        let model = manifest().identity;
        let request = Request::Infer {
            request_id: 41,
            deadline_unix_ms: 99,
            model: model.clone(),
            batch: TokenBatch {
                token_ids: vec![vec![1, 2], vec![3]],
            },
        };
        let encoded = encode_request(&request).unwrap();
        assert_eq!(decode_request(&encoded).unwrap(), request);
        let response = Response::Result {
            request_id: 41,
            embeddings: Embeddings {
                model,
                vectors: vec![vec![1.0, 0.0, 0.0, 0.0]; 2],
            },
        };
        let encoded = encode_response(&response).unwrap();
        assert_eq!(decode_response(&encoded).unwrap(), response);
        let mut trailing = encoded;
        trailing.push(0);
        assert!(decode_response(&trailing).is_err());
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
