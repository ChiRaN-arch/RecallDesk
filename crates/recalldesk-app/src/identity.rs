//! Deterministic, persistence-independent document and embedding identities.

use crate::chunking::{
    DocumentChunk, DocumentChunkConfig, HeadingContext, MAX_EXTRACTION_SEGMENTS, PlanSummary,
    PlanningError, SourceSpan,
};
use recalldesk_extractor::{
    AuthorizedSourceIdentity, DetectedEncoding, DocumentPartKind, DocumentPartLocation,
    DocumentPartMetadata, ExtractionFailure, ExtractionResult, ExtractionState, ExtractionWarning,
    ExtractionWarningKind, PresentationContentRole, PresentationSlideMetadata,
    PresentationTitleKind, SectionAssociation, SectionReferenceType, SegmentKind, SourceLanguage,
    SourceLocation, SpreadsheetContentRole, SpreadsheetValueKind, TextMetadata, TextSegment,
    WorksheetMetadata,
};
use recalldesk_inference::{
    Cancellation, Error as InferenceError, ModelManifest,
    chunking::{
        MAX_INPUT_BYTES, MAX_OUTPUT_CHUNKS, MAX_RETAINED_BATCH_BYTES, TEXT_NORMALIZATION_REVISION,
    },
    tokenizer::{MINILM_CONTENT_TOKENS, MINILM_MAX_TOKENS, TOKENIZER_IMPLEMENTATION_REVISION},
};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

pub const DOCUMENT_REVISION_SCHEMA: u16 = 1;
pub const CHUNK_ID_SCHEMA: u16 = 1;
pub const CHUNKING_FINGERPRINT_SCHEMA: u16 = 1;
pub const EMBEDDING_COMPATIBILITY_SCHEMA: u16 = 1;
pub const INPUT_CONSTRUCTION_REVISION: &str = "document-body-separate-heading-context-v1";
pub const HEADING_CONTEXT_REVISION: &str = "ordered-source-context-token-reserved-v1";
pub const STRUCTURAL_SEPARATOR_REVISION: &str = "unattributed-lf-join-v1";
const MAX_SOURCE_LOCATION_BYTES: usize = 16 * 1024;
const MAX_IDENTITY_METADATA_BYTES: usize = 16 * 1024 * 1024;
const MAX_CANONICAL_RECORD_BYTES: usize = 2 * 1024 * 1024;
const IDENTITY_MAGIC: &[u8] = b"RecallDesk.Identity\0";

