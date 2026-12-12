//! Synthetic-only content index foundation. No original file is opened here.
use crate::{Database, Error, Result};
use recalldesk_indexer::CancellationToken;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentState {
    Completed,
    Partial,
}
impl ContentState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Partial => "partial",
        }
    }
    fn parse(s: &str) -> Result<Self> {
        match s {
            "completed" => Ok(Self::Completed),
            "partial" => Ok(Self::Partial),
            _ => Err(Error::InvalidInput("invalid content state")),
        }
    }
}

/// Version 1 stores the exact validated extractor location and its referenced
/// shared metadata in `location_data`. The discriminator is checked here; the
/// extractor adapter in M5.C must validate and encode that payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocationKind {
    Line,
    LineRange,
    ByteRange,
    Page,
    Paragraph,
    Heading,
    TableParagraph,
    DocumentPart,
    SpreadsheetCell,
    PresentationText,
    PresentationTableCell,
    Section,
    Sheet,
    Cell,
    Slide,
}
impl LocationKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::LineRange => "line_range",
            Self::ByteRange => "byte_range",
            Self::Page => "page",
            Self::Paragraph => "paragraph",
            Self::Heading => "heading",
            Self::TableParagraph => "table_paragraph",
            Self::DocumentPart => "document_part",
            Self::SpreadsheetCell => "spreadsheet_cell",
            Self::PresentationText => "presentation_text",
            Self::PresentationTableCell => "presentation_table_cell",
            Self::Section => "section",
            Self::Sheet => "sheet",
            Self::Cell => "cell",
            Self::Slide => "slide",
        }
    }
    fn parse(s: &str) -> Result<Self> {
        match s {
            "line" => Ok(Self::Line),
            "line_range" => Ok(Self::LineRange),
            "byte_range" => Ok(Self::ByteRange),
            "page" => Ok(Self::Page),
            "paragraph" => Ok(Self::Paragraph),
            "heading" => Ok(Self::Heading),
            "table_paragraph" => Ok(Self::TableParagraph),
            "document_part" => Ok(Self::DocumentPart),
            "spreadsheet_cell" => Ok(Self::SpreadsheetCell),
            "presentation_text" => Ok(Self::PresentationText),
            "presentation_table_cell" => Ok(Self::PresentationTableCell),
            "section" => Ok(Self::Section),
            "sheet" => Ok(Self::Sheet),
            "cell" => Ok(Self::Cell),
            "slide" => Ok(Self::Slide),
            _ => Err(Error::InvalidInput("invalid content location kind")),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ContentSegment {
    pub text: String,
    pub location_kind: LocationKind,
    /// Bounded, versioned representation of the typed location plus shared metadata.
    pub location_data: Vec<u8>,
}
#[derive(Debug, Clone)]
pub struct ContentSource {
    pub file_id: i64,
    pub root_id: i64,
    pub session_id: i64,
    pub observation_id: u64,
    pub source_size: u64,
    pub modified: Option<(i64, u32)>,
    pub state: ContentState,
    pub parser_identity: String,
    pub warning_summary: String,
    pub segments: Vec<ContentSegment>,
}
/// Database-issued, process-local publication claim. Its private fields bind a
/// job to one enabled membership and one observed native-path identity.
#[derive(Debug, Clone)]
pub struct SyntheticContentObservation {
    file_id: i64,
    root_id: i64,
    session_id: i64,
    generation: u64,
    source_size: u64,
    modified: Option<(i64, u32)>,
    native_path: Vec<u8>,
}
impl SyntheticContentObservation {
    pub fn file_id(&self) -> i64 {
        self.file_id
    }
    pub fn root_id(&self) -> i64 {
        self.root_id
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn source_size(&self) -> u64 {
        self.source_size
    }
    pub fn modified(&self) -> Option<(i64, u32)> {
        self.modified
    }
}
pub struct SyntheticContentPublication<'a> {
    pub observation: &'a SyntheticContentObservation,
    pub state: ContentState,
    pub parser_identity: &'a str,
    pub warning_summary: &'a str,
}
pub struct BorrowedContentSegment<'a> {
    pub text: &'a str,
    pub location_kind: LocationKind,
    pub location_data: Vec<u8>,
}
#[derive(Debug, Clone, Copy)]
pub struct ContentLimits {
    pub max_segments: usize,
    pub max_text_bytes: usize,
    pub max_segment_bytes: usize,
    pub max_location_bytes: usize,
    pub max_location_total_bytes: usize,
    pub max_hits: usize,
    pub max_vm_steps: u64,
}
impl Default for ContentLimits {
    fn default() -> Self {
        Self {
            max_segments: 4096,
            max_text_bytes: 32 * 1024 * 1024,
            max_segment_bytes: 256 * 1024,
            max_location_bytes: 16 * 1024,
            max_location_total_bytes: 8 * 1024 * 1024,
            max_hits: 100,
            max_vm_steps: 5_000_000,
        }
    }
}
impl ContentLimits {
    fn validate(self) -> Result<()> {
        if !(1..=4096).contains(&self.max_segments)
            || !(1..=32 * 1024 * 1024).contains(&self.max_text_bytes)
            || !(1..=256 * 1024).contains(&self.max_segment_bytes)
            || !(1..=16 * 1024).contains(&self.max_location_bytes)
            || !(1..=8 * 1024 * 1024).contains(&self.max_location_total_bytes)
            || !(1..=500).contains(&self.max_hits)
            || !(1_000..=100_000_000).contains(&self.max_vm_steps)
        {
            return Err(Error::InvalidInput("invalid content limits"));
        }
        Ok(())
    }
}
#[derive(Debug, Clone)]
pub struct ContentHit {
    pub file_id: i64,
    pub root_id: i64,
    pub session_id: i64,
    pub observation_id: u64,
    pub state: ContentState,
    pub segment_id: i64,
    pub ordinal: u32,
    pub location_kind: LocationKind,
    pub location_data: Vec<u8>,
    pub snippet: String,
    pub rank: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentQueryPart {
    Term(String),
    Phrase(String),
}

#[derive(Debug, Clone, Default)]
pub struct ContentSearchFilters {
    pub root_ids: Vec<i64>,
    pub extensions: Vec<String>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub state: Option<ContentState>,
    pub hidden: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct ContentSearchRequest {
    pub parts: Vec<ContentQueryPart>,
    pub filters: ContentSearchFilters,
    pub limit: usize,
    pub offset: usize,
    pub max_sources: usize,
    pub max_citations_per_source: usize,
    pub max_snippet_bytes: usize,
    pub max_vm_steps: u64,
}

#[derive(Debug, Clone)]
pub struct ContentSearchCitation {
    pub segment_id: i64,
    pub ordinal: u32,
    pub location_kind: LocationKind,
    pub location_data: Vec<u8>,
    pub snippet: String,
    pub highlights: Vec<ContentHighlight>,
    pub rank: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentHighlight {
    pub start_char: usize,
    pub end_char: usize,
}

#[derive(Debug, Clone)]
pub struct ContentSearchSource {
    pub source_id: i64,
    pub file_id: i64,
    pub root_id: i64,
    pub session_id: i64,
    pub observation_id: u64,
    pub state: ContentState,
    pub parser_identity: String,
    pub warning_summary: String,
    pub display_filename: String,
    pub display_path: String,
    pub root_display_path: String,
    pub extension: Option<String>,
    pub size: u64,
    pub created: Option<(i64, u32)>,
    pub modified: Option<(i64, u32)>,
    /// FTS5 BM25 value. Lower (more negative) values rank higher.
    pub rank: f64,
    pub citations: Vec<ContentSearchCitation>,
}

#[derive(Debug, Default)]
pub struct ContentSearchBatch {
    pub sources: Vec<ContentSearchSource>,
    pub has_more: bool,
    pub source_limited: bool,
    pub work_limited: bool,
    pub cancelled: bool,
    pub vm_steps_estimate: u64,
}

pub(crate) fn check_integrity(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO content_segments_fts(content_segments_fts,rank) VALUES('integrity-check',1)",
        [],
    )
    .map_err(|_| Error::Security("content index integrity check failed"))?;
    Ok(())
}

pub(crate) fn content_sql(error: rusqlite::Error) -> Error {
    match &error {
        rusqlite::Error::SqliteFailure(inner, _) if inner.code == rusqlite::ErrorCode::DiskFull => {
            Error::ResourceLimit("content database pages")
        }
        _ => Error::Sqlite(error),
    }
}

struct ResetProgress<'a>(&'a mut Connection);
type ObservedSourceRow = (Vec<u8>, i64, Option<i64>, Option<i64>, i64);

fn bind(values: &mut Vec<Value>, value: impl Into<Value>) -> String {
    values.push(value.into());
    format!("?{}", values.len())
}

fn validate_content_search(request: &ContentSearchRequest) -> Result<String> {
    if request.parts.is_empty()
        || request.parts.len() > 32
        || request.limit == 0
        || request.limit > 100
        || request.offset > 10_000
        || request.max_sources == 0
        || request.max_sources > 5_000
        || request.offset > request.max_sources
        || !(1..=5).contains(&request.max_citations_per_source)
        || !(32..=1024).contains(&request.max_snippet_bytes)
        || !(1_000..=100_000_000).contains(&request.max_vm_steps)
        || request
            .filters
            .min_size
            .zip(request.filters.max_size)
            .is_some_and(|(min, max)| min > max)
        || request
            .filters
            .min_size
            .into_iter()
            .chain(request.filters.max_size)
            .any(|size| size > i64::MAX as u64)
        || request.filters.root_ids.len() > 32
        || request.filters.root_ids.iter().any(|id| *id <= 0)
        || request.filters.extensions.len() > 32
    {
        return Err(Error::InvalidInput(
            "invalid content search limits or filters",
        ));
    }

    let mut total_bytes = 0usize;
    let mut expressions = Vec::with_capacity(request.parts.len());
    for part in &request.parts {
        let text = match part {
            ContentQueryPart::Term(text) => {
                if text.chars().any(char::is_whitespace) {
                    return Err(Error::InvalidInput("content term must be one token"));
                }
                text
            }
            ContentQueryPart::Phrase(text) => text,
        };
        total_bytes = total_bytes
            .checked_add(text.len())
            .ok_or(Error::ResourceLimit("content query bytes"))?;
        if text.is_empty()
            || text.len() > 16_384
            || text.chars().any(char::is_control)
            || !text.chars().any(char::is_alphanumeric)
        {
            return Err(Error::InvalidInput("invalid content query term"));
        }
        expressions.push(format!("\"{}\"", text.replace('"', "\"\"")));
    }
    if total_bytes > 16_384 {
        return Err(Error::ResourceLimit("content query bytes"));
    }
    if request.filters.extensions.iter().any(|extension| {
        extension.is_empty()
            || extension.len() > 255
            || extension
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    }) {
        return Err(Error::InvalidInput("invalid content extension filter"));
    }
    Ok(expressions.join(" AND "))
}

fn content_filter_sql(filters: &ContentSearchFilters, values: &mut Vec<Value>) -> String {
    let mut sql = String::new();
    if !filters.root_ids.is_empty() {
        let ids = filters
            .root_ids
            .iter()
            .map(|id| bind(values, *id))
            .collect::<Vec<_>>()
            .join(",");
        sql.push_str(&format!(" AND s.root_id IN ({ids})"));
    }
    if !filters.extensions.is_empty() {
        let mut comparisons = Vec::with_capacity(filters.extensions.len());
        for extension in &filters.extensions {
            let value = format!(".{}", extension.trim_start_matches('.').to_lowercase());
            let placeholder = bind(values, value);
            comparisons.push(format!(
                "substr(f.search_filename,-length({placeholder}))={placeholder}"
            ));
        }
        sql.push_str(&format!(
            " AND f.extension IS NOT NULL AND ({})",
            comparisons.join(" OR ")
        ));
    }
    if let Some(size) = filters.min_size {
        let placeholder = bind(values, size as i64);
        sql.push_str(&format!(" AND f.size>={placeholder}"));
    }
    if let Some(size) = filters.max_size {
        let placeholder = bind(values, size as i64);
        sql.push_str(&format!(" AND f.size<={placeholder}"));
    }
    if let Some(state) = filters.state {
        let placeholder = bind(values, state.as_str().to_owned());
        sql.push_str(&format!(" AND s.state={placeholder}"));
    }
    if let Some(hidden) = filters.hidden {
        let placeholder = bind(values, i64::from(hidden));
        sql.push_str(&format!(" AND f.hidden={placeholder}"));
    }
    sql
}

fn authorized_content_from() -> &'static str {
    " FROM content_segments_fts JOIN content_segments g ON g.id=content_segments_fts.rowid JOIN content_sources s ON s.id=g.source_id JOIN files f ON f.id=s.file_id JOIN memberships m ON m.root_id=s.root_id AND m.file_id=s.file_id AND m.last_session_id=s.session_id JOIN roots r ON r.id=m.root_id AND r.enabled=1 JOIN content_claims c ON c.file_id=s.file_id AND c.generation=s.observation_id WHERE content_segments_fts MATCH ? AND f.size=s.source_size AND f.modified_s IS s.modified_s AND f.modified_ns IS s.modified_ns"
}

fn bounded_snippet(snippet: &str, max_bytes: usize) -> String {
    if snippet.len() <= max_bytes {
        return snippet.to_owned();
    }
    let mut end = max_bytes;
    while !snippet.is_char_boundary(end) {
        end -= 1;
    }
    snippet[..end].to_owned()
}

fn snippet_highlights(snippet: &str, marked: &str) -> Vec<ContentHighlight> {
    const START: &str = "[[RDH]]";
    const END: &str = "[[/RDH]]";
    if snippet.contains(START) || snippet.contains(END) {
        return Vec::new();
    }

    let mut rendered = String::with_capacity(marked.len());
    let mut byte_ranges = Vec::new();
    let mut cursor = 0;
    let mut open = None;
    loop {
        let next_start = marked[cursor..]
            .find(START)
            .map(|offset| (cursor + offset, true));
        let next_end = marked[cursor..]
            .find(END)
            .map(|offset| (cursor + offset, false));
        let next = match (next_start, next_end) {
            (Some(start), Some(end)) => Some(if start.0 < end.0 { start } else { end }),
            (Some(start), None) => Some(start),
            (None, Some(end)) => Some(end),
            (None, None) => None,
        };
        let Some((position, is_start)) = next else {
            rendered.push_str(&marked[cursor..]);
            break;
        };
        rendered.push_str(&marked[cursor..position]);
        if is_start {
            if open.is_some() {
                return Vec::new();
            }
            cursor = position + START.len();
            open = Some(rendered.len());
        } else {
            let Some(start) = open.take() else {
                return Vec::new();
            };
            if start == rendered.len() {
                return Vec::new();
            }
            byte_ranges.push((start, rendered.len()));
            if byte_ranges.len() > 32 {
                return Vec::new();
            }
            cursor = position + END.len();
        }
    }
    if open.is_some() || rendered != snippet {
        return Vec::new();
    }

    byte_ranges
        .into_iter()
        .map(|(start, end)| ContentHighlight {
            start_char: snippet[..start].chars().count(),
            end_char: snippet[..end].chars().count(),
        })
        .collect()
}

impl Drop for ResetProgress<'_> {
    fn drop(&mut self) {
        let _ = self.0.progress_handler(0, None::<fn() -> bool>);
    }
}

