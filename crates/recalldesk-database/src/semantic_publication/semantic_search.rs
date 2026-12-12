//! Private synthetic exact search. All success is exact over eligible sets in
//! one SQLite snapshot, with LastObserved coverage, never proof of file existence.
use super::{Claim, PublicationError, observe, receipt_limits, validate_extraction};
use crate::{CancellationToken, LocationKind, vector_codec};
use rusqlite::{Connection, Row, params};
use std::{
    cmp::Ordering,
    collections::BinaryHeap,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering as AtomicOrdering},
    },
    time::{Duration, Instant},
};

const MAX_SCAN: usize = 20_000;
const MAX_K: usize = 100;
const MAX_LOCATION: usize = 16 * 1024;
const MAX_SEARCH_MEMORY: usize = 4 * 1024 * 1024;
const MAX_EVIDENCE_MEMORY: usize = 32 * 1024 * 1024;
const MAX_VM: usize = 10_000_000;
const MAX_DURATION: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
enum SearchError {
    Query(vector_codec::VectorError),
    InvalidRequest,
    MissingEvidence,
    Corrupt,
    StoredVector(vector_codec::VectorError),
    Cancelled,
    Deadline,
    ScanLimit,
    MemoryLimit,
    SqlWorkLimit,
    Busy,
    Sql(rusqlite::ErrorCode),
}
impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "synthetic semantic search failed: {self:?}")
    }
}
impl std::error::Error for SearchError {}
impl From<rusqlite::Error> for SearchError {
    fn from(e: rusqlite::Error) -> Self {
        match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                Self::Busy
            }
            Some(code) => Self::Sql(code),
            None => Self::Corrupt,
        }
    }
}
type Result<T> = std::result::Result<T, SearchError>;

#[derive(Clone, Copy)]
struct Limits {
    k: usize,
    scan: usize,
    memory: usize,
    vm_steps: usize,
    duration: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            k: 10,
            scan: MAX_SCAN,
            memory: MAX_SEARCH_MEMORY,
            vm_steps: MAX_VM,
            duration: MAX_DURATION,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Coverage {
    LastObserved,
}

#[derive(Debug, PartialEq)]
struct Hit {
    score: f64,
    file_id: i64,
    set_id: i64,
    chunk_row_id: i64,
    ordinal: usize,
    revision: [u8; 32],
    chunk_identity: [u8; 32],
    root_id: i64,
    session_id: i64,
    observation_id: i64,
    generation: i64,
    source_size: i64,
    modified: (Option<i64>, Option<i64>),
    source_digest: [u8; 32],
    extraction_digest: [u8; 32],
    text_digest: [u8; 32],
    validation_identity: String,
    compatibility: String,
    location_kind: LocationKind,
    location_version: i64,
    location_data: Vec<u8>,
}

#[derive(Debug)]
struct ExactResults {
    hits: Vec<Hit>,
    coverage: Coverage,
    scanned: usize,
    excluded_stale_evidence: usize,
    peak_candidates: usize,
    reserved_bytes: usize,
    borrowed_evidence_bytes: usize,
}

#[derive(Debug, Clone)]
struct Candidate {
    score: f64,
    file: i64,
    ordinal: usize,
    chunk: i64,
    set: i64,
    receipt: usize,
}
impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Candidate {}
impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        // The greatest heap item is the WORST retained candidate. Ascending
        // into_sorted_vec then yields score DESC, file/ordinal/SQLite chunk ID ASC.
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.file.cmp(&other.file))
            .then_with(|| self.ordinal.cmp(&other.ordinal))
            .then_with(|| self.chunk.cmp(&other.chunk))
    }
}

pub(super) fn norm_squared(v: &[f32]) -> f64 {
    v.iter().map(|x| f64::from(*x).powi(2)).sum()
}
pub(super) fn cosine(query: &[f32], qnorm: f64, stored: &[f32]) -> f64 {
    let mut dot = 0.0;
    let mut norm = 0.0;
    for (&q, &v) in query.iter().zip(stored) {
        let v = f64::from(v);
        dot += f64::from(q) * v;
        norm += v * v;
    }
    let score = (dot / (qnorm * norm).sqrt()).clamp(-1.0, 1.0);
    if score == 0.0 { 0.0 } else { score } // signed zero is a numeric tie
}

