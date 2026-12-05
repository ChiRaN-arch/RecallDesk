use crate::{
    ExtractionFailure, ExtractionRequest, ExtractionResult, ExtractionState, ResourceBudget,
    TextSegment,
};

/// A structurally validated, immutable view of completed or partial content.
/// Validation does not establish worker provenance or fidelity to the source.
/// The caller must retain the application-owned request/result association and
/// supply the original request and applicable budget. Only the result is borrowed.
#[derive(Debug)]
pub struct ValidatedContent<'a> {
    result: &'a ExtractionResult,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ValidatedContentError {
    Invalid(ExtractionFailure),
    NoContent(ExtractionState),
}

impl<'a> ValidatedContent<'a> {
    pub(crate) fn from_managed(
        result: &'a ExtractionResult,
    ) -> Result<Self, ValidatedContentError> {
        if !matches!(
            result.state,
            ExtractionState::Completed | ExtractionState::Partial
        ) {
            return Err(ValidatedContentError::NoContent(result.state));
        }
        // JobManager validated this exact immutable result against its original
        // request and budget before constructing the private ManagedResult.
        Ok(Self { result })
    }
    /// Revalidate against the original request and its resource budget before borrowing.
    /// This allocates during parent validation and bounded result serialization;
    /// subsequent resolution borrows without allocating or revalidating.
    ///
    /// ```
    /// use recalldesk_extractor::{
    ///     ExtractionRequest, ExtractionResult, ResourceBudget, ValidatedContent,
    ///     LocationResolutionError,
    /// };
    ///
    /// fn consume(
    ///     request: &ExtractionRequest,
    ///     result: &ExtractionResult,
    ///     budget: &ResourceBudget,
    /// ) -> Result<(), &'static str> {
    ///     let content = ValidatedContent::validate(request, result, budget)
    ///         .map_err(|_| "invalid or unavailable content")?;
    ///     let _status = content.result().state;
    ///     for item in content.resolved_segments() {
    ///         let resolved = item.map_err(|_| "invalid location reference")?;
    ///         let _borrowed = (resolved.text(), resolved.location(), resolved.metadata());
    ///     }
    ///     assert!(matches!(content.resolve(usize::MAX),
    ///         Err(LocationResolutionError::SegmentOutOfBounds)));
    ///     Ok(())
    /// }
    /// ```
    pub fn validate(
        request: &ExtractionRequest,
        result: &'a ExtractionResult,
        budget: &ResourceBudget,
    ) -> Result<Self, ValidatedContentError> {
        crate::worker::validate_result(request, result, budget)
            .map_err(ValidatedContentError::Invalid)?;
        if !matches!(
            result.state,
            ExtractionState::Completed | ExtractionState::Partial
        ) {
            return Err(ValidatedContentError::NoContent(result.state));
        }
        Ok(Self { result })
    }

    /// The validated result and its shared metadata, borrowed without copying.
    pub fn result(&self) -> &'a ExtractionResult {
        self.result
    }

    /// Segments in the exact order published by the parser.
    pub fn segments(&self) -> impl ExactSizeIterator<Item = &'a TextSegment> + '_ {
        self.result.segments.iter()
    }

    /// Resolve by position in this content, never by accepting an external segment.
    pub fn resolve(&self, index: usize) -> Result<ResolvedSegment<'a>, LocationResolutionError> {
        let segment = self
            .result
            .segments
            .get(index)
            .ok_or(LocationResolutionError::SegmentOutOfBounds)?;
        use crate::SourceLocation;
        let metadata = match &segment.location {
            SourceLocation::DocumentPart { part_id, .. } => {
                let part = part_id
                    .0
                    .checked_sub(1)
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| self.result.document_parts.get(i))
                    .filter(|p| p.id == *part_id)
                    .ok_or(LocationResolutionError::MissingMetadata)?;
                ResolvedMetadata::DocumentPart(part)
            }
            SourceLocation::SpreadsheetCell { worksheet_id, .. } => {
                let sheet = worksheet_id
                    .0
                    .checked_sub(1)
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| self.result.worksheets.get(i))
                    .filter(|s| s.id == *worksheet_id)
                    .ok_or(LocationResolutionError::MissingMetadata)?;
                ResolvedMetadata::Worksheet(sheet)
            }
            SourceLocation::PresentationText { slide_id, role, .. }
            | SourceLocation::PresentationTableCell { slide_id, role, .. } => {
                let slide = slide_id
                    .0
                    .checked_sub(1)
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| self.result.presentation_slides.get(i))
                    .filter(|s| s.id == *slide_id)
                    .ok_or(LocationResolutionError::MissingMetadata)?;
                if *role == crate::PresentationContentRole::SpeakerNotes
                    && slide.notes_part.is_none()
                {
                    return Err(LocationResolutionError::MissingMetadata);
                }
                ResolvedMetadata::Slide(slide)
            }
            _ => ResolvedMetadata::Inline,
        };
        Ok(ResolvedSegment { segment, metadata })
    }

    /// Deterministic iteration, with constant-time metadata lookup per segment.
    pub fn resolved_segments(
        &self,
    ) -> impl ExactSizeIterator<Item = Result<ResolvedSegment<'a>, LocationResolutionError>> + '_
    {
        (0..self.result.segments.len()).map(|index| self.resolve(index))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocationResolutionError {
    SegmentOutOfBounds,
    MissingMetadata,
}

/// Shared metadata complements the original typed location; inline locations
/// (including body paragraphs, pages and byte ranges) need no shared lookup.
#[derive(Debug, Clone, Copy)]
pub enum ResolvedMetadata<'a> {
    Inline,
    DocumentPart(&'a crate::DocumentPartMetadata),
    Worksheet(&'a crate::WorksheetMetadata),
    Slide(&'a crate::PresentationSlideMetadata),
}

#[derive(Debug)]
pub struct ResolvedSegment<'a> {
    segment: &'a TextSegment,
    metadata: ResolvedMetadata<'a>,
}

impl<'a> ResolvedSegment<'a> {
    pub fn segment(&self) -> &'a TextSegment {
        self.segment
    }
    pub fn location(&self) -> &'a crate::SourceLocation {
        &self.segment.location
    }
    pub fn text(&self) -> &'a str {
        &self.segment.text
    }
    pub fn metadata(&self) -> ResolvedMetadata<'a> {
        self.metadata
    }
}
