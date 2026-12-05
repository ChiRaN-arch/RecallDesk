use crate::{
    Cancellation, DocumentFormat, ExtractionResult, ExtractionState, ExtractionStatistics,
    ParserCapabilities, SegmentKind, SourceLocation, TextSegment,
};
use recalldesk_database::ResourceBudget;
use std::collections::BTreeMap;

pub trait Parser: Send + Sync {
    fn capabilities(&self) -> ParserCapabilities;
    fn extract(
        &self,
        request: &crate::ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &Cancellation,
    ) -> ExtractionResult;
}

#[derive(Default)]
pub struct ParserRegistry {
    parsers: Vec<Box<dyn Parser>>,
    formats: BTreeMap<DocumentFormat, Vec<usize>>,
}

impl ParserRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_text_parsers() -> Self {
        let mut registry = Self::new();
        let _ = registry.register(Box::new(crate::text::PlainTextParser));
        let _ = registry.register(Box::new(crate::text::SourceCodeParser));
        registry
    }
    pub fn with_document_parsers() -> Self {
        let mut registry = Self::with_text_parsers();
        let _ = registry.register(Box::new(crate::pdf::PdfParser));
        let _ = registry.register(Box::new(ContainedDocxParser));
        let _ = registry.register(Box::new(ContainedXlsxParser));
        let _ = registry.register(Box::new(ContainedPptxParser));
        registry
    }
    pub fn register(&mut self, parser: Box<dyn Parser>) -> Result<(), &'static str> {
        let capabilities = parser.capabilities();
        if capabilities.name.is_empty() || capabilities.formats.is_empty() {
            return Err("invalid parser capabilities");
        }
        for format in &capabilities.formats {
            if let Some(existing) = self.formats.get(format)
                && existing.iter().any(|&index| {
                    let c = self.parsers[index].capabilities();
                    c.name == capabilities.name && c.version == capabilities.version
                })
            {
                return Err("duplicate parser registration");
            }
        }
        let index = self.parsers.len();
        self.parsers.push(parser);
        for format in capabilities.formats {
            self.formats.entry(format).or_default().push(index);
        }
        Ok(())
    }
    pub fn capabilities(&self) -> Vec<ParserCapabilities> {
        let mut result = Vec::new();
        for parsers in self.formats.values() {
            for &index in parsers {
                let parser = &self.parsers[index];
                let capabilities = parser.capabilities();
                if !result.iter().any(|existing: &ParserCapabilities| {
                    existing.name == capabilities.name && existing.version == capabilities.version
                }) {
                    result.push(capabilities);
                }
            }
        }
        result.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.version.cmp(&b.version)));
        result
    }
    pub fn select(&self, format: DocumentFormat) -> Option<&dyn Parser> {
        self.formats
            .get(&format)?
            .iter()
            .map(|&index| self.parsers[index].as_ref())
            .min_by(|a, b| {
                let a = a.capabilities();
                let b = b.capabilities();
                a.name.cmp(&b.name).then_with(|| b.version.cmp(&a.version))
            })
    }
    pub fn extract(
        &self,
        request: &crate::ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &Cancellation,
    ) -> ExtractionResult {
        match self.select(request.format_hint) {
            Some(parser) => parser.extract(request, budget, cancellation),
            None => ExtractionResult {
                job_id: request.job_id,
                state: ExtractionState::Unsupported,
                segments: Vec::new(),
                warnings: Vec::new(),
                statistics: ExtractionStatistics {
                    input_bytes: request.bytes.len() as u64,
                    output_text_bytes: 0,
                    segment_count: 0,
                    elapsed_ms: 0,
                },
                failure: Some(crate::ExtractionFailure::UnsupportedFormat),
                text_metadata: None,
                pdf_metadata: None,
                document_parts: vec![],
                parser_identity: None,
                worksheets: vec![],
                presentation_slides: vec![],
            },
        }
    }
}

pub struct SyntheticEchoParser;