type Digest32 = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    Cancelled,
    ResourceLimit(&'static str),
    InvalidSourceObservation(&'static str),
    InvalidRevision(&'static str),
    InvalidChunk(&'static str),
    InvalidModelManifest(InferenceError),
    UnsupportedModelIdentity(&'static str),
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "identity operation failed: {self:?}")
    }
}

impl std::error::Error for IdentityError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedSourceObservation {
    source: AuthorizedSourceIdentity,
    source_size: u64,
    modified: Option<(i64, u32)>,
    source_sha256: Digest32,
}

impl ValidatedSourceObservation {
    /// `source_sha256` must be computed from the exact bytes accepted by the
    /// existing authorized-read boundary. This constructor does not read files.
    pub fn new(
        source: AuthorizedSourceIdentity,
        source_size: u64,
        modified: Option<(i64, u32)>,
        source_sha256: Digest32,
    ) -> Result<Self, IdentityError> {
        if source.root_id <= 0 || source.file_id <= 0 || source.observation_id == 0 {
            return Err(IdentityError::InvalidSourceObservation(
                "source IDs and observation generation must be positive",
            ));
        }
        if modified.is_some_and(|(_, nanos)| nanos >= 1_000_000_000) {
            return Err(IdentityError::InvalidSourceObservation(
                "modified timestamp nanoseconds are out of range",
            ));
        }
        if source_sha256 == [0; 32] {
            return Err(IdentityError::InvalidSourceObservation(
                "source content digest is missing",
            ));
        }
        Ok(Self {
            source,
            source_size,
            modified,
            source_sha256,
        })
    }

    pub fn source_identity(&self) -> AuthorizedSourceIdentity {
        self.source
    }

    pub fn source_size(&self) -> u64 {
        self.source_size
    }

    pub fn modified(&self) -> Option<(i64, u32)> {
        self.modified
    }

    pub fn source_sha256(&self) -> &Digest32 {
        &self.source_sha256
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanningCompletion {
    Complete,
    Incomplete,
    Failed,
    Cancelled,
    ResourceLimited,
}

impl PlanningCompletion {
    pub fn from_error(error: &PlanningError) -> Self {
        match error {
            PlanningError::Cancelled | PlanningError::Tokenizer(InferenceError::Cancelled) => {
                Self::Cancelled
            }
            PlanningError::ResourceLimit(_)
            | PlanningError::Tokenizer(InferenceError::ResourceExhausted) => Self::ResourceLimited,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionStatus {
    Complete,
    Partial,
    Incomplete,
    Failed,
    Cancelled,
    ResourceLimited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocumentRevisionId(Digest32);

impl DocumentRevisionId {
    pub fn as_bytes(&self) -> &Digest32 {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentRevisionIdentity {
    pub id: DocumentRevisionId,
    pub source: AuthorizedSourceIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentRevisionOutcome {
    Complete(DocumentRevisionIdentity),
    Provisional {
        source: AuthorizedSourceIdentity,
        status: RevisionStatus,
        failure: Option<ExtractionFailure>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputConstructionIdentity {
    pub revision: String,
    pub heading_context_revision: String,
    pub structural_separator_revision: String,
}

impl InputConstructionIdentity {
    pub fn current() -> Self {
        Self {
            revision: INPUT_CONSTRUCTION_REVISION.to_owned(),
            heading_context_revision: HEADING_CONTEXT_REVISION.to_owned(),
            structural_separator_revision: STRUCTURAL_SEPARATOR_REVISION.to_owned(),
        }
    }

    fn validate(&self) -> Result<(), IdentityError> {
        for value in [
            self.revision.as_str(),
            self.heading_context_revision.as_str(),
            self.structural_separator_revision.as_str(),
        ] {
            validate_label(value, "input construction revision", 128)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkingFingerprint(Digest32);

impl ChunkingFingerprint {
    pub fn as_bytes(&self) -> &Digest32 {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EmbeddingCompatibilityId(Digest32);

impl EmbeddingCompatibilityId {
    pub fn as_bytes(&self) -> &Digest32 {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkId(Digest32);

impl ChunkId {
    pub fn as_bytes(&self) -> &Digest32 {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkIdentity {
    pub ordinal: u32,
    pub id: ChunkId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkIdentityOutcome {
    Final(ChunkIdentity),
    Provisional {
        ordinal: u32,
        status: RevisionStatus,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishedDocumentIdentity {
    pub source: AuthorizedSourceIdentity,
    pub document_revision: DocumentRevisionId,
    pub embedding_compatibility: EmbeddingCompatibilityId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurrentRevision {
    Complete(PublishedDocumentIdentity),
    Provisional {
        source: AuthorizedSourceIdentity,
        status: RevisionStatus,
    },
    Deleted {
        source: AuthorizedSourceIdentity,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidationDecision {
    New,
    Unchanged,
    Modified,
    Deleted,
    Incompatible {
        document_changed: bool,
        compatibility_changed: bool,
        source_identity_changed: bool,
    },
    Provisional {
        status: RevisionStatus,
    },
}

/// Hash extraction results only after both extraction and planning completed.
/// Other states intentionally return no stable revision or chunk IDs.
pub fn document_revision_identity(
    observation: &ValidatedSourceObservation,
    extraction: &ExtractionResult,
    extraction_revision: &str,
    planning_completion: PlanningCompletion,
    cancellation: &Cancellation,
) -> Result<DocumentRevisionOutcome, IdentityError> {
    cancellation.check().map_err(|_| IdentityError::Cancelled)?;
    validate_label(extraction_revision, "extraction revision", 256)?;
    let (status, failure) = revision_status(extraction, planning_completion);
    if status != RevisionStatus::Complete {
        return Ok(DocumentRevisionOutcome::Provisional {
            source: observation.source,
            status,
            failure,
        });
    }
    if extraction.segments.len() > MAX_EXTRACTION_SEGMENTS {
        return Err(IdentityError::ResourceLimit("extraction segment count"));
    }

    let mut hash = CanonicalHasher::new(b"document-revision", DOCUMENT_REVISION_SCHEMA);
    hash.bytes(1, &encode_source_observation(observation)?)?;
    hash.string(2, extraction_revision)?;
    hash.string(3, TEXT_NORMALIZATION_REVISION)?;
    let header = encode_extraction_header(extraction)?;
    let mut metadata_total = header.len();
    if metadata_total > MAX_IDENTITY_METADATA_BYTES {
        return Err(IdentityError::ResourceLimit("identity metadata bytes"));
    }
    hash.record(4, header)?;
    hash.u64(5, extraction.segments.len() as u64)?;

    let mut raw_total = 0usize;
    let mut normalized_total = 0usize;
    for (ordinal, segment) in extraction.segments.iter().enumerate() {
        cancellation.check().map_err(|_| IdentityError::Cancelled)?;
        raw_total = raw_total
            .checked_add(segment.text.len())
            .ok_or(IdentityError::ResourceLimit("document text bytes"))?;
        if raw_total > MAX_INPUT_BYTES {
            return Err(IdentityError::ResourceLimit("document text bytes"));
        }
        let normalized = normalize_segment(&segment.text, cancellation)?;
        normalized_total = normalized_total
            .checked_add(normalized.len())
            .ok_or(IdentityError::ResourceLimit("normalized document bytes"))?;
        if normalized_total > MAX_INPUT_BYTES {
            return Err(IdentityError::ResourceLimit("normalized document bytes"));
        }
        let encoded = encode_segment(segment, &normalized, ordinal)?;
        metadata_total = metadata_total
            .checked_add(encoded.len())
            .ok_or(IdentityError::ResourceLimit("identity metadata bytes"))?;
        if metadata_total > MAX_IDENTITY_METADATA_BYTES {
            return Err(IdentityError::ResourceLimit("identity metadata bytes"));
        }
        hash.bytes(6, &encoded)?;
    }
    encode_extraction_metadata(&mut hash, extraction, &mut metadata_total, cancellation)?;
    cancellation.check().map_err(|_| IdentityError::Cancelled)?;
    Ok(DocumentRevisionOutcome::Complete(
        DocumentRevisionIdentity {
            id: DocumentRevisionId(hash.finish()),
            source: observation.source,
        },
    ))
}

pub fn chunking_fingerprint(
    model: &ModelManifest,
    config: DocumentChunkConfig,
    plan: &PlanSummary,
    input: &InputConstructionIdentity,
) -> Result<ChunkingFingerprint, IdentityError> {
    model
        .validate()
        .map_err(IdentityError::InvalidModelManifest)?;
    ChunkConfigForIdentity::validate(config)?;
    input.validate()?;
    validate_label(plan.normalization_revision, "normalization revision", 128)?;
    validate_label(plan.chunker_revision, "chunker revision", 128)?;
    validate_label(
        plan.document_chunker_revision,
        "document chunker revision",
        128,
    )?;

    let tokenizer_id = tokenizer_fingerprint(model)?;
    let mut hash = CanonicalHasher::new(b"chunking-fingerprint", CHUNKING_FINGERPRINT_SCHEMA);
    hash.bytes(1, &tokenizer_id)?;
    hash.string(2, plan.normalization_revision)?;
    hash.string(3, plan.chunker_revision)?;
    hash.string(4, plan.document_chunker_revision)?;
    hash.u64(5, config.overlap_content_tokens as u64)?;
    hash.string(6, &input.revision)?;
    hash.string(7, &input.heading_context_revision)?;
    hash.string(8, &input.structural_separator_revision)?;
    Ok(ChunkingFingerprint(hash.finish()))
}

pub fn embedding_compatibility_identity(
    model: &ModelManifest,
    config: DocumentChunkConfig,
    plan: &PlanSummary,
    input: &InputConstructionIdentity,
) -> Result<EmbeddingCompatibilityId, IdentityError> {
    model
        .validate()
        .map_err(IdentityError::InvalidModelManifest)?;
    let chunking = chunking_fingerprint(model, config, plan, input)?;
    let graph = model_graph(model)?;
    let quantization = graph_quantization(&graph.name)?;
    let mut hash = CanonicalHasher::new(b"embedding-compatibility", EMBEDDING_COMPATIBILITY_SCHEMA);
    hash.bytes(1, chunking.as_bytes())?;
    hash.string(2, &model.identity.repository)?;
    hash.string(3, &model.identity.immutable_revision)?;
    hash.u32(4, model.identity.manifest_version)?;
    hash.bytes(5, &model.identity.manifest_sha256)?;
    hash.string(6, &graph.name)?;
    hash.u64(7, graph.byte_len)?;
    hash.bytes(8, &graph.sha256)?;
    hash.string(9, quantization)?;
    hash.string(10, &model.pooling_revision)?;
    hash.string(11, &model.normalization_revision)?;
    hash.u64(12, model.dimensions as u64)?;
    hash.string(13, &model.runtime_compatibility)?;
    Ok(EmbeddingCompatibilityId(hash.finish()))
}

/// Assign an identity to a completed chunk. Provisional plans produce an
/// ordinal/status only, never a stable-looking digest.
pub fn chunk_identity(
    revision: &DocumentRevisionOutcome,
    fingerprint: &ChunkingFingerprint,
    ordinal: u32,
    chunk: &DocumentChunk,
) -> Result<ChunkIdentityOutcome, IdentityError> {
    let revision = match revision {
        DocumentRevisionOutcome::Complete(revision) => revision,
        DocumentRevisionOutcome::Provisional { status, .. } => {
            return Ok(ChunkIdentityOutcome::Provisional {
                ordinal,
                status: *status,
            });
        }
    };
    if ordinal as usize >= MAX_OUTPUT_CHUNKS {
        return Err(IdentityError::ResourceLimit("chunk ordinal"));
    }
    validate_chunk(chunk)?;

    let mut hash = CanonicalHasher::new(b"chunk-id", CHUNK_ID_SCHEMA);
    hash.bytes(1, revision.id.as_bytes())?;
    hash.bytes(2, fingerprint.as_bytes())?;
    hash.u32(3, ordinal)?;
    hash.string(4, &chunk.text)?;
    hash.u64(5, chunk.token_ids.len() as u64)?;
    for token in &chunk.token_ids {
        hash.u32(6, *token)?;
    }
    hash.u64(7, chunk.source_spans.len() as u64)?;
    let mut retained_bytes = chunk
        .text
        .len()
        .checked_add(
            chunk
                .token_ids
                .len()
                .checked_mul(std::mem::size_of::<u32>())
                .ok_or(IdentityError::ResourceLimit("retained chunk bytes"))?,
        )
        .ok_or(IdentityError::ResourceLimit("retained chunk bytes"))?;
    for span in &chunk.source_spans {
        let encoded = encode_source_span(span)?;
        retained_bytes = retained_bytes
            .checked_add(encoded.len())
            .ok_or(IdentityError::ResourceLimit("retained chunk bytes"))?;
        if retained_bytes > MAX_RETAINED_BATCH_BYTES {
            return Err(IdentityError::ResourceLimit("retained chunk bytes"));
        }
        hash.bytes(8, &encoded)?;
    }
    hash.u64(9, chunk.heading_context.len() as u64)?;
    for context in &chunk.heading_context {
        let encoded = encode_heading_context(context)?;
        retained_bytes = retained_bytes
            .checked_add(encoded.len())
            .ok_or(IdentityError::ResourceLimit("retained chunk bytes"))?;
        if retained_bytes > MAX_RETAINED_BATCH_BYTES {
            return Err(IdentityError::ResourceLimit("retained chunk bytes"));
        }
        hash.bytes(10, &encoded)?;
    }
    hash.bool(11, chunk.heading_context_elided)?;
    hash.u64(12, chunk.structural_separator_count as u64)?;
    Ok(ChunkIdentityOutcome::Final(ChunkIdentity {
        ordinal,
        id: ChunkId(hash.finish()),
    }))
}

pub fn decide_invalidation(
    previous: Option<&PublishedDocumentIdentity>,
    current: CurrentRevision,
) -> InvalidationDecision {
    match current {
        CurrentRevision::Deleted { .. } => InvalidationDecision::Deleted,
        CurrentRevision::Provisional { status, .. } => InvalidationDecision::Provisional { status },
        CurrentRevision::Complete(current) => {
            let Some(previous) = previous else {
                return InvalidationDecision::New;
            };
            let source_identity_changed = previous.source != current.source;
            let document_changed = previous.document_revision != current.document_revision;
            let compatibility_changed =
                previous.embedding_compatibility != current.embedding_compatibility;
            if compatibility_changed {
                InvalidationDecision::Incompatible {
                    document_changed,
                    compatibility_changed: true,
                    source_identity_changed,
                }
            } else if source_identity_changed || document_changed {
                InvalidationDecision::Modified
            } else {
                InvalidationDecision::Unchanged
            }
        }
    }
}

fn revision_status(
    extraction: &ExtractionResult,
    planning: PlanningCompletion,
) -> (RevisionStatus, Option<ExtractionFailure>) {
    let status = match planning {
        PlanningCompletion::Incomplete => RevisionStatus::Incomplete,
        PlanningCompletion::Failed => RevisionStatus::Failed,
        PlanningCompletion::Cancelled => RevisionStatus::Cancelled,
        PlanningCompletion::ResourceLimited => RevisionStatus::ResourceLimited,
        PlanningCompletion::Complete => match &extraction.failure {
            Some(ExtractionFailure::Cancelled) => RevisionStatus::Cancelled,
            Some(ExtractionFailure::ResourceLimitExceeded) => RevisionStatus::ResourceLimited,
            _ => match extraction.state {
                ExtractionState::Completed if extraction.failure.is_none() => {
                    RevisionStatus::Complete
                }
                ExtractionState::Partial => RevisionStatus::Partial,
                ExtractionState::Queued | ExtractionState::Running => RevisionStatus::Incomplete,
                ExtractionState::Cancelled => RevisionStatus::Cancelled,
                ExtractionState::ResourceLimitExceeded => RevisionStatus::ResourceLimited,
                _ => RevisionStatus::Failed,
            },
        },
    };
    (status, extraction.failure.clone())
}

fn validate_label(value: &str, name: &'static str, max_bytes: usize) -> Result<(), IdentityError> {
    if value.is_empty() || value.len() > max_bytes || value.chars().any(char::is_control) {
        return Err(IdentityError::InvalidRevision(name));
    }
    Ok(())
}

struct ChunkConfigForIdentity;
impl ChunkConfigForIdentity {
    fn validate(config: DocumentChunkConfig) -> Result<(), IdentityError> {
        recalldesk_inference::chunking::ChunkConfig {
            overlap_content_tokens: config.overlap_content_tokens,
        }
        .validate()
        .map_err(|_| IdentityError::InvalidRevision("chunk overlap configuration"))
    }
}

fn tokenizer_fingerprint(model: &ModelManifest) -> Result<Digest32, IdentityError> {
    let asset_names = [
        model.tokenizer.vocabulary_artifact.as_str(),
        "tokenizer.json",
        "tokenizer_config.json",
        "special_tokens_map.json",
    ];
    let mut hash = CanonicalHasher::new(b"tokenizer-identity", 1);
    hash.string(1, &model.tokenizer.revision)?;
    hash.string(2, TOKENIZER_IMPLEMENTATION_REVISION)?;
    hash.u32(3, model.tokenizer.vocabulary_size)?;
    hash.u64(4, model.tokenizer.max_tokens as u64)?;
    hash.string(5, &model.tokenizer.query_prefix)?;
    hash.string(6, &model.tokenizer.passage_prefix)?;
    hash.u64(7, asset_names.len() as u64)?;
    for name in asset_names {
        let artifact = model
            .artifacts
            .iter()
            .find(|artifact| artifact.name == name)
            .ok_or(IdentityError::UnsupportedModelIdentity(
                "required tokenizer artifact is missing",
            ))?;
        hash.string(8, &artifact.name)?;
        hash.u64(9, artifact.byte_len)?;
        hash.bytes(10, &artifact.sha256)?;
    }
    Ok(hash.finish())
}

fn model_graph(model: &ModelManifest) -> Result<&recalldesk_inference::Artifact, IdentityError> {
    let mut graph = model
        .artifacts
        .iter()
        .filter(|artifact| artifact.name.to_ascii_lowercase().ends_with(".onnx"));
    let first = graph.next().ok_or(IdentityError::UnsupportedModelIdentity(
        "model graph artifact is missing",
    ))?;
    if graph.next().is_some() {
        return Err(IdentityError::UnsupportedModelIdentity(
            "multiple graph artifacts are not supported",
        ));
    }
    Ok(first)
}

fn graph_quantization(graph_name: &str) -> Result<&str, IdentityError> {
    let filename = graph_name.rsplit('/').next().unwrap_or(graph_name);
    let model_name = filename
        .strip_prefix("model_")
        .and_then(|name| name.strip_suffix(".onnx"))
        .ok_or(IdentityError::UnsupportedModelIdentity(
            "quantization is not identified in graph artifact name",
        ))?;
    let quantization = model_name.split('_').next().unwrap_or_default();
    if quantization.is_empty() {
        return Err(IdentityError::UnsupportedModelIdentity(
            "quantization label is empty",
        ));
    }
    Ok(quantization)
}

fn validate_chunk(chunk: &DocumentChunk) -> Result<(), IdentityError> {
    if chunk.text.len() > recalldesk_inference::chunking::MAX_CHUNK_TEXT_BYTES {
        return Err(IdentityError::ResourceLimit("chunk text bytes"));
    }
    if !(3..=MINILM_MAX_TOKENS).contains(&chunk.token_ids.len())
        || chunk.source_spans.is_empty()
        || chunk
            .token_ids
            .len()
            .checked_sub(2)
            .and_then(|tokens| {
                chunk
                    .heading_context
                    .iter()
                    .try_fold(tokens, |total, context| {
                        total.checked_add(context.content_tokens)
                    })
            })
            .is_none_or(|tokens| tokens > MINILM_CONTENT_TOKENS)
    {
        return Err(IdentityError::InvalidChunk(
            "chunk shape, source spans, or context token budget",
        ));
    }
    if chunk
        .source_spans
        .iter()
        .any(|span| span.scalar_range.start > span.scalar_range.end)
    {
        return Err(IdentityError::InvalidChunk("invalid source scalar range"));
    }
    Ok(())
}

fn normalize_segment(text: &str, cancellation: &Cancellation) -> Result<String, IdentityError> {
    if text.len() > MAX_INPUT_BYTES {
        return Err(IdentityError::ResourceLimit("segment input bytes"));
    }
    let mut lf = String::new();
    lf.try_reserve(text.len())
        .map_err(|_| IdentityError::ResourceLimit("normalization allocation"))?;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        cancellation.check().map_err(|_| IdentityError::Cancelled)?;
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            lf.push('\n');
        } else {
            lf.push(ch);
        }
    }
    let mut normalized = String::new();
    normalized
        .try_reserve(lf.len())
        .map_err(|_| IdentityError::ResourceLimit("normalization allocation"))?;
    for ch in lf.nfc() {
        cancellation.check().map_err(|_| IdentityError::Cancelled)?;
        normalized.push(ch);
    }
    Ok(normalized)
}

fn encode_source_observation(
    observation: &ValidatedSourceObservation,
) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"source-observation", 1)?;
    e.i64(1, observation.source.root_id)?;
    e.i64(2, observation.source.file_id)?;
    e.u64(3, observation.source.observation_id)?;
    e.u64(4, observation.source_size)?;
    match observation.modified {
        Some((seconds, nanos)) => {
            e.u8(5, 1)?;
            e.i64(6, seconds)?;
            e.u32(7, nanos)?;
        }
        None => e.u8(5, 0)?,
    }
    e.bytes(8, &observation.source_sha256)?;
    Ok(e.finish())
}

fn encode_extraction_header(extraction: &ExtractionResult) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"extraction-header", 1)?;
    e.u8(1, extraction_state_tag(extraction.state))?;
    if let Some(failure) = &extraction.failure {
        e.u8(2, 1)?;
        e.record(3, encode_failure(failure)?)?;
    } else {
        e.u8(2, 0)?;
    }
    if let Some(identity) = &extraction.parser_identity {
        e.u8(4, 1)?;
        e.string(5, identity)?;
    } else {
        e.u8(4, 0)?;
    }
    if let Some(metadata) = &extraction.text_metadata {
        e.u8(6, 1)?;
        e.record(7, encode_text_metadata(metadata)?)?;
    } else {
        e.u8(6, 0)?;
    }
    if let Some(metadata) = &extraction.pdf_metadata {
        e.u8(8, 1)?;
        e.record(9, encode_pdf_metadata(metadata)?)?;
    } else {
        e.u8(8, 0)?;
    }
    Ok(e.finish())
}

fn encode_extraction_metadata(
    hash: &mut CanonicalHasher,
    extraction: &ExtractionResult,
    total_bytes: &mut usize,
    cancellation: &Cancellation,
) -> Result<(), IdentityError> {
    if extraction.warnings.len() > MAX_EXTRACTION_SEGMENTS
        || extraction.document_parts.len() > MAX_EXTRACTION_SEGMENTS
        || extraction.worksheets.len() > MAX_EXTRACTION_SEGMENTS
        || extraction.presentation_slides.len() > MAX_EXTRACTION_SEGMENTS
    {
        return Err(IdentityError::ResourceLimit("extraction metadata count"));
    }
    hash.u64(20, extraction.warnings.len() as u64)?;
    for warning in &extraction.warnings {
        cancellation.check().map_err(|_| IdentityError::Cancelled)?;
        let encoded = encode_warning(warning)?;
        account_metadata(total_bytes, encoded.len())?;
        hash.bytes(21, &encoded)?;
    }
    hash.u64(22, extraction.document_parts.len() as u64)?;
    for part in &extraction.document_parts {
        cancellation.check().map_err(|_| IdentityError::Cancelled)?;
        let encoded = encode_document_part(part)?;
        account_metadata(total_bytes, encoded.len())?;
        hash.bytes(23, &encoded)?;
    }
    hash.u64(24, extraction.worksheets.len() as u64)?;
    for worksheet in &extraction.worksheets {
        cancellation.check().map_err(|_| IdentityError::Cancelled)?;
        let encoded = encode_worksheet(worksheet)?;
        account_metadata(total_bytes, encoded.len())?;
        hash.bytes(25, &encoded)?;
    }
    hash.u64(26, extraction.presentation_slides.len() as u64)?;
    for slide in &extraction.presentation_slides {
        cancellation.check().map_err(|_| IdentityError::Cancelled)?;
        let encoded = encode_presentation_slide(slide)?;
        account_metadata(total_bytes, encoded.len())?;
        hash.bytes(27, &encoded)?;
    }
    Ok(())
}

fn account_metadata(total: &mut usize, bytes: usize) -> Result<(), IdentityError> {
    *total = total
        .checked_add(bytes)
        .ok_or(IdentityError::ResourceLimit("identity metadata bytes"))?;
    if *total > MAX_IDENTITY_METADATA_BYTES {
        return Err(IdentityError::ResourceLimit("identity metadata bytes"));
    }
    Ok(())
}

fn encode_segment(
    segment: &TextSegment,
    normalized_text: &str,
    ordinal: usize,
) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"extraction-segment", 1)?;
    e.u64(1, usize_as_u64(ordinal)?)?;
    e.u8(2, segment_kind_tag(segment.kind))?;
    e.record(3, encode_source_location(&segment.location)?)?;
    e.string(4, normalized_text)?;
    Ok(e.finish())
}

fn encode_source_span(span: &SourceSpan) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"chunk-source-span", 1)?;
    e.record(1, encode_source_location(&span.location)?)?;
    e.u64(2, usize_as_u64(span.scalar_range.start)?)?;
    e.u64(3, usize_as_u64(span.scalar_range.end)?)?;
    Ok(e.finish())
}

fn encode_heading_context(context: &HeadingContext) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"heading-context", 1)?;
    e.u8(1, context.level)?;
    e.string(2, &context.text)?;
    e.record(3, encode_source_location(&context.location)?)?;
    e.u64(4, context.content_tokens as u64)?;
    Ok(e.finish())
}

fn encode_source_location(location: &SourceLocation) -> Result<Vec<u8>, IdentityError> {
    validate_source_location_size(location)?;
    let mut e = CanonicalEncoder::new(b"source-location", 1)?;
    match location {
        SourceLocation::PresentationText {
            slide_id,
            shape_id,
            ancestors,
            paragraph,
            title_kind,
            role,
        } => {
            e.u8(1, 1)?;
            e.u32(2, slide_id.0)?;
            e.u32(3, *shape_id)?;
            e.record(
                4,
                encode_u32_sequence(b"presentation-ancestors", ancestors)?,
            )?;
            e.u32(5, *paragraph)?;
            e.u8(6, presentation_title_tag(*title_kind))?;
            e.u8(7, presentation_role_tag(*role))?;
        }
        SourceLocation::PresentationTableCell {
            slide_id,
            graphic_frame_id,
            table,
            row,
            cell,
            paragraph,
            ancestors,
            role,
        } => {
            e.u8(1, 2)?;
            e.u32(2, slide_id.0)?;
            e.u32(3, *graphic_frame_id)?;
            e.u32(4, *table)?;
            e.u32(5, *row)?;
            e.u32(6, *cell)?;
            e.u32(7, *paragraph)?;
            e.record(
                8,
                encode_u32_sequence(b"presentation-ancestors", ancestors)?,
            )?;
            e.u8(9, presentation_role_tag(*role))?;
        }
        SourceLocation::SpreadsheetCell {
            worksheet_id,
            row,
            column,
            value_kind,
            role,
        } => {
            e.u8(1, 3)?;
            e.u32(2, worksheet_id.0)?;
            e.u32(3, *row)?;
            e.u32(4, *column)?;
            e.u8(5, spreadsheet_value_tag(*value_kind))?;
            e.u8(6, spreadsheet_role_tag(*role))?;
        }
        SourceLocation::DocumentPart { part_id, location } => {
            e.u8(1, 4)?;
            e.u32(2, part_id.0)?;
            e.record(3, encode_document_part_location(location)?)?;
        }
        SourceLocation::LineRange { start, end } => {
            e.u8(1, 5)?;
            e.u32(2, *start)?;
            e.u32(3, *end)?;
        }
        SourceLocation::Line {
            number,
            start_byte,
            end_byte,
        } => {
            e.u8(1, 6)?;
            e.u32(2, *number)?;
            e.u64(3, *start_byte)?;
            e.u64(4, *end_byte)?;
        }
        SourceLocation::Page { number } => {
            e.u8(1, 7)?;
            e.u32(2, *number)?;
        }
        SourceLocation::Paragraph { index } => {
            e.u8(1, 8)?;
            e.u32(2, *index)?;
        }
        SourceLocation::Heading { index, level } => {
            e.u8(1, 9)?;
            e.u32(2, *index)?;
            e.u8(3, *level)?;
        }
        SourceLocation::TableParagraph {
            table,
            row,
            cell,
            paragraph,
            heading_level,
            ancestors,
        } => {
            e.u8(1, 10)?;
            e.u32(2, *table)?;
            e.u32(3, *row)?;
            e.u32(4, *cell)?;
            e.u32(5, *paragraph)?;
            encode_optional_u8(&mut e, 6, *heading_level)?;
            e.record(7, encode_tuple_sequence(b"table-ancestors", ancestors)?)?;
        }
        SourceLocation::Section { name, index } => {
            e.u8(1, 11)?;
            e.string(2, name)?;
            e.u32(3, *index)?;
        }
        SourceLocation::Sheet { name, row, column } => {
            e.u8(1, 12)?;
            e.string(2, name)?;
            e.u32(3, *row)?;
            e.u32(4, *column)?;
        }
        SourceLocation::Cell { row, column } => {
            e.u8(1, 13)?;
            e.u32(2, *row)?;
            e.u32(3, *column)?;
        }
        SourceLocation::Slide { number } => {
            e.u8(1, 14)?;
            e.u32(2, *number)?;
        }
        SourceLocation::ByteRange { start, end } => {
            e.u8(1, 15)?;
            e.u64(2, *start)?;
            e.u64(3, *end)?;
        }
    }
    if e.len() > MAX_SOURCE_LOCATION_BYTES {
        return Err(IdentityError::ResourceLimit(
            "canonical source location bytes",
        ));
    }
    Ok(e.finish())
}

fn validate_source_location_size(location: &SourceLocation) -> Result<(), IdentityError> {
    let variable_bytes = match location {
        SourceLocation::PresentationText { ancestors, .. }
        | SourceLocation::PresentationTableCell { ancestors, .. } => ancestors
            .len()
            .checked_mul(18)
            .ok_or(IdentityError::ResourceLimit("source location bytes"))?,
        SourceLocation::TableParagraph { ancestors, .. }
        | SourceLocation::DocumentPart {
            location: DocumentPartLocation::TableParagraph { ancestors, .. },
            ..
        } => ancestors
            .len()
            .checked_mul(96)
            .ok_or(IdentityError::ResourceLimit("source location bytes"))?,
        SourceLocation::Section { name, .. } | SourceLocation::Sheet { name, .. } => name.len(),
        _ => 0,
    };
    let estimate = 512usize
        .checked_add(variable_bytes)
        .ok_or(IdentityError::ResourceLimit("source location bytes"))?;
    if estimate > MAX_SOURCE_LOCATION_BYTES {
        return Err(IdentityError::ResourceLimit("source location bytes"));
    }
    Ok(())
}

fn encode_document_part_location(
    location: &DocumentPartLocation,
) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"document-part-location", 1)?;
    match location {
        DocumentPartLocation::Paragraph { index } => {
            e.u8(1, 1)?;
            e.u32(2, *index)?;
        }
        DocumentPartLocation::Heading { index, level } => {
            e.u8(1, 2)?;
            e.u32(2, *index)?;
            e.u8(3, *level)?;
        }
        DocumentPartLocation::TableParagraph {
            table,
            row,
            cell,
            paragraph,
            heading_level,
            ancestors,
        } => {
            e.u8(1, 3)?;
            e.u32(2, *table)?;
            e.u32(3, *row)?;
            e.u32(4, *cell)?;
            e.u32(5, *paragraph)?;
            encode_optional_u8(&mut e, 6, *heading_level)?;
            e.record(
                7,
                encode_tuple_sequence(b"document-part-table-ancestors", ancestors)?,
            )?;
        }
    }
    Ok(e.finish())
}

fn encode_optional_u8(
    e: &mut CanonicalEncoder,
    tag: u16,
    value: Option<u8>,
) -> Result<(), IdentityError> {
    let mut optional = CanonicalEncoder::new(b"optional-u8", 1)?;
    match value {
        Some(value) => {
            optional.u8(1, 1)?;
            optional.u8(2, value)?;
        }
        None => optional.u8(1, 0)?,
    }
    e.record(tag, optional.finish())
}

fn encode_u32_sequence(domain: &[u8], values: &[u32]) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(domain, 1)?;
    e.u64(1, values.len() as u64)?;
    for value in values {
        e.u32(2, *value)?;
    }
    Ok(e.finish())
}

fn encode_tuple_sequence(
    domain: &[u8],
    values: &[(u32, u32, u32)],
) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(domain, 1)?;
    e.u64(1, values.len() as u64)?;
    for (first, second, third) in values {
        let mut item = CanonicalEncoder::new(b"u32-triple", 1)?;
        item.u32(1, *first)?;
        item.u32(2, *second)?;
        item.u32(3, *third)?;
        e.record(2, item.finish())?;
    }
    Ok(e.finish())
}

fn encode_text_metadata(metadata: &TextMetadata) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"text-metadata", 1)?;
    e.u8(1, encoding_tag(metadata.encoding))?;
    e.u8(2, language_tag(metadata.language))?;
    Ok(e.finish())
}

fn encode_pdf_metadata(
    metadata: &recalldesk_extractor::PdfMetadata,
) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"pdf-metadata", 1)?;
    e.u32(1, metadata.total_pages)?;
    e.u32(2, metadata.processed_pages)?;
    e.u32(3, metadata.pages_with_text)?;
    e.u32(4, metadata.pages_without_text)?;
    e.bool(5, metadata.encrypted)?;
    Ok(e.finish())
}

fn encode_failure(failure: &ExtractionFailure) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"extraction-failure", 1)?;
    match failure {
        ExtractionFailure::UnsupportedFormat => e.u8(1, 1)?,
        ExtractionFailure::EncryptedDocument => e.u8(1, 2)?,
        ExtractionFailure::Cancelled => e.u8(1, 3)?,
        ExtractionFailure::TimedOut => e.u8(1, 4)?,
        ExtractionFailure::ResourceLimitExceeded => e.u8(1, 5)?,
        ExtractionFailure::SourceChanged => e.u8(1, 6)?,
        ExtractionFailure::ParserFailed(message) => {
            e.u8(1, 7)?;
            e.string(2, message)?;
        }
        ExtractionFailure::IpcProtocol => e.u8(1, 8)?,
        ExtractionFailure::IpcMalformed => e.u8(1, 9)?,
        ExtractionFailure::WorkerCrashed => e.u8(1, 10)?,
        ExtractionFailure::WorkerExited => e.u8(1, 11)?,
        ExtractionFailure::WorkerCleanupFailed => e.u8(1, 12)?,
    }
    Ok(e.finish())
}

fn encode_warning(warning: &ExtractionWarning) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"extraction-warning", 1)?;
    e.u8(1, warning_kind_tag(warning.kind))?;
    e.string(2, &warning.message)?;
    Ok(e.finish())
}

fn encode_document_part(part: &DocumentPartMetadata) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"document-part-metadata", 1)?;
    e.u32(1, part.id.0)?;
    e.u8(
        2,
        match part.kind {
            DocumentPartKind::Header => 1,
            DocumentPartKind::Footer => 2,
        },
    )?;
    e.string(3, &part.package_part)?;
    e.u64(4, part.associations.len() as u64)?;
    for association in &part.associations {
        e.record(5, encode_section_association(association)?)?;
    }
    Ok(e.finish())
}

fn encode_section_association(association: &SectionAssociation) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"section-association", 1)?;
    e.u32(1, association.section)?;
    e.u8(
        2,
        match association.reference_type {
            SectionReferenceType::Default => 1,
            SectionReferenceType::First => 2,
            SectionReferenceType::Even => 3,
        },
    )?;
    Ok(e.finish())
}

