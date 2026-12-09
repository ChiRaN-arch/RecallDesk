//! Debug/test-hook-only synthetic document inference. No production caller or
//! persistence path can reach this module.

use crate::{
    chunking::{
        DocumentChunk, DocumentChunkConfig, MAX_EXTRACTION_SEGMENTS, PlanSummary, PlanningError,
        plan_document,
    },
    identity::{
        ChunkId, ChunkIdentityOutcome, DocumentRevisionId, DocumentRevisionOutcome,
        EmbeddingCompatibilityId, IdentityError, InputConstructionIdentity, PlanningCompletion,
        ValidatedSourceObservation, chunk_identity, chunking_fingerprint,
        document_revision_identity, embedding_compatibility_identity,
    },
};
use recalldesk_extractor::{
    ExtractionRequest, ExtractionResult, ExtractionState, ResourceBudget, ValidatedContent,
};
use recalldesk_inference::{
    Cancellation, Error as InferenceError, ModelManifest, ResourceAmounts, ResourceBytes,
    ResourceCategory, ResourceLedger, ResourceReservation,
    chunking::{MAX_INPUT_BYTES, MAX_OUTPUT_CHUNKS},
    minilm::{self, VerifiedMiniLm},
    reusable_worker::ReusableMiniLmWorker,
    tokenizer::{MINILM_MAX_TOKENS, MiniLmTokenizer},
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const MAX_SOURCE_BYTES: usize = 32 * 1024 * 1024;
const MAX_RESULTS_BYTES: usize = 2 * 1024 * 1024;
const PLANNING_IDENTITY_RESERVATION: u64 = 17 * 1024 * 1024;
// Includes vector storage, record/Vec/lease overhead and a conservative
// allowance for the bounded duplicate-response set.
const RECORD_BYTES: usize = 2048;

#[derive(Debug, PartialEq, Eq)]
pub enum DocumentInferenceError {
    Cancelled,
    InvalidEvidence,
    InvalidExtraction,
    IncompleteExtraction,
    Planning(PlanningError),
    Identity(IdentityError),
    Inference(InferenceError),
    InvalidInput,
    MismatchedResponse,
    InvalidEmbedding,
    ResourceLimit,
    SinkRejected,
}

impl std::fmt::Display for DocumentInferenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "synthetic document inference failed: {self:?}")
    }
}
impl std::error::Error for DocumentInferenceError {}

/// Bytes must be the exact synthetic source consumed by the validated
/// extractor boundary. No source path is accepted by this pipeline.
pub struct SyntheticSourceEvidence<'a> {
    pub bytes: &'a [u8],
    pub observation: &'a ValidatedSourceObservation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestBinding {
    pub chunk_id: ChunkId,
    pub compatibility: EmbeddingCompatibilityId,
    pub input_sha256: [u8; 32],
}

pub struct InferenceRequest<'a> {
    pub binding: RequestBinding,
    pub token_ids: &'a [u32],
}

pub struct InferenceResponse {
    pub binding: RequestBinding,
    pub request_id: u64,
    pub session_marker: u64,
    pub values: Vec<f32>,
}

/// Implementations must bind the returned vector to the request. The
/// orchestrator checks the binding and never trusts response order alone.
pub trait DocumentEmbeddingEngine {
    fn infer(
        &mut self,
        request: InferenceRequest<'_>,
        cancellation: &Cancellation,
    ) -> Result<InferenceResponse, DocumentInferenceError>;
    fn abort(&mut self) -> Result<(), DocumentInferenceError>;
}

/// The only actual-model adapter: a debug contained worker, with a fresh
/// verified stage after the worker's 32-request recycle.
pub struct ContainedMiniLmEngine<'a> {
    package: &'a VerifiedMiniLm,
    ledger: &'a ResourceLedger,
    worker: Option<ReusableMiniLmWorker<'a>>,
}

impl<'a> ContainedMiniLmEngine<'a> {
    pub fn new(package: &'a VerifiedMiniLm, ledger: &'a ResourceLedger) -> Self {
        Self {
            package,
            ledger,
            worker: None,
        }
    }

    pub fn close(&mut self) -> Result<(), DocumentInferenceError> {
        if let Some(mut worker) = self.worker.take() {
            worker.close().map_err(DocumentInferenceError::Inference)?;
        }
        Ok(())
    }
}

impl DocumentEmbeddingEngine for ContainedMiniLmEngine<'_> {
    fn infer(
        &mut self,
        request: InferenceRequest<'_>,
        cancellation: &Cancellation,
    ) -> Result<InferenceResponse, DocumentInferenceError> {
        if self
            .worker
            .as_ref()
            .is_some_and(ReusableMiniLmWorker::is_closed)
        {
            self.worker.take();
        }
        if self.worker.is_none() {
            self.worker = Some(
                ReusableMiniLmWorker::launch(self.package, self.ledger, cancellation)
                    .map_err(DocumentInferenceError::Inference)?,
            );
        }
        let worker = self
            .worker
            .as_mut()
            .ok_or(DocumentInferenceError::InvalidInput)?;
        let result = worker
            .infer_token_ids(request.token_ids, cancellation)
            .map_err(DocumentInferenceError::Inference)?;
        Ok(InferenceResponse {
            binding: request.binding,
            request_id: result.request_id,
            session_marker: result.session_marker,
            values: result.to_vec(),
        })
    }

    fn abort(&mut self) -> Result<(), DocumentInferenceError> {
        self.close()
    }
}

#[derive(Debug)]
pub struct EmbeddingRecord {
    pub ordinal: u32,
    pub chunk_id: ChunkId,
    pub compatibility: EmbeddingCompatibilityId,
    pub input_sha256: [u8; 32],
    pub request_id: u64,
    pub session_marker: u64,
    pub values: Vec<f32>,
}

pub struct DocumentEmbeddings {
    pub revision: DocumentRevisionId,
    pub compatibility: EmbeddingCompatibilityId,
    pub plan: PlanSummary,
    pub records: Vec<EmbeddingRecord>,
    _reservations: Vec<ResourceReservation>,
}

/// Pure final validation only. A sink must not publish or retain records here.
/// The returned `DocumentEmbeddings` is the sole successful result.
pub trait DocumentResultValidator {
    fn validate(&mut self, result: &DocumentEmbeddings) -> Result<(), DocumentInferenceError>;
}

pub struct AcceptValidated;
impl DocumentResultValidator for AcceptValidated {
    fn validate(&mut self, _result: &DocumentEmbeddings) -> Result<(), DocumentInferenceError> {
        Ok(())
    }
}

fn check_cancel(cancellation: &Cancellation) -> Result<(), DocumentInferenceError> {
    cancellation
        .check()
        .map_err(|_| DocumentInferenceError::Cancelled)
}

fn complete_input(chunk: &DocumentChunk) -> Result<String, DocumentInferenceError> {
    let context_bytes = chunk
        .heading_context
        .iter()
        .try_fold(0usize, |total, heading| {
            total.checked_add(heading.text.len())?.checked_add(1)
        })
        .ok_or(DocumentInferenceError::ResourceLimit)?;
    let len = context_bytes
        .checked_add(chunk.text.len())
        .ok_or(DocumentInferenceError::ResourceLimit)?;
    if len > 8 * 1024 {
        return Err(DocumentInferenceError::ResourceLimit);
    }
    let mut input = String::with_capacity(len);
    for heading in &chunk.heading_context {
        input.push_str(&heading.text);
        input.push('\n');
    }
    input.push_str(&chunk.text);
    Ok(input)
}