fn location_kind(s: &str) -> Result<LocationKind> {
    Ok(match s {
        "line" => LocationKind::Line,
        "line_range" => LocationKind::LineRange,
        "byte_range" => LocationKind::ByteRange,
        "page" => LocationKind::Page,
        "paragraph" => LocationKind::Paragraph,
        "heading" => LocationKind::Heading,
        "table_paragraph" => LocationKind::TableParagraph,
        "document_part" => LocationKind::DocumentPart,
        "spreadsheet_cell" => LocationKind::SpreadsheetCell,
        "presentation_text" => LocationKind::PresentationText,
        "presentation_table_cell" => LocationKind::PresentationTableCell,
        "section" => LocationKind::Section,
        "sheet" => LocationKind::Sheet,
        "cell" => LocationKind::Cell,
        "slide" => LocationKind::Slide,
        _ => return Err(SearchError::Corrupt),
    })
}
fn blob<'a>(r: &'a Row<'_>, i: usize) -> Result<&'a [u8]> {
    r.get_ref(i)?.as_blob().map_err(|_| SearchError::Corrupt)
}
fn text<'a>(r: &'a Row<'_>, i: usize) -> Result<&'a str> {
    r.get_ref(i)?.as_str().map_err(|_| SearchError::Corrupt)
}

fn check(cancel: &CancellationToken, start: Instant, duration: Duration) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(SearchError::Cancelled);
    }
    if start.elapsed() >= duration {
        return Err(SearchError::Deadline);
    }
    Ok(())
}

// This join does not rely on receipt generations for eligibility. Each source,
// membership and extraction observation must independently agree in SQLite.
const SETS:&str="SELECT s.id,s.file_id,s.root_id,s.session_id,s.observation_id,s.source_size,
    s.modified_s,s.modified_ns,s.source_claim_generation,s.source_byte_digest,
    s.extraction_content_digest,s.extraction_validation_identity,s.encoding,s.dimensions,s.schema_version
    FROM embedding_sets s
    JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation
    JOIN files f ON f.id=s.file_id AND f.size=s.source_size
      AND f.modified_s IS s.modified_s AND f.modified_ns IS s.modified_ns
    JOIN memberships m ON m.file_id=s.file_id AND m.root_id=s.root_id AND m.last_session_id=s.session_id
    JOIN roots r ON r.id=m.root_id AND r.enabled=1
    JOIN sessions ss ON ss.id=s.session_id AND ss.root_id=s.root_id AND ss.state IN ('completed','partial')
    JOIN content_claims cc ON cc.file_id=s.file_id AND cc.generation=s.observation_id
    JOIN content_sources cs ON cs.file_id=s.file_id AND cs.root_id=s.root_id AND cs.session_id=s.session_id
      AND cs.observation_id=s.observation_id AND cs.state='completed' AND cs.source_size=s.source_size
      AND cs.modified_s IS s.modified_s AND cs.modified_ns IS s.modified_ns
    WHERE s.state='complete' AND s.compatibility_identity=?1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Snapshot,
    Scanned(usize),
}

struct ReadGuard<'a>(&'a mut Connection);
impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.progress_handler(0, None::<fn() -> bool>);
    }
}