impl Database {
    /// Rebuilds the synthetic in-memory FTS index from its authoritative segment table.
    /// The caller supplies a VM-step budget; the database page cap remains in force.
    pub fn recover_synthetic_content_index(
        &mut self,
        max_vm_steps: u64,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if !self.synthetic_content {
            return Err(Error::Security(
                "persistent content index recovery is disabled",
            ));
        }
        if !(1_000..=100_000_000).contains(&max_vm_steps) {
            return Err(Error::InvalidInput("invalid content recovery work limit"));
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }

        let steps = Arc::new(AtomicU64::new(0));
        let work = steps.clone();
        let token = cancel.clone();
        self.conn.progress_handler(
            1_000,
            Some(move || {
                token.is_cancelled() || work.fetch_add(1_000, Ordering::Relaxed) >= max_vm_steps
            }),
        )?;
        let reset = ResetProgress(&mut self.conn);
        let recovery = (|| -> Result<()> {
            let tx = reset.0.transaction()?;
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            tx.execute(
                "INSERT INTO content_segments_fts(content_segments_fts) VALUES('rebuild')",
                [],
            )
            .map_err(content_sql)?;
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            check_integrity(&tx)?;
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            tx.commit().map_err(content_sql)?;
            Ok(())
        })();
        drop(reset);
        match recovery {
            Err(Error::Sqlite(rusqlite::Error::SqliteFailure(error, _)))
                if error.code == rusqlite::ErrorCode::OperationInterrupted =>
            {
                if cancel.is_cancelled() {
                    Err(Error::Cancelled)
                } else {
                    Err(Error::ResourceLimit("content index recovery work"))
                }
            }
            result => result,
        }
    }