fn encode_worksheet(worksheet: &WorksheetMetadata) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"worksheet-metadata", 1)?;
    e.u32(1, worksheet.id.0)?;
    e.string(2, &worksheet.name)?;
    e.u32(3, worksheet.workbook_ordinal)?;
    e.string(4, &worksheet.package_part)?;
    Ok(e.finish())
}

fn encode_presentation_slide(slide: &PresentationSlideMetadata) -> Result<Vec<u8>, IdentityError> {
    let mut e = CanonicalEncoder::new(b"presentation-slide-metadata", 1)?;
    e.u32(1, slide.id.0)?;
    e.u32(2, slide.presentation_ordinal)?;
    e.string(3, &slide.package_part)?;
    if let Some(notes) = &slide.notes_part {
        e.u8(4, 1)?;
        e.string(5, notes)?;
    } else {
        e.u8(4, 0)?;
    }
    Ok(e.finish())
}

fn segment_kind_tag(kind: SegmentKind) -> u8 {
    match kind {
        SegmentKind::Line => 1,
        SegmentKind::Page => 2,
        SegmentKind::Paragraph => 3,
        SegmentKind::Section => 4,
        SegmentKind::Sheet => 5,
        SegmentKind::Cell => 6,
        SegmentKind::Slide => 7,
        SegmentKind::SourceRange => 8,
    }
}