fn search(
    c: &mut Connection,
    evidence: &[&Claim],
    query: &[f32],
    compatibility: &str,
    limits: Limits,
    cancel: &CancellationToken,
    mut boundary: impl FnMut(Boundary) -> Result<()>,
) -> Result<ExactResults> {
    super::require_legacy_lab_schema(c).map_err(|_| SearchError::InvalidRequest)?;
    let start = Instant::now();
    check(cancel, start, limits.duration)?;
    vector_codec::validate(query).map_err(SearchError::Query)?;
    if !(1..=MAX_K).contains(&limits.k)
        || limits.scan > MAX_SCAN
        || limits.memory > MAX_SEARCH_MEMORY
        || !(100..=MAX_VM).contains(&limits.vm_steps)
        || limits.duration > MAX_DURATION
        || compatibility.len() != 64
        || !compatibility.bytes().all(|b| b.is_ascii_hexdigit())
        || evidence.len() > MAX_SCAN
        || !c.is_autocommit()
    {
        return Err(SearchError::InvalidRequest);
    }
    // Worst-case reservation, including output payloads, a sorted receipt index,
    // the K heap and its in-place ordering, query/decode arrays, observe's bounded
    // path and extraction-validation scratch. No row-wide vector collection.
    let reserved = 96 * 1024
        + std::mem::size_of_val(evidence)
        + limits.k
            * (std::mem::size_of::<Candidate>() + std::mem::size_of::<Hit>() + MAX_LOCATION + 320);
    if reserved > limits.memory {
        return Err(SearchError::MemoryLimit);
    }
    let mut catalog = Vec::new();
    catalog
        .try_reserve_exact(evidence.len())
        .map_err(|_| SearchError::MemoryLimit)?;
    let mut evidence_bytes = 0usize;
    for &claim in evidence {
        check(cancel, start, limits.duration)?;
        evidence_bytes = evidence_bytes
            .checked_add(receipt_limits(&claim.document).map_err(|_| SearchError::MemoryLimit)?)
            .ok_or(SearchError::MemoryLimit)?;
        if evidence_bytes > MAX_EVIDENCE_MEMORY {
            return Err(SearchError::MemoryLimit);
        }
        catalog.push(claim);
    }
    catalog.sort_unstable_by_key(|claim| claim.document.observation.file);
    if catalog
        .windows(2)
        .any(|w| w[0].document.observation.file == w[1].document.observation.file)
    {
        return Err(SearchError::InvalidRequest);
    }
    let qnorm = norm_squared(query);
    c.busy_timeout(Duration::ZERO)?;
    // Reject dirty-read and caller-write-transaction configurations explicitly.
    if c.pragma_query_value(None, "read_uncommitted", |r| r.get::<_, i64>(0))? != 0 {
        return Err(SearchError::InvalidRequest);
    }
    let stop = Arc::new(AtomicU8::new(0));
    let hook_stop = stop.clone();
    let signal = cancel.clone();
    let mut steps = 0;
    c.progress_handler(
        100,
        Some(move || {
            steps += 100;
            let reason = if signal.is_cancelled() {
                1
            } else if start.elapsed() >= limits.duration {
                2
            } else if steps >= limits.vm_steps {
                3
            } else {
                0
            };
            if reason != 0 {
                hook_stop.store(reason, AtomicOrdering::Release);
            }
            reason != 0
        }),
    )?;
    let guard = ReadGuard(c);
    let outcome = (|| {
        let tx = guard.0.transaction()?;
        // Pin the main-database snapshot before any test concurrency hook.
        tx.query_row("SELECT EXISTS(SELECT 1 FROM embedding_sets)", [], |r| {
            r.get::<_, bool>(0)
        })?;
        boundary(Boundary::Snapshot)?;
        let mut heap = BinaryHeap::new();
        heap.try_reserve_exact(limits.k)
            .map_err(|_| SearchError::MemoryLimit)?;
        let mut scanned = 0;
        let mut excluded = 0;
        let mut peak = 0;
        let mut sets = tx.prepare(SETS)?;
        let mut sets = sets.query([compatibility])?;
        let mut chunks=tx.prepare("SELECT id,ordinal,location_kind,location_data,location_version,text_digest,vector FROM embedding_chunks WHERE set_id=?1 ORDER BY ordinal")?;
        while let Some(set) = sets.next()? {
            check(cancel, start, limits.duration)?;
            let file = set.get::<_, i64>(1)?;
            let index = catalog
                .binary_search_by_key(&file, |c| c.document.observation.file)
                .map_err(|_| SearchError::MissingEvidence)?;
            let claim = catalog[index];
            let d = &claim.document;
            let o = &d.observation;
            if claim.generation != set.get::<_, i64>(8)? || d.compatibility != compatibility {
                return Err(SearchError::MissingEvidence);
            }
            // Source changes invalidate eligibility. SQL/codec errors do not get
            // converted to an innocuous skip.
            match observe(&tx, file, o.root) {
                Ok(current) if current == *o => {}
                Ok(_) | Err(PublicationError::StaleOrUnauthorized) => {
                    excluded += 1;
                    continue;
                }
                Err(_) => return Err(SearchError::Corrupt),
            }
            match validate_extraction(&tx, d) {
                Ok(()) => {}
                Err(PublicationError::StaleOrUnauthorized) => {
                    excluded += 1;
                    continue;
                }
                Err(_) => return Err(SearchError::Corrupt),
            }
            if set.get::<_, i64>(2)? != o.root
                || set.get::<_, i64>(3)? != o.session
                || set.get::<_, i64>(4)? != o.observation
                || set.get::<_, i64>(5)? != o.size
                || set.get::<_, Option<i64>>(6)? != o.modified_s
                || set.get::<_, Option<i64>>(7)? != o.modified_ns
                || blob(set, 9)? != d.source_digest
                || blob(set, 10)? != d.extraction_digest
                || text(set, 11)? != d.validation_identity
            {
                return Err(SearchError::Corrupt);
            }
            let set_id = set.get::<_, i64>(0)?;
            let encoding = text(set, 12)?;
            let dimensions = set.get::<_, i64>(13)?;
            let version = set.get::<_, i64>(14)?;
            let mut rows = chunks.query([set_id])?;
            let mut ordinal = 0;
            while let Some(row) = rows.next()? {
                check(cancel, start, limits.duration)?;
                if scanned >= limits.scan {
                    return Err(SearchError::ScanLimit);
                }
                let expected = d.chunks.get(ordinal).ok_or(SearchError::Corrupt)?;
                if row.get::<_, i64>(1)? != ordinal as i64
                    || text(row, 2)? != expected.location_kind
                    || blob(row, 3)? != expected.location
                    || row.get::<_, i64>(4)? != 1
                    || blob(row, 5)? != expected.text_digest
                {
                    return Err(SearchError::Corrupt);
                }
                location_kind(text(row, 2)?)?;
                let vector = vector_codec::decode(blob(row, 6)?, encoding, dimensions, version)
                    .map_err(SearchError::StoredVector)?;
                let candidate = Candidate {
                    score: cosine(query, qnorm, &vector),
                    file,
                    ordinal,
                    chunk: row.get(0)?,
                    set: set_id,
                    receipt: index,
                };
                if heap.len() < limits.k {
                    heap.push(candidate);
                } else if heap.peek().is_some_and(|worst| candidate < *worst) {
                    // Replace in place; never even transiently retain K+1 items.
                    if let Some(mut worst) = heap.peek_mut() {
                        *worst = candidate;
                    }
                }
                peak = peak.max(heap.len());
                scanned += 1;
                ordinal += 1;
                boundary(Boundary::Scanned(scanned))?;
            }
            if ordinal != d.chunks.len() {
                return Err(SearchError::Corrupt);
            }
        }
        let mut hits = Vec::new();
        hits.try_reserve_exact(heap.len())
            .map_err(|_| SearchError::MemoryLimit)?;
        for candidate in heap.into_sorted_vec() {
            check(cancel, start, limits.duration)?;
            let claim = catalog[candidate.receipt];
            let d = &claim.document;
            let o = &d.observation;
            let evidence = &d.chunks[candidate.ordinal];
            hits.push(Hit {
                score: candidate.score,
                file_id: candidate.file,
                set_id: candidate.set,
                chunk_row_id: candidate.chunk,
                ordinal: candidate.ordinal,
                revision: d.revision,
                chunk_identity: evidence.id,
                root_id: o.root,
                session_id: o.session,
                observation_id: o.observation,
                generation: claim.generation,
                source_size: o.size,
                modified: (o.modified_s, o.modified_ns),
                source_digest: d.source_digest,
                extraction_digest: d.extraction_digest,
                text_digest: evidence.text_digest,
                validation_identity: d.validation_identity.clone(),
                compatibility: d.compatibility.clone(),
                location_kind: location_kind(&evidence.location_kind)?,
                location_version: 1,
                location_data: evidence.location.clone(),
            });
        }
        check(cancel, start, limits.duration)?;
        // Dropping this read-only transaction releases its snapshot. No partial
        // result escapes on any earlier error, including a late corrupt row.
        Ok(ExactResults {
            hits,
            coverage: Coverage::LastObserved,
            scanned,
            excluded_stale_evidence: excluded,
            peak_candidates: peak,
            reserved_bytes: reserved,
            borrowed_evidence_bytes: evidence_bytes,
        })
    })();
    match stop.load(AtomicOrdering::Acquire) {
        1 => Err(SearchError::Cancelled),
        2 => Err(SearchError::Deadline),
        3 => Err(SearchError::SqlWorkLimit),
        _ => outcome,
    }
}

#[cfg(test)]
pub(super) mod tests;