    /// Issues a newer claim for a synthetic job. Older claims cannot publish.
    pub fn claim_synthetic_content(
        &mut self,
        file_id: i64,
        root_id: i64,
    ) -> Result<SyntheticContentObservation> {
        if !self.synthetic_content {
            return Err(Error::Security("persistent content indexing is disabled"));
        }
        let tx = self.conn.transaction()?;
        let row:Option<ObservedSourceRow>=tx.query_row(
            "SELECT f.path,f.size,f.modified_s,f.modified_ns,m.last_session_id FROM files f JOIN memberships m ON m.file_id=f.id AND m.root_id=?2 JOIN roots r ON r.id=m.root_id AND r.enabled=1 WHERE f.id=?1",
            params![file_id,root_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
        let (native_path, size, modified_s, modified_ns, session_id) =
            row.ok_or(Error::UnauthorizedRoot)?;
        let source_size = u64::try_from(size).map_err(|_| Error::NumericRange)?;
        let modified = match (modified_s, modified_ns) {
            (Some(s), Some(ns)) => Some((s, u32::try_from(ns).map_err(|_| Error::NumericRange)?)),
            (None, None) => None,
            _ => return Err(Error::InvalidInput("invalid observed timestamp")),
        };
        tx.execute("INSERT INTO content_claims(file_id,generation) VALUES(?1,0) ON CONFLICT(file_id) DO NOTHING",[file_id])?;
        if tx.execute("UPDATE content_claims SET generation=generation+1 WHERE file_id=?1 AND generation<9223372036854775807",[file_id])? != 1 { return Err(Error::NumericRange); }
        crate::semantic_events::invalidate_file(&tx, file_id)?;
        let generation: i64 = tx.query_row(
            "SELECT generation FROM content_claims WHERE file_id=?1",
            [file_id],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(SyntheticContentObservation {
            file_id,
            root_id,
            session_id,
            generation: u64::try_from(generation).map_err(|_| Error::NumericRange)?,
            source_size,
            modified,
            native_path,
        })
    }

    /// Streams borrowed validated text into one atomic synthetic publication.
    /// The callback owns only one bounded location payload at a time.
    pub fn publish_synthetic_content<'a, F>(
        &mut self,
        publication: SyntheticContentPublication<'_>,
        segment_count: usize,
        limits: ContentLimits,
        cancel: &CancellationToken,
        mut segment: F,
    ) -> Result<()>
    where
        F: FnMut(usize) -> Result<BorrowedContentSegment<'a>>,
    {
        if !self.synthetic_content {
            return Err(Error::Security("persistent content indexing is disabled"));
        }
        limits.validate()?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if segment_count > limits.max_segments {
            return Err(Error::ResourceLimit("content segment count"));
        }
        if publication.parser_identity.is_empty()
            || publication.parser_identity.len() > 256
            || publication.warning_summary.len() > 4096
        {
            return Err(Error::InvalidInput("invalid content publication"));
        }
        let obs = publication.observation;
        let generation = i64::try_from(obs.generation).map_err(|_| Error::NumericRange)?;
        let source_size = i64::try_from(obs.source_size).map_err(|_| Error::NumericRange)?;
        let modified_s = obs.modified.map(|(s, _)| s);
        let modified_ns = obs.modified.map(|(_, ns)| i64::from(ns));
        let tx = self.conn.transaction()?;
        let eligible:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM files f JOIN memberships m ON m.file_id=f.id AND m.root_id=?2 AND m.last_session_id=?3 JOIN roots r ON r.id=m.root_id AND r.enabled=1 JOIN content_claims c ON c.file_id=f.id AND c.generation=?4 WHERE f.id=?1 AND f.path=?5 AND f.size=?6 AND f.modified_s IS ?7 AND f.modified_ns IS ?8)",params![obs.file_id,obs.root_id,obs.session_id,generation,obs.native_path,source_size,modified_s,modified_ns],|r|r.get(0))?;
        if !eligible {
            return Err(Error::UnauthorizedRoot);
        }
        crate::semantic_events::invalidate_file(&tx, obs.file_id)?;
        tx.execute(
            "DELETE FROM content_sources WHERE file_id=?1",
            [obs.file_id],
        )
        .map_err(content_sql)?;
        tx.execute("INSERT INTO content_sources(file_id,root_id,session_id,observation_id,source_size,modified_s,modified_ns,state,parser_identity,warning_summary) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![obs.file_id,obs.root_id,obs.session_id,generation,source_size,modified_s,modified_ns,publication.state.as_str(),publication.parser_identity,publication.warning_summary]).map_err(content_sql)?;
        let source_id = tx.last_insert_rowid();
        let mut total = 0usize;
        let mut location_total = 0usize;
        {
            let mut insert=tx.prepare("INSERT INTO content_segments(source_id,ordinal,text,location_kind,location_data,location_version) VALUES(?1,?2,?3,?4,?5,1)").map_err(content_sql)?;
            for ordinal in 0..segment_count {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let item = segment(ordinal)?;
                total = total
                    .checked_add(item.text.len())
                    .ok_or(Error::ResourceLimit("content text bytes"))?;
                location_total = location_total
                    .checked_add(item.location_data.len())
                    .ok_or(Error::ResourceLimit("content location bytes"))?;
                if item.text.len() > limits.max_segment_bytes
                    || total > limits.max_text_bytes
                    || item.location_data.is_empty()
                    || item.location_data.len() > limits.max_location_bytes
                    || location_total > limits.max_location_total_bytes
                {
                    return Err(Error::ResourceLimit("content segment bytes"));
                }
                insert
                    .execute(params![
                        source_id,
                        i64::try_from(ordinal).map_err(|_| Error::NumericRange)?,
                        item.text,
                        item.location_kind.as_str(),
                        item.location_data
                    ])
                    .map_err(content_sql)?;
            }
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        tx.commit().map_err(content_sql)?;
        Ok(())
    }
    /// Publishes one synthetic source revision and its FTS entries atomically.
    pub fn replace_synthetic_content(
        &mut self,
        source: &ContentSource,
        limits: ContentLimits,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if !self.synthetic_content {
            return Err(Error::Security("persistent content indexing is disabled"));
        }
        limits.validate()?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if source.file_id <= 0
            || source.root_id <= 0
            || source.session_id <= 0
            || source.parser_identity.is_empty()
            || source.parser_identity.len() > 256
            || source.warning_summary.len() > 4096
        {
            return Err(Error::InvalidInput("invalid content source"));
        }
        if source.segments.len() > limits.max_segments {
            return Err(Error::ResourceLimit("content segment count"));
        }
        let mut total = 0usize;
        let mut location_total = 0usize;
        for segment in &source.segments {
            total = total
                .checked_add(segment.text.len())
                .ok_or(Error::ResourceLimit("content text bytes"))?;
            location_total = location_total
                .checked_add(segment.location_data.len())
                .ok_or(Error::ResourceLimit("content location bytes"))?;
            if segment.text.len() > limits.max_segment_bytes
                || total > limits.max_text_bytes
                || segment.location_data.is_empty()
                || segment.location_data.len() > limits.max_location_bytes
                || location_total > limits.max_location_total_bytes
            {
                return Err(Error::ResourceLimit("content segment bytes"));
            }
        }
        let observation_id =
            i64::try_from(source.observation_id).map_err(|_| Error::NumericRange)?;
        let source_size = i64::try_from(source.source_size).map_err(|_| Error::NumericRange)?;
        let modified_ns = source.modified.map(|(_, ns)| i64::from(ns));
        let modified_s = source.modified.map(|(s, _)| s);
        let tx = self.conn.transaction()?;
        let current: Option<(i64, Option<i64>, Option<i64>)> = tx.query_row(
            "SELECT f.size,f.modified_s,f.modified_ns FROM files f JOIN memberships m ON m.file_id=f.id AND m.root_id=?2 JOIN roots r ON r.id=m.root_id AND r.enabled=1 JOIN content_claims c ON c.file_id=f.id AND c.generation=?4 WHERE f.id=?1 AND m.last_session_id=?3",
            params![source.file_id, source.root_id, source.session_id, observation_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional()?;
        if current != Some((source_size, modified_s, modified_ns)) {
            return Err(Error::UnauthorizedRoot);
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        crate::semantic_events::invalidate_file(&tx, source.file_id)?;
        tx.execute(
            "DELETE FROM content_sources WHERE file_id=?1",
            [source.file_id],
        )
        .map_err(content_sql)?;
        tx.execute("INSERT INTO content_sources(file_id,root_id,session_id,observation_id,source_size,modified_s,modified_ns,state,parser_identity,warning_summary) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)", params![source.file_id,source.root_id,source.session_id,observation_id,source_size,modified_s,modified_ns,source.state.as_str(),source.parser_identity,source.warning_summary]).map_err(content_sql)?;
        let source_id = tx.last_insert_rowid();
        {
            let mut statement = tx.prepare("INSERT INTO content_segments(source_id,ordinal,text,location_kind,location_data,location_version) VALUES(?1,?2,?3,?4,?5,1)").map_err(content_sql)?;
            for (ordinal, segment) in source.segments.iter().enumerate() {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                statement
                    .execute(params![
                        source_id,
                        i64::try_from(ordinal).map_err(|_| Error::NumericRange)?,
                        segment.text,
                        segment.location_kind.as_str(),
                        segment.location_data
                    ])
                    .map_err(content_sql)?;
            }
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        tx.commit().map_err(content_sql)?;
        Ok(())
    }

    pub fn delete_synthetic_content(&mut self, file_id: i64) -> Result<()> {
        if !self.synthetic_content {
            return Err(Error::Security("persistent content indexing is disabled"));
        }
        let tx = self.conn.transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM content_sources WHERE file_id=?1)",
            [file_id],
            |r| r.get(0),
        )?;
        if exists {
            crate::semantic_events::invalidate_file(&tx, file_id)?;
        }
        tx.execute("DELETE FROM content_sources WHERE file_id=?1", [file_id])
            .map_err(content_sql)?;
        tx.commit().map_err(content_sql)?;
        Ok(())
    }

    /// Bounded segment hits. This is a foundation query, not source-level M5.D ranking.
    pub fn search_synthetic_content(
        &mut self,
        term: &str,
        limits: ContentLimits,
        cancel: &CancellationToken,
    ) -> Result<(Vec<ContentHit>, bool)> {
        if !self.synthetic_content {
            return Err(Error::Security("persistent content search is disabled"));
        }
        limits.validate()?;
        if term.is_empty() || term.len() > 4096 || term.chars().any(|c| c.is_control()) {
            return Err(Error::InvalidInput("invalid content term"));
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let match_term = format!("\"{}\"", term.replace('"', "\"\""));
        let steps = Arc::new(AtomicU64::new(0));
        let work = steps.clone();
        let token = cancel.clone();
        let budget = limits.max_vm_steps;
        self.conn.progress_handler(
            1000,
            Some(move || token.is_cancelled() || work.fetch_add(1000, Ordering::Relaxed) >= budget),
        )?;
        let reset = ResetProgress(&mut self.conn);
        let query_result = (|| -> Result<(Vec<ContentHit>, bool)> {
            let mut statement = reset.0.prepare("SELECT s.file_id,s.root_id,s.session_id,s.observation_id,s.state,g.id,g.ordinal,g.location_kind,g.location_data,substr(g.text,1,256),ft.rank FROM content_segments_fts ft JOIN content_segments g ON g.id=ft.rowid JOIN content_sources s ON s.id=g.source_id JOIN files f ON f.id=s.file_id JOIN memberships m ON m.root_id=s.root_id AND m.file_id=s.file_id AND m.last_session_id=s.session_id JOIN roots r ON r.id=m.root_id AND r.enabled=1 JOIN content_claims c ON c.file_id=s.file_id AND c.generation=s.observation_id WHERE content_segments_fts MATCH ?1 AND f.size=s.source_size AND f.modified_s IS s.modified_s AND f.modified_ns IS s.modified_ns ORDER BY ft.rank,s.file_id,g.ordinal LIMIT ?2")?;
            let mut rows = statement.query(params![
                match_term,
                i64::try_from(limits.max_hits + 1).map_err(|_| Error::NumericRange)?
            ])?;
            let mut hits = Vec::new();
            while let Some(row) = rows.next()? {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                if hits.len() == limits.max_hits {
                    return Ok((hits, true));
                }
                let observation_id: i64 = row.get(3)?;
                let ordinal: i64 = row.get(6)?;
                hits.push(ContentHit {
                    file_id: row.get(0)?,
                    root_id: row.get(1)?,
                    session_id: row.get(2)?,
                    observation_id: u64::try_from(observation_id)
                        .map_err(|_| Error::NumericRange)?,
                    state: ContentState::parse(&row.get::<_, String>(4)?)?,
                    segment_id: row.get(5)?,
                    ordinal: u32::try_from(ordinal).map_err(|_| Error::NumericRange)?,
                    location_kind: LocationKind::parse(&row.get::<_, String>(7)?)?,
                    location_data: row.get(8)?,
                    snippet: row.get(9)?,
                    rank: row.get(10)?,
                });
            }
            Ok((hits, false))
        })();
        drop(reset);
        match query_result {
            Err(Error::Sqlite(rusqlite::Error::SqliteFailure(error, _)))
                if error.code == rusqlite::ErrorCode::OperationInterrupted =>
            {
                if cancel.is_cancelled() {
                    Err(Error::Cancelled)
                } else {
                    Err(Error::ResourceLimit("content query work"))
                }
            }
            result => result,
        }
    }

    /// Returns authorized, source-grouped BM25 results for a synthetic database.
    /// FTS input is compiled from typed terms/phrases and all values are bound.
    pub fn search_synthetic_content_sources(
        &mut self,
        request: &ContentSearchRequest,
        cancel: &CancellationToken,
    ) -> Result<ContentSearchBatch> {
        if !self.synthetic_content {
            return Err(Error::Security("persistent content search is disabled"));
        }
        let match_query = validate_content_search(request)?;
        if cancel.is_cancelled() {
            return Ok(ContentSearchBatch {
                cancelled: true,
                ..ContentSearchBatch::default()
            });
        }

        let steps = Arc::new(AtomicU64::new(0));
        let work = steps.clone();
        let token = cancel.clone();
        let budget = request.max_vm_steps;
        self.conn.progress_handler(
            1000,
            Some(move || token.is_cancelled() || work.fetch_add(1000, Ordering::Relaxed) >= budget),
        )?;
        let reset = ResetProgress(&mut self.conn);
        let transaction = reset.0.unchecked_transaction()?;
        let query_result = (|| -> Result<ContentSearchBatch> {
            let mut values = vec![Value::Text(match_query.clone())];
            let filters = content_filter_sql(&request.filters, &mut values);
            let source_sql = format!(
                "SELECT s.id,s.file_id,s.root_id,s.session_id,s.observation_id,s.state,s.parser_identity,s.warning_summary,f.display_filename,f.display_path,r.display_path,f.extension,f.size,f.created_s,f.created_ns,f.modified_s,f.modified_ns,bm25(content_segments_fts) AS rank{}{} ORDER BY rank ASC,s.file_id ASC,s.id ASC,g.ordinal ASC,g.id ASC",
                authorized_content_from(),
                filters
            );
            let mut statement = transaction.prepare(&source_sql)?;
            let mut rows = statement.query(params_from_iter(values.iter()))?;
            let mut ranked_sources = Vec::with_capacity(request.max_sources.saturating_add(1));
            let mut seen_sources = HashSet::with_capacity(request.max_sources.saturating_add(1));
            while let Some(row) = rows.next()? {
                if cancel.is_cancelled() {
                    return Ok(ContentSearchBatch {
                        cancelled: true,
                        ..ContentSearchBatch::default()
                    });
                }
                let source_id: i64 = row.get(0)?;
                if !seen_sources.insert(source_id) {
                    continue;
                }
                let extension: Option<Vec<u8>> = row.get(11)?;
                let extension = extension
                    .as_deref()
                    .map(crate::decode_native_path)
                    .transpose()?
                    .map(|path| path.to_string_lossy().trim_start_matches('.').to_owned());
                ranked_sources.push(ContentSearchSource {
                    source_id,
                    file_id: row.get(1)?,
                    root_id: row.get(2)?,
                    session_id: row.get(3)?,
                    observation_id: u64::try_from(row.get::<_, i64>(4)?)
                        .map_err(|_| Error::NumericRange)?,
                    state: ContentState::parse(&row.get::<_, String>(5)?)?,
                    parser_identity: row.get(6)?,
                    warning_summary: row.get(7)?,
                    display_filename: row.get(8)?,
                    display_path: row.get(9)?,
                    root_display_path: row.get(10)?,
                    extension,
                    size: u64::try_from(row.get::<_, i64>(12)?).map_err(|_| Error::NumericRange)?,
                    created: crate::database::decode_timestamp(row.get(13)?, row.get(14)?)?,
                    modified: crate::database::decode_timestamp(row.get(15)?, row.get(16)?)?,
                    rank: row.get(17)?,
                    citations: Vec::new(),
                });
                if ranked_sources.len() > request.max_sources {
                    break;
                }
            }
            drop(rows);
            drop(statement);

            let source_limited = ranked_sources.len() > request.max_sources;
            ranked_sources.truncate(request.max_sources);
            let has_more = source_limited
                || ranked_sources.len() > request.offset.saturating_add(request.limit);
            let mut sources: Vec<_> = ranked_sources
                .into_iter()
                .skip(request.offset)
                .take(request.limit)
                .collect();
            if sources.is_empty() || cancel.is_cancelled() {
                return Ok(ContentSearchBatch {
                    sources: Vec::new(),
                    has_more,
                    source_limited,
                    cancelled: cancel.is_cancelled(),
                    ..ContentSearchBatch::default()
                });
            }

            let mut citation_values = vec![Value::Text(match_query)];
            let citation_filters = content_filter_sql(&request.filters, &mut citation_values);
            let ids = sources
                .iter()
                .map(|source| bind(&mut citation_values, source.source_id))
                .collect::<Vec<_>>()
                .join(",");
            let citation_sql = format!(
                "SELECT s.id AS source_id,s.file_id,g.id AS segment_id,g.ordinal,g.location_kind,g.location_data,snippet(content_segments_fts,0,'[[RDH]]','[[/RDH]]',' … ',16) AS marked_snippet,snippet(content_segments_fts,0,'','',' … ',16) AS snippet,bm25(content_segments_fts) AS rank{}{} AND s.id IN ({ids}) ORDER BY s.id,rank,g.ordinal,g.id",
                authorized_content_from(),
                citation_filters
            );
            let mut statement = transaction.prepare(&citation_sql)?;
            let mut rows = statement.query(params_from_iter(citation_values.iter()))?;
            let source_indices: HashMap<_, _> = sources
                .iter()
                .enumerate()
                .map(|(index, source)| (source.source_id, index))
                .collect();
            let last_source_id = sources
                .iter()
                .map(|source| source.source_id)
                .max()
                .ok_or(Error::InvalidInput("missing full-text result source"))?;
            while let Some(row) = rows.next()? {
                if cancel.is_cancelled() {
                    return Ok(ContentSearchBatch {
                        cancelled: true,
                        ..ContentSearchBatch::default()
                    });
                }
                let source_id: i64 = row.get(0)?;
                let Some(index) = source_indices.get(&source_id).copied() else {
                    return Err(Error::Security("content citation source mismatch"));
                };
                let ordinal =
                    u32::try_from(row.get::<_, i64>(3)?).map_err(|_| Error::NumericRange)?;
                if sources[index].citations.len() < request.max_citations_per_source {
                    let raw_snippet: String = row.get(7)?;
                    let marked_snippet: String = row.get(6)?;
                    let visible_snippet = bounded_snippet(&raw_snippet, request.max_snippet_bytes);
                    let visible_chars = visible_snippet.chars().count();
                    let mut highlights = snippet_highlights(&raw_snippet, &marked_snippet);
                    highlights.retain(|range| range.end_char <= visible_chars);
                    sources[index].citations.push(ContentSearchCitation {
                        segment_id: row.get(2)?,
                        ordinal,
                        location_kind: LocationKind::parse(&row.get::<_, String>(4)?)?,
                        location_data: row.get(5)?,
                        snippet: visible_snippet,
                        highlights,
                        rank: row.get(8)?,
                    });
                    if source_id == last_source_id
                        && sources[index].citations.len() == request.max_citations_per_source
                    {
                        break;
                    }
                }
            }
            Ok(ContentSearchBatch {
                sources,
                has_more,
                source_limited,
                ..ContentSearchBatch::default()
            })
        })();
        drop(transaction);
        drop(reset);
        match query_result {
            Err(Error::Sqlite(rusqlite::Error::SqliteFailure(error, _)))
                if error.code == rusqlite::ErrorCode::OperationInterrupted =>
            {
                Ok(ContentSearchBatch {
                    cancelled: cancel.is_cancelled(),
                    work_limited: !cancel.is_cancelled(),
                    vm_steps_estimate: steps.load(Ordering::Relaxed),
                    ..ContentSearchBatch::default()
                })
            }
            result => result.map(|mut batch| {
                batch.vm_steps_estimate = steps.load(Ordering::Relaxed);
                batch
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DatabaseOptions;
    use std::time::Instant;

    fn fixture(count: usize) -> Database {
        let db =
            Database::open_synthetic_content_in_memory_limited(DatabaseOptions::default(), 32_768)
                .unwrap();
        db.conn.execute_batch("INSERT INTO roots(id,path,display_path,max_depth,exclude_hidden,enabled) VALUES(1,x'01','synthetic',64,1,1); INSERT INTO sessions(id,root_id,state) VALUES(1,1,'completed');").unwrap();
        let mut insert = db.conn.prepare("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(?1,?2,?3,x'01',?4,?4,10,'file',0,0)").unwrap();
        for i in 1..=count {
            let id = i64::try_from(i).unwrap();
            insert
                .execute(params![
                    id,
                    id.to_le_bytes().to_vec(),
                    format!("synthetic-{i}"),
                    format!("synthetic-{i}")
                ])
                .unwrap();
            db.conn
                .execute(
                    "INSERT INTO memberships(root_id,file_id,last_session_id) VALUES(1,?1,1)",
                    [id],
                )
                .unwrap();
            db.conn
                .execute(
                    "INSERT INTO content_claims(file_id,generation) VALUES(?1,42)",
                    [id],
                )
                .unwrap();
        }
        drop(insert);
        db
    }
    fn source(id: i64, text: &str) -> ContentSource {
        ContentSource {
            file_id: id,
            root_id: 1,
            session_id: 1,
            observation_id: 42,
            source_size: 10,
            modified: None,
            state: ContentState::Partial,
            parser_identity: "synthetic/1".into(),
            warning_summary: "truncated".into(),
            segments: vec![ContentSegment {
                text: text.into(),
                location_kind: LocationKind::Page,
                location_data: vec![1, 0, 0, 0],
            }],
        }
    }
    fn hits(db: &mut Database, term: &str) -> Vec<ContentHit> {
        db.search_synthetic_content(
            term,
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap()
        .0
    }
    #[test]
    fn migration_identity_and_fts_roundtrip() {
        let mut db = fixture(1);
        assert_eq!(
            db.conn
                .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            6
        );
        db.replace_synthetic_content(
            &source(1, "alpha bravo"),
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        let found = hits(&mut db, "alpha");
        assert_eq!(found.len(), 1);
        assert_eq!(
            (
                found[0].file_id,
                found[0].root_id,
                found[0].session_id,
                found[0].observation_id,
                found[0].state,
                found[0].location_kind
            ),
            (1, 1, 1, 42, ContentState::Partial, LocationKind::Page)
        );
        assert_eq!(found[0].location_data, vec![1, 0, 0, 0]);
        check_integrity(&db.conn).unwrap();
        db.replace_synthetic_content(
            &source(1, "charlie delta"),
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(hits(&mut db, "alpha").is_empty());
        assert_eq!(hits(&mut db, "charlie").len(), 1);
        check_integrity(&db.conn).unwrap();
        db.conn.execute("UPDATE content_segments SET text='echo foxtrot' WHERE source_id=(SELECT id FROM content_sources WHERE file_id=1)",[]).unwrap();
        assert!(hits(&mut db, "charlie").is_empty());
        assert_eq!(hits(&mut db, "echo").len(), 1);
        check_integrity(&db.conn).unwrap();
        db.delete_synthetic_content(1).unwrap();
        assert!(hits(&mut db, "echo").is_empty());
        check_integrity(&db.conn).unwrap();
    }
    #[test]
    fn interrupted_publication_preserves_the_previous_revision_and_fts() {
        let mut db = fixture(1);
        let observation = db.claim_synthetic_content(1, 1).unwrap();
        let publish = |db: &mut Database, text: &str, cancel: &CancellationToken| -> Result<()> {
            db.publish_synthetic_content(
                SyntheticContentPublication {
                    observation: &observation,
                    state: ContentState::Completed,
                    parser_identity: "synthetic/interruption-test",
                    warning_summary: "",
                },
                1,
                ContentLimits::default(),
                cancel,
                |_| {
                    Ok(BorrowedContentSegment {
                        text,
                        location_kind: LocationKind::Line,
                        location_data: vec![1],
                    })
                },
            )
        };
        publish(&mut db, "previous revision", &CancellationToken::default()).unwrap();

        let cancel = CancellationToken::default();
        let interrupted = db.publish_synthetic_content(
            SyntheticContentPublication {
                observation: &observation,
                state: ContentState::Completed,
                parser_identity: "synthetic/interruption-test",
                warning_summary: "",
            },
            2,
            ContentLimits::default(),
            &cancel,
            |ordinal| {
                if ordinal == 0 {
                    cancel.cancel();
                }
                Ok(BorrowedContentSegment {
                    text: "interrupted replacement",
                    location_kind: LocationKind::Line,
                    location_data: vec![1],
                })
            },
        );
        assert!(matches!(interrupted, Err(Error::Cancelled)));
        assert_eq!(hits(&mut db, "previous").len(), 1);
        assert!(hits(&mut db, "interrupted").is_empty());
        check_integrity(&db.conn).unwrap();
    }

    #[test]
    fn newer_claim_hides_old_content_and_rejects_stale_replacement() {
        let mut db = fixture(1);
        db.replace_synthetic_content(
            &source(1, "old observation"),
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        let newer = db.claim_synthetic_content(1, 1).unwrap();
        assert_eq!(newer.generation(), 43);
        assert!(hits(&mut db, "old").is_empty());
        assert!(matches!(
            db.replace_synthetic_content(
                &source(1, "stale replacement"),
                ContentLimits::default(),
                &CancellationToken::default()
            ),
            Err(Error::UnauthorizedRoot)
        ));
        assert!(hits(&mut db, "stale").is_empty());
    }

    #[test]
    fn root_removal_and_orphan_purge_delete_content_and_claims() {
        let mut db = fixture(1);
        db.replace_synthetic_content(
            &source(1, "removable content"),
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        db.remove_root(1).unwrap();
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM content_sources", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM content_segments", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM content_claims", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(hits(&mut db, "removable").is_empty());
        assert_eq!(db.purge_unreferenced().unwrap(), 1);
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM content_claims", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        check_integrity(&db.conn).unwrap();
    }

    #[test]
    fn scan_observation_change_invalidates_content_and_old_claims() {
        let directory = tempfile::Builder::new()
            .prefix("recalldesk-content-lifecycle-")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let root = directory.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let file_path = root.join("sample.txt");
        std::fs::write(&file_path, b"old observed bytes").unwrap();
        let canonical_file = std::fs::canonicalize(&file_path).unwrap();
        let mut db =
            Database::open_synthetic_content_in_memory_limited(DatabaseOptions::default(), 32_768)
                .unwrap();
        let root_id = db
            .register_root(&root, crate::RootOptions::default())
            .unwrap();
        db.scan_root(root_id, &CancellationToken::default())
            .unwrap();
        let stored = db.get_file(&canonical_file).unwrap().unwrap();
        let observation = db.claim_synthetic_content(stored.id, root_id).unwrap();
        db.publish_synthetic_content(
            SyntheticContentPublication {
                observation: &observation,
                state: ContentState::Completed,
                parser_identity: "synthetic/observation-test",
                warning_summary: "",
            },
            1,
            ContentLimits::default(),
            &CancellationToken::default(),
            |_| {
                Ok(BorrowedContentSegment {
                    text: "stale observed text",
                    location_kind: LocationKind::Line,
                    location_data: vec![1],
                })
            },
        )
        .unwrap();

        std::fs::write(&file_path, b"new observed bytes with changed size").unwrap();
        db.scan_root(root_id, &CancellationToken::default())
            .unwrap();
        assert!(hits(&mut db, "stale").is_empty());
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM content_sources", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        let generation: i64 = db
            .conn
            .query_row(
                "SELECT generation FROM content_claims WHERE file_id=?1",
                [stored.id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(generation > observation.generation() as i64);
        assert!(matches!(
            db.publish_synthetic_content(
                SyntheticContentPublication {
                    observation: &observation,
                    state: ContentState::Completed,
                    parser_identity: "synthetic/observation-test",
                    warning_summary: "",
                },
                1,
                ContentLimits::default(),
                &CancellationToken::default(),
                |_| {
                    Ok(BorrowedContentSegment {
                        text: "old claim text",
                        location_kind: LocationKind::Line,
                        location_data: vec![1],
                    })
                }
            ),
            Err(Error::UnauthorizedRoot)
        ));
        check_integrity(&db.conn).unwrap();
        assert_eq!(
            std::fs::read(&file_path).unwrap(),
            b"new observed bytes with changed size"
        );
    }
    #[test]
    fn rollback_preserves_old_revision_and_prevents_duplicates() {
        let mut db = fixture(1);
        db.replace_synthetic_content(
            &source(1, "old token"),
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        db.conn
            .execute(
                "INSERT INTO semantic_generations(file_id,generation) VALUES(1,1)",
                [],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO semantic_file_state VALUES(1,'invalidated',1,0)",
                [],
            )
            .unwrap();
        let semantic_before: (i64, i64, i64) = db
            .conn
            .query_row(
                "SELECT g.generation,f.invalidated_through,p.generation_high_water
             FROM semantic_generations g
             JOIN semantic_file_state f ON f.file_id=g.file_id
             CROSS JOIN semantic_control p WHERE g.file_id=1 AND p.id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        db.conn.execute_batch("CREATE TRIGGER deny_new BEFORE INSERT ON content_segments WHEN new.text='new token' BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
        assert!(
            db.replace_synthetic_content(
                &source(1, "new token"),
                ContentLimits::default(),
                &CancellationToken::default()
            )
            .is_err()
        );
        assert_eq!(hits(&mut db, "old").len(), 1);
        assert!(hits(&mut db, "new").is_empty());
        let semantic_after: (i64, i64, i64) = db
            .conn
            .query_row(
                "SELECT g.generation,f.invalidated_through,p.generation_high_water
             FROM semantic_generations g
             JOIN semantic_file_state f ON f.file_id=g.file_id
             CROSS JOIN semantic_control p WHERE g.file_id=1 AND p.id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(semantic_after, semantic_before);
        let duplicate=db.conn.execute("INSERT INTO content_sources(file_id,root_id,session_id,observation_id,source_size,state,parser_identity,warning_summary) VALUES(1,1,1,2,10,'completed','x','')",[]);
        assert!(duplicate.is_err());
        check_integrity(&db.conn).unwrap();
    }
    #[test]
    fn authorization_observation_and_limits() {
        let mut db = fixture(1);
        let mut s = source(1, "sensitive word");
        s.session_id = 2;
        assert!(matches!(
            db.replace_synthetic_content(
                &s,
                ContentLimits::default(),
                &CancellationToken::default()
            ),
            Err(Error::UnauthorizedRoot)
        ));
        s.session_id = 1;
        s.segments[0].text = "x".repeat(33);
        let limits = ContentLimits {
            max_segment_bytes: 32,
            ..ContentLimits::default()
        };
        assert!(matches!(
            db.replace_synthetic_content(&s, limits, &CancellationToken::default()),
            Err(Error::ResourceLimit(_))
        ));
        s.segments[0].text = "sensitive word".into();
        db.replace_synthetic_content(&s, ContentLimits::default(), &CancellationToken::default())
            .unwrap();
        db.update_root(
            1,
            crate::RootOptions {
                enabled: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(hits(&mut db, "sensitive").is_empty());
        assert!(matches!(
            db.replace_synthetic_content(
                &s,
                ContentLimits::default(),
                &CancellationToken::default()
            ),
            Err(Error::UnauthorizedRoot)
        ));
        db.update_root(1, crate::RootOptions::default()).unwrap();
        assert_eq!(hits(&mut db, "sensitive").len(), 1);
        db.conn
            .execute("UPDATE files SET size=11 WHERE id=1", [])
            .unwrap();
        assert!(hits(&mut db, "sensitive").is_empty());
        db.remove_root(1).unwrap();
        check_integrity(&db.conn).unwrap();
    }
    #[test]
    fn cancellation_and_hit_limit_are_explicit() {
        let mut db = fixture(2);
        for id in 1..=2 {
            db.replace_synthetic_content(
                &source(id, "common token"),
                ContentLimits::default(),
                &CancellationToken::default(),
            )
            .unwrap();
        }
        let (found, limited) = db
            .search_synthetic_content(
                "common",
                ContentLimits {
                    max_hits: 1,
                    ..Default::default()
                },
                &CancellationToken::default(),
            )
            .unwrap();
        assert_eq!(found.len(), 1);
        assert!(limited);
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert!(matches!(
            db.replace_synthetic_content(
                &source(1, "replacement"),
                ContentLimits::default(),
                &cancel
            ),
            Err(Error::Cancelled)
        ));
        assert_eq!(hits(&mut db, "common").len(), 2);
    }
    #[test]
    fn external_index_mismatch_fails_integrity_check() {
        let mut db = fixture(1);
        db.replace_synthetic_content(
            &source(1, "indexed term"),
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        db.conn
            .execute(
                "INSERT INTO content_segments_fts(content_segments_fts) VALUES('delete-all')",
                [],
            )
            .unwrap();
        assert!(matches!(check_integrity(&db.conn), Err(Error::Security(_))));
    }
    #[test]
    fn bounded_synthetic_recovery_rebuilds_fts_atomically() {
        let mut db = fixture(1);
        db.replace_synthetic_content(
            &source(1, "recoverable token"),
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        db.conn
            .execute(
                "INSERT INTO content_segments_fts(content_segments_fts) VALUES('delete-all')",
                [],
            )
            .unwrap();
        assert!(check_integrity(&db.conn).is_err());

        let cancel = CancellationToken::default();
        cancel.cancel();
        assert!(matches!(
            db.recover_synthetic_content_index(5_000_000, &cancel),
            Err(Error::Cancelled)
        ));
        assert!(check_integrity(&db.conn).is_err());

        db.recover_synthetic_content_index(5_000_000, &CancellationToken::default())
            .unwrap();
        assert_eq!(hits(&mut db, "recoverable").len(), 1);
        check_integrity(&db.conn).unwrap();
    }
    #[test]
    fn content_migration_collision_rolls_back_version_three() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata.sqlite3");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!("../tests/fixtures/m2_schema.sql"))
            .unwrap();
        conn.execute_batch("CREATE TABLE content_segments_fts(collision INTEGER)")
            .unwrap();
        drop(conn);
        assert!(Database::open(&path, DatabaseOptions::default()).is_err());
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 2);
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='content_sources'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
    #[test]
    fn claim_migration_collision_rolls_back_version_four() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata.sqlite3");
        drop(Database::open(&path, DatabaseOptions::default()).unwrap());
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("DELETE FROM schema_migrations WHERE version=4; PRAGMA user_version=3;")
            .unwrap();
        drop(conn);
        assert!(Database::open(&path, DatabaseOptions::default()).is_err());
        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 3);
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM schema_migrations WHERE version=4",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
    #[test]
    fn on_disk_content_mutation_remains_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("metadata.sqlite3");
        let mut db = Database::open(&path, DatabaseOptions::default()).unwrap();
        assert!(matches!(
            db.replace_synthetic_content(
                &source(1, "x"),
                ContentLimits::default(),
                &CancellationToken::default()
            ),
            Err(Error::Security(_))
        ));
        assert!(matches!(
            db.delete_synthetic_content(1),
            Err(Error::Security(_))
        ));
        assert!(matches!(
            db.recover_synthetic_content_index(5_000_000, &CancellationToken::default()),
            Err(Error::Security(_))
        ));
    }
    #[test]
    fn ordinary_capped_in_memory_mode_rejects_content() {
        let mut db = Database::open_in_memory_limited(DatabaseOptions::default(), 32_768).unwrap();
        assert!(matches!(
            db.replace_synthetic_content(
                &source(1, "x"),
                ContentLimits::default(),
                &CancellationToken::default()
            ),
            Err(Error::Security(_))
        ));
        assert!(matches!(
            db.claim_synthetic_content(1, 1),
            Err(Error::Security(_))
        ));
        assert!(matches!(
            db.search_synthetic_content(
                "x",
                ContentLimits::default(),
                &CancellationToken::default()
            ),
            Err(Error::Security(_))
        ));
    }
    #[test]
    fn page_limit_rolls_back_content_and_reports_resource_error() {
        let mut db = fixture(1);
        db.replace_synthetic_content(
            &source(1, "stable content"),
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        db.conn.pragma_update(None, "max_page_count", 256).unwrap();
        let mut large = source(1, "unused");
        large.segments = (0..80)
            .map(|i| ContentSegment {
                text: format!("unique{i} {}", "word ".repeat(6000)),
                location_kind: LocationKind::Page,
                location_data: vec![1, 0, 0, 0],
            })
            .collect();
        let result = db.replace_synthetic_content(
            &large,
            ContentLimits::default(),
            &CancellationToken::default(),
        );
        assert!(
            matches!(result, Err(Error::ResourceLimit("content database pages"))),
            "{result:?}"
        );
        assert_eq!(hits(&mut db, "stable").len(), 1);
        check_integrity(&db.conn).unwrap();
    }
    #[test]
    #[ignore = "opt-in bounded synthetic content benchmark"]
    fn synthetic_content_benchmark() {
        const N: usize = 1000;
        let mut db = fixture(N);
        let page_bytes = |db: &Database| -> i64 {
            let pages: i64 = db
                .conn
                .pragma_query_value(None, "page_count", |r| r.get(0))
                .unwrap();
            let size: i64 = db
                .conn
                .pragma_query_value(None, "page_size", |r| r.get(0))
                .unwrap();
            pages * size
        };
        let baseline = page_bytes(&db);
        let start = Instant::now();
        for id in 1..=N {
            let text = format!("common topic synthetic document number {id} raretoken{id}");
            db.replace_synthetic_content(
                &source(i64::try_from(id).unwrap(), &text),
                ContentLimits::default(),
                &CancellationToken::default(),
            )
            .unwrap();
        }
        let ingest = start.elapsed();
        let indexed = page_bytes(&db);
        let mut run = |term: &str| {
            let mut samples = Vec::with_capacity(20);
            for _ in 0..20 {
                let start = Instant::now();
                let _ = hits(&mut db, term);
                samples.push(start.elapsed().as_micros());
            }
            samples.sort_unstable();
            ((samples[9] + samples[10]) / 2, samples[18])
        };
        let selective = run("raretoken997");
        let common = run("common");
        let start = Instant::now();
        for id in 1..=100 {
            db.replace_synthetic_content(
                &source(id, "updated common content"),
                ContentLimits::default(),
                &CancellationToken::default(),
            )
            .unwrap();
        }
        let update = start.elapsed();
        check_integrity(&db.conn).unwrap();
        println!(
            "M5.B synthetic content N={N} baseline_bytes={baseline} indexed_bytes={indexed} delta_bytes={} ingest_ms={} selective_median_p95_us={:?} common_median_p95_us={:?} update_100_ms={}",
            indexed - baseline,
            ingest.as_millis(),
            selective,
            common,
            update.as_millis()
        );
    }
}
