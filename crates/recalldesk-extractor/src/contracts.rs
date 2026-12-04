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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SourceLocation {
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
}
