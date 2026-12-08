//! Structure-aware planning over already validated extraction segments.

use recalldesk_extractor::{
    DocumentPartId, DocumentPartLocation, ExtractionFailure, ExtractionResult, ExtractionState,
    PresentationContentRole, PresentationSlideId, SourceLanguage, SourceLocation,
    SpreadsheetContentRole, SpreadsheetValueKind, TextSegment, WorksheetId,
};
use recalldesk_inference::{
    Cancellation, Error as InferenceError,
    chunking::{
        CHUNKER_REVISION, ChunkConfig, ChunkingBudget, MAX_INPUT_BYTES, MAX_OUTPUT_CHUNKS,
        MAX_PLANNER_MEMORY_BYTES, MAX_RETAINED_BATCH_BYTES, TEXT_NORMALIZATION_REVISION, TextChunk,
        stream_text_chunks_with_budget,
    },
    tokenizer::{MINILM_CONTENT_TOKENS, MINILM_MAX_TOKENS, MiniLmTokenizer, ScalarProvenance},
};
use std::{mem::size_of, ops::Range};

pub const DOCUMENT_CHUNKER_REVISION: &str = "minilm-structure-aware-v1";
pub const MAX_EXTRACTION_SEGMENTS: usize = 4096;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DocumentChunkConfig {
    pub overlap_content_tokens: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpan {
    pub location: SourceLocation,
    /// Scalar range in the extraction segment; conservative when normalization
    /// changed the input or the tokenizer could not map it one-to-one.
    pub scalar_range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingContext {
    pub level: u8,
    pub text: String,
    pub location: SourceLocation,
    pub content_tokens: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentChunk {
    pub text: String,
    /// Includes CLS and SEP; independently checked against the 128-token cap.
    pub token_ids: Vec<u32>,
    pub source_spans: Vec<SourceSpan>,
    pub heading_context: Vec<HeadingContext>,
    pub heading_context_elided: bool,
    /// Paragraph join newlines are structural and are not attributed to a source.
    pub structural_separator_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSummary {
    pub extraction_state: ExtractionState,
    pub extraction_failure: Option<ExtractionFailure>,
    pub emitted_chunks: usize,
    pub empty_segments: usize,
    pub input_text_bytes: usize,
    pub normalization_revision: &'static str,
    pub chunker_revision: &'static str,
    pub document_chunker_revision: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanningError {
    Cancelled,
    ResourceLimit(&'static str),
    InvalidExtraction(&'static str),
    ExtractionNotPlanable {
        state: ExtractionState,
        failure: Option<ExtractionFailure>,
    },
    UnsupportedSourceLocation {
        segment_index: usize,
        location: SourceLocation,
    },
    RejectedContent {
        segment_index: usize,
        reason: &'static str,
    },
    Tokenizer(InferenceError),
}

impl std::fmt::Display for PlanningError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "document chunk planning failed: {self:?}")
    }
}
impl std::error::Error for PlanningError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ContextScope {
    Document,
    Page(u32),
    LegacySheetCell(String, u32, u32),
    SpreadsheetCell(
        WorksheetId,
        u32,
        u32,
        SpreadsheetValueKind,
        SpreadsheetContentRole,
    ),
    PresentationSlide(PresentationSlideId, PresentationContentRole),
    PresentationTableCell(
        PresentationSlideId,
        PresentationContentRole,
        u32,
        u32,
        u32,
        Vec<u32>,
    ),
    LegacySlide(u32),
    DocumentPart(DocumentPartId),
    DocumentPartTable(DocumentPartId, u32, u32, u32, Vec<(u32, u32, u32)>),
    Table(u32, u32, u32, Vec<(u32, u32, u32)>),
    LegacyCell(u32, u32),
    Section(u32),
}

#[derive(Debug, Clone)]
struct PendingHeading {
    level: u8,
    text: String,
    location: SourceLocation,
    content_tokens: usize,
}

struct GroupAtom<'a> {
    segment_index: usize,
    segment: &'a TextSegment,
    scalar_range: Range<usize>,
    preceding_separator: Option<usize>,
}

struct ChunkGroup<'a> {
    scope: ContextScope,
    text: String,
    scalar_count: usize,
    atoms: Vec<GroupAtom<'a>>,
    heading_context: Vec<HeadingContext>,
    context_tokens: usize,
    context_elided: bool,
}

impl<'a> ChunkGroup<'a> {
    fn new(
        scope: ContextScope,
        segment: &'a TextSegment,
        segment_index: usize,
        heading_context: Vec<HeadingContext>,
        context_tokens: usize,
        context_elided: bool,
        cancellation: &Cancellation,
    ) -> Result<Self, PlanningError> {
        let mut group = Self {
            scope,
            text: String::new(),
            scalar_count: 0,
            atoms: Vec::new(),
            heading_context,
            context_tokens,
            context_elided,
        };
        group.push(segment, segment_index, cancellation)?;
        Ok(group)
    }

    fn can_append(
        &self,
        scope: &ContextScope,
        heading_context: &[HeadingContext],
        context_elided: bool,
    ) -> bool {
        self.scope == *scope
            && self.heading_context == heading_context
            && self.context_elided == context_elided
    }

    fn push(
        &mut self,
        segment: &'a TextSegment,
        segment_index: usize,
        cancellation: &Cancellation,
    ) -> Result<(), PlanningError> {
        cancellation.check().map_err(map_inference_error)?;
        let segment_scalars = count_scalars(&segment.text, cancellation)?;
        let separator = (!self.atoms.is_empty()).then_some(self.scalar_count);
        let additional_bytes = segment
            .text
            .len()
            .checked_add(usize::from(separator.is_some()))
            .ok_or(PlanningError::ResourceLimit("container text bytes"))?;
        let resulting_bytes = self
            .text
            .len()
            .checked_add(additional_bytes)
            .ok_or(PlanningError::ResourceLimit("container text bytes"))?;
        if resulting_bytes > MAX_INPUT_BYTES {
            return Err(PlanningError::ResourceLimit("container text bytes"));
        }
        self.text
            .try_reserve(additional_bytes)
            .map_err(|_| PlanningError::ResourceLimit("container text allocation"))?;
        self.atoms
            .try_reserve(1)
            .map_err(|_| PlanningError::ResourceLimit("container atom allocation"))?;
        if separator.is_some() {
            self.text.push('\n');
            self.scalar_count = self
                .scalar_count
                .checked_add(1)
                .ok_or(PlanningError::ResourceLimit("container scalar count"))?;
        }
        let start = self.scalar_count;
        self.text.push_str(&segment.text);
        self.scalar_count = self
            .scalar_count
            .checked_add(segment_scalars)
            .ok_or(PlanningError::ResourceLimit("container scalar count"))?;
        self.atoms.push(GroupAtom {
            segment_index,
            segment,
            scalar_range: start..self.scalar_count,
            preceding_separator: separator,
        });
        cancellation.check().map_err(map_inference_error)?;
        Ok(())
    }
}

/// Plan chunks from extraction output only. Adjacent atoms are combined only
/// inside the same source container; structural join newlines have no source
/// location and overlap remains confined to that container.
pub fn plan_document(
    tokenizer: &MiniLmTokenizer,
    extraction: &ExtractionResult,
    config: DocumentChunkConfig,
    cancellation: &Cancellation,
    mut sink: impl FnMut(DocumentChunk) -> Result<(), PlanningError>,
) -> Result<PlanSummary, PlanningError> {
    cancellation.check().map_err(map_inference_error)?;
    if !matches!(
        extraction.state,
        ExtractionState::Completed | ExtractionState::Partial
    ) || (extraction.state == ExtractionState::Completed && extraction.failure.is_some())
    {
        return Err(PlanningError::ExtractionNotPlanable {
            state: extraction.state,
            failure: extraction.failure.clone(),
        });
    }
    if extraction.segments.len() > MAX_EXTRACTION_SEGMENTS {
        return Err(PlanningError::ResourceLimit("extraction segment count"));
    }
    let chunk_config = ChunkConfig {
        overlap_content_tokens: config.overlap_content_tokens,
    };
    chunk_config.validate().map_err(map_inference_error)?;

    let markdown = extraction
        .text_metadata
        .as_ref()
        .is_some_and(|metadata| metadata.language == SourceLanguage::Markdown);
    let mut budget = ChunkingBudget::default();
    let mut heading_stack = Vec::<PendingHeading>::new();
    let mut context_scope = None;
    let mut group = None::<ChunkGroup<'_>>;
    let mut input_text_bytes = 0usize;
    let mut planner_metadata_bytes = 0usize;
    let mut empty_segments = 0usize;
    let mut emitted_chunks = 0usize;

    for (segment_index, segment) in extraction.segments.iter().enumerate() {
        cancellation.check().map_err(map_inference_error)?;
        let location_bytes = source_location_size(&segment.location)?;
        // Locations are cloned into scopes and retained spans, so bound them first.
        if location_bytes > MAX_RETAINED_BATCH_BYTES {
            return Err(PlanningError::ResourceLimit(
                "retained source location bytes",
            ));
        }
        planner_metadata_bytes = planner_metadata_bytes
            .checked_add(location_bytes)
            .ok_or(PlanningError::ResourceLimit("planner metadata bytes"))?;
        if planner_metadata_bytes > MAX_PLANNER_MEMORY_BYTES {
            return Err(PlanningError::ResourceLimit("planner metadata bytes"));
        }
        let scope = context_scope_for(&segment.location).ok_or_else(|| {
            PlanningError::UnsupportedSourceLocation {
                segment_index,
                location: segment.location.clone(),
            }
        })?;
        if context_scope.as_ref() != Some(&scope) {
            flush_group(
                &mut group,
                tokenizer,
                chunk_config,
                cancellation,
                &mut budget,
                &mut emitted_chunks,
                &mut sink,
            )?;
            heading_stack.clear();
            context_scope = Some(scope.clone());
        }

        input_text_bytes = input_text_bytes
            .checked_add(segment.text.len())
            .ok_or(PlanningError::ResourceLimit("document text bytes"))?;
        if input_text_bytes > MAX_INPUT_BYTES {
            return Err(PlanningError::ResourceLimit("document text bytes"));
        }

        let (heading_context, context_tokens, context_elided) = retained_context(&heading_stack)?;
        if segment.text.trim().is_empty() {
            flush_group(
                &mut group,
                tokenizer,
                chunk_config,
                cancellation,
                &mut budget,
                &mut emitted_chunks,
                &mut sink,
            )?;
            empty_segments = empty_segments
                .checked_add(1)
                .ok_or(PlanningError::ResourceLimit("empty segment count"))?;
        } else if let Some(heading) = heading_for_segment(segment, markdown)? {
            flush_group(
                &mut group,
                tokenizer,
                chunk_config,
                cancellation,
                &mut budget,
                &mut emitted_chunks,
                &mut sink,
            )?;
            let heading_group = ChunkGroup::new(
                scope.clone(),
                segment,
                segment_index,
                heading_context,
                context_tokens,
                context_elided,
                cancellation,
            )?;
            let mut heading_group = Some(heading_group);
            flush_group(
                &mut heading_group,
                tokenizer,
                chunk_config,
                cancellation,
                &mut budget,
                &mut emitted_chunks,
                &mut sink,
            )?;
            let tokens = count_context_tokens(
                tokenizer,
                cancellation,
                &mut budget,
                &heading.text,
                segment_index,
            )?;
            update_heading_stack(
                &mut heading_stack,
                PendingHeading {
                    level: heading.level,
                    text: heading.text,
                    location: heading.location,
                    content_tokens: tokens,
                },
            );
        } else {
            let compatible = group
                .as_ref()
                .is_some_and(|group| group.can_append(&scope, &heading_context, context_elided));
            if !compatible {
                flush_group(
                    &mut group,
                    tokenizer,
                    chunk_config,
                    cancellation,
                    &mut budget,
                    &mut emitted_chunks,
                    &mut sink,
                )?;
                group = Some(ChunkGroup::new(
                    scope,
                    segment,
                    segment_index,
                    heading_context,
                    context_tokens,
                    context_elided,
                    cancellation,
                )?);
            } else if let Some(group) = &mut group {
                group.push(segment, segment_index, cancellation)?;
            }
        }
    }

    flush_group(
        &mut group,
        tokenizer,
        chunk_config,
        cancellation,
        &mut budget,
        &mut emitted_chunks,
        &mut sink,
    )?;
    cancellation.check().map_err(map_inference_error)?;
    Ok(PlanSummary {
        extraction_state: extraction.state,
        extraction_failure: extraction.failure.clone(),
        emitted_chunks,
        empty_segments,
        input_text_bytes,
        normalization_revision: TEXT_NORMALIZATION_REVISION,
        chunker_revision: CHUNKER_REVISION,
        document_chunker_revision: DOCUMENT_CHUNKER_REVISION,
    })
}

fn map_inference_error(error: InferenceError) -> PlanningError {
    match error {
        InferenceError::Cancelled => PlanningError::Cancelled,
        InferenceError::ResourceExhausted => PlanningError::ResourceLimit("chunking work"),
        other => PlanningError::Tokenizer(other),
    }
}

fn count_scalars(text: &str, cancellation: &Cancellation) -> Result<usize, PlanningError> {
    let mut count = 0usize;
    let mut work_since_check = 0usize;
    for _ in text.chars() {
        if work_since_check == 0 {
            cancellation.check().map_err(map_inference_error)?;
        }
        work_since_check += 1;
        if work_since_check == 256 {
            work_since_check = 0;
        }
        count = count
            .checked_add(1)
            .ok_or(PlanningError::ResourceLimit("container scalar count"))?;
    }
    cancellation.check().map_err(map_inference_error)?;
    Ok(count)
}

fn validate_final_chunk(
    cancellation: &Cancellation,
    chunk: &TextChunk,
    context_tokens: usize,
) -> Result<(), PlanningError> {
    cancellation.check().map_err(map_inference_error)?;
    if chunk.token_ids.len() < 2
        || chunk.token_ids.len() > MINILM_MAX_TOKENS
        || chunk.token_ids.len() - 2 + context_tokens > MINILM_CONTENT_TOKENS
    {
        return Err(PlanningError::Tokenizer(InferenceError::IncompatibleModel));
    }
    Ok(())
}

fn map_final_content_error(error: InferenceError, segment_index: usize) -> PlanningError {
    match error {
        InferenceError::Cancelled => PlanningError::Cancelled,
        InferenceError::ResourceExhausted => PlanningError::ResourceLimit("chunking work"),
        InferenceError::InvalidRequest("active pad token") => PlanningError::RejectedContent {
            segment_index,
            reason: "active [PAD] token",
        },
        other => PlanningError::Tokenizer(other),
    }
}

fn flush_group(
    group: &mut Option<ChunkGroup<'_>>,
    tokenizer: &MiniLmTokenizer,
    config: ChunkConfig,
    cancellation: &Cancellation,
    budget: &mut ChunkingBudget,
    emitted_chunks: &mut usize,
    sink: &mut impl FnMut(DocumentChunk) -> Result<(), PlanningError>,
) -> Result<(), PlanningError> {
    let Some(group) = group.take() else {
        return Ok(());
    };
    if budget.output_chunks() >= MAX_OUTPUT_CHUNKS {
        return Err(PlanningError::ResourceLimit("output chunks"));
    }
    let segment_index = group.atoms.first().map_or(0, |atom| atom.segment_index);
    let mut group_chunks = 0usize;
    let mut callback_error = None;
    let result = stream_text_chunks_with_budget(
        tokenizer,
        &group.text,
        config,
        cancellation,
        budget,
        MINILM_CONTENT_TOKENS
            .checked_sub(group.context_tokens)
            .filter(|limit| *limit > 0)
            .ok_or(PlanningError::ResourceLimit("heading context token budget"))?,
        |chunk| {
            let result = (|| {
                validate_final_chunk(cancellation, &chunk, group.context_tokens)?;
                let output = make_document_chunk(chunk, &group)?;
                if retained_chunk_size(&output)? > MAX_RETAINED_BATCH_BYTES {
                    return Err(PlanningError::ResourceLimit("retained chunk bytes"));
                }
                if emitted_chunks
                    .checked_add(group_chunks)
                    .is_none_or(|count| count >= MAX_OUTPUT_CHUNKS)
                {
                    return Err(PlanningError::ResourceLimit("output chunks"));
                }
                sink(output)?;
                group_chunks = group_chunks
                    .checked_add(1)
                    .ok_or(PlanningError::ResourceLimit("output chunk count"))?;
                Ok(())
            })();
            match result {
                Ok(()) => Ok(()),
                Err(error) => {
                    callback_error = Some(error);
                    Err(InferenceError::InvalidRequest("planner sink"))
                }
            }
        },
    );
    if let Some(error) = callback_error {
        return Err(error);
    }
    result.map_err(|error| {
        if error == InferenceError::ResourceExhausted && budget.output_chunks() >= MAX_OUTPUT_CHUNKS
        {
            PlanningError::ResourceLimit("output chunks")
        } else {
            map_group_error(error, &group, segment_index)
        }
    })?;
    *emitted_chunks = emitted_chunks
        .checked_add(group_chunks)
        .ok_or(PlanningError::ResourceLimit("output chunk count"))?;
    Ok(())
}

fn map_group_error(
    error: InferenceError,
    group: &ChunkGroup<'_>,
    fallback_segment_index: usize,
) -> PlanningError {
    match error {
        InferenceError::InvalidRequest("active pad token") => {
            let segment_index = group
                .atoms
                .iter()
                .find(|atom| atom.segment.text.contains("[PAD]"))
                .map_or(fallback_segment_index, |atom| atom.segment_index);
            PlanningError::RejectedContent {
                segment_index,
                reason: "active [PAD] token",
            }
        }
        other => map_final_content_error(other, fallback_segment_index),
    }
}

fn make_document_chunk(
    chunk: TextChunk,
    group: &ChunkGroup<'_>,
) -> Result<DocumentChunk, PlanningError> {
    let (source_spans, structural_separator_count) = match chunk.input_scalar_provenance {
        ScalarProvenance::Exact(range) => {
            let mut spans = Vec::new();
            let mut span_bytes = 0usize;
            for atom in &group.atoms {
                let start = range.start.max(atom.scalar_range.start);
                let end = range.end.min(atom.scalar_range.end);
                if start < end {
                    push_span(
                        &mut spans,
                        SourceSpan {
                            location: atom.segment.location.clone(),
                            scalar_range: (start - atom.scalar_range.start)
                                ..(end - atom.scalar_range.start),
                        },
                        &mut span_bytes,
                    )?;
                }
            }
            let separator_count = group
                .atoms
                .iter()
                .filter(|atom| {
                    atom.preceding_separator
                        .is_some_and(|separator| range.start <= separator && separator < range.end)
                })
                .count();
            (spans, separator_count)
        }
        ScalarProvenance::Containing(_) => {
            let mut spans = Vec::new();
            let mut span_bytes = 0usize;
            for atom in &group.atoms {
                push_span(
                    &mut spans,
                    SourceSpan {
                        location: atom.segment.location.clone(),
                        scalar_range: 0..(atom.scalar_range.end - atom.scalar_range.start),
                    },
                    &mut span_bytes,
                )?;
            }
            let separators = group
                .atoms
                .iter()
                .filter(|atom| atom.preceding_separator.is_some())
                .count();
            (spans, separators)
        }
    };
    if source_spans.is_empty() {
        return Err(PlanningError::InvalidExtraction(
            "chunk has no extraction source span",
        ));
    }
    Ok(DocumentChunk {
        text: chunk.text,
        token_ids: chunk.token_ids,
        source_spans,
        heading_context: group.heading_context.clone(),
        heading_context_elided: group.context_elided,
        structural_separator_count,
    })
}

fn push_span(
    spans: &mut Vec<SourceSpan>,
    span: SourceSpan,
    current_bytes: &mut usize,
) -> Result<(), PlanningError> {
    if !spans.contains(&span) {
        let additional_bytes = size_of::<SourceSpan>()
            .checked_add(source_location_size(&span.location)?)
            .ok_or(PlanningError::ResourceLimit("retained source spans"))?;
        if current_bytes
            .checked_add(additional_bytes)
            .is_none_or(|bytes| bytes > MAX_RETAINED_BATCH_BYTES)
        {
            return Err(PlanningError::ResourceLimit("retained source spans"));
        }
        spans
            .try_reserve(1)
            .map_err(|_| PlanningError::ResourceLimit("retained source span allocation"))?;
        spans.push(span);
        *current_bytes = (*current_bytes)
            .checked_add(additional_bytes)
            .ok_or(PlanningError::ResourceLimit("retained source spans"))?;
    }
    Ok(())
}

fn retained_context(
    stack: &[PendingHeading],
) -> Result<(Vec<HeadingContext>, usize, bool), PlanningError> {
    let mut start = 0usize;
    let mut token_total = stack.iter().try_fold(0usize, |total, heading| {
        total
            .checked_add(heading.content_tokens)
            .ok_or(PlanningError::ResourceLimit("heading context token count"))
    })?;
    let mut elided = false;
    while token_total >= MINILM_CONTENT_TOKENS {
        let Some(heading) = stack.get(start) else {
            return Ok((Vec::new(), 0, true));
        };
        token_total = token_total
            .checked_sub(heading.content_tokens)
            .ok_or(PlanningError::ResourceLimit("heading context token count"))?;
        start += 1;
        elided = true;
    }
    let mut context_bytes = 0usize;
    let mut context = Vec::new();
    context
        .try_reserve(stack.len().saturating_sub(start))
        .map_err(|_| PlanningError::ResourceLimit("heading context allocation"))?;
    for heading in &stack[start..] {
        let location_bytes = source_location_size(&heading.location)?;
        context_bytes = context_bytes
            .checked_add(size_of::<HeadingContext>())
            .and_then(|size| size.checked_add(heading.text.len()))
            .and_then(|size| size.checked_add(location_bytes))
            .ok_or(PlanningError::ResourceLimit("heading context bytes"))?;
        if context_bytes > MAX_RETAINED_BATCH_BYTES {
            return Err(PlanningError::ResourceLimit("heading context bytes"));
        }
        context.push(HeadingContext {
            level: heading.level,
            text: heading.text.clone(),
            location: heading.location.clone(),
            content_tokens: heading.content_tokens,
        });
    }
    Ok((context, token_total, elided))
}

fn update_heading_stack(stack: &mut Vec<PendingHeading>, heading: PendingHeading) {
    stack.retain(|ancestor| ancestor.level < heading.level);
    stack.push(heading);
}

fn count_context_tokens(
    tokenizer: &MiniLmTokenizer,
    cancellation: &Cancellation,
    budget: &mut ChunkingBudget,
    text: &str,
    segment_index: usize,
) -> Result<usize, PlanningError> {
    if text.len() > recalldesk_inference::chunking::MAX_CHUNK_TEXT_BYTES {
        return Err(PlanningError::ResourceLimit(
            "heading context tokenizer input bytes",
        ));
    }
    budget
        .charge_tokenization(text.len())
        .map_err(map_inference_error)?;
    tokenizer
        .count_with_offsets(text, cancellation)
        .map(|tokens| tokens.offsets.len())
        .map_err(|error| map_final_content_error(error, segment_index))
}

fn heading_for_segment(
    segment: &TextSegment,
    markdown: bool,
) -> Result<Option<PendingHeading>, PlanningError> {
    let typed = match &segment.location {
        SourceLocation::Heading { level, .. } => Some(*level),
        SourceLocation::TableParagraph {
            heading_level: Some(level),
            ..
        } => Some(*level),
        SourceLocation::DocumentPart {
            location: DocumentPartLocation::Heading { level, .. },
            ..
        } => Some(*level),
        SourceLocation::DocumentPart {
            location:
                DocumentPartLocation::TableParagraph {
                    heading_level: Some(level),
                    ..
                },
            ..
        } => Some(*level),
        _ if markdown => markdown_heading_level(&segment.text),
        _ => None,
    };
    let Some(level) = typed else {
        return Ok(None);
    };
    if level == 0 {
        return Err(PlanningError::InvalidExtraction(
            "heading level must be positive",
        ));
    }
    if segment.text.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(PendingHeading {
        level,
        text: segment.text.clone(),
        location: segment.location.clone(),
        content_tokens: 0,
    }))
}

fn markdown_heading_level(text: &str) -> Option<u8> {
    let trimmed = text.trim_start_matches(' ');
    let count = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&count)
        || !trimmed
            .as_bytes()
            .get(count)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        return None;
    }
    Some(count as u8)
}

