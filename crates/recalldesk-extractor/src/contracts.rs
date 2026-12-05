use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct JobId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AuthorizedSourceIdentity {
    pub root_id: i64,
    pub file_id: i64,
    pub observation_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DocumentFormat {
    Unknown,
    PlainText,
    Pdf,
    Office,
    Spreadsheet,
    Presentation,
    SourceCode,
    Synthetic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParserCapabilities {
    pub name: String,
    pub version: u32,
    pub formats: Vec<DocumentFormat>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionRequest {
    pub job_id: JobId,
    pub source: AuthorizedSourceIdentity,
    pub format_hint: DocumentFormat,
    pub filename_hint: Option<String>,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct Cancellation {
    flag: Arc<AtomicBool>,
}

impl Cancellation {
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SegmentKind {
    Line,
    Page,
    Paragraph,
    Section,
    Sheet,
    Cell,
    Slide,
    SourceRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DocumentPartId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentPartKind {
    Header,
    Footer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SectionReferenceType {
    Default,
    First,
    Even,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionAssociation {
    pub section: u32,
    pub reference_type: SectionReferenceType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentPartMetadata {
    pub id: DocumentPartId,
    pub kind: DocumentPartKind,
    pub package_part: String,
    pub associations: Vec<SectionAssociation>,
}

/// Logical ordinals local to the identified header/footer; never physical pages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentPartLocation {
    Paragraph {
        index: u32,
    },
    Heading {
        index: u32,
        level: u8,
    },
    TableParagraph {
        table: u32,
        row: u32,
        cell: u32,
        paragraph: u32,
        heading_level: Option<u8>,
        ancestors: Vec<(u32, u32, u32)>,
    },
}

/// One-based logical ID among visible worksheets, in workbook order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WorksheetId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorksheetMetadata {
    pub id: WorksheetId,
    pub name: String,
    pub workbook_ordinal: u32,
    pub package_part: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PresentationSlideId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PresentationContentRole {
    SlideText,
    SpeakerNotes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PresentationTitleKind {
    None,
    Title,
    CenteredTitle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentationSlideMetadata {
    pub id: PresentationSlideId,
    pub presentation_ordinal: u32,
    pub package_part: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_part: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpreadsheetValueKind {
    Empty,
    Number,
    SharedString,
    InlineString,
    Boolean,
    Error,
    Date,
    StoredString,
    Formula,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpreadsheetContentRole {
    Value,
    FormulaText,
    CachedResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceLocation {
    PresentationText {
        slide_id: PresentationSlideId,
        shape_id: u32,
        ancestors: Vec<u32>,
        paragraph: u32,
        title_kind: PresentationTitleKind,
        role: PresentationContentRole,
    },
    PresentationTableCell {
        slide_id: PresentationSlideId,
        graphic_frame_id: u32,
        table: u32,
        row: u32,
        cell: u32,
        paragraph: u32,
        ancestors: Vec<u32>,
        role: PresentationContentRole,
    },
    SpreadsheetCell {
        worksheet_id: WorksheetId,
        row: u32,
        column: u32,
        value_kind: SpreadsheetValueKind,
        role: SpreadsheetContentRole,
    },
    DocumentPart {
        part_id: DocumentPartId,
        location: DocumentPartLocation,
    },
    LineRange {
        start: u32,
        end: u32,
    },
    Line {
        number: u32,
        start_byte: u64,
        end_byte: u64,
    },
    Page {
        number: u32,
    },
    Paragraph {
        index: u32,
    },
    Heading {
        index: u32,
        level: u8,
    },
    TableParagraph {
        table: u32,
        row: u32,
        cell: u32,
        paragraph: u32,
        heading_level: Option<u8>,
        ancestors: Vec<(u32, u32, u32)>,
    },
    Section {
        name: String,
        index: u32,
    },
    Sheet {
        name: String,
        row: u32,
        column: u32,
    },
    Cell {
        row: u32,
        column: u32,
    },
    Slide {
        number: u32,
    },
    ByteRange {
        start: u64,
        end: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSegment {
    pub kind: SegmentKind,
    pub location: SourceLocation,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtractionState {
    Queued,
    Running,
    Completed,
    Partial,
    Unsupported,
    Encrypted,
    Cancelled,
    TimedOut,
    ResourceLimitExceeded,
    SourceChanged,
    ParserFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtractionWarningKind {
    Truncated,
    IgnoredEmbeddedObject,
    ReplacementDetected,
    HeuristicFormat,
    UnsupportedEncoding,
    BinaryHeuristic,
    MalformedEncoding,
    PossibleOcr,
    UnsupportedPdfFeature,
    EmptyPage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfMetadata {
    pub total_pages: u32,
    pub processed_pages: u32,
    pub pages_with_text: u32,
    pub pages_without_text: u32,
    pub encrypted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetectedEncoding {
    Utf8,
    Utf8Bom,
    Utf16LeBom,
    Utf16BeBom,
    Ascii,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceLanguage {
    PlainText,
    Markdown,
    RestructuredText,
    Csv,
    Tsv,
    Config,
    Python,
    Java,
    C,
    Cpp,
    Rust,
    Go,
    JavaScript,
    TypeScript,
    Html,
    Css,
    Sql,
    PowerShell,
    Shell,
    Batch,
    Json,
    Xml,
    Yaml,
    Toml,
    Ini,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMetadata {
    pub encoding: DetectedEncoding,
    pub language: SourceLanguage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionWarning {
    pub kind: ExtractionWarningKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionStatistics {
    pub input_bytes: u64,
    pub output_text_bytes: u64,
    pub segment_count: u32,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtractionFailure {
    UnsupportedFormat,
    EncryptedDocument,
    Cancelled,
    TimedOut,
    ResourceLimitExceeded,
    SourceChanged,
    ParserFailed(String),
    IpcProtocol,
    IpcMalformed,
    WorkerCrashed,
    WorkerExited,
    WorkerCleanupFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionResult {
    pub job_id: JobId,
    pub state: ExtractionState,
    pub segments: Vec<TextSegment>,
    pub warnings: Vec<ExtractionWarning>,
    pub statistics: ExtractionStatistics,
    pub failure: Option<ExtractionFailure>,
    pub text_metadata: Option<TextMetadata>,
    pub pdf_metadata: Option<PdfMetadata>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub document_parts: Vec<DocumentPartMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parser_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worksheets: Vec<WorksheetMetadata>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presentation_slides: Vec<PresentationSlideMetadata>,
}
