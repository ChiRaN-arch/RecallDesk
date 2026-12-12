//! M6.D.4 laboratory service: compiled only by database unit tests.
//!
//! A private, immutable receipt represents the trusted synthetic extraction /
//! identity boundary. It is NOT an adapter for caller assertions or C.6 results.
//! No source bytes are read, no inference runs, and no production API is exported.
use crate::{CancellationToken, vector_codec};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_CHUNKS: usize = 1024; // C.6 MAX_OUTPUT_CHUNKS
const MAX_BYTES: usize = 2 * 1024 * 1024; // C.6 retained result ceiling
const MAX_SOURCE: i64 = 32 * 1024 * 1024;
const MAX_LOCATION: usize = 16 * 1024;
const MAX_ACTIVE_VECTORS: i64 = 20_000;
const MAX_VM_STEPS: usize = 1_000_000;
const WRITE_DURATION: Duration = Duration::from_millis(250);

#[derive(Debug, PartialEq, Eq)]
enum PublicationError {
    UnsupportedSchema(i64),
    Cancelled,
    ResourceLimit,
    StaleOrUnauthorized,
    InvalidDocument,
    Incompatible,
    Vector(vector_codec::VectorError),
    GenerationOverflow,
    AlreadyPublished,
    Busy,
    Sql(rusqlite::ErrorCode),
    Injected,
}
impl std::fmt::Display for PublicationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "semantic publication failed: {self:?}")
    }
}
impl std::error::Error for PublicationError {}
impl From<rusqlite::Error> for PublicationError {
    fn from(error: rusqlite::Error) -> Self {
        let code = error
            .sqlite_error_code()
            .unwrap_or(rusqlite::ErrorCode::Unknown);
        match code {
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => Self::Busy,
            rusqlite::ErrorCode::OperationInterrupted => Self::ResourceLimit,
            _ => Self::Sql(code),
        }
    }
}
type Result<T> = std::result::Result<T, PublicationError>;