fn context_scope_for(location: &SourceLocation) -> Option<ContextScope> {
    Some(match location {
        SourceLocation::PresentationText { slide_id, role, .. } => {
            ContextScope::PresentationSlide(*slide_id, *role)
        }
        SourceLocation::PresentationTableCell {
            slide_id,
            table,
            row,
            cell,
            ancestors,
            role,
            ..
        } => ContextScope::PresentationTableCell(
            *slide_id,
            *role,
            *table,
            *row,
            *cell,
            ancestors.clone(),
        ),
        SourceLocation::SpreadsheetCell {
            worksheet_id,
            row,
            column,
            value_kind,
            role,
        } => ContextScope::SpreadsheetCell(*worksheet_id, *row, *column, *value_kind, *role),
        SourceLocation::DocumentPart { part_id, location } => match location {
            DocumentPartLocation::TableParagraph {
                table,
                row,
                cell,
                ancestors,
                ..
            } => ContextScope::DocumentPartTable(*part_id, *table, *row, *cell, ancestors.clone()),
            _ => ContextScope::DocumentPart(*part_id),
        },
        SourceLocation::LineRange { .. }
        | SourceLocation::Line { .. }
        | SourceLocation::Paragraph { .. }
        | SourceLocation::Heading { .. }
        | SourceLocation::ByteRange { .. } => ContextScope::Document,
        SourceLocation::Page { number } => ContextScope::Page(*number),
        SourceLocation::TableParagraph {
            table,
            row,
            cell,
            ancestors,
            ..
        } => ContextScope::Table(*table, *row, *cell, ancestors.clone()),
        SourceLocation::Section { index, .. } => ContextScope::Section(*index),
        SourceLocation::Sheet { name, row, column } => {
            ContextScope::LegacySheetCell(name.clone(), *row, *column)
        }
        SourceLocation::Cell { row, column } => ContextScope::LegacyCell(*row, *column),
        SourceLocation::Slide { number } => ContextScope::LegacySlide(*number),
    })
}