fn extraction_state_tag(state: ExtractionState) -> u8 {
    match state {
        ExtractionState::Queued => 1,
        ExtractionState::Running => 2,
        ExtractionState::Completed => 3,
        ExtractionState::Partial => 4,
        ExtractionState::Unsupported => 5,
        ExtractionState::Encrypted => 6,
        ExtractionState::Cancelled => 7,
        ExtractionState::TimedOut => 8,
        ExtractionState::ResourceLimitExceeded => 9,
        ExtractionState::SourceChanged => 10,
        ExtractionState::ParserFailed => 11,
    }
}

fn warning_kind_tag(kind: ExtractionWarningKind) -> u8 {
    match kind {
        ExtractionWarningKind::Truncated => 1,
        ExtractionWarningKind::IgnoredEmbeddedObject => 2,
        ExtractionWarningKind::ReplacementDetected => 3,
        ExtractionWarningKind::HeuristicFormat => 4,
        ExtractionWarningKind::UnsupportedEncoding => 5,
        ExtractionWarningKind::BinaryHeuristic => 6,
        ExtractionWarningKind::MalformedEncoding => 7,
        ExtractionWarningKind::PossibleOcr => 8,
        ExtractionWarningKind::UnsupportedPdfFeature => 9,
        ExtractionWarningKind::EmptyPage => 10,
    }
}