fn validate_values(values: &[f32]) -> Result<(), DocumentInferenceError> {
    recalldesk_database::vector_codec::validate(values)
        .map_err(|_| DocumentInferenceError::InvalidEmbedding)
}

/// All output stays provisional until planning, every response and the final
/// validator succeed. Failed work drops its bounded records and reservations.
pub struct DocumentInferenceInput<'a> {
    pub manifest: &'a ModelManifest,
    pub tokenizer: &'a MiniLmTokenizer,
    pub ledger: &'a ResourceLedger,
    pub request: &'a ExtractionRequest,
    pub budget: &'a ResourceBudget,
    pub evidence: SyntheticSourceEvidence<'a>,
    pub extraction: &'a ExtractionResult,
    pub extraction_revision: &'a str,
    pub config: DocumentChunkConfig,
}

pub fn infer_synthetic_document(
    input: DocumentInferenceInput<'_>,
    engine: &mut impl DocumentEmbeddingEngine,
    validator: &mut impl DocumentResultValidator,
    cancellation: &Cancellation,
) -> Result<DocumentEmbeddings, DocumentInferenceError> {
    let result = (|| {
        check_cancel(cancellation)?;
        if input.request.source != input.evidence.observation.source_identity()
            || input.request.bytes != input.evidence.bytes
        {
            return Err(DocumentInferenceError::InvalidEvidence);
        }
        if input.request.bytes.len() > MAX_SOURCE_BYTES
            || input.extraction.segments.len() > MAX_EXTRACTION_SEGMENTS
            || input
                .extraction
                .segments
                .iter()
                .try_fold(0usize, |total, segment| {
                    total
                        .checked_add(segment.text.len())
                        .filter(|bytes| *bytes <= MAX_INPUT_BYTES)
                })
                .is_none()
        {
            return Err(DocumentInferenceError::ResourceLimit);
        }
        let validated = ValidatedContent::validate(input.request, input.extraction, input.budget)
            .map_err(|_| DocumentInferenceError::InvalidExtraction)?;
        infer_inner(
            input.manifest,
            input.tokenizer,
            input.ledger,
            input.evidence,
            validated.result(),
            input.extraction_revision,
            input.config,
            engine,
            validator,
            cancellation,
        )
    })();
    if result.is_err() {
        engine.abort()?;
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn infer_inner(
    manifest: &ModelManifest,
    tokenizer: &MiniLmTokenizer,
    ledger: &ResourceLedger,
    evidence: SyntheticSourceEvidence<'_>,
    extraction: &ExtractionResult,
    extraction_revision: &str,
    config: DocumentChunkConfig,
    engine: &mut impl DocumentEmbeddingEngine,
    validator: &mut impl DocumentResultValidator,
    cancellation: &Cancellation,
) -> Result<DocumentEmbeddings, DocumentInferenceError> {
    check_cancel(cancellation)?;
    if manifest != &minilm::pinned_manifest() {
        return Err(DocumentInferenceError::InvalidInput);
    }
    if evidence.bytes.len() > MAX_SOURCE_BYTES
        || evidence.observation.source_size() != evidence.bytes.len() as u64
        || <[u8; 32]>::from(Sha256::digest(evidence.bytes)) != *evidence.observation.source_sha256()
    {
        return Err(DocumentInferenceError::InvalidEvidence);
    }
    if extraction.state != ExtractionState::Completed || extraction.failure.is_some() {
        return Err(DocumentInferenceError::IncompleteExtraction);
    }
    let active_bytes = (evidence.bytes.len() as u64)
        .checked_add(PLANNING_IDENTITY_RESERVATION)
        .ok_or(DocumentInferenceError::ResourceLimit)?;
    let _work = ledger
        .reserve(
            ResourceAmounts::ZERO.with(ResourceCategory::ActiveInput, ResourceBytes(active_bytes)),
        )
        .map_err(|_| DocumentInferenceError::ResourceLimit)?;
    let revision = document_revision_identity(
        evidence.observation,
        extraction,
        extraction_revision,
        PlanningCompletion::Complete,
        cancellation,
    )
    .map_err(DocumentInferenceError::Identity)?;
    let DocumentRevisionOutcome::Complete(revision) = revision else {
        return Err(DocumentInferenceError::IncompleteExtraction);
    };
    let revision_outcome = DocumentRevisionOutcome::Complete(revision);
    let mut records = Vec::new();
    let mut reservations = Vec::new();
    let mut seen_requests = HashSet::new();
    let mut result_bytes = 0usize;
    let mut callback_error = None;
    let input_revision = InputConstructionIdentity::current();
    // The plan revisions are fixed by the current planner. Final summary is
    // checked against this candidate before any result is released.
    let provisional_plan = PlanSummary {
        extraction_state: ExtractionState::Completed,
        extraction_failure: None,
        emitted_chunks: 0,
        empty_segments: 0,
        input_text_bytes: 0,
        normalization_revision: recalldesk_inference::chunking::TEXT_NORMALIZATION_REVISION,
        chunker_revision: recalldesk_inference::chunking::CHUNKER_REVISION,
        document_chunker_revision: crate::chunking::DOCUMENT_CHUNKER_REVISION,
    };
    let fingerprint = chunking_fingerprint(manifest, config, &provisional_plan, &input_revision)
        .map_err(DocumentInferenceError::Identity)?;
    let compatibility =
        embedding_compatibility_identity(manifest, config, &provisional_plan, &input_revision)
            .map_err(DocumentInferenceError::Identity)?;
    let plan_result = plan_document(tokenizer, extraction, config, cancellation, |chunk| {
        let result = (|| {
            check_cancel(cancellation)?;
            let ordinal =
                u32::try_from(records.len()).map_err(|_| DocumentInferenceError::ResourceLimit)?;
            let ChunkIdentityOutcome::Final(identity) =
                chunk_identity(&revision_outcome, &fingerprint, ordinal, &chunk)
                    .map_err(DocumentInferenceError::Identity)?
            else {
                return Err(DocumentInferenceError::IncompleteExtraction);
            };
            let input = complete_input(&chunk)?;
            let counted = tokenizer
                .count_with_offsets(&input, cancellation)
                .map_err(DocumentInferenceError::Inference)?;
            let tokens = tokenizer
                .encode(&input, cancellation)
                .map_err(DocumentInferenceError::Inference)?;
            if tokens
                != std::iter::once(101)
                    .chain(counted.offsets.iter().map(|offset| offset.id))
                    .chain(std::iter::once(102))
                    .collect::<Vec<_>>()
                || counted.count != tokens.len()
                || tokens.len() > MINILM_MAX_TOKENS
                || tokens[0] != 101
                || tokens.last() != Some(&102)
            {
                return Err(DocumentInferenceError::InvalidInput);
            }
            let binding = RequestBinding {
                chunk_id: identity.id,
                compatibility,
                input_sha256: Sha256::digest(input.as_bytes()).into(),
            };
            result_bytes = result_bytes
                .checked_add(RECORD_BYTES)
                .ok_or(DocumentInferenceError::ResourceLimit)?;
            if result_bytes > MAX_RESULTS_BYTES || records.len() >= MAX_OUTPUT_CHUNKS {
                return Err(DocumentInferenceError::ResourceLimit);
            }
            let reservation = ledger
                .reserve(ResourceAmounts::ZERO.with(
                    ResourceCategory::RetainedResults,
                    ResourceBytes(RECORD_BYTES as u64),
                ))
                .map_err(|_| DocumentInferenceError::ResourceLimit)?;
            let response = engine.infer(
                InferenceRequest {
                    binding,
                    token_ids: &tokens,
                },
                cancellation,
            )?;
            check_cancel(cancellation)?;
            if response.binding != binding
                || response.request_id == 0
                || response.session_marker == 0
                || !seen_requests.insert((response.session_marker, response.request_id))
            {
                return Err(DocumentInferenceError::MismatchedResponse);
            }
            validate_values(&response.values)?;
            records.push(EmbeddingRecord {
                ordinal,
                chunk_id: identity.id,
                compatibility,
                input_sha256: binding.input_sha256,
                request_id: response.request_id,
                session_marker: response.session_marker,
                values: response.values,
            });
            reservations.push(reservation);
            Ok(())
        })();
        if let Err(error) = result {
            callback_error = Some(error);
            Err(PlanningError::InvalidExtraction(
                "document inference callback",
            ))
        } else {
            Ok(())
        }
    });
    if let Some(error) = callback_error {
        return Err(error);
    }
    let plan = plan_result.map_err(DocumentInferenceError::Planning)?;
    check_cancel(cancellation)?;
    if plan.extraction_state != ExtractionState::Completed
        || plan.extraction_failure.is_some()
        || plan.emitted_chunks != records.len()
        || plan.input_text_bytes > MAX_INPUT_BYTES
        || chunking_fingerprint(manifest, config, &plan, &input_revision)
            .map_err(DocumentInferenceError::Identity)?
            != fingerprint
        || embedding_compatibility_identity(manifest, config, &plan, &input_revision)
            .map_err(DocumentInferenceError::Identity)?
            != compatibility
    {
        return Err(DocumentInferenceError::InvalidInput);
    }
    let result = DocumentEmbeddings {
        revision: revision.id,
        compatibility,
        plan,
        records,
        _reservations: reservations,
    };
    validator.validate(&result)?;
    check_cancel(cancellation)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[test]
    fn vector_codec_matches_parent_embedding_validation() {
        use recalldesk_database::vector_codec::{self, DIMENSIONS};
        let manifest = recalldesk_inference::minilm::pinned_manifest();
        for x in [
            0.0_f32,
            0.5,
            0.994,
            0.996,
            1.0,
            1.004,
            1.006,
            f32::MAX,
            f32::NAN,
            f32::INFINITY,
        ] {
            let mut values = vec![0.0; DIMENSIONS];
            values[0] = x;
            let expected = recalldesk_inference::Embeddings {
                model: manifest.identity.clone(),
                vectors: vec![values.clone()],
            }
            .validate(&manifest, 1)
            .is_ok();
            assert_eq!(vector_codec::validate(&values).is_ok(), expected);
            assert_eq!(super::validate_values(&values).is_ok(), expected);
        }
    }
    use super::*;
    use recalldesk_extractor::{
        AuthorizedSourceIdentity, DocumentPartId, DocumentPartLocation, ExtractionStatistics,
        JobId, PresentationContentRole, PresentationSlideId, PresentationTitleKind, SegmentKind,
        SourceLocation, SpreadsheetContentRole, SpreadsheetValueKind, TextSegment, WorksheetId,
    };

    const SOURCE: &[u8] = b"synthetic source bytes";

    fn observation(bytes: &[u8]) -> ValidatedSourceObservation {
        ValidatedSourceObservation::new(
            AuthorizedSourceIdentity {
                root_id: 1,
                file_id: 2,
                observation_id: 3,
            },
            bytes.len() as u64,
            None,
            Sha256::digest(bytes).into(),
        )
        .unwrap()
    }

    fn extraction(segments: Vec<TextSegment>) -> ExtractionResult {
        ExtractionResult {
            job_id: JobId(1),
            state: ExtractionState::Completed,
            statistics: ExtractionStatistics {
                input_bytes: SOURCE.len() as u64,
                output_text_bytes: segments.iter().map(|s| s.text.len() as u64).sum(),
                segment_count: segments.len() as u32,
                elapsed_ms: 0,
            },
            segments,
            warnings: Vec::new(),
            failure: None,
            text_metadata: None,
            pdf_metadata: None,
            document_parts: Vec::new(),
            parser_identity: Some("synthetic-parser/1".into()),
            worksheets: Vec::new(),
            presentation_slides: Vec::new(),
        }
    }

    fn segment(kind: SegmentKind, location: SourceLocation, text: &str) -> TextSegment {
        TextSegment {
            kind,
            location,
            text: text.into(),
        }
    }

    #[derive(Default)]
    struct FakeEngine {
        inputs: Vec<Vec<u32>>,
        bindings: Vec<RequestBinding>,
        fail_at: Option<usize>,
        mismatch_at: Option<usize>,
        invalid_at: Option<usize>,
        cancel_after: Option<(usize, Cancellation)>,
        aborted: bool,
    }

    impl DocumentEmbeddingEngine for FakeEngine {
        fn infer(
            &mut self,
            request: InferenceRequest<'_>,
            _cancellation: &Cancellation,
        ) -> Result<InferenceResponse, DocumentInferenceError> {
            let index = self.inputs.len();
            self.inputs.push(request.token_ids.to_vec());
            self.bindings.push(request.binding);
            if self.fail_at == Some(index) {
                return Err(DocumentInferenceError::Inference(
                    InferenceError::WorkerFailed,
                ));
            }
            let mut values = vec![0.0; 384];
            values[index % 384] = 1.0;
            if self.invalid_at == Some(index) {
                values[0] = f32::NAN;
            }
            if let Some((at, cancellation)) = &self.cancel_after
                && *at == index
            {
                cancellation.cancel();
            }
            let mut binding = request.binding;
            if self.mismatch_at == Some(index) {
                binding.input_sha256[0] ^= 1;
            }
            Ok(InferenceResponse {
                binding,
                request_id: index as u64 + 1,
                session_marker: index as u64 / 32 + 1,
                values,
            })
        }

        fn abort(&mut self) -> Result<(), DocumentInferenceError> {
            self.aborted = true;
            Ok(())
        }
    }

    struct RejectSink;
    impl DocumentResultValidator for RejectSink {
        fn validate(&mut self, _result: &DocumentEmbeddings) -> Result<(), DocumentInferenceError> {
            Err(DocumentInferenceError::SinkRejected)
        }
    }

    fn run(
        extraction: &ExtractionResult,
        config: DocumentChunkConfig,
        engine: &mut FakeEngine,
        sink: &mut impl DocumentResultValidator,
        cancellation: &Cancellation,
    ) -> (
        Result<DocumentEmbeddings, DocumentInferenceError>,
        ResourceLedger,
    ) {
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let tokenizer = recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger).unwrap();
        let observed = observation(SOURCE);
        let result = infer_inner(
            &minilm::pinned_manifest(),
            &tokenizer,
            &ledger,
            SyntheticSourceEvidence {
                bytes: SOURCE,
                observation: &observed,
            },
            extraction,
            "synthetic-parser/1",
            config,
            engine,
            sink,
            cancellation,
        );
        if result.is_err() {
            engine.abort().unwrap();
        }
        drop(tokenizer);
        (result, ledger)
    }

    #[test]
    fn all_five_formats_keep_order_and_exact_chunk_associations() {
        let part = DocumentPartId(1);
        let cases = [
            extraction(vec![segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 1, end: 1 },
                "same",
            )]),
            extraction(vec![segment(
                SegmentKind::Page,
                SourceLocation::Page { number: 1 },
                "same",
            )]),
            extraction(vec![
                segment(
                    SegmentKind::Paragraph,
                    SourceLocation::DocumentPart {
                        part_id: part,
                        location: DocumentPartLocation::Heading { index: 1, level: 1 },
                    },
                    "Heading",
                ),
                segment(
                    SegmentKind::Paragraph,
                    SourceLocation::DocumentPart {
                        part_id: part,
                        location: DocumentPartLocation::Paragraph { index: 2 },
                    },
                    "same",
                ),
            ]),
            extraction(vec![segment(
                SegmentKind::Cell,
                SourceLocation::SpreadsheetCell {
                    worksheet_id: WorksheetId(1),
                    row: 1,
                    column: 1,
                    value_kind: SpreadsheetValueKind::InlineString,
                    role: SpreadsheetContentRole::Value,
                },
                "same",
            )]),
            extraction(vec![segment(
                SegmentKind::Slide,
                SourceLocation::PresentationText {
                    slide_id: PresentationSlideId(1),
                    shape_id: 1,
                    ancestors: Vec::new(),
                    paragraph: 1,
                    title_kind: PresentationTitleKind::None,
                    role: PresentationContentRole::SlideText,
                },
                "same",
            )]),
        ];
        let mut document_ids = Vec::new();
        for case in cases {
            let mut engine = FakeEngine::default();
            let (result, ledger) = run(
                &case,
                DocumentChunkConfig::default(),
                &mut engine,
                &mut AcceptValidated,
                &Cancellation::default(),
            );
            let result = result.unwrap();
            assert_eq!(result.records.len(), engine.inputs.len());
            assert!(
                result
                    .records
                    .iter()
                    .enumerate()
                    .all(|(i, record)| record.ordinal == i as u32
                        && record.chunk_id == engine.bindings[i].chunk_id
                        && record.input_sha256 == engine.bindings[i].input_sha256)
            );
            document_ids.push(result.revision);
            drop(result);
            assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
        }
        document_ids.dedup();
        assert_eq!(document_ids.len(), 5);
    }

    #[test]
    fn heading_context_counts_in_complete_input_and_overlap_is_distinct() {
        let case = extraction(vec![
            segment(
                SegmentKind::Paragraph,
                SourceLocation::Heading { index: 1, level: 1 },
                "Heading context",
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::Paragraph { index: 2 },
                &"same. ".repeat(180),
            ),
        ]);
        let mut engine = FakeEngine::default();
        let (result, ledger) = run(
            &case,
            DocumentChunkConfig {
                overlap_content_tokens: 8,
            },
            &mut engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        );
        let result = result.unwrap();
        assert!(result.records.len() > 2);
        assert!(engine.inputs.iter().all(|ids| ids.len() <= 128));
        assert!(engine.inputs.iter().skip(1).all(|ids| ids.len() > 2));
        assert_eq!(result.records.len(), engine.bindings.len());
        let check_ledger = ResourceLedger::new(Default::default()).unwrap();
        let check_tokenizer =
            recalldesk_inference::tokenizer::synthetic_test_tokenizer(&check_ledger).unwrap();
        let mut planned = Vec::new();
        plan_document(
            &check_tokenizer,
            &case,
            DocumentChunkConfig {
                overlap_content_tokens: 8,
            },
            &Cancellation::default(),
            |chunk| {
                planned.push(chunk);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(planned.len(), engine.inputs.len());
        assert!(
            planned
                .iter()
                .skip(1)
                .any(|chunk| !chunk.heading_context.is_empty())
        );
        for (chunk, sent) in planned.iter().zip(&engine.inputs) {
            let complete = complete_input(chunk).unwrap();
            assert_eq!(
                &check_tokenizer
                    .encode(&complete, &Cancellation::default())
                    .unwrap(),
                sent
            );
            assert!(
                check_tokenizer
                    .count_with_offsets(&complete, &Cancellation::default())
                    .unwrap()
                    .count
                    <= 128
            );
        }
        drop(check_tokenizer);
        assert_eq!(check_ledger.snapshot().unwrap().current_total.0, 0);
        assert!(
            result
                .records
                .windows(2)
                .all(|pair| pair[0].chunk_id != pair[1].chunk_id)
        );
        drop(result);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    fn failures_after_provisional_vectors_never_return_a_document() {
        let case = extraction(vec![
            segment(
                SegmentKind::Page,
                SourceLocation::Page { number: 1 },
                "first",
            ),
            segment(
                SegmentKind::Page,
                SourceLocation::Page { number: 2 },
                "second",
            ),
        ]);
        for mode in 0..5 {
            let cancellation = Cancellation::default();
            let mut engine = FakeEngine::default();
            let mut reject = RejectSink;
            match mode {
                0 => engine.fail_at = Some(1),
                1 => engine.mismatch_at = Some(1),
                2 => engine.invalid_at = Some(1),
                3 => engine.cancel_after = Some((0, cancellation.clone())),
                _ => {}
            }
            let (result, ledger) = if mode == 4 {
                run(
                    &case,
                    DocumentChunkConfig::default(),
                    &mut engine,
                    &mut reject,
                    &cancellation,
                )
            } else {
                run(
                    &case,
                    DocumentChunkConfig::default(),
                    &mut engine,
                    &mut AcceptValidated,
                    &cancellation,
                )
            };
            assert!(result.is_err());
            assert!(engine.aborted);
            assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
        }
    }

    #[test]
    fn incomplete_extraction_and_digest_mismatch_fail_before_inference() {
        let mut case = extraction(vec![segment(
            SegmentKind::Line,
            SourceLocation::LineRange { start: 1, end: 1 },
            "body",
        )]);
        case.state = ExtractionState::Partial;
        let mut engine = FakeEngine::default();
        let (result, ledger) = run(
            &case,
            DocumentChunkConfig::default(),
            &mut engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        );
        assert!(matches!(
            result,
            Err(DocumentInferenceError::IncompleteExtraction)
        ));
        assert!(engine.inputs.is_empty());
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
        case.state = ExtractionState::Completed;
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let tokenizer = recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger).unwrap();
        let observed = observation(b"different bytes");
        let result = infer_inner(
            &minilm::pinned_manifest(),
            &tokenizer,
            &ledger,
            SyntheticSourceEvidence {
                bytes: SOURCE,
                observation: &observed,
            },
            &case,
            "synthetic-parser/1",
            DocumentChunkConfig::default(),
            &mut engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        );
        assert!(matches!(
            result,
            Err(DocumentInferenceError::InvalidEvidence)
        ));
        assert!(engine.inputs.is_empty());
        drop(tokenizer);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    fn repeated_content_keeps_distinct_ordinals_and_recycles_after_32() {
        let case = extraction(
            (1..=34)
                .map(|number| {
                    segment(
                        SegmentKind::Page,
                        SourceLocation::Page { number },
                        "same body",
                    )
                })
                .collect(),
        );
        let mut first_engine = FakeEngine::default();
        let (first, ledger) = run(
            &case,
            DocumentChunkConfig::default(),
            &mut first_engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        );
        let first = first.unwrap();
        assert_eq!(first.records.len(), 34);
        assert_eq!(first.records[31].session_marker, 1);
        assert_eq!(first.records[32].session_marker, 2);
        let first_ids = first
            .records
            .iter()
            .map(|record| record.chunk_id)
            .collect::<Vec<_>>();
        assert_eq!(
            first_ids
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            34
        );
        drop(first);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);

        let mut second_engine = FakeEngine::default();
        let (second, ledger) = run(
            &case,
            DocumentChunkConfig::default(),
            &mut second_engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        );
        let second = second.unwrap();
        assert_eq!(
            first_ids,
            second
                .records
                .iter()
                .map(|record| record.chunk_id)
                .collect::<Vec<_>>()
        );
        drop(second);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    fn retained_result_budget_fits_exactly_1024_records_and_rejects_1025() {
        assert_eq!(MAX_RESULTS_BYTES / RECORD_BYTES, MAX_OUTPUT_CHUNKS);
        for count in [1024, 1025] {
            let case = extraction(
                (1..=count)
                    .map(|number| {
                        segment(SegmentKind::Page, SourceLocation::Page { number }, "body")
                    })
                    .collect(),
            );
            let mut engine = FakeEngine::default();
            let (result, ledger) = run(
                &case,
                DocumentChunkConfig::default(),
                &mut engine,
                &mut AcceptValidated,
                &Cancellation::default(),
            );
            if count == 1024 {
                let result = result.unwrap();
                assert_eq!(result.records.len(), 1024);
                assert_eq!(
                    ledger
                        .snapshot()
                        .unwrap()
                        .current
                        .get(ResourceCategory::RetainedResults)
                        .0,
                    MAX_RESULTS_BYTES as u64
                );
                drop(result);
            } else {
                assert!(result.is_err());
                assert!(engine.aborted);
            }
            assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
        }
    }

    #[test]
    fn representative_structure_quality_and_source_coverage() {
        let first = "alpha beta gamma. ".repeat(60);
        let second = "delta epsilon zeta. ".repeat(45);
        let cases = [
            (
                "TXT",
                extraction(vec![
                    segment(
                        SegmentKind::Line,
                        SourceLocation::LineRange { start: 1, end: 1 },
                        &first,
                    ),
                    segment(
                        SegmentKind::Line,
                        SourceLocation::LineRange { start: 2, end: 2 },
                        &second,
                    ),
                ]),
            ),
            (
                "PDF",
                extraction(vec![
                    segment(
                        SegmentKind::Page,
                        SourceLocation::Page { number: 1 },
                        &first,
                    ),
                    segment(
                        SegmentKind::Page,
                        SourceLocation::Page { number: 2 },
                        &second,
                    ),
                ]),
            ),
            (
                "DOCX",
                extraction(vec![
                    segment(
                        SegmentKind::Paragraph,
                        SourceLocation::Heading { index: 1, level: 1 },
                        "Synthetic heading",
                    ),
                    segment(
                        SegmentKind::Paragraph,
                        SourceLocation::Paragraph { index: 2 },
                        &first,
                    ),
                    segment(
                        SegmentKind::Paragraph,
                        SourceLocation::Paragraph { index: 3 },
                        &second,
                    ),
                ]),
            ),
            (
                "XLSX",
                extraction(vec![
                    segment(
                        SegmentKind::Cell,
                        SourceLocation::SpreadsheetCell {
                            worksheet_id: WorksheetId(1),
                            row: 1,
                            column: 1,
                            value_kind: SpreadsheetValueKind::InlineString,
                            role: SpreadsheetContentRole::Value,
                        },
                        &first,
                    ),
                    segment(
                        SegmentKind::Cell,
                        SourceLocation::SpreadsheetCell {
                            worksheet_id: WorksheetId(1),
                            row: 2,
                            column: 1,
                            value_kind: SpreadsheetValueKind::InlineString,
                            role: SpreadsheetContentRole::Value,
                        },
                        &second,
                    ),
                ]),
            ),
            (
                "PPTX",
                extraction(vec![
                    segment(
                        SegmentKind::Paragraph,
                        SourceLocation::PresentationText {
                            slide_id: PresentationSlideId(1),
                            shape_id: 2,
                            ancestors: vec![1],
                            paragraph: 1,
                            title_kind: PresentationTitleKind::None,
                            role: PresentationContentRole::SlideText,
                        },
                        &first,
                    ),
                    segment(
                        SegmentKind::Paragraph,
                        SourceLocation::PresentationText {
                            slide_id: PresentationSlideId(2),
                            shape_id: 2,
                            ancestors: vec![1],
                            paragraph: 1,
                            title_kind: PresentationTitleKind::None,
                            role: PresentationContentRole::SlideText,
                        },
                        &second,
                    ),
                ]),
            ),
        ];
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let tokenizer = recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger).unwrap();
        for (format, case) in cases {
            let mut zero_body_positions = 0;
            for overlap in [0, 16] {
                let mut chunks = Vec::new();
                let summary = plan_document(
                    &tokenizer,
                    &case,
                    DocumentChunkConfig {
                        overlap_content_tokens: overlap,
                    },
                    &Cancellation::default(),
                    |chunk| {
                        chunks.push(chunk);
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!(summary.emitted_chunks, chunks.len());
                let mut covered = 0usize;
                let mut total = 0usize;
                let mut fragmented = 0usize;
                for segment in &case.segments {
                    let scalars = segment.text.chars().collect::<Vec<_>>();
                    let mut marks = vec![false; scalars.len()];
                    let mut fragments = 0;
                    for chunk in &chunks {
                        let mut matched = false;
                        for span in chunk
                            .source_spans
                            .iter()
                            .filter(|span| span.location == segment.location)
                        {
                            assert!(span.scalar_range.end <= marks.len());
                            let source_piece = scalars[span.scalar_range.clone()]
                                .iter()
                                .collect::<String>();
                            assert!(
                                chunk.text.contains(&source_piece),
                                "{format} span text absent from chunk"
                            );
                            marks[span.scalar_range.clone()].fill(true);
                            matched = true;
                        }
                        fragments += usize::from(matched);
                    }
                    fragmented += usize::from(fragments > 1);
                    assert!(
                        marks.iter().all(|marked| *marked),
                        "{format} omitted scalar source positions"
                    );
                    for (scalar, marked) in scalars.iter().zip(marks) {
                        if !scalar.is_whitespace() {
                            total += 1;
                            covered += usize::from(marked);
                        }
                    }
                }
                assert_eq!(
                    covered, total,
                    "{format} overlap={overlap} omitted source text"
                );
                let mut complete_positions = 0usize;
                let mut body_positions = 0usize;
                for chunk in &chunks {
                    let input = complete_input(chunk).unwrap();
                    let ids = tokenizer.encode(&input, &Cancellation::default()).unwrap();
                    assert!(ids.len() <= 128);
                    complete_positions += ids.len();
                    body_positions += chunk.token_ids.len() - 2;
                }
                if overlap == 0 {
                    zero_body_positions = body_positions;
                }
                let extra_body_positions = body_positions.saturating_sub(zero_body_positions);
                eprintln!(
                    "C7QUALITY format={format} overlap={overlap} chunks={} complete_positions={} utilization_percent={:.2} covered_nonspace={covered}/{total} fragmented_atoms={fragmented} extra_body_positions={extra_body_positions}",
                    chunks.len(),
                    complete_positions,
                    100.0 * complete_positions as f64 / (128 * chunks.len()) as f64
                );
            }
        }
        drop(tokenizer);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    fn public_boundary_revalidates_original_request_and_source_association() {
        use recalldesk_extractor::{
            DetectedEncoding, DocumentFormat, SourceLanguage, TextMetadata,
        };
        let mut case = extraction(vec![segment(
            SegmentKind::Line,
            SourceLocation::LineRange { start: 1, end: 1 },
            "body",
        )]);
        case.parser_identity = None;
        case.text_metadata = Some(TextMetadata {
            encoding: DetectedEncoding::Utf8,
            language: SourceLanguage::PlainText,
        });
        let observed = observation(SOURCE);
        let mut request = ExtractionRequest {
            job_id: JobId(1),
            source: observed.source_identity(),
            format_hint: DocumentFormat::PlainText,
            filename_hint: None,
            bytes: SOURCE.to_vec(),
        };
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let tokenizer = recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger).unwrap();
        let mut engine = FakeEngine::default();
        let valid = infer_synthetic_document(
            DocumentInferenceInput {
                manifest: &minilm::pinned_manifest(),
                tokenizer: &tokenizer,
                ledger: &ledger,
                request: &request,
                budget: &ResourceBudget::default(),
                evidence: SyntheticSourceEvidence {
                    bytes: SOURCE,
                    observation: &observed,
                },
                extraction: &case,
                extraction_revision: "synthetic-parser/1",
                config: DocumentChunkConfig::default(),
            },
            &mut engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(valid.records.len(), 1);
        drop(valid);
        request.job_id = JobId(99);
        assert!(matches!(
            infer_synthetic_document(
                DocumentInferenceInput {
                    manifest: &minilm::pinned_manifest(),
                    tokenizer: &tokenizer,
                    ledger: &ledger,
                    request: &request,
                    budget: &ResourceBudget::default(),
                    evidence: SyntheticSourceEvidence {
                        bytes: SOURCE,
                        observation: &observed
                    },
                    extraction: &case,
                    extraction_revision: "synthetic-parser/1",
                    config: DocumentChunkConfig::default(),
                },
                &mut engine,
                &mut AcceptValidated,
                &Cancellation::default()
            ),
            Err(DocumentInferenceError::InvalidExtraction)
        ));
        drop(tokenizer);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    fn all_five_formats_pass_parent_validation_before_document_inference() {
        use recalldesk_extractor::{
            DetectedEncoding, DocumentFormat, PdfMetadata, PresentationSlideMetadata,
            SourceLanguage, TextMetadata, WorksheetMetadata,
        };
        let text_metadata = || {
            Some(TextMetadata {
                encoding: DetectedEncoding::Utf8,
                language: SourceLanguage::PlainText,
            })
        };
        let mut txt = extraction(vec![segment(
            SegmentKind::Line,
            SourceLocation::LineRange { start: 1, end: 1 },
            "body",
        )]);
        txt.parser_identity = None;
        txt.text_metadata = text_metadata();
        let mut pdf = extraction(vec![segment(
            SegmentKind::Page,
            SourceLocation::Page { number: 1 },
            "body",
        )]);
        pdf.parser_identity = None;
        pdf.text_metadata = text_metadata();
        pdf.pdf_metadata = Some(PdfMetadata {
            total_pages: 1,
            processed_pages: 1,
            pages_with_text: 1,
            pages_without_text: 0,
            encrypted: false,
        });
        let mut docx = extraction(vec![
            segment(
                SegmentKind::Paragraph,
                SourceLocation::Heading { index: 1, level: 1 },
                "Heading",
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::Paragraph { index: 2 },
                "body",
            ),
        ]);
        docx.parser_identity = Some("docx-core/1".into());
        let mut xlsx = extraction(vec![segment(
            SegmentKind::Cell,
            SourceLocation::SpreadsheetCell {
                worksheet_id: WorksheetId(1),
                row: 1,
                column: 1,
                value_kind: SpreadsheetValueKind::InlineString,
                role: SpreadsheetContentRole::Value,
            },
            "body",
        )]);
        xlsx.parser_identity = Some("xlsx-core/1".into());
        xlsx.worksheets.push(WorksheetMetadata {
            id: WorksheetId(1),
            name: "Data".into(),
            workbook_ordinal: 1,
            package_part: "xl/worksheets/s1.xml".into(),
        });
        let mut pptx = extraction(vec![segment(
            SegmentKind::Paragraph,
            SourceLocation::PresentationText {
                slide_id: PresentationSlideId(1),
                shape_id: 2,
                ancestors: vec![1],
                paragraph: 1,
                title_kind: PresentationTitleKind::None,
                role: PresentationContentRole::SlideText,
            },
            "body",
        )]);
        pptx.parser_identity = Some("pptx-core/1".into());
        pptx.presentation_slides.push(PresentationSlideMetadata {
            id: PresentationSlideId(1),
            presentation_ordinal: 1,
            package_part: "ppt/slides/s1.xml".into(),
            notes_part: None,
        });
        let cases = [
            (DocumentFormat::PlainText, txt),
            (DocumentFormat::Pdf, pdf),
            (DocumentFormat::Office, docx),
            (DocumentFormat::Spreadsheet, xlsx),
            (DocumentFormat::Presentation, pptx),
        ];
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let tokenizer = recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger).unwrap();
        let observed = observation(SOURCE);
        for (format, case) in cases {
            let request = ExtractionRequest {
                job_id: JobId(1),
                source: observed.source_identity(),
                format_hint: format,
                filename_hint: Some("synthetic.fixture".into()),
                bytes: SOURCE.to_vec(),
            };
            let mut engine = FakeEngine::default();
            let result = infer_synthetic_document(
                DocumentInferenceInput {
                    manifest: &minilm::pinned_manifest(),
                    tokenizer: &tokenizer,
                    ledger: &ledger,
                    request: &request,
                    budget: &ResourceBudget::default(),
                    evidence: SyntheticSourceEvidence {
                        bytes: SOURCE,
                        observation: &observed,
                    },
                    extraction: &case,
                    extraction_revision: "synthetic-parser/1",
                    config: DocumentChunkConfig::default(),
                },
                &mut engine,
                &mut AcceptValidated,
                &Cancellation::default(),
            )
            .unwrap_or_else(|error| panic!("{format:?} rejected: {error:?}"));
            assert_eq!(result.records.len(), engine.inputs.len());
            assert!(!result.records.is_empty());
            drop(result);
            assert_eq!(
                ledger
                    .snapshot()
                    .unwrap()
                    .current
                    .get(ResourceCategory::RetainedResults)
                    .0,
                0
            );
        }
        drop(tokenizer);
        assert_eq!(ledger.snapshot().unwrap().current_total.0, 0);
    }

    #[test]
    #[ignore = "requires the already acquired verified MiniLM package and ORT runtime"]
    fn acquired_contained_document_chunk_smoke_and_fresh_parity() {
        use recalldesk_inference::{
            Artifact, ArtifactStream, NativeRuntimeWorker, OfflineArtifactSource,
        };
        use std::{fs::File, path::PathBuf, time::Duration};
        struct LocalSource(PathBuf);
        impl OfflineArtifactSource for LocalSource {
            fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, InferenceError> {
                Ok(ArtifactStream {
                    name: artifact.name.clone(),
                    reader: Box::new(
                        File::open(self.0.join(&artifact.name))
                            .map_err(|_| InferenceError::ArtifactRejected)?,
                    ),
                })
            }
        }
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
        let package =
            minilm::prepare(&LocalSource(root), &ledger, &Cancellation::default()).unwrap();
        let tokenizer =
            MiniLmTokenizer::from_verified(&package, &ledger, &Cancellation::default()).unwrap();
        let mut case = extraction(vec![
            segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 1, end: 1 },
                "# Heading",
            ),
            segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 2, end: 2 },
                "body",
            ),
        ]);
        case.parser_identity = None;
        case.text_metadata = Some(recalldesk_extractor::TextMetadata {
            encoding: recalldesk_extractor::DetectedEncoding::Utf8,
            language: recalldesk_extractor::SourceLanguage::Markdown,
        });
        let observed = observation(SOURCE);
        let request = ExtractionRequest {
            job_id: JobId(1),
            source: observed.source_identity(),
            format_hint: recalldesk_extractor::DocumentFormat::PlainText,
            filename_hint: Some("synthetic.md".into()),
            bytes: SOURCE.to_vec(),
        };
        let mut engine = ContainedMiniLmEngine::new(&package, &ledger);
        let result = infer_synthetic_document(
            DocumentInferenceInput {
                manifest: package.manifest(),
                tokenizer: &tokenizer,
                ledger: &ledger,
                request: &request,
                budget: &ResourceBudget::default(),
                evidence: SyntheticSourceEvidence {
                    bytes: SOURCE,
                    observation: &observed,
                },
                extraction: &case,
                extraction_revision: "synthetic-parser/1",
                config: DocumentChunkConfig::default(),
            },
            &mut engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(result.records.len(), 2);
        let worker = engine.worker.as_ref().unwrap();
        let stage = worker.staged_model_path();
        let sid = worker.appcontainer_sid().to_owned();
        assert!(stage.exists());
        engine.close().unwrap();
        assert!(!stage.exists());
        assert!(!sid.is_empty());
        let input = tokenizer
            .encode_batch(&["# Heading\nbody"], &ledger, &Cancellation::default())
            .unwrap();
        let fresh = NativeRuntimeWorker::infer_minilm(
            &package,
            &input,
            &ledger,
            &Cancellation::default(),
            Duration::from_secs(60),
        )
        .unwrap();
        assert_eq!(&result.records[1].values[..], &fresh[..]);
        eprintln!(
            "M6.C.6 contained document smoke: chunks={}, request_id={}, session_marker={}, norm={}",
            result.records.len(),
            result.records[1].request_id,
            result.records[1].session_marker,
            result.records[1]
                .values
                .iter()
                .map(|v| f64::from(*v).powi(2))
                .sum::<f64>()
                .sqrt()
        );
        drop(fresh);
        drop(input);
        drop(result);
        drop(engine);
        drop(tokenizer);
        drop(package);
        let snapshot = ledger.snapshot().unwrap();
        assert_eq!(snapshot.current_total.0, 0);
        eprintln!(
            "M6.C.6 smoke ledger high_water={} final={}",
            snapshot.high_water_total.0, snapshot.current_total.0
        );
    }

    #[test]
    #[ignore = "requires the already acquired verified MiniLM package and ORT runtime"]
    fn acquired_contained_recycles_after_32_document_chunks() {
        use recalldesk_inference::{Artifact, ArtifactStream, OfflineArtifactSource};
        use std::{fs::File, path::PathBuf};
        struct LocalSource(PathBuf);
        impl OfflineArtifactSource for LocalSource {
            fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, InferenceError> {
                Ok(ArtifactStream {
                    name: artifact.name.clone(),
                    reader: Box::new(
                        File::open(self.0.join(&artifact.name))
                            .map_err(|_| InferenceError::ArtifactRejected)?,
                    ),
                })
            }
        }
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
        let package =
            minilm::prepare(&LocalSource(root), &ledger, &Cancellation::default()).unwrap();
        let tokenizer =
            MiniLmTokenizer::from_verified(&package, &ledger, &Cancellation::default()).unwrap();
        let mut case = extraction(
            (1..=33)
                .map(|number| {
                    segment(
                        SegmentKind::Page,
                        SourceLocation::Page { number },
                        "repeated body",
                    )
                })
                .collect(),
        );
        case.parser_identity = None;
        case.text_metadata = Some(recalldesk_extractor::TextMetadata {
            encoding: recalldesk_extractor::DetectedEncoding::Utf8,
            language: recalldesk_extractor::SourceLanguage::PlainText,
        });
        case.pdf_metadata = Some(recalldesk_extractor::PdfMetadata {
            total_pages: 33,
            processed_pages: 33,
            pages_with_text: 33,
            pages_without_text: 0,
            encrypted: false,
        });
        let observed = observation(SOURCE);
        let request = ExtractionRequest {
            job_id: JobId(1),
            source: observed.source_identity(),
            format_hint: recalldesk_extractor::DocumentFormat::Pdf,
            filename_hint: Some("synthetic.pdf".into()),
            bytes: SOURCE.to_vec(),
        };
        let mut engine = ContainedMiniLmEngine::new(&package, &ledger);
        let result = infer_synthetic_document(
            DocumentInferenceInput {
                manifest: package.manifest(),
                tokenizer: &tokenizer,
                ledger: &ledger,
                request: &request,
                budget: &ResourceBudget::default(),
                evidence: SyntheticSourceEvidence {
                    bytes: SOURCE,
                    observation: &observed,
                },
                extraction: &case,
                extraction_revision: "synthetic-parser/1",
                config: DocumentChunkConfig::default(),
            },
            &mut engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(result.records.len(), 33);
        assert_eq!(
            result.records[0].session_marker,
            result.records[31].session_marker
        );
        assert_ne!(
            result.records[31].session_marker,
            result.records[32].session_marker
        );
        assert!(
            result
                .records
                .iter()
                .all(|record| validate_values(&record.values).is_ok())
        );
        eprintln!("M6.C.6 recycled contained session after 32 requests: 33 chunks, two markers");
        drop(result);
        let stage = engine.worker.as_ref().unwrap().staged_model_path();
        engine.close().unwrap();
        assert!(!stage.exists());
        drop(engine);
        drop(tokenizer);
        drop(package);
        let snapshot = ledger.snapshot().unwrap();
        assert_eq!(snapshot.current_total.0, 0);
        eprintln!(
            "M6.C.6 recycle ledger high_water={} final={}",
            snapshot.high_water_total.0, snapshot.current_total.0
        );
    }

    #[test]
    #[ignore = "requires the already acquired verified MiniLM package and ORT runtime"]
    fn acquired_worker_exit_after_provisional_chunk_reaps_stage_and_ledger() {
        use recalldesk_inference::{Artifact, ArtifactStream, OfflineArtifactSource};
        use std::{fs::File, path::PathBuf, process::Command};
        struct LocalSource(PathBuf);
        impl OfflineArtifactSource for LocalSource {
            fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, InferenceError> {
                Ok(ArtifactStream {
                    name: artifact.name.clone(),
                    reader: Box::new(
                        File::open(self.0.join(&artifact.name))
                            .map_err(|_| InferenceError::ArtifactRejected)?,
                    ),
                })
            }
        }
        struct CrashAfterFirst<'a> {
            inner: ContainedMiniLmEngine<'a>,
            staged: Option<PathBuf>,
            killed: bool,
        }
        impl DocumentEmbeddingEngine for CrashAfterFirst<'_> {
            fn infer(
                &mut self,
                request: InferenceRequest<'_>,
                cancellation: &Cancellation,
            ) -> Result<InferenceResponse, DocumentInferenceError> {
                let result = self.inner.infer(request, cancellation)?;
                if !self.killed {
                    let worker = self.inner.worker.as_ref().unwrap();
                    let staged = worker.staged_model_path();
                    let sid = worker.appcontainer_sid();
                    let mask =
                        recalldesk_inference::worker::minilm_sync_probe::model_sid_read_mask(
                            &staged, sid,
                        )
                        .unwrap()
                        .unwrap();
                    assert_ne!(mask & 1, 0);
                    assert_eq!(mask & (2 | 4 | 0x10000 | 0x40000 | 0x80000), 0);
                    assert!(
                        Command::new("taskkill.exe")
                            .args(["/F", "/PID", &worker.worker_pid().to_string()])
                            .output()
                            .unwrap()
                            .status
                            .success()
                    );
                    self.staged = Some(staged);
                    self.killed = true;
                }
                Ok(result)
            }
            fn abort(&mut self) -> Result<(), DocumentInferenceError> {
                self.inner.close()
            }
        }
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
        let package =
            minilm::prepare(&LocalSource(root), &ledger, &Cancellation::default()).unwrap();
        let tokenizer =
            MiniLmTokenizer::from_verified(&package, &ledger, &Cancellation::default()).unwrap();
        let mut case = extraction(vec![
            segment(
                SegmentKind::Page,
                SourceLocation::Page { number: 1 },
                "first",
            ),
            segment(
                SegmentKind::Page,
                SourceLocation::Page { number: 2 },
                "second",
            ),
        ]);
        case.parser_identity = None;
        case.text_metadata = Some(recalldesk_extractor::TextMetadata {
            encoding: recalldesk_extractor::DetectedEncoding::Utf8,
            language: recalldesk_extractor::SourceLanguage::PlainText,
        });
        case.pdf_metadata = Some(recalldesk_extractor::PdfMetadata {
            total_pages: 2,
            processed_pages: 2,
            pages_with_text: 2,
            pages_without_text: 0,
            encrypted: false,
        });
        let observed = observation(SOURCE);
        let request = ExtractionRequest {
            job_id: JobId(1),
            source: observed.source_identity(),
            format_hint: recalldesk_extractor::DocumentFormat::Pdf,
            filename_hint: Some("synthetic.pdf".into()),
            bytes: SOURCE.to_vec(),
        };
        let mut engine = CrashAfterFirst {
            inner: ContainedMiniLmEngine::new(&package, &ledger),
            staged: None,
            killed: false,
        };
        let result = infer_synthetic_document(
            DocumentInferenceInput {
                manifest: package.manifest(),
                tokenizer: &tokenizer,
                ledger: &ledger,
                request: &request,
                budget: &ResourceBudget::default(),
                evidence: SyntheticSourceEvidence {
                    bytes: SOURCE,
                    observation: &observed,
                },
                extraction: &case,
                extraction_revision: "synthetic-parser/1",
                config: DocumentChunkConfig::default(),
            },
            &mut engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        );
        assert!(result.is_err());
        assert!(engine.killed);
        assert!(!engine.staged.as_ref().unwrap().exists());
        drop(engine);
        drop(tokenizer);
        drop(package);
        let snapshot = ledger.snapshot().unwrap();
        assert_eq!(snapshot.current_total.0, 0);
        eprintln!(
            "M6.C.6 crash ledger high_water={} final={}",
            snapshot.high_water_total.0, snapshot.current_total.0
        );
    }

    #[test]
    #[ignore = "requires the already acquired verified MiniLM package and ORT runtime"]
    fn acquired_c7_samples_parent_and_worker_memory() {
        use recalldesk_inference::{Artifact, ArtifactStream, OfflineArtifactSource};
        use std::{fs::File, path::PathBuf, process::Command};
        struct LocalSource(PathBuf);
        impl OfflineArtifactSource for LocalSource {
            fn open(&self, artifact: &Artifact) -> Result<ArtifactStream, InferenceError> {
                Ok(ArtifactStream {
                    name: artifact.name.clone(),
                    reader: Box::new(
                        File::open(self.0.join(&artifact.name))
                            .map_err(|_| InferenceError::ArtifactRejected)?,
                    ),
                })
            }
        }
        struct SampledEngine<'a> {
            inner: ContainedMiniLmEngine<'a>,
            samples: Vec<[u64; 4]>,
            requests: usize,
        }
        impl DocumentEmbeddingEngine for SampledEngine<'_> {
            fn infer(
                &mut self,
                request: InferenceRequest<'_>,
                cancellation: &Cancellation,
            ) -> Result<InferenceResponse, DocumentInferenceError> {
                let response = self.inner.infer(request, cancellation)?;
                if [0, 4, 8].contains(&self.requests) {
                    let worker = self
                        .inner
                        .worker
                        .as_ref()
                        .ok_or(DocumentInferenceError::InvalidInput)?;
                    let script = format!(
                        "$p=Get-Process -Id {}; $w=Get-Process -Id {}; Write-Output \"$($p.WorkingSet64),$($p.PrivateMemorySize64),$($w.WorkingSet64),$($w.PrivateMemorySize64)\"",
                        std::process::id(),
                        worker.worker_pid()
                    );
                    let output = Command::new("powershell.exe")
                        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                        .output()
                        .map_err(|_| DocumentInferenceError::InvalidInput)?;
                    if !output.status.success() {
                        return Err(DocumentInferenceError::InvalidInput);
                    }
                    let values = String::from_utf8(output.stdout)
                        .map_err(|_| DocumentInferenceError::InvalidInput)?;
                    let parsed = values
                        .trim()
                        .split(',')
                        .map(str::parse::<u64>)
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| DocumentInferenceError::InvalidInput)?;
                    let sample: [u64; 4] = parsed
                        .try_into()
                        .map_err(|_| DocumentInferenceError::InvalidInput)?;
                    self.samples.push(sample);
                }
                self.requests += 1;
                Ok(response)
            }
            fn abort(&mut self) -> Result<(), DocumentInferenceError> {
                self.inner.close()
            }
        }
        let ledger = ResourceLedger::new(Default::default()).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2");
        let package =
            minilm::prepare(&LocalSource(root), &ledger, &Cancellation::default()).unwrap();
        let tokenizer =
            MiniLmTokenizer::from_verified(&package, &ledger, &Cancellation::default()).unwrap();
        let mut case = extraction(
            (1..=9)
                .map(|number| {
                    segment(
                        SegmentKind::Page,
                        SourceLocation::Page { number },
                        "Alpha beta gamma. Delta epsilon zeta.",
                    )
                })
                .collect(),
        );
        case.parser_identity = None;
        case.text_metadata = Some(recalldesk_extractor::TextMetadata {
            encoding: recalldesk_extractor::DetectedEncoding::Utf8,
            language: recalldesk_extractor::SourceLanguage::PlainText,
        });
        case.pdf_metadata = Some(recalldesk_extractor::PdfMetadata {
            total_pages: 9,
            processed_pages: 9,
            pages_with_text: 9,
            pages_without_text: 0,
            encrypted: false,
        });
        let observed = observation(SOURCE);
        let request = ExtractionRequest {
            job_id: JobId(1),
            source: observed.source_identity(),
            format_hint: recalldesk_extractor::DocumentFormat::Pdf,
            filename_hint: Some("synthetic.pdf".into()),
            bytes: SOURCE.to_vec(),
        };
        let mut engine = SampledEngine {
            inner: ContainedMiniLmEngine::new(&package, &ledger),
            samples: Vec::new(),
            requests: 0,
        };
        let result = infer_synthetic_document(
            DocumentInferenceInput {
                manifest: package.manifest(),
                tokenizer: &tokenizer,
                ledger: &ledger,
                request: &request,
                budget: &ResourceBudget::default(),
                evidence: SyntheticSourceEvidence {
                    bytes: SOURCE,
                    observation: &observed,
                },
                extraction: &case,
                extraction_revision: "synthetic-parser/1",
                config: DocumentChunkConfig::default(),
            },
            &mut engine,
            &mut AcceptValidated,
            &Cancellation::default(),
        )
        .unwrap();
        assert_eq!(result.records.len(), 9);
        assert_eq!(engine.samples.len(), 3);
        for (index, sample) in engine.samples.iter().enumerate() {
            eprintln!(
                "C7MEM sample={index} parent_working_set={} parent_private={} worker_working_set={} worker_private={}",
                sample[0], sample[1], sample[2], sample[3]
            );
        }
        drop(result);
        engine.inner.close().unwrap();
        drop(engine);
        drop(tokenizer);
        drop(package);
        let snapshot = ledger.snapshot().unwrap();
        eprintln!(
            "C7MEM managed_high_water={} managed_final={}",
            snapshot.high_water_total.0, snapshot.current_total.0
        );
        assert_eq!(snapshot.current_total.0, 0);
    }
}