fn source_location_size(location: &SourceLocation) -> Result<usize, PlanningError> {
    let dynamic = match location {
        SourceLocation::Section { name, .. } => name.len(),
        SourceLocation::Sheet { name, .. } => name.len(),
        SourceLocation::DocumentPart {
            location: DocumentPartLocation::TableParagraph { ancestors, .. },
            ..
        }
        | SourceLocation::TableParagraph { ancestors, .. } => ancestors
            .len()
            .checked_mul(size_of::<(u32, u32, u32)>())
            .ok_or(PlanningError::ResourceLimit("source location size"))?,
        SourceLocation::PresentationText { ancestors, .. }
        | SourceLocation::PresentationTableCell { ancestors, .. } => ancestors
            .len()
            .checked_mul(size_of::<u32>())
            .ok_or(PlanningError::ResourceLimit("source location size"))?,
        _ => 0,
    };
    size_of::<SourceLocation>()
        .checked_add(dynamic)
        .ok_or(PlanningError::ResourceLimit("source location size"))
}

fn retained_chunk_size(chunk: &DocumentChunk) -> Result<usize, PlanningError> {
    let token_bytes = chunk
        .token_ids
        .len()
        .checked_mul(size_of::<u32>())
        .ok_or(PlanningError::ResourceLimit("retained chunk bytes"))?;
    let mut spans = 0usize;
    for span in &chunk.source_spans {
        let location_bytes = source_location_size(&span.location)?;
        spans = spans
            .checked_add(size_of::<SourceSpan>())
            .and_then(|size| size.checked_add(location_bytes))
            .ok_or(PlanningError::ResourceLimit("retained chunk bytes"))?;
    }
    let mut contexts = 0usize;
    for heading in &chunk.heading_context {
        let location_bytes = source_location_size(&heading.location)?;
        contexts = contexts
            .checked_add(heading.text.len())
            .and_then(|size| size.checked_add(location_bytes))
            .and_then(|size| size.checked_add(size_of::<HeadingContext>()))
            .ok_or(PlanningError::ResourceLimit("retained chunk bytes"))?;
    }
    size_of::<DocumentChunk>()
        .checked_add(chunk.text.len())
        .and_then(|size| size.checked_add(token_bytes))
        .and_then(|size| size.checked_add(spans))
        .and_then(|size| size.checked_add(contexts))
        .ok_or(PlanningError::ResourceLimit("retained chunk bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use recalldesk_extractor::{
        DetectedEncoding, ExtractionStatistics, JobId, PresentationTitleKind, SegmentKind,
        SpreadsheetContentRole, SpreadsheetValueKind, TextMetadata, TextSegment, WorksheetId,
    };
    use recalldesk_inference::{ResourceLedger, ResourceLedgerLimits};

    fn test_tokenizer() -> (MiniLmTokenizer, ResourceLedger) {
        let ledger = ResourceLedger::new(ResourceLedgerLimits::default()).unwrap();
        let tokenizer = recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger).unwrap();
        (tokenizer, ledger)
    }

    fn extraction(segments: Vec<TextSegment>) -> ExtractionResult {
        ExtractionResult {
            job_id: JobId(1),
            state: ExtractionState::Completed,
            statistics: ExtractionStatistics {
                input_bytes: 0,
                output_text_bytes: 0,
                segment_count: segments.len() as u32,
                elapsed_ms: 0,
            },
            segments,
            warnings: Vec::new(),
            failure: None,
            text_metadata: None,
            pdf_metadata: None,
            document_parts: Vec::new(),
            parser_identity: None,
            worksheets: Vec::new(),
            presentation_slides: Vec::new(),
        }
    }

    fn segment(kind: SegmentKind, location: SourceLocation, text: &str) -> TextSegment {
        TextSegment {
            kind,
            location,
            text: text.to_owned(),
        }
    }

    fn plan(extraction: &ExtractionResult) -> (Vec<DocumentChunk>, PlanSummary) {
        let (tokenizer, _ledger) = test_tokenizer();
        let cancellation = Cancellation::default();
        let mut chunks = Vec::new();
        let summary = plan_document(
            &tokenizer,
            extraction,
            DocumentChunkConfig::default(),
            &cancellation,
            |chunk| {
                chunks.push(chunk);
                Ok(())
            },
        )
        .unwrap();
        (chunks, summary)
    }

    #[test]
    fn txt_sentence_boundaries_and_empty_segments_are_preserved() {
        let source = "hello. ".repeat(80);
        let extraction = extraction(vec![
            segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 1, end: 1 },
                &source,
            ),
            segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 2, end: 2 },
                "world",
            ),
            segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 3, end: 3 },
                " \t\r\n",
            ),
        ]);
        let (chunks, summary) = plan(&extraction);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| chunk.token_ids.len() <= 128));
        assert_eq!(summary.empty_segments, 1);
        assert_eq!(summary.emitted_chunks, chunks.len());
        assert!(
            chunks
                .iter()
                .any(|chunk| chunk.text.trim_end().ends_with('.'))
        );
        assert!(
            chunks
                .iter()
                .flat_map(|chunk| &chunk.source_spans)
                .all(|span| span.location == extraction.segments[0].location
                    || span.location == extraction.segments[1].location)
        );
        assert!(chunks.iter().any(|chunk| {
            chunk.source_spans.len() == 2 && chunk.structural_separator_count == 1
        }));
    }

    #[test]
    fn compatible_paragraphs_are_preferred_when_a_container_overflows() {
        let extraction = extraction(vec![
            segment(
                SegmentKind::Paragraph,
                SourceLocation::Paragraph { index: 1 },
                &"hello ".repeat(70),
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::Paragraph { index: 2 },
                &"world ".repeat(70),
            ),
        ]);
        let (chunks, _) = plan(&extraction);
        assert!(chunks.len() >= 2);
        assert_eq!(chunks[0].structural_separator_count, 1);
        assert_eq!(chunks[0].source_spans.len(), 1);
        assert_eq!(
            chunks[0].source_spans[0].location,
            extraction.segments[0].location
        );
        assert_eq!(
            chunks.last().unwrap().source_spans.last().unwrap().location,
            extraction.segments[1].location
        );
    }

    #[test]
    fn pdf_pages_never_share_a_chunk_or_heading_scope() {
        let page_one = "hello ".repeat(140);
        let page_two = "world ".repeat(140);
        let extraction = extraction(vec![
            segment(
                SegmentKind::Page,
                SourceLocation::Page { number: 1 },
                &page_one,
            ),
            segment(
                SegmentKind::Page,
                SourceLocation::Page { number: 2 },
                &page_two,
            ),
        ]);
        let (tokenizer, _ledger) = test_tokenizer();
        let mut chunks = Vec::new();
        let summary = plan_document(
            &tokenizer,
            &extraction,
            DocumentChunkConfig {
                overlap_content_tokens: 32,
            },
            &Cancellation::default(),
            |chunk| {
                chunks.push(chunk);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(summary.emitted_chunks, chunks.len());
        assert!(chunks.len() > 2);
        let first_page_chunks = chunks
            .iter()
            .take_while(|chunk| {
                chunk.source_spans[0].location == SourceLocation::Page { number: 1 }
            })
            .count();
        assert!(first_page_chunks > 1);
        assert!(
            chunks[first_page_chunks..]
                .iter()
                .all(|chunk| chunk.source_spans[0].location == SourceLocation::Page { number: 2 })
        );
        assert!(
            chunks[first_page_chunks..]
                .iter()
                .all(|chunk| !chunk.text.contains("hello"))
        );
    }

    #[test]
    fn docx_nested_table_atoms_keep_typed_heading_context_and_locations() {
        let part = DocumentPartId(1);
        let extraction = extraction(vec![
            segment(
                SegmentKind::Paragraph,
                SourceLocation::DocumentPart {
                    part_id: part,
                    location: DocumentPartLocation::Heading { index: 1, level: 1 },
                },
                "hello",
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::DocumentPart {
                    part_id: part,
                    location: DocumentPartLocation::Paragraph { index: 2 },
                },
                "world",
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::DocumentPart {
                    part_id: part,
                    location: DocumentPartLocation::Paragraph { index: 3 },
                },
                "hello",
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::DocumentPart {
                    part_id: part,
                    location: DocumentPartLocation::TableParagraph {
                        table: 2,
                        row: 1,
                        cell: 1,
                        paragraph: 1,
                        heading_level: Some(2),
                        ancestors: vec![(1, 1, 1)],
                    },
                },
                "hello",
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::DocumentPart {
                    part_id: part,
                    location: DocumentPartLocation::TableParagraph {
                        table: 2,
                        row: 1,
                        cell: 1,
                        paragraph: 2,
                        heading_level: None,
                        ancestors: vec![(1, 1, 1)],
                    },
                },
                "world",
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::DocumentPart {
                    part_id: part,
                    location: DocumentPartLocation::TableParagraph {
                        table: 3,
                        row: 1,
                        cell: 1,
                        paragraph: 1,
                        heading_level: None,
                        ancestors: vec![(1, 1, 1), (2, 1, 1)],
                    },
                },
                "world",
            ),
            segment(
                SegmentKind::Paragraph,
                SourceLocation::DocumentPart {
                    part_id: DocumentPartId(2),
                    location: DocumentPartLocation::Paragraph { index: 1 },
                },
                "hello",
            ),
        ]);
        let (chunks, _) = plan(&extraction);
        assert_eq!(chunks.len(), 6, "{chunks:#?}");
        assert_eq!(chunks[1].heading_context.len(), 1);
        assert_eq!(
            chunks[1].heading_context[0].location,
            extraction.segments[0].location
        );
        assert_eq!(chunks[1].text, "world\nhello");
        assert_eq!(chunks[1].structural_separator_count, 1);
        assert_eq!(chunks[1].source_spans.len(), 2);
        assert_eq!(chunks[1].source_spans[0].scalar_range, 0..5);
        assert_eq!(chunks[1].source_spans[1].scalar_range, 0..5);
        assert_eq!(chunks[3].heading_context.len(), 1);
        assert_eq!(
            chunks[3].source_spans[0].location,
            extraction.segments[4].location
        );
        assert!(chunks[4].heading_context.is_empty());
        assert!(chunks[5].heading_context.is_empty());
    }

    #[test]
    fn xlsx_cells_remain_separate_source_containers() {
        let sheet = WorksheetId(1);
        let extraction = extraction(vec![
            segment(
                SegmentKind::Cell,
                SourceLocation::SpreadsheetCell {
                    worksheet_id: sheet,
                    row: 1,
                    column: 1,
                    value_kind: SpreadsheetValueKind::SharedString,
                    role: SpreadsheetContentRole::Value,
                },
                "hello",
            ),
            segment(
                SegmentKind::Cell,
                SourceLocation::SpreadsheetCell {
                    worksheet_id: sheet,
                    row: 1,
                    column: 2,
                    value_kind: SpreadsheetValueKind::Formula,
                    role: SpreadsheetContentRole::FormulaText,
                },
                "world",
            ),
        ]);
        let (chunks, _) = plan(&extraction);
        assert_eq!(chunks.len(), 2);
        assert_ne!(
            chunks[0].source_spans[0].location,
            chunks[1].source_spans[0].location
        );
    }

    #[test]
    fn pptx_slide_and_role_boundaries_are_preserved() {
        let extraction = extraction(vec![
            segment(
                SegmentKind::Slide,
                SourceLocation::PresentationText {
                    slide_id: PresentationSlideId(1),
                    shape_id: 1,
                    ancestors: Vec::new(),
                    paragraph: 1,
                    title_kind: PresentationTitleKind::Title,
                    role: PresentationContentRole::SlideText,
                },
                "hello",
            ),
            segment(
                SegmentKind::Slide,
                SourceLocation::PresentationTableCell {
                    slide_id: PresentationSlideId(2),
                    graphic_frame_id: 1,
                    table: 1,
                    row: 1,
                    cell: 1,
                    paragraph: 1,
                    ancestors: Vec::new(),
                    role: PresentationContentRole::SpeakerNotes,
                },
                "world",
            ),
        ]);
        let (chunks, _) = plan(&extraction);
        assert_eq!(chunks.len(), 2);
        assert_eq!(
            chunks[0].source_spans[0].location,
            extraction.segments[0].location
        );
        assert_eq!(
            chunks[1].source_spans[0].location,
            extraction.segments[1].location
        );
    }

    #[test]
    fn oversized_unicode_and_normalization_keep_conservative_source_ranges() {
        let oversized = "hello ".repeat(150);
        let source = format!("{}e\u{301}🧪中文", oversized);
        let extraction = extraction(vec![segment(
            SegmentKind::Paragraph,
            SourceLocation::Paragraph { index: 1 },
            &source,
        )]);
        let (chunks, _) = plan(&extraction);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| chunk.token_ids.len() <= 128));
        let unicode_chunk = chunks.last().unwrap();
        assert_eq!(
            unicode_chunk.source_spans[0].scalar_range,
            0..source.chars().count()
        );
        assert!(unicode_chunk.text.contains("🧪"));
    }

    #[test]
    fn cancellation_active_pad_and_partial_extraction_are_explicit() {
        let (tokenizer, _ledger) = test_tokenizer();
        let cancellation = Cancellation::default();
        cancellation.cancel();
        let result = plan_document(
            &tokenizer,
            &extraction(vec![segment(
                SegmentKind::Paragraph,
                SourceLocation::Paragraph { index: 1 },
                "hello",
            )]),
            DocumentChunkConfig::default(),
            &cancellation,
            |_| Ok(()),
        );
        assert_eq!(result, Err(PlanningError::Cancelled));

        let (tokenizer, _ledger) = test_tokenizer();
        let cancellation = Cancellation::default();
        let cancel_from_sink = cancellation.clone();
        let mut streamed = 0usize;
        let cancelled = plan_document(
            &tokenizer,
            &extraction(vec![segment(
                SegmentKind::Paragraph,
                SourceLocation::Paragraph { index: 1 },
                &"hello ".repeat(300),
            )]),
            DocumentChunkConfig::default(),
            &cancellation,
            |_| {
                streamed += 1;
                cancel_from_sink.cancel();
                Ok(())
            },
        );
        assert_eq!(cancelled, Err(PlanningError::Cancelled));
        assert_eq!(streamed, 1);

        let (tokenizer, _ledger) = test_tokenizer();
        let cancellation = Cancellation::default();
        let cancel_between_pages = cancellation.clone();
        let mut streamed = 0usize;
        let between_segments = plan_document(
            &tokenizer,
            &extraction(vec![
                segment(
                    SegmentKind::Page,
                    SourceLocation::Page { number: 1 },
                    "hello",
                ),
                segment(
                    SegmentKind::Page,
                    SourceLocation::Page { number: 2 },
                    "world",
                ),
            ]),
            DocumentChunkConfig::default(),
            &cancellation,
            |_| {
                streamed += 1;
                cancel_between_pages.cancel();
                Ok(())
            },
        );
        assert_eq!(between_segments, Err(PlanningError::Cancelled));
        assert_eq!(streamed, 1);

        let (tokenizer, _ledger) = test_tokenizer();
        let sink_failed = plan_document(
            &tokenizer,
            &extraction(vec![segment(
                SegmentKind::Paragraph,
                SourceLocation::Paragraph { index: 1 },
                "hello",
            )]),
            DocumentChunkConfig::default(),
            &Cancellation::default(),
            |_| Err(PlanningError::InvalidExtraction("sink rejected output")),
        );
        assert_eq!(
            sink_failed,
            Err(PlanningError::InvalidExtraction("sink rejected output"))
        );

        let (tokenizer, _ledger) = test_tokenizer();
        let rejected = plan_document(
            &tokenizer,
            &extraction(vec![segment(
                SegmentKind::Paragraph,
                SourceLocation::Paragraph { index: 1 },
                "[PAD]",
            )]),
            DocumentChunkConfig::default(),
            &Cancellation::default(),
            |_| Ok(()),
        );
        assert!(matches!(
            rejected,
            Err(PlanningError::RejectedContent {
                reason: "active [PAD] token",
                ..
            })
        ));

        let mut partial = extraction(vec![segment(
            SegmentKind::Paragraph,
            SourceLocation::Paragraph { index: 1 },
            "hello",
        )]);
        partial.state = ExtractionState::Partial;
        partial.failure = Some(ExtractionFailure::ResourceLimitExceeded);
        let (_, summary) = plan(&partial);
        assert_eq!(summary.extraction_state, ExtractionState::Partial);
        assert_eq!(
            summary.extraction_failure,
            Some(ExtractionFailure::ResourceLimitExceeded)
        );
    }

    #[test]
    fn markdown_heading_context_is_source_backed_and_budgeted() {
        let mut extraction = extraction(vec![
            segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 1, end: 1 },
                "# hello",
            ),
            segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 2, end: 2 },
                "world",
            ),
        ]);
        extraction.text_metadata = Some(TextMetadata {
            encoding: DetectedEncoding::Utf8,
            language: SourceLanguage::Markdown,
        });
        let (chunks, _) = plan(&extraction);
        assert_eq!(chunks[0].heading_context.len(), 0);
        assert_eq!(chunks[1].heading_context.len(), 1);
        assert_eq!(chunks[1].heading_context[0].text, "# hello");
        assert_eq!(
            chunks[1].heading_context[0].location,
            extraction.segments[0].location
        );
        assert!(chunks[1].token_ids.len() + chunks[1].heading_context[0].content_tokens <= 128);
    }

    #[test]
    fn heading_context_accumulates_and_elides_oldest_levels() {
        let first = format!("# {}", "hello ".repeat(70));
        let second = format!("## {}", "world ".repeat(70));
        let mut extraction = extraction(vec![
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
            segment(
                SegmentKind::Line,
                SourceLocation::LineRange { start: 3, end: 3 },
                "body",
            ),
        ]);
        extraction.text_metadata = Some(TextMetadata {
            encoding: DetectedEncoding::Utf8,
            language: SourceLanguage::Markdown,
        });
        let (chunks, _) = plan(&extraction);
        let body = chunks.last().unwrap();
        assert!(body.heading_context_elided);
        assert_eq!(body.heading_context.len(), 1);
        assert_eq!(body.heading_context[0].text, second);
        assert!(body.token_ids.len() + body.heading_context[0].content_tokens <= 128);
    }

    #[test]
    fn unsupported_states_and_document_caps_fail_closed() {
        let (tokenizer, _ledger) = test_tokenizer();
        let mut encrypted = extraction(Vec::new());
        encrypted.state = ExtractionState::Encrypted;
        assert!(matches!(
            plan_document(
                &tokenizer,
                &encrypted,
                DocumentChunkConfig::default(),
                &Cancellation::default(),
                |_| Ok(())
            ),
            Err(PlanningError::ExtractionNotPlanable {
                state: ExtractionState::Encrypted,
                ..
            })
        ));
        let too_much = extraction(vec![segment(
            SegmentKind::Paragraph,
            SourceLocation::Paragraph { index: 1 },
            &"x".repeat(MAX_INPUT_BYTES + 1),
        )]);
        assert!(matches!(
            plan_document(
                &tokenizer,
                &too_much,
                DocumentChunkConfig::default(),
                &Cancellation::default(),
                |_| Ok(())
            ),
            Err(PlanningError::ResourceLimit("document text bytes"))
        ));
    }

    #[test]
    fn segment_and_metadata_limits_are_cumulative() {
        let (tokenizer, _ledger) = test_tokenizer();
        let tiny_segments = (0..MAX_EXTRACTION_SEGMENTS)
            .map(|index| {
                segment(
                    SegmentKind::Paragraph,
                    SourceLocation::Paragraph {
                        index: index as u32,
                    },
                    "",
                )
            })
            .collect();
        let summary = plan_document(
            &tokenizer,
            &extraction(tiny_segments),
            DocumentChunkConfig::default(),
            &Cancellation::default(),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(summary.empty_segments, MAX_EXTRACTION_SEGMENTS);
        assert_eq!(summary.emitted_chunks, 0);

        let too_many = (0..=MAX_EXTRACTION_SEGMENTS)
            .map(|index| {
                segment(
                    SegmentKind::Paragraph,
                    SourceLocation::Paragraph {
                        index: index as u32,
                    },
                    "",
                )
            })
            .collect();
        assert_eq!(
            plan_document(
                &tokenizer,
                &extraction(too_many),
                DocumentChunkConfig::default(),
                &Cancellation::default(),
                |_| Ok(())
            ),
            Err(PlanningError::ResourceLimit("extraction segment count"))
        );

        let large_name = "n".repeat(250_000);
        let locations = (0..68)
            .map(|index| {
                segment(
                    SegmentKind::Section,
                    SourceLocation::Section {
                        name: large_name.clone(),
                        index,
                    },
                    "",
                )
            })
            .collect();
        assert_eq!(
            plan_document(
                &tokenizer,
                &extraction(locations),
                DocumentChunkConfig::default(),
                &Cancellation::default(),
                |_| Ok(())
            ),
            Err(PlanningError::ResourceLimit("planner metadata bytes"))
        );
    }

    #[test]
    fn oversized_nested_source_location_is_rejected_before_scope_copy() {
        let (tokenizer, _ledger) = test_tokenizer();
        let location = SourceLocation::TableParagraph {
            table: 1,
            row: 1,
            cell: 1,
            paragraph: 1,
            heading_level: None,
            ancestors: vec![(1, 1, 1); MAX_RETAINED_BATCH_BYTES / 12 + 1],
        };
        assert_eq!(
            plan_document(
                &tokenizer,
                &extraction(vec![segment(SegmentKind::Paragraph, location, "hello")]),
                DocumentChunkConfig::default(),
                &Cancellation::default(),
                |_| Ok(())
            ),
            Err(PlanningError::ResourceLimit(
                "retained source location bytes"
            ))
        );
    }

    #[test]
    fn output_chunk_cap_is_cumulative_across_segments() {
        let (tokenizer, _ledger) = test_tokenizer();
        let extraction = extraction(
            (0..=MAX_OUTPUT_CHUNKS)
                .map(|index| {
                    segment(
                        SegmentKind::Page,
                        SourceLocation::Page {
                            number: index as u32 + 1,
                        },
                        "hello",
                    )
                })
                .collect(),
        );
        let mut emitted = 0usize;
        let result = plan_document(
            &tokenizer,
            &extraction,
            DocumentChunkConfig::default(),
            &Cancellation::default(),
            |_| {
                emitted += 1;
                Ok(())
            },
        );
        assert_eq!(result, Err(PlanningError::ResourceLimit("output chunks")));
        assert_eq!(emitted, MAX_OUTPUT_CHUNKS);
    }

    #[test]
    fn every_extraction_source_location_variant_has_a_boundary_policy() {
        let part = DocumentPartId(3);
        let locations = [
            SourceLocation::PresentationText {
                slide_id: PresentationSlideId(1),
                shape_id: 1,
                ancestors: Vec::new(),
                paragraph: 1,
                title_kind: PresentationTitleKind::None,
                role: PresentationContentRole::SlideText,
            },
            SourceLocation::PresentationTableCell {
                slide_id: PresentationSlideId(1),
                graphic_frame_id: 1,
                table: 1,
                row: 1,
                cell: 1,
                paragraph: 1,
                ancestors: Vec::new(),
                role: PresentationContentRole::SlideText,
            },
            SourceLocation::SpreadsheetCell {
                worksheet_id: WorksheetId(1),
                row: 1,
                column: 1,
                value_kind: SpreadsheetValueKind::Empty,
                role: SpreadsheetContentRole::Value,
            },
            SourceLocation::DocumentPart {
                part_id: part,
                location: DocumentPartLocation::Paragraph { index: 1 },
            },
            SourceLocation::DocumentPart {
                part_id: part,
                location: DocumentPartLocation::Heading { index: 1, level: 1 },
            },
            SourceLocation::DocumentPart {
                part_id: part,
                location: DocumentPartLocation::TableParagraph {
                    table: 1,
                    row: 1,
                    cell: 1,
                    paragraph: 1,
                    heading_level: None,
                    ancestors: Vec::new(),
                },
            },
            SourceLocation::LineRange { start: 1, end: 1 },
            SourceLocation::Line {
                number: 1,
                start_byte: 0,
                end_byte: 5,
            },
            SourceLocation::Page { number: 1 },
            SourceLocation::Paragraph { index: 1 },
            SourceLocation::Heading { index: 1, level: 1 },
            SourceLocation::TableParagraph {
                table: 1,
                row: 1,
                cell: 1,
                paragraph: 1,
                heading_level: None,
                ancestors: Vec::new(),
            },
            SourceLocation::Section {
                name: "section".into(),
                index: 1,
            },
            SourceLocation::Sheet {
                name: "sheet".into(),
                row: 1,
                column: 1,
            },
            SourceLocation::Cell { row: 1, column: 1 },
            SourceLocation::Slide { number: 1 },
            SourceLocation::ByteRange { start: 0, end: 5 },
        ];
        for location in locations {
            assert!(context_scope_for(&location).is_some(), "{location:?}");
        }
    }
}