fn encoding_tag(encoding: DetectedEncoding) -> u8 {
    match encoding {
        DetectedEncoding::Utf8 => 1,
        DetectedEncoding::Utf8Bom => 2,
        DetectedEncoding::Utf16LeBom => 3,
        DetectedEncoding::Utf16BeBom => 4,
        DetectedEncoding::Ascii => 5,
        DetectedEncoding::Unsupported => 6,
    }
}

fn language_tag(language: SourceLanguage) -> u8 {
    match language {
        SourceLanguage::PlainText => 1,
        SourceLanguage::Markdown => 2,
        SourceLanguage::RestructuredText => 3,
        SourceLanguage::Csv => 4,
        SourceLanguage::Tsv => 5,
        SourceLanguage::Config => 6,
        SourceLanguage::Python => 7,
        SourceLanguage::Java => 8,
        SourceLanguage::C => 9,
        SourceLanguage::Cpp => 10,
        SourceLanguage::Rust => 11,
        SourceLanguage::Go => 12,
        SourceLanguage::JavaScript => 13,
        SourceLanguage::TypeScript => 14,
        SourceLanguage::Html => 15,
        SourceLanguage::Css => 16,
        SourceLanguage::Sql => 17,
        SourceLanguage::PowerShell => 18,
        SourceLanguage::Shell => 19,
        SourceLanguage::Batch => 20,
        SourceLanguage::Json => 21,
        SourceLanguage::Xml => 22,
        SourceLanguage::Yaml => 23,
        SourceLanguage::Toml => 24,
        SourceLanguage::Ini => 25,
        SourceLanguage::Unknown => 26,
    }
}

fn presentation_role_tag(role: PresentationContentRole) -> u8 {
    match role {
        PresentationContentRole::SlideText => 1,
        PresentationContentRole::SpeakerNotes => 2,
    }
}

fn presentation_title_tag(title: PresentationTitleKind) -> u8 {
    match title {
        PresentationTitleKind::None => 1,
        PresentationTitleKind::Title => 2,
        PresentationTitleKind::CenteredTitle => 3,
    }
}

fn spreadsheet_value_tag(kind: SpreadsheetValueKind) -> u8 {
    match kind {
        SpreadsheetValueKind::Empty => 1,
        SpreadsheetValueKind::Number => 2,
        SpreadsheetValueKind::SharedString => 3,
        SpreadsheetValueKind::InlineString => 4,
        SpreadsheetValueKind::Boolean => 5,
        SpreadsheetValueKind::Error => 6,
        SpreadsheetValueKind::Date => 7,
        SpreadsheetValueKind::StoredString => 8,
        SpreadsheetValueKind::Formula => 9,
    }
}

fn spreadsheet_role_tag(role: SpreadsheetContentRole) -> u8 {
    match role {
        SpreadsheetContentRole::Value => 1,
        SpreadsheetContentRole::FormulaText => 2,
        SpreadsheetContentRole::CachedResult => 3,
    }
}

fn usize_as_u64(value: usize) -> Result<u64, IdentityError> {
    u64::try_from(value).map_err(|_| IdentityError::ResourceLimit("integer encoding"))
}

struct CanonicalEncoder {
    bytes: Vec<u8>,
}

impl CanonicalEncoder {
    fn new(domain: &[u8], schema: u16) -> Result<Self, IdentityError> {
        let mut encoder = Self { bytes: Vec::new() };
        encoder
            .bytes
            .try_reserve(IDENTITY_MAGIC.len() + 2)
            .map_err(|_| IdentityError::ResourceLimit("canonical encoding allocation"))?;
        encoder.bytes.extend_from_slice(IDENTITY_MAGIC);
        encoder.bytes.extend_from_slice(&schema.to_be_bytes());
        encoder.bytes(0, domain)?;
        Ok(encoder)
    }

    fn len(&self) -> usize {
        self.bytes.len()
    }

    fn bytes(&mut self, tag: u16, value: &[u8]) -> Result<(), IdentityError> {
        let len = usize_as_u64(value.len())?;
        let additional = 2usize
            .checked_add(8)
            .and_then(|size| size.checked_add(value.len()))
            .ok_or(IdentityError::ResourceLimit("canonical record bytes"))?;
        self.reserve(additional)?;
        self.bytes.extend_from_slice(&tag.to_be_bytes());
        self.bytes.extend_from_slice(&len.to_le_bytes());
        self.bytes.extend_from_slice(value);
        Ok(())
    }

    fn record(&mut self, tag: u16, value: Vec<u8>) -> Result<(), IdentityError> {
        self.bytes(tag, &value)
    }

    fn string(&mut self, tag: u16, value: &str) -> Result<(), IdentityError> {
        self.bytes(tag, value.as_bytes())
    }

    fn u8(&mut self, tag: u16, value: u8) -> Result<(), IdentityError> {
        self.bytes(tag, &[value])
    }

    fn bool(&mut self, tag: u16, value: bool) -> Result<(), IdentityError> {
        self.u8(tag, u8::from(value))
    }

    fn u32(&mut self, tag: u16, value: u32) -> Result<(), IdentityError> {
        self.bytes(tag, &value.to_le_bytes())
    }

    fn u64(&mut self, tag: u16, value: u64) -> Result<(), IdentityError> {
        self.bytes(tag, &value.to_le_bytes())
    }

    fn i64(&mut self, tag: u16, value: i64) -> Result<(), IdentityError> {
        self.bytes(tag, &value.to_le_bytes())
    }