impl Parser for SyntheticEchoParser {
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities {
            name: "synthetic-echo".into(),
            version: 1,
            formats: vec![DocumentFormat::Synthetic],
        }
    }
    fn extract(
        &self,
        request: &crate::ExtractionRequest,
        budget: &ResourceBudget,
        cancellation: &Cancellation,
    ) -> ExtractionResult {
        if cancellation.is_cancelled() {
            return ExtractionResult {
                job_id: request.job_id,
                state: ExtractionState::Cancelled,
                segments: Vec::new(),
                warnings: Vec::new(),
                statistics: ExtractionStatistics {
                    input_bytes: request.bytes.len() as u64,
                    output_text_bytes: 0,
                    segment_count: 0,
                    elapsed_ms: 0,
                },
                failure: Some(crate::ExtractionFailure::Cancelled),
                text_metadata: None,
                pdf_metadata: None,
                document_parts: vec![],
                parser_identity: None,
                worksheets: vec![],
                presentation_slides: vec![],
            };
        }
        if budget
            .reject_input_size(request.bytes.len() as u64)
            .is_err()
        {
            return ExtractionResult {
                job_id: request.job_id,
                state: ExtractionState::ResourceLimitExceeded,
                segments: Vec::new(),
                warnings: Vec::new(),
                statistics: ExtractionStatistics {
                    input_bytes: request.bytes.len() as u64,
                    output_text_bytes: 0,
                    segment_count: 0,
                    elapsed_ms: 0,
                },
                failure: Some(crate::ExtractionFailure::ResourceLimitExceeded),
                text_metadata: None,
                pdf_metadata: None,
                document_parts: vec![],
                parser_identity: None,
                worksheets: vec![],
                presentation_slides: vec![],
            };
        }
        let text = String::from_utf8_lossy(&request.bytes).into_owned();
        if text.len() as u64 > budget.limits.max_output_text_bytes {
            return ExtractionResult {
                job_id: request.job_id,
                state: ExtractionState::ResourceLimitExceeded,
                segments: Vec::new(),
                warnings: Vec::new(),
                statistics: ExtractionStatistics {
                    input_bytes: request.bytes.len() as u64,
                    output_text_bytes: 0,
                    segment_count: 0,
                    elapsed_ms: 0,
                },
                failure: Some(crate::ExtractionFailure::ResourceLimitExceeded),
                text_metadata: None,
                pdf_metadata: None,
                document_parts: vec![],
                parser_identity: None,
                worksheets: vec![],
                presentation_slides: vec![],
            };
        }
        let segment = TextSegment {
            kind: SegmentKind::Line,
            location: SourceLocation::ByteRange {
                start: 0,
                end: request.bytes.len() as u64,
            },
            text,
        };
        let output_bytes = segment.text.len() as u64;
        ExtractionResult {
            job_id: request.job_id,
            state: ExtractionState::Completed,
            segments: vec![segment],
            warnings: Vec::new(),
            statistics: ExtractionStatistics {
                input_bytes: request.bytes.len() as u64,
                output_text_bytes: output_bytes,
                segment_count: 1,
                elapsed_ms: 0,
            },
            failure: None,
            text_metadata: None,
            pdf_metadata: None,
            document_parts: vec![],
            parser_identity: None,
            worksheets: vec![],
            presentation_slides: vec![],
        }
    }
}

/// Admission marker only: DOCX execution requires JobManager's contained worker.
pub struct ContainedDocxParser;
impl Parser for ContainedDocxParser {
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities {
            name: "docx-core".into(),
            version: 1,
            formats: vec![DocumentFormat::Office],
        }
    }
    fn extract(
        &self,
        request: &crate::ExtractionRequest,
        _: &ResourceBudget,
        _: &Cancellation,
    ) -> ExtractionResult {
        crate::job::extraction_failure(request.job_id, crate::ExtractionFailure::WorkerExited)
    }
}

/// Admission marker only: XLSX execution requires JobManager's contained worker.
pub struct ContainedXlsxParser;
impl Parser for ContainedXlsxParser {
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities {
            name: "xlsx-core".into(),
            version: 1,
            formats: vec![DocumentFormat::Spreadsheet],
        }
    }
    fn extract(
        &self,
        request: &crate::ExtractionRequest,
        _: &ResourceBudget,
        _: &Cancellation,
    ) -> ExtractionResult {
        crate::job::extraction_failure(request.job_id, crate::ExtractionFailure::WorkerExited)
    }
}

/// Admission marker; execution requires the contained worker.
pub struct ContainedPptxParser;
impl Parser for ContainedPptxParser {
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities {
            name: "pptx-core".into(),
            version: 1,
            formats: vec![DocumentFormat::Presentation],
        }
    }
    fn extract(
        &self,
        request: &crate::ExtractionRequest,
        _: &ResourceBudget,
        _: &Cancellation,
    ) -> ExtractionResult {
        crate::job::extraction_failure(request.job_id, crate::ExtractionFailure::WorkerExited)
    }
}