// D.4/D.5/D.6.A remain migration-5 laboratories. They must not bypass v6
// receipt/policy barriers while durable reconstruction/event wiring is absent.
fn require_legacy_lab_schema(c: &Connection) -> Result<()> {
    let version: i64 = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version != 5 {
        return Err(PublicationError::UnsupportedSchema(version));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Observation {
    file: i64,
    root: i64,
    session: i64,
    observation: i64,
    native_path: Vec<u8>,
    size: i64,
    modified_s: Option<i64>,
    modified_ns: Option<i64>,
    parser: String,
}

// The observation comes from the database-owned content authorization boundary,
// including the current extraction claim. Neither a display path nor a caller's
// generation is used as identity. A partial scan can authorize an observed file;
// the extraction itself must be complete.
fn observe(c: &Connection, file: i64, root: i64) -> Result<Observation> {
    c.query_row(
        "SELECT m.last_session_id, cc.generation, f.path, f.size, f.modified_s, f.modified_ns, cs.parser_identity
         FROM files f JOIN memberships m ON m.file_id=f.id AND m.root_id=?2
         JOIN roots r ON r.id=m.root_id AND r.enabled=1
         JOIN sessions s ON s.id=m.last_session_id AND s.root_id=m.root_id
         JOIN content_claims cc ON cc.file_id=f.id
         JOIN content_sources cs ON cs.file_id=f.id AND cs.root_id=m.root_id
           AND cs.session_id=m.last_session_id AND cs.observation_id=cc.generation
           AND cs.source_size=f.size AND cs.modified_s IS f.modified_s
           AND cs.modified_ns IS f.modified_ns AND cs.state='completed'
         WHERE f.id=?1 AND s.state IN ('completed','partial')
           AND length(f.path)<=65536 AND length(CAST(cs.parser_identity AS BLOB))<=256
           AND f.size BETWEEN 0 AND 33554432",
        params![file, root], |r| Ok(Observation {
            file, root, session:r.get(0)?, observation:r.get(1)?, native_path:r.get(2)?,
            size:r.get(3)?, modified_s:r.get(4)?, modified_ns:r.get(5)?, parser:r.get(6)?,
        }),
    ).optional()?.ok_or(PublicationError::StaleOrUnauthorized)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChunkEvidence {
    id: [u8; 32],
    text_digest: [u8; 32],
    location_kind: String,
    location: Vec<u8>,
}

/// Only the synthetic fixture authority constructs these. Digests bind results
/// to that receipt; they do not establish extraction fidelity. A real adapter
/// must validate C.6 revision/chunk identities and extraction provenance first.
#[derive(Clone)]
struct ValidatedDocument {
    observation: Observation,
    revision: [u8; 32],
    source_digest: [u8; 32],
    extraction_digest: [u8; 32],
    validation_identity: String,
    compatibility: String,
    chunks: Vec<ChunkEvidence>,
    // Exact already-validated synthetic extraction rows. Compare them again at
    // publication so a same-observation extraction replacement cannot slip in.
    extraction_rows: Vec<(String, String, Vec<u8>)>,
}

// Private fields and no Clone: callers cannot choose or edit a generation. A
// shared receipt identifies one authority across test database connections.
struct Claim {
    generation: i64,
    document: Arc<ValidatedDocument>,
}

#[derive(Clone)]
struct ChunkResult {
    ordinal: usize,
    evidence: ChunkEvidence,
    compatibility: String,
    vector: Vec<u8>,
}
#[derive(Clone)]
struct DocumentResult {
    complete: bool,
    revision: [u8; 32],
    source_digest: [u8; 32],
    extraction_digest: [u8; 32],
    validation_identity: String,
    compatibility: String,
    encoding: String,
    dimensions: i64,
    schema_version: i64,
    expected_chunks: usize,
    chunks: Vec<ChunkResult>,
}

fn check(cancel: &CancellationToken, start: Instant) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(PublicationError::Cancelled);
    }
    if start.elapsed() >= WRITE_DURATION {
        return Err(PublicationError::ResourceLimit);
    }
    Ok(())
}

// Owns the hook lifetime, including rollback and commit failures. Busy waiting is
// disabled for this dedicated laboratory connection; retries happen outside SQL.
struct WriteGuard<'a>(&'a mut Connection);
impl Drop for WriteGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.progress_handler(0, None::<fn() -> bool>);
    }
}
fn bounded_write<T>(
    c: &mut Connection,
    cancel: &CancellationToken,
    work: impl FnOnce(&rusqlite::Transaction<'_>, Instant) -> Result<T>,
) -> Result<T> {
    let start = Instant::now();
    check(cancel, start)?;
    c.busy_timeout(Duration::ZERO)?;
    let signal = cancel.clone();
    let committing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let commit_signal = committing.clone();
    let mut steps = 0;
    c.progress_handler(
        100,
        Some(move || {
            if commit_signal.load(std::sync::atomic::Ordering::Acquire) {
                return false;
            }
            steps += 100;
            signal.is_cancelled() || start.elapsed() >= WRITE_DURATION || steps >= MAX_VM_STEPS
        }),
    )?;
    let guard = WriteGuard(c);
    let result = (|| {
        let tx = guard
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outcome = work(&tx, start).and_then(|value| {
            check(cancel, start)?;
            Ok(value)
        });
        // Commit is the linearization point. Cancellation is accepted through
        // the last check above. Once COMMIT begins, its result wins; never report
        // Cancelled for a successful commit. No user callback follows this check.
        committing.store(true, std::sync::atomic::Ordering::Release);
        match outcome {
            Ok(value) => {
                tx.commit()?;
                Ok(value)
            }
            Err(error) => {
                // Do not interrupt rollback with an already-cancelled signal.
                // SQLITE_INTERRUPT may already have rolled the transaction back.
                if !tx.is_autocommit() {
                    tx.rollback()?;
                }
                Err(error)
            }
        }
    })();
    // An interrupted statement must finish rolling back before clearing hooks.
    match result {
        Err(PublicationError::ResourceLimit) if cancel.is_cancelled() => {
            Err(PublicationError::Cancelled)
        }
        other => other,
    }
}

fn receipt_limits(d: &ValidatedDocument) -> Result<usize> {
    if !(0..=MAX_SOURCE).contains(&d.observation.size)
        || d.chunks.is_empty()
        || d.chunks.len() > MAX_CHUNKS
        || d.chunks.capacity() > MAX_CHUNKS
        || d.extraction_rows.is_empty()
        || d.extraction_rows.capacity() > 4096
        || d.observation.native_path.capacity() > 64 * 1024
        || d.observation.parser.capacity() > 256
        || d.validation_identity.is_empty()
        || d.validation_identity.capacity() > 256
        || d.compatibility.len() != 64
        || d.compatibility.capacity() > 64
        || !d.compatibility.bytes().all(|x| x.is_ascii_hexdigit())
        || d.revision == [0; 32]
        || d.source_digest == [0; 32]
        || d.extraction_digest == [0; 32]
    {
        return Err(PublicationError::ResourceLimit);
    }
    let mut bytes = d.observation.native_path.capacity()
        + 1024
        + d.chunks.capacity() * std::mem::size_of::<ChunkEvidence>()
        + d.extraction_rows.capacity() * std::mem::size_of::<(String, String, Vec<u8>)>();
    for (text, kind, location) in &d.extraction_rows {
        if text.capacity() > 256 * 1024
            || kind.capacity() > 32
            || location.capacity() > MAX_LOCATION
        {
            return Err(PublicationError::ResourceLimit);
        }
        bytes = bytes
            .checked_add(text.capacity() + kind.capacity() + location.capacity())
            .ok_or(PublicationError::ResourceLimit)?;
    }
    let mut ids = HashSet::with_capacity(d.chunks.len());
    for chunk in &d.chunks {
        if chunk.location.is_empty()
            || chunk.location.capacity() > MAX_LOCATION
            || chunk.location_kind.capacity() > 32
        {
            return Err(PublicationError::ResourceLimit);
        }
        if !matches!(
            chunk.location_kind.as_str(),
            "line"
                | "line_range"
                | "byte_range"
                | "page"
                | "paragraph"
                | "heading"
                | "table_paragraph"
                | "document_part"
                | "spreadsheet_cell"
                | "presentation_text"
                | "presentation_table_cell"
                | "section"
                | "sheet"
                | "cell"
                | "slide"
        ) || chunk.id == [0; 32]
            || chunk.text_digest == [0; 32]
            || !ids.insert(chunk.id)
        {
            return Err(PublicationError::InvalidDocument);
        }
        bytes = bytes
            .checked_add(chunk.location.capacity() + 128)
            .ok_or(PublicationError::ResourceLimit)?;
    }
    if bytes > MAX_BYTES {
        return Err(PublicationError::ResourceLimit);
    }
    Ok(bytes)
}

fn validate_extraction(c: &Connection, d: &ValidatedDocument) -> Result<()> {
    let mut stmt = c.prepare("SELECT g.ordinal,g.text,g.location_kind,g.location_data,g.location_version FROM content_segments g JOIN content_sources s ON s.id=g.source_id WHERE s.file_id=?1 ORDER BY g.ordinal")?;
    let mut rows = stmt.query([d.observation.file])?;
    for (ordinal, (text, kind, location)) in d.extraction_rows.iter().enumerate() {
        let row = rows.next()?.ok_or(PublicationError::StaleOrUnauthorized)?;
        if row.get::<_, i64>(0)? != ordinal as i64
            || row.get_ref(1)?.as_str().ok() != Some(text.as_str())
            || row.get_ref(2)?.as_str().ok() != Some(kind.as_str())
            || row.get_ref(3)?.as_blob().ok() != Some(location.as_slice())
            || row.get::<_, i64>(4)? != 1
        {
            return Err(PublicationError::StaleOrUnauthorized);
        }
    }
    if rows.next()?.is_some() {
        return Err(PublicationError::StaleOrUnauthorized);
    }
    Ok(())
}

fn claim(
    c: &mut Connection,
    document: Arc<ValidatedDocument>,
    cancel: &CancellationToken,
) -> Result<Claim> {
    require_legacy_lab_schema(c)?;
    receipt_limits(&document)?;
    bounded_write(c, cancel, |tx, _| {
        let o = &document.observation;
        if observe(tx, o.file, o.root)? != *o {
            return Err(PublicationError::StaleOrUnauthorized);
        }
        validate_extraction(tx, &document)?;
        tx.execute("INSERT INTO semantic_generations(file_id,generation) VALUES(?1,0) ON CONFLICT(file_id) DO NOTHING", [o.file])?;
        if tx.execute("UPDATE semantic_generations SET generation=generation+1 WHERE file_id=?1 AND generation<9223372036854775807", [o.file])? != 1 {
            return Err(PublicationError::GenerationOverflow);
        }
        let generation = tx.query_row(
            "SELECT generation FROM semantic_generations WHERE file_id=?1",
            [o.file],
            |r| r.get(0),
        )?;
        Ok(Claim {
            generation,
            document,
        })
    })
}

// Input vectors already use the wire representation. D.3 decode validates every
// byte outside the transaction; SQLite borrows these immutable buffers on write.
// No additional encoded vector copy or unbounded retained result queue exists.
fn validate_result(
    d: &ValidatedDocument,
    r: &DocumentResult,
    cancel: &CancellationToken,
) -> Result<usize> {
    if cancel.is_cancelled() {
        return Err(PublicationError::Cancelled);
    }
    let mut bytes = receipt_limits(d)?;
    if !r.complete
        || r.expected_chunks != d.chunks.len()
        || r.chunks.len() != d.chunks.len()
        || r.revision != d.revision
        || r.source_digest != d.source_digest
        || r.extraction_digest != d.extraction_digest
        || r.validation_identity != d.validation_identity
    {
        return Err(PublicationError::InvalidDocument);
    }
    if r.compatibility != d.compatibility {
        return Err(PublicationError::Incompatible);
    }
    if r.chunks.capacity() > MAX_CHUNKS
        || r.validation_identity.capacity() > 256
        || r.compatibility.capacity() > 64
        || r.encoding.capacity() > 16
    {
        return Err(PublicationError::ResourceLimit);
    }
    bytes += r.chunks.capacity() * std::mem::size_of::<ChunkResult>() + 1024;
    for (ordinal, (actual, expected)) in r.chunks.iter().zip(&d.chunks).enumerate() {
        if cancel.is_cancelled() {
            return Err(PublicationError::Cancelled);
        }
        if actual.ordinal != ordinal || actual.evidence != *expected {
            return Err(PublicationError::InvalidDocument);
        }
        if actual.compatibility != d.compatibility {
            return Err(PublicationError::Incompatible);
        }
        if actual.vector.capacity() > vector_codec::BYTE_LENGTH
            || actual.evidence.location.capacity() > MAX_LOCATION
            || actual.evidence.location_kind.capacity() > 32
            || actual.compatibility.capacity() > 64
        {
            return Err(PublicationError::ResourceLimit);
        }
        // 2048 per record also covers the C.6 record/lease/duplicate-check
        // allowance. Receipt and location capacities are charged additionally.
        bytes = bytes
            .checked_add(2048 + actual.evidence.location.capacity())
            .ok_or(PublicationError::ResourceLimit)?;
        if bytes > MAX_BYTES {
            return Err(PublicationError::ResourceLimit);
        }
        vector_codec::decode(&actual.vector, &r.encoding, r.dimensions, r.schema_version)
            .map_err(PublicationError::Vector)?;
    }
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    SetInserted,
    ChunkInserted(usize),
    BeforeCommit,
}

fn publish(
    c: &mut Connection,
    claim: &Claim,
    result: &DocumentResult,
    cancel: &CancellationToken,
    mut boundary: impl FnMut(Boundary, &Connection) -> Result<()>,
) -> Result<usize> {
    require_legacy_lab_schema(c)?;
    let bytes = validate_result(&claim.document, result, cancel)?;
    bounded_write(c, cancel, |tx, start| {
        let d = &claim.document;
        let o = &d.observation;
        if observe(tx, o.file, o.root)? != *o {
            return Err(PublicationError::StaleOrUnauthorized);
        }
        validate_extraction(tx, d)?;
        let current: Option<i64> = tx
            .query_row(
                "SELECT generation FROM semantic_generations WHERE file_id=?1",
                [o.file],
                |r| r.get(0),
            )
            .optional()?;
        if current != Some(claim.generation) {
            return Err(PublicationError::StaleOrUnauthorized);
        }
        let duplicate: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM embedding_sets WHERE file_id=?1 AND source_claim_generation=?2)", params![o.file, claim.generation], |r| r.get(0))?;
        if duplicate {
            return Err(PublicationError::AlreadyPublished);
        }
        let retained: i64 = tx.query_row("SELECT count(*) FROM embedding_chunks c JOIN embedding_sets s ON s.id=c.set_id WHERE s.file_id<>?1", [o.file], |r| r.get(0))?;
        if retained + result.chunks.len() as i64 > MAX_ACTIVE_VECTORS {
            return Err(PublicationError::ResourceLimit);
        }
        // Delete all superseded compatibility sets in this same transaction.
        // Rollback restores their bytes, never rolls back claim allocation.
        tx.execute("DELETE FROM embedding_sets WHERE file_id=?1", [o.file])?;
        tx.execute("INSERT INTO embedding_sets(file_id,root_id,session_id,observation_id,source_size,modified_s,modified_ns,source_claim_generation,source_byte_digest,extraction_content_digest,extraction_validation_identity,compatibility_identity,schema_version,encoding,dimensions,state) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,1,'f32le',384,'complete')", params![o.file,o.root,o.session,o.observation,o.size,o.modified_s,o.modified_ns,claim.generation,d.source_digest,d.extraction_digest,d.validation_identity,d.compatibility])?;
        let set = tx.last_insert_rowid();
        boundary(Boundary::SetInserted, tx)?;
        {
            let mut insert = tx.prepare("INSERT INTO embedding_chunks(set_id,ordinal,location_kind,location_data,location_version,text_digest,vector) VALUES(?1,?2,?3,?4,1,?5,?6)")?;
            for chunk in &result.chunks {
                check(cancel, start)?;
                insert.execute(params![
                    set,
                    chunk.ordinal as i64,
                    chunk.evidence.location_kind,
                    chunk.evidence.location,
                    chunk.evidence.text_digest,
                    chunk.vector
                ])?;
                boundary(Boundary::ChunkInserted(chunk.ordinal), tx)?;
            }
        }
        let (count, min, max): (i64, i64, i64) = tx.query_row(
            "SELECT count(*),min(ordinal),max(ordinal) FROM embedding_chunks WHERE set_id=?1",
            [set],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if count != result.expected_chunks as i64 || min != 0 || max != count - 1 {
            return Err(PublicationError::InvalidDocument);
        }
        boundary(Boundary::BeforeCommit, tx)?;
        Ok(bytes)
    })
}

#[cfg(test)]
mod tests;

// Child module shares private laboratory receipts without exporting a production
// mutation API or treating schema digests as reconstructed validation evidence.
mod semantic_search;

// M6.D.6 lifecycle operations remain private to synthetic database tests.
mod semantic_lifecycle;

// Migration-6 durable evidence is deliberately private and test-only.
mod semantic_durable;