    fn reserve(&mut self, additional: usize) -> Result<(), IdentityError> {
        let total = self
            .bytes
            .len()
            .checked_add(additional)
            .ok_or(IdentityError::ResourceLimit("canonical record bytes"))?;
        if total > MAX_CANONICAL_RECORD_BYTES {
            return Err(IdentityError::ResourceLimit("canonical record bytes"));
        }
        self.bytes
            .try_reserve(additional)
            .map_err(|_| IdentityError::ResourceLimit("canonical encoding allocation"))
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

struct CanonicalHasher(Sha256);

impl CanonicalHasher {
    fn new(domain: &[u8], schema: u16) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(IDENTITY_MAGIC);
        hasher.update(schema.to_be_bytes());
        hasher.update(0u16.to_be_bytes());
        hasher.update((domain.len() as u64).to_le_bytes());
        hasher.update(domain);
        Self(hasher)
    }

    fn bytes(&mut self, tag: u16, value: &[u8]) -> Result<(), IdentityError> {
        let len = usize_as_u64(value.len())?;
        self.0.update(tag.to_be_bytes());
        self.0.update(len.to_le_bytes());
        self.0.update(value);
        Ok(())
    }

    fn record(&mut self, tag: u16, value: Vec<u8>) -> Result<(), IdentityError> {
        self.bytes(tag, &value)
    }

    fn string(&mut self, tag: u16, value: &str) -> Result<(), IdentityError> {
        self.bytes(tag, value.as_bytes())
    }

    fn u8(&mut self, tag: u16, value: u8) -> Result<(), IdentityError> {
        self.bytes(tag, &[value])
    }

    fn bool(&mut self, tag: u16, value: bool) -> Result<(), IdentityError> {
        self.u8(tag, u8::from(value))
    }

    fn u32(&mut self, tag: u16, value: u32) -> Result<(), IdentityError> {
        self.bytes(tag, &value.to_le_bytes())
    }

    fn u64(&mut self, tag: u16, value: u64) -> Result<(), IdentityError> {
        self.bytes(tag, &value.to_le_bytes())
    }

    fn finish(self) -> Digest32 {
        self.0.finalize().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunking::DOCUMENT_CHUNKER_REVISION;
    use recalldesk_extractor::{
        DetectedEncoding, DocumentPartId, ExtractionStatistics, JobId, PresentationSlideId,
        PresentationTitleKind, TextMetadata, WorksheetId,
    };
    use recalldesk_inference::{
        ResourceLedger, ResourceLedgerLimits, chunking::CHUNKER_REVISION, minilm,
    };
    use std::sync::Barrier;

    fn observation(file_id: i64, source_sha: u8) -> ValidatedSourceObservation {
        ValidatedSourceObservation::new(
            AuthorizedSourceIdentity {
                root_id: 3,
                file_id,
                observation_id: 7,
            },
            123,
            Some((1_700_000_000, 42)),
            [source_sha; 32],
        )
        .unwrap()
    }

    fn extraction(segments: Vec<TextSegment>) -> ExtractionResult {
        ExtractionResult {
            job_id: JobId(17),
            state: ExtractionState::Completed,
            segments,
            warnings: Vec::new(),
            statistics: ExtractionStatistics {
                input_bytes: 123,
                output_text_bytes: 0,
                segment_count: 0,
                elapsed_ms: 99,
            },
            failure: None,
            text_metadata: Some(TextMetadata {
                encoding: DetectedEncoding::Utf8,
                language: SourceLanguage::Markdown,
            }),
            pdf_metadata: None,
            document_parts: Vec::new(),
            parser_identity: Some("synthetic-parser/1".into()),
            worksheets: Vec::new(),
            presentation_slides: Vec::new(),
        }
    }

    fn segment(location: SourceLocation, text: &str) -> TextSegment {
        TextSegment {
            kind: SegmentKind::Paragraph,
            location,
            text: text.to_owned(),
        }
    }

    fn document(text: &str) -> ExtractionResult {
        extraction(vec![
            segment(SourceLocation::Heading { index: 1, level: 1 }, "# heading"),
            segment(SourceLocation::Paragraph { index: 2 }, text),
        ])
    }

    fn complete_revision(
        source: &ValidatedSourceObservation,
        extraction: &ExtractionResult,
    ) -> DocumentRevisionOutcome {
        document_revision_identity(
            source,
            extraction,
            "synthetic-parser/1",
            PlanningCompletion::Complete,
            &Cancellation::default(),
        )
        .unwrap()
    }

    fn plan_summary() -> PlanSummary {
        PlanSummary {
            extraction_state: ExtractionState::Completed,
            extraction_failure: None,
            emitted_chunks: 2,
            empty_segments: 0,
            input_text_bytes: 20,
            normalization_revision: TEXT_NORMALIZATION_REVISION,
            chunker_revision: CHUNKER_REVISION,
            document_chunker_revision: DOCUMENT_CHUNKER_REVISION,
        }
    }

    fn chunk(body: &str) -> DocumentChunk {
        DocumentChunk {
            text: body.to_owned(),
            token_ids: vec![101, 200, 102],
            source_spans: vec![SourceSpan {
                location: SourceLocation::Paragraph { index: 2 },
                scalar_range: 0..body.chars().count(),
            }],
            heading_context: vec![HeadingContext {
                level: 1,
                text: "# heading".into(),
                location: SourceLocation::Heading { index: 1, level: 1 },
                content_tokens: 1,
            }],
            heading_context_elided: false,
            structural_separator_count: 0,
        }
    }

    fn final_id(outcome: &ChunkIdentityOutcome) -> ChunkIdentity {
        match outcome {
            ChunkIdentityOutcome::Final(identity) => *identity,
            ChunkIdentityOutcome::Provisional { .. } => panic!("expected final identity"),
        }
    }

    fn fingerprint(
        manifest: &ModelManifest,
        config: DocumentChunkConfig,
        input: &InputConstructionIdentity,
    ) -> ChunkingFingerprint {
        chunking_fingerprint(manifest, config, &plan_summary(), input).unwrap()
    }

    fn plan_chunks(
        extraction: &ExtractionResult,
        config: DocumentChunkConfig,
    ) -> Vec<DocumentChunk> {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger).unwrap();
        let mut chunks = Vec::new();
        crate::chunking::plan_document(
            &tokenizer,
            extraction,
            config,
            &Cancellation::default(),
            |planned| {
                chunks.push(planned);
                Ok(())
            },
        )
        .unwrap();
        chunks
    }

    #[test]
    fn document_revision_is_repeatable_and_content_sensitive_even_when_metadata_is_same() {
        let source = observation(9, 4);
        let original = document("same observed metadata");
        let first = complete_revision(&source, &original);
        let second = complete_revision(&source, &original);
        assert_eq!(first, second);

        let changed_text = document("different extracted content");
        let changed_content_digest = complete_revision(&observation(9, 5), &original);
        let mut changed_parser = original.clone();
        changed_parser.parser_identity = Some("synthetic-parser/2".into());
        assert_ne!(first, complete_revision(&source, &changed_text));
        assert_ne!(first, changed_content_digest);
        assert_ne!(first, complete_revision(&source, &changed_parser));
        assert_ne!(
            first,
            document_revision_identity(
                &source,
                &original,
                "synthetic-parser/2",
                PlanningCompletion::Complete,
                &Cancellation::default(),
            )
            .unwrap()
        );
    }

    #[test]
    fn canonical_field_lengths_and_tags_disambiguate_concatenations() {
        let mut first = CanonicalHasher::new(b"ambiguous-fields", 1);
        first.bytes(7, b"ab").unwrap();
        first.bytes(7, b"c").unwrap();
        let mut second = CanonicalHasher::new(b"ambiguous-fields", 1);
        second.bytes(7, b"a").unwrap();
        second.bytes(7, b"bc").unwrap();
        let first_digest = first.finish();
        assert_ne!(first_digest, second.finish());

        let mut other_domain = CanonicalHasher::new(b"other-domain", 1);
        other_domain.bytes(7, b"ab").unwrap();
        other_domain.bytes(7, b"c").unwrap();
        assert_ne!(other_domain.finish(), first_digest);
    }

    #[test]
    fn chunk_ordinal_and_source_map_prevent_repeated_overlap_collisions() {
        let source = observation(9, 4);
        let rev = complete_revision(&source, &document("repeated"));
        let DocumentRevisionOutcome::Complete(revision) = rev else {
            panic!("expected final revision");
        };
        let manifest = minilm::pinned_manifest();
        let fingerprint = fingerprint(
            &manifest,
            DocumentChunkConfig {
                overlap_content_tokens: 16,
            },
            &InputConstructionIdentity::current(),
        );
        let first_chunk = chunk("repeat");
        let second_chunk = chunk("repeat");
        let first = final_id(
            &chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &fingerprint,
                0,
                &first_chunk,
            )
            .unwrap(),
        );
        let second = final_id(
            &chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &fingerprint,
                1,
                &second_chunk,
            )
            .unwrap(),
        );
        assert_ne!(first.id, second.id);

