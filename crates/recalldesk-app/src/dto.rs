use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    pub code: &'static str,
    pub message: &'static str,
}
pub type Result<T> = std::result::Result<T, AppError>;
impl AppError {
    pub fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }
    pub fn busy() -> Self {
        Self::new(
            "busy",
            "The database worker is busy. Wait for the scan or cancel it.",
        )
    }
    pub fn worker() -> Self {
        Self::new(
            "worker_unavailable",
            "The prototype worker is unavailable. Restart RecallDesk.",
        )
    }
}
impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for AppError {}
impl From<recalldesk_database::Error> for AppError {
    fn from(error: recalldesk_database::Error) -> Self {
        use recalldesk_database::Error;
        match error {
            Error::Cancelled => Self::new("cancelled", "The operation was cancelled."),
            Error::UnauthorizedRoot => Self::new(
                "unauthorized",
                "The selected folder is unavailable or no longer authorized.",
            ),
            Error::Io(_) => Self::new(
                "filesystem",
                "The selected location could not be accessed safely.",
            ),
            Error::InvalidInput(_) | Error::InvalidTransition => Self::new(
                "invalid_operation",
                "This operation is not valid for the current prototype state.",
            ),
            Error::ResourceLimit(_) => Self::new(
                "resource_limit",
                "The operation reached a configured resource limit.",
            ),
            _ => Self::new(
                "database",
                "The metadata operation failed. Committed observations may remain; reset the prototype if needed.",
            ),
        }
    }
}
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanDto {
    pub state: String,
    pub root_id: Option<i64>,
    pub discovered: u64,
    pub committed: u64,
    pub skipped: u64,
    pub errors: u64,
    pub directories: u64,
    pub elapsed_ms: f64,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootDto {
    pub id: i64,
    pub display_path: String,
    pub enabled: bool,
    pub synthetic: bool,
    pub last_scan: Option<ScanDto>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub ready: bool,
    pub generation: u64,
    pub storage: &'static str,
    pub roots: Vec<RootDto>,
    pub records: u64,
    pub scan: ScanDto,
    pub demo_loaded: bool,
    pub error: Option<AppError>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            ready: false,
            generation: 0,
            storage: "Session-only memory · SQLite temporary work stays in RAM",
            roots: Vec::new(),
            records: 0,
            scan: ScanDto {
                state: "idle".into(),
                ..ScanDto::default()
            },
            demo_loaded: false,
            error: None,
        }
    }
}
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchInput {
    pub request_id: u64,
    pub generation: u64,
    #[serde(default)]
    pub mode: SearchMode,
    pub text: String,
    pub category: String,
    pub extension: String,
    pub size: String,
    pub modified: String,
    pub root_id: Option<i64>,
    pub sort: String,
    pub limit: usize,
    pub offset: usize,
    pub fuzzy: bool,
    pub utc_offset_seconds: i32,
}
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SearchMode {
    #[default]
    Filename,
    Content,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentHighlightDto {
    pub start_char: usize,
    pub end_char: usize,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentLocationDto {
    pub location: recalldesk_extractor::SourceLocation,
    pub summary: String,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentCitationDto {
    pub snippet: String,
    pub highlights: Vec<ContentHighlightDto>,
    pub location: ContentLocationDto,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentPresentationDto {
    pub state: String,
    pub warning_summary: String,
    pub citations: Vec<ContentCitationDto>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDto {
    pub id: String,
    pub filename: String,
    pub display_path: String,
    pub parent: String,
    pub extension: Option<String>,
    pub size: u64,
    pub created_ms: Option<f64>,
    pub modified_ms: Option<f64>,
    pub observed_ms: Option<i64>,
    pub root_id: i64,
    pub root_display_path: String,
    pub reason: String,
    pub freshness: &'static str,
    pub synthetic: bool,
    pub content: Option<ContentPresentationDto>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageDto {
    pub request_id: u64,
    pub generation: u64,
    pub mode: SearchMode,
    pub results: Vec<FileDto>,
    pub state: String,
    pub limits: Vec<String>,
    pub candidates: usize,
    pub has_more: bool,
    pub backend_ms: f64,
}
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum Reply {
    Status(Snapshot),
    Page(PageDto),
    Metadata(FileDto),
}