        let mut different_provenance = second_chunk.clone();
        different_provenance.source_spans[0].scalar_range = 1..7;
        let third = final_id(
            &chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &fingerprint,
                2,
                &different_provenance,
            )
            .unwrap(),
        );
        assert_ne!(first.id, third.id);
    }

    #[test]
    fn planned_overlap_has_distinct_stable_ids_and_unicode_ranges_stay_conservative() {
        let overlap_text = "hello ".repeat(320);
        let overlap_extraction = extraction(vec![segment(
            SourceLocation::Paragraph { index: 4 },
            &overlap_text,
        )]);
        let overlapping_chunks = plan_chunks(
            &overlap_extraction,
            DocumentChunkConfig {
                overlap_content_tokens: 16,
            },
        );
        assert!(overlapping_chunks.len() > 1);
        for pair in overlapping_chunks.windows(2) {
            let previous = &pair[0].source_spans[0].scalar_range;
            let next = &pair[1].source_spans[0].scalar_range;
            assert!(next.start < previous.end);
        }
        let revision = complete_revision(&observation(9, 4), &overlap_extraction);
        let fingerprint = ChunkingFingerprint([42; 32]);
        let identities = overlapping_chunks
            .iter()
            .enumerate()
            .map(|(ordinal, planned)| {
                final_id(&chunk_identity(&revision, &fingerprint, ordinal as u32, planned).unwrap())
            })
            .collect::<Vec<_>>();
        assert!(identities.windows(2).all(|pair| pair[0].id != pair[1].id));

        let unicode_text = format!("{}e\u{301}🧪中文", "hello ".repeat(160));
        let unicode_extraction = extraction(vec![segment(
            SourceLocation::Paragraph { index: 5 },
            &unicode_text,
        )]);
        let unicode_chunks = plan_chunks(&unicode_extraction, DocumentChunkConfig::default());
        assert!(unicode_chunks.len() > 1);
        assert!(unicode_chunks.last().unwrap().text.contains('é'));
        assert_eq!(
            unicode_chunks.last().unwrap().source_spans[0].scalar_range,
            0..unicode_text.chars().count()
        );
    }

    #[test]
    fn normalization_and_structural_context_are_part_of_chunk_identity() {
        let source = observation(9, 4);
        let rev = complete_revision(&source, &document("e\u{301}"));
        let DocumentRevisionOutcome::Complete(revision) = rev else {
            panic!("expected final revision");
        };
        let manifest = minilm::pinned_manifest();
        let fingerprint = fingerprint(
            &manifest,
            DocumentChunkConfig::default(),
            &InputConstructionIdentity::current(),
        );
        let base = chunk("normalized");
        let id = final_id(
            &chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &fingerprint,
                0,
                &base,
            )
            .unwrap(),
        );

        let mut changed_heading = base.clone();
        changed_heading.heading_context[0].text = "# changed".into();
        let heading_id = final_id(
            &chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &fingerprint,
                0,
                &changed_heading,
            )
            .unwrap(),
        );
        let mut changed_separator = base;
        changed_separator.structural_separator_count = 1;
        let separator_id = final_id(
            &chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &fingerprint,
                0,
                &changed_separator,
            )
            .unwrap(),
        );
        assert_ne!(id.id, heading_id.id);
        assert_ne!(id.id, separator_id.id);
    }

    #[test]
    fn chunking_and_model_compatibility_changes_are_separate_from_chunk_ids() {
        let source = observation(9, 4);
        let revision = complete_revision(&source, &document("body"));
        let DocumentRevisionOutcome::Complete(revision) = revision else {
            panic!("expected final revision");
        };
        let manifest = minilm::pinned_manifest();
        let input = InputConstructionIdentity::current();
        let default_config = DocumentChunkConfig::default();
        let base_fingerprint = fingerprint(&manifest, default_config, &input);
        let base_compat =
            embedding_compatibility_identity(&manifest, default_config, &plan_summary(), &input)
                .unwrap();
        let base_chunk = final_id(
            &chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &base_fingerprint,
                0,
                &chunk("body"),
            )
            .unwrap(),
        );

        let changed_config = DocumentChunkConfig {
            overlap_content_tokens: 8,
        };
        let changed_fingerprint = fingerprint(&manifest, changed_config, &input);
        let changed_compat =
            embedding_compatibility_identity(&manifest, changed_config, &plan_summary(), &input)
                .unwrap();
        assert_ne!(base_fingerprint, changed_fingerprint);
        assert_ne!(base_compat, changed_compat);
        assert_ne!(
            base_chunk.id,
            final_id(
                &chunk_identity(
                    &DocumentRevisionOutcome::Complete(revision),
                    &changed_fingerprint,
                    0,
                    &chunk("body"),
                )
                .unwrap()
            )
            .id
        );

        let mut changed_model = manifest.clone();
        changed_model.identity.immutable_revision.push_str("-new");
        let changed_model_compat = embedding_compatibility_identity(
            &changed_model,
            default_config,
            &plan_summary(),
            &input,
        )
        .unwrap();
        let unchanged_chunk = final_id(
            &chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &fingerprint(&changed_model, default_config, &input),
                0,
                &chunk("body"),
            )
            .unwrap(),
        );
        assert_eq!(
            base_fingerprint,
            fingerprint(&changed_model, default_config, &input)
        );
        assert_eq!(base_chunk.id, unchanged_chunk.id);
        assert_ne!(base_compat, changed_model_compat);

        let mut changed_tokenizer = manifest.clone();
        changed_tokenizer.tokenizer.revision.push_str("-v2");
        assert_ne!(
            base_fingerprint,
            fingerprint(&changed_tokenizer, default_config, &input)
        );

        for change_heading in [true, false] {
            let mut changed_input = input.clone();
            if change_heading {
                changed_input.heading_context_revision.push_str("-v2");
            } else {
                changed_input.structural_separator_revision.push_str("-v2");
            }
            assert_ne!(
                base_compat,
                embedding_compatibility_identity(
                    &manifest,
                    default_config,
                    &plan_summary(),
                    &changed_input
                )
                .unwrap()
            );
        }
    }

    #[test]
    fn partial_cancelled_failed_and_incomplete_work_is_never_finalized() {
        let source = observation(9, 4);
        let mut partial = document("partial");
        partial.state = ExtractionState::Partial;
        let outcome = document_revision_identity(
            &source,
            &partial,
            "synthetic-parser/1",
            PlanningCompletion::Complete,
            &Cancellation::default(),
        )
        .unwrap();
        let DocumentRevisionOutcome::Provisional { status, .. } = outcome else {
            panic!("partial extraction must remain provisional");
        };
        assert_eq!(status, RevisionStatus::Partial);
        partial.failure = Some(ExtractionFailure::Cancelled);
        assert!(matches!(
            document_revision_identity(
                &source,
                &partial,
                "synthetic-parser/1",
                PlanningCompletion::Complete,
                &Cancellation::default()
            )
            .unwrap(),
            DocumentRevisionOutcome::Provisional {
                status: RevisionStatus::Cancelled,
                failure: Some(ExtractionFailure::Cancelled),
                ..
            }
        ));

        let complete_extraction = document("body");
        for (planning, expected) in [
            (PlanningCompletion::Incomplete, RevisionStatus::Incomplete),
            (PlanningCompletion::Failed, RevisionStatus::Failed),
            (PlanningCompletion::Cancelled, RevisionStatus::Cancelled),
            (
                PlanningCompletion::ResourceLimited,
                RevisionStatus::ResourceLimited,
            ),
        ] {
            assert!(matches!(
                document_revision_identity(
                    &source,
                    &complete_extraction,
                    "synthetic-parser/1",
                    planning,
                    &Cancellation::default()
                )
                .unwrap(),
                DocumentRevisionOutcome::Provisional { status, .. } if status == expected
            ));
        }
        let resource_error = PlanningError::ResourceLimit("tokenization bytes");
        let resource_limited = document_revision_identity(
            &source,
            &complete_extraction,
            "synthetic-parser/1",
            PlanningCompletion::from_error(&resource_error),
            &Cancellation::default(),
        )
        .unwrap();
        assert!(matches!(
            resource_limited,
            DocumentRevisionOutcome::Provisional {
                status: RevisionStatus::ResourceLimited,
                ..
            }
        ));
        let cancelled = Cancellation::default();
        cancelled.cancel();
        assert_eq!(
            document_revision_identity(
                &source,
                &complete_extraction,
                "synthetic-parser/1",
                PlanningCompletion::Complete,
                &cancelled,
            ),
            Err(IdentityError::Cancelled)
        );
    }

    #[test]
    fn document_text_limit_is_cumulative_across_segments() {
        let half_limit = MAX_INPUT_BYTES / 2 + 1;
        let large_text = "x".repeat(half_limit);
        let extraction = extraction(vec![
            segment(SourceLocation::Paragraph { index: 1 }, &large_text),
            segment(SourceLocation::Paragraph { index: 2 }, &large_text),
        ]);
        assert_eq!(
            document_revision_identity(
                &observation(9, 4),
                &extraction,
                "synthetic-parser/1",
                PlanningCompletion::Complete,
                &Cancellation::default(),
            ),
            Err(IdentityError::ResourceLimit("document text bytes"))
        );
    }

    #[test]
    fn identity_segment_metadata_and_retained_chunk_caps_are_enforced() {
        let too_many_segments = extraction(
            (0..=MAX_EXTRACTION_SEGMENTS)
                .map(|index| {
                    segment(
                        SourceLocation::Paragraph {
                            index: index as u32,
                        },
                        "",
                    )
                })
                .collect(),
        );
        assert_eq!(
            document_revision_identity(
                &observation(9, 4),
                &too_many_segments,
                "synthetic-parser/1",
                PlanningCompletion::Complete,
                &Cancellation::default(),
            ),
            Err(IdentityError::ResourceLimit("extraction segment count"))
        );

        let message = "w".repeat(1_900_000);
        let mut too_much_metadata = extraction(Vec::new());
        too_much_metadata.warnings = (0..9)
            .map(|_| ExtractionWarning {
                kind: ExtractionWarningKind::Truncated,
                message: message.clone(),
            })
            .collect();
        assert_eq!(
            document_revision_identity(
                &observation(9, 4),
                &too_much_metadata,
                "synthetic-parser/1",
                PlanningCompletion::Complete,
                &Cancellation::default(),
            ),
            Err(IdentityError::ResourceLimit("identity metadata bytes"))
        );

        let oversized_location = SourceLocation::PresentationText {
            slide_id: recalldesk_extractor::PresentationSlideId(1),
            shape_id: 1,
            ancestors: vec![1; 1_000],
            paragraph: 1,
            title_kind: PresentationTitleKind::None,
            role: recalldesk_extractor::PresentationContentRole::SlideText,
        };
        assert_eq!(
            encode_source_location(&oversized_location),
            Err(IdentityError::ResourceLimit("source location bytes"))
        );

        let source = observation(9, 4);
        let revision = complete_revision(&source, &document("body"));
        let DocumentRevisionOutcome::Complete(revision) = revision else {
            panic!("expected complete revision");
        };
        let mut oversized_chunk = chunk("body");
        oversized_chunk.heading_context = (0..300)
            .map(|_| HeadingContext {
                level: 1,
                text: "h".repeat(1_024),
                location: SourceLocation::Heading { index: 1, level: 1 },
                content_tokens: 0,
            })
            .collect();
        assert_eq!(
            chunk_identity(
                &DocumentRevisionOutcome::Complete(revision),
                &ChunkingFingerprint([42; 32]),
                0,
                &oversized_chunk,
            ),
            Err(IdentityError::ResourceLimit("retained chunk bytes"))
        );
    }

    #[test]
    fn cancellation_after_a_provisional_chunk_prevents_final_identity() {
        let (tokenizer, _ledger) = {
            let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
            let tokenizer =
                recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger).unwrap();
            (tokenizer, ledger)
        };
        let extraction = extraction(vec![segment(
            SourceLocation::Paragraph { index: 1 },
            "hello",
        )]);
        let cancellation = Cancellation::default();
        let cancel_from_sink = cancellation.clone();
        let mut emitted = Vec::new();
        let planning_error = crate::chunking::plan_document(
            &tokenizer,
            &extraction,
            DocumentChunkConfig::default(),
            &cancellation,
            |planned| {
                emitted.push(planned);
                cancel_from_sink.cancel();
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(planning_error, PlanningError::Cancelled);
        assert_eq!(emitted.len(), 1);

        let completion = PlanningCompletion::from_error(&planning_error);
        let revision = document_revision_identity(
            &observation(9, 4),
            &extraction,
            "synthetic-parser/1",
            completion,
            &Cancellation::default(),
        )
        .unwrap();
        assert!(matches!(
            revision,
            DocumentRevisionOutcome::Provisional {
                status: RevisionStatus::Cancelled,
                ..
            }
        ));
        let fingerprint = fingerprint(
            &minilm::pinned_manifest(),
            DocumentChunkConfig::default(),
            &InputConstructionIdentity::current(),
        );
        assert!(matches!(
            chunk_identity(&revision, &fingerprint, 0, &emitted[0]).unwrap(),
            ChunkIdentityOutcome::Provisional {
                status: RevisionStatus::Cancelled,
                ..
            }
        ));
    }

    #[test]
    fn cancellation_interrupts_large_identity_normalization() {
        let extraction = extraction(vec![segment(
            SourceLocation::Paragraph { index: 1 },
            &"x".repeat(MAX_INPUT_BYTES),
        )]);
        let cancellation = Cancellation::default();
        let cancel_from_thread = cancellation.clone();
        let barrier = std::sync::Arc::new(Barrier::new(2));
        let thread_barrier = barrier.clone();
        let canceller = std::thread::spawn(move || {
            thread_barrier.wait();
            std::thread::sleep(std::time::Duration::from_millis(1));
            cancel_from_thread.cancel();
        });
        barrier.wait();
        let result = document_revision_identity(
            &observation(9, 4),
            &extraction,
            "synthetic-parser/1",
            PlanningCompletion::Complete,
            &cancellation,
        );
        canceller.join().unwrap();
        assert_eq!(result, Err(IdentityError::Cancelled));
    }

    #[test]
    fn provisional_chunks_never_receive_stable_chunk_ids() {
        let provisional = DocumentRevisionOutcome::Provisional {
            source: observation(9, 4).source,
            status: RevisionStatus::Partial,
            failure: None,
        };
        let manifest = minilm::pinned_manifest();
        let fingerprint = fingerprint(
            &manifest,
            DocumentChunkConfig::default(),
            &InputConstructionIdentity::current(),
        );
        assert_eq!(
            chunk_identity(&provisional, &fingerprint, 0, &chunk("body")).unwrap(),
            ChunkIdentityOutcome::Provisional {
                ordinal: 0,
                status: RevisionStatus::Partial
            }
        );
    }

    #[test]
    fn document_source_identity_uses_native_discovery_ids_not_path_aliases() {
        let source = observation(9, 4);
        let same_bytes_new_file_id = observation(10, 4);
        let first = complete_revision(&source, &document("same"));
        let renamed = complete_revision(&same_bytes_new_file_id, &document("same"));
        assert_ne!(first, renamed);
        let new_observation = ValidatedSourceObservation {
            source: AuthorizedSourceIdentity {
                observation_id: source.source.observation_id + 1,
                ..source.source
            },
            ..source
        };
        assert_ne!(
            first,
            complete_revision(&new_observation, &document("same"))
        );
    }

    #[test]
    fn invalidation_distinguishes_new_unchanged_modified_deleted_and_incompatible() {
        let source = observation(9, 4);
        let result = complete_revision(&source, &document("same"));
        let DocumentRevisionOutcome::Complete(revision) = result else {
            panic!("expected complete revision");
        };
        let manifest = minilm::pinned_manifest();
        let compat = embedding_compatibility_identity(
            &manifest,
            DocumentChunkConfig::default(),
            &plan_summary(),
            &InputConstructionIdentity::current(),
        )
        .unwrap();
        let published = PublishedDocumentIdentity {
            source: source.source,
            document_revision: revision.id,
            embedding_compatibility: compat,
        };
        let current = CurrentRevision::Complete(published);
        assert_eq!(
            decide_invalidation(None, current),
            InvalidationDecision::New
        );
        assert_eq!(
            decide_invalidation(Some(&published), current),
            InvalidationDecision::Unchanged
        );

        let modified = complete_revision(&source, &document("modified"));
        let DocumentRevisionOutcome::Complete(modified) = modified else {
            panic!("expected complete modified revision");
        };
        assert_eq!(
            decide_invalidation(
                Some(&published),
                CurrentRevision::Complete(PublishedDocumentIdentity {
                    source: source.source,
                    document_revision: modified.id,
                    embedding_compatibility: compat,
                })
            ),
            InvalidationDecision::Modified
        );
        assert_eq!(
            decide_invalidation(
                Some(&published),
                CurrentRevision::Complete(PublishedDocumentIdentity {
                    source: observation(10, 4).source,
                    document_revision: revision.id,
                    embedding_compatibility: compat,
                })
            ),
            InvalidationDecision::Modified
        );
        assert_eq!(
            decide_invalidation(
                Some(&published),
                CurrentRevision::Deleted {
                    source: source.source
                }
            ),
            InvalidationDecision::Deleted
        );
        let incompatible = EmbeddingCompatibilityId([99; 32]);
        assert!(matches!(
            decide_invalidation(
                Some(&published),
                CurrentRevision::Complete(PublishedDocumentIdentity {
                    source: source.source,
                    document_revision: revision.id,
                    embedding_compatibility: incompatible,
                })
            ),
            InvalidationDecision::Incompatible {
                document_changed: false,
                compatibility_changed: true,
                source_identity_changed: false
            }
        ));
        assert_eq!(
            decide_invalidation(
                Some(&published),
                CurrentRevision::Provisional {
                    source: source.source,
                    status: RevisionStatus::Partial,
                }
            ),
            InvalidationDecision::Provisional {
                status: RevisionStatus::Partial
            }
        );
    }

    #[test]
    fn all_location_variants_are_canonically_encoded() {
        let part = DocumentPartId(2);
        let locations = [
            SourceLocation::PresentationText {
                slide_id: PresentationSlideId(1),
                shape_id: 1,
                ancestors: vec![2],
                paragraph: 3,
                title_kind: PresentationTitleKind::Title,
                role: PresentationContentRole::SlideText,
            },
            SourceLocation::PresentationTableCell {
                slide_id: PresentationSlideId(1),
                graphic_frame_id: 2,
                table: 1,
                row: 2,
                cell: 3,
                paragraph: 4,
                ancestors: vec![5],
                role: PresentationContentRole::SpeakerNotes,
            },
            SourceLocation::SpreadsheetCell {
                worksheet_id: WorksheetId(1),
                row: 2,
                column: 3,
                value_kind: SpreadsheetValueKind::Formula,
                role: SpreadsheetContentRole::FormulaText,
            },
            SourceLocation::DocumentPart {
                part_id: part,
                location: DocumentPartLocation::Paragraph { index: 1 },
            },
            SourceLocation::LineRange { start: 1, end: 2 },
            SourceLocation::Line {
                number: 1,
                start_byte: 0,
                end_byte: 2,
            },
            SourceLocation::Page { number: 1 },
            SourceLocation::Paragraph { index: 1 },
            SourceLocation::Heading { index: 1, level: 2 },
            SourceLocation::TableParagraph {
                table: 1,
                row: 1,
                cell: 1,
                paragraph: 1,
                heading_level: Some(2),
                ancestors: vec![(2, 1, 1)],
            },
            SourceLocation::Section {
                name: "Section".into(),
                index: 1,
            },
            SourceLocation::Sheet {
                name: "Sheet".into(),
                row: 1,
                column: 1,
            },
            SourceLocation::Cell { row: 1, column: 1 },
            SourceLocation::Slide { number: 1 },
            SourceLocation::ByteRange { start: 0, end: 2 },
            SourceLocation::DocumentPart {
                part_id: part,
                location: DocumentPartLocation::Heading { index: 2, level: 1 },
            },
            SourceLocation::DocumentPart {
                part_id: part,
                location: DocumentPartLocation::TableParagraph {
                    table: 1,
                    row: 1,
                    cell: 1,
                    paragraph: 1,
                    heading_level: None,
                    ancestors: vec![(1, 1, 1)],
                },
            },
        ];
        let mut encoded = Vec::new();
        for location in locations {
            encoded.push(encode_source_location(&location).unwrap());
        }
        encoded.sort();
        encoded.dedup();
        assert_eq!(encoded.len(), 17);
    }
}
