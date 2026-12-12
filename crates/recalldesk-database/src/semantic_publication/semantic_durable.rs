//! M6.D.6.D: private synthetic-only durable publication and snapshot reader.
//!
//! This is a read receipt, never a deserialized publishing capability. The
//! synthetic authority is supplied independently of SQLite on every open.
use super::{Observation, PublicationError, Result, bounded_write, observe};
use crate::{CancellationToken, vector_codec};
use recalldesk_app::{chunking::*, identity::*};
use recalldesk_extractor::*;
use recalldesk_inference::{
    Cancellation as InferenceCancellation, ModelManifest, ResourceAmounts, ResourceBytes,
    ResourceCategory, ResourceLedger, ResourceReservation, tokenizer::MiniLmTokenizer,
};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, time::Instant};

mod encoding;
use encoding::*;
mod tests;

const VALIDATOR: &str = "synthetic-durable-validator/1";
const MAX_EVIDENCE: usize = 32 * 1024 * 1024;
const MAX_HEADER: usize = 64 * 1024;
const MAX_ROWS: usize = 4096;
const SCRATCH: usize = 20 * 1024 * 1024; // planner + tokenizer + codec/identity scratch

fn invalid<T>() -> Result<T> {
    Err(PublicationError::InvalidDocument)
}
fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
fn require_schema(c: &Connection) -> Result<()> {
    let version = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version != 6 {
        return Err(PublicationError::UnsupportedSchema(version));
    }
    Ok(())
}

/// An explicitly synthetic authority; no real model/package authenticity claim.
/// The descriptor includes every canonical compatibility preimage field. The
/// caller cannot obtain this authority by decoding a database descriptor.
struct Policy {
    model: ModelManifest,
    tokenizer: MiniLmTokenizer,
    config: DocumentChunkConfig,
    descriptor: Vec<u8>,
    compatibility: String,
    ledger: ResourceLedger,
}
impl Policy {
    fn synthetic(ledger: ResourceLedger) -> Result<Self> {
        let model = synthetic_model();
        let config = DocumentChunkConfig {
            overlap_content_tokens: 8,
        };
        let descriptor = Descriptor::new(&model, config).encode()?;
        let tokenizer = recalldesk_inference::tokenizer::synthetic_test_tokenizer(&ledger)
            .map_err(|_| PublicationError::ResourceLimit)?;
        let compatibility = compatibility(&model, config)?;
        Ok(Self {
            model,
            tokenizer,
            config,
            descriptor,
            compatibility,
            ledger,
        })
    }
    fn check(&self, c: &Connection) -> Result<i64> {
        // Borrow bounded SQL values; never allocate an attacker-sized descriptor.
        let mut stmt = c.prepare("SELECT policy_epoch,compatibility_identity,descriptor_version,descriptor FROM semantic_control WHERE id=1")?;
        let mut rows = stmt.query([])?;
        let row = rows.next()?.ok_or(PublicationError::Incompatible)?;
        let epoch: i64 = row.get(0)?;
        let descriptor = row
            .get_ref(3)?
            .as_blob()
            .map_err(|_| PublicationError::Incompatible)?;
        if epoch < 0
            || descriptor.len() > MAX_HEADER
            || row.get::<_, i64>(2)? != 1
            || row.get_ref(1)?.as_str().ok() != Some(self.compatibility.as_str())
        {
            return Err(PublicationError::Incompatible);
        }
        let decoded = Descriptor::decode(descriptor)?;
        if decoded != Descriptor::new(&self.model, self.config) || descriptor != self.descriptor {
            return Err(PublicationError::Incompatible);
        }
        // Recompute from independently supplied configuration on each read.
        if compatibility(&self.model, self.config)? != self.compatibility {
            return Err(PublicationError::Incompatible);
        }
        Ok(epoch)
    }
    fn install(&self, c: &mut Connection, cancel: &CancellationToken) -> Result<()> {
        require_schema(c)?;
        bounded_write(c, cancel, |tx, _| {
            let epoch: i64 = tx.query_row(
                "SELECT policy_epoch FROM semantic_control WHERE id=1",
                [],
                |r| r.get(0),
            )?;
            let next = epoch
                .checked_add(1)
                .ok_or(PublicationError::GenerationOverflow)?;
            tx.execute("UPDATE semantic_control SET policy_epoch=?1,compatibility_identity=?2,descriptor_version=1,descriptor=?3 WHERE id=1", params![next,self.compatibility,self.descriptor])?;
            Ok(())
        })
    }
}

fn plan_template() -> PlanSummary {
    PlanSummary {
        extraction_state: ExtractionState::Completed,
        extraction_failure: None,
        emitted_chunks: 0,
        empty_segments: 0,
        input_text_bytes: 0,
        normalization_revision: recalldesk_inference::chunking::TEXT_NORMALIZATION_REVISION,
        chunker_revision: recalldesk_inference::chunking::CHUNKER_REVISION,
        document_chunker_revision: DOCUMENT_CHUNKER_REVISION,
    }
}
fn compatibility(model: &ModelManifest, config: DocumentChunkConfig) -> Result<String> {
    let id = embedding_compatibility_identity(
        model,
        config,
        &plan_template(),
        &InputConstructionIdentity::current(),
    )
    .map_err(|_| PublicationError::Incompatible)?;
    Ok(id.as_bytes().iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Chunk {
    id: [u8; 32],
    input: [u8; 32],
    text: [u8; 32],
    provenance: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct Receipt {
    observation: Observation,
    revision: [u8; 32],
    source: [u8; 32],
    extraction: [u8; 32],
    rows: [u8; 32],
    path: [u8; 32],
    header: Vec<u8>,
    chunks: Vec<Chunk>,
}
struct DurableClaim {
    generation: i64,
    epoch: i64,
    receipt: Receipt,
    // Claim evidence is admitted for its entire lifetime, including retry.
    _lease: ResourceReservation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Admitted,
    Decoding,
    Reconstructing(usize),
    Snapshot,
    SetInserted,
    ReceiptInserted,
    ChunkInserted(usize),
    EvidenceInserted(usize),
    Published,
    VectorDecoded(usize),
    DecodedBytes(usize),
}
fn tick(
    cancel: &CancellationToken,
    start: Instant,
    b: Boundary,
    hook: &mut impl FnMut(Boundary) -> Result<()>,
) -> Result<()> {
    hook(b)?;
    super::check(cancel, start)
}

/// SQL sizes/counts are inspected before copying blobs or decoding metadata.
/// The 16x logical expansion charge covers decoded JSON, source/normalized text,
/// canonical records and transient copies. Planner scratch is reserved separately.
fn document_size(c: &Connection, file: i64, header: usize, chunk_bytes: usize) -> Result<usize> {
    let (count, bytes, largest): (i64,i64,i64) = c.query_row(
        "SELECT count(*),coalesce(sum(length(CAST(g.text AS BLOB))+length(g.location_data)+128),0),coalesce(max(length(CAST(g.text AS BLOB))+length(g.location_data)),0) FROM content_segments g JOIN content_sources s ON s.id=g.source_id WHERE s.file_id=?1", [file], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    if !(1..=MAX_ROWS as i64).contains(&count)
        || !(0..=super::MAX_BYTES as i64).contains(&bytes)
        || largest > 256 * 1024
        || header > MAX_HEADER
        || chunk_bytes > super::MAX_BYTES
    {
        return Err(PublicationError::ResourceLimit);
    }
    let retained = (bytes as usize)
        .checked_add(header)
        .and_then(|n| n.checked_add(chunk_bytes))
        .ok_or(PublicationError::ResourceLimit)?;
    if retained > super::MAX_BYTES {
        return Err(PublicationError::ResourceLimit);
    }
    Ok(retained)
}
fn admission(
    c: &Connection,
    file: i64,
    header: usize,
    policy: &Policy,
) -> Result<ResourceReservation> {
    document_size(c, file, header, 0)?;
    // Planning has not revealed the chunk count or provenance lengths yet.
    // Reserve the complete per-document ceiling before any replay allocation.
    let charged = super::MAX_BYTES * 16 + SCRATCH;
    policy
        .ledger
        .reserve(ResourceAmounts::ZERO.with(
            ResourceCategory::RetainedResults,
            ResourceBytes(charged as u64),
        ))
        .map_err(|_| PublicationError::ResourceLimit)
}

fn read_extraction(
    c: &Connection,
    o: &Observation,
    header: Header,
    cancel: &CancellationToken,
    start: Instant,
) -> Result<(ExtractionResult, [u8; 32])> {
    header.validate()?;
    let mut extraction = header.extraction(o.size as u64);
    let mut rows_hash = Transcript::new(b"semantic-extraction-rows");
    rows_hash.field(o.parser.as_bytes());
    let mut stmt = c.prepare("SELECT g.ordinal,g.text,g.location_kind,g.location_data,g.location_version FROM content_segments g JOIN content_sources s ON s.id=g.source_id WHERE s.file_id=?1 ORDER BY g.ordinal")?;
    let mut rows = stmt.query([o.file])?;
    let mut total = 0;
    while let Some(row) = rows.next()? {
        super::check(cancel, start)?;
        let ordinal = extraction.segments.len();
        if ordinal >= MAX_ROWS
            || row.get::<_, i64>(0)? != ordinal as i64
            || row.get::<_, i64>(4)? != 1
        {
            return invalid();
        }
        let text = row
            .get_ref(1)?
            .as_str()
            .map_err(|_| PublicationError::InvalidDocument)?;
        let kind = row
            .get_ref(2)?
            .as_str()
            .map_err(|_| PublicationError::InvalidDocument)?;
        let location = row
            .get_ref(3)?
            .as_blob()
            .map_err(|_| PublicationError::InvalidDocument)?;
        total += text.len();
        if text.len() > 256 * 1024 || total > 1024 * 1024 || location.len() > super::MAX_LOCATION {
            return Err(PublicationError::ResourceLimit);
        }
        if extraction
            .text_metadata
            .as_ref()
            .is_some_and(|m| m.encoding == DetectedEncoding::Ascii)
            && !text.is_ascii()
        {
            return invalid();
        }
        // This profile admits only canonical inline line/paragraph/heading data.
        // Rich document metadata requires another explicitly supported profile.
        let decoded = decode_location(kind, location)?;
        rows_hash.field(&(ordinal as u64).to_le_bytes());
        rows_hash.field(text.as_bytes());
        rows_hash.field(kind.as_bytes());
        rows_hash.field(location);
        rows_hash.field(&1u64.to_le_bytes());
        extraction.segments.push(TextSegment {
            kind: *header
                .kinds
                .get(ordinal)
                .ok_or(PublicationError::InvalidDocument)?,
            location: decoded,
            text: text.into(),
        });
    }
    if extraction.segments.len() != header.kinds.len() {
        return invalid();
    }
    extraction.statistics.output_text_bytes = total as u64;
    extraction.statistics.segment_count = extraction.segments.len() as u32;
    Ok((extraction, rows_hash.finish()))
}

struct Work<'a> {
    cancel: &'a CancellationToken,
    start: Instant,
}

fn reconstruct(
    c: &Connection,
    o: Observation,
    source: [u8; 32],
    header_bytes: &[u8],
    policy: &Policy,
    work: Work<'_>,
    hook: &mut impl FnMut(Boundary) -> Result<()>,
) -> Result<Receipt> {
    let Work { cancel, start } = work;
    tick(cancel, start, Boundary::Decoding, hook)?;
    let header = Header::decode_checked(header_bytes, &mut |bytes| {
        tick(cancel, start, Boundary::DecodedBytes(bytes), hook)
    })?;
    if o.session <= 0
        || o.observation <= 0
        || o.parser.is_empty()
        || o.parser.chars().any(char::is_control)
    {
        return invalid();
    }
    crate::decode_native_path(&o.native_path).map_err(|_| PublicationError::InvalidDocument)?;
    let revision_label = header.extraction_revision.clone();
    let (extraction, rows) = read_extraction(c, &o, header, cancel, start)?;
    // Job ID/statistics below are local reconstruction placeholders, excluded
    // from revision v1. No historical execution/request association is invented.
    let modified = match (o.modified_s, o.modified_ns) {
        (Some(s), Some(n)) if (0..1_000_000_000).contains(&n) => Some((s, n as u32)),
        (None, None) => None,
        _ => return invalid(),
    };
    let observation = ValidatedSourceObservation::new(
        AuthorizedSourceIdentity {
            root_id: o.root,
            file_id: o.file,
            observation_id: o.observation as u64,
        },
        o.size as u64,
        modified,
        source,
    )
    .map_err(|_| PublicationError::InvalidDocument)?;
    let icancel = InferenceCancellation::default();
    let revision = document_revision_identity(
        &observation,
        &extraction,
        &revision_label,
        PlanningCompletion::Complete,
        &icancel,
    )
    .map_err(|_| PublicationError::InvalidDocument)?;
    let DocumentRevisionOutcome::Complete(revision_id) = &revision else {
        return invalid();
    };
    let fingerprint = chunking_fingerprint(
        &policy.model,
        policy.config,
        &plan_template(),
        &InputConstructionIdentity::current(),
    )
    .map_err(|_| PublicationError::Incompatible)?;
    let mut chunks = Vec::new();
    let mut retained = document_size(c, o.file, header_bytes.len(), 0)?;
    let mut ids = HashSet::new();
    let mut callback_error = None;
    let summary = plan_document(
        &policy.tokenizer,
        &extraction,
        policy.config,
        &icancel,
        |chunk| {
            let result = (|| {
                let ordinal = chunks.len();
                tick(cancel, start, Boundary::Reconstructing(ordinal), hook)?;
                if ordinal >= super::MAX_CHUNKS {
                    return Err(PublicationError::ResourceLimit);
                }
                let ChunkIdentityOutcome::Final(id) =
                    chunk_identity(&revision, &fingerprint, ordinal as u32, &chunk)
                        .map_err(|_| PublicationError::InvalidDocument)?
                else {
                    return invalid();
                };
                if !ids.insert(*id.id.as_bytes()) {
                    return invalid();
                }
                let input = complete_input(&chunk)?;
                // Independently count and encode the exact heading+body input.
                let counted = policy
                    .tokenizer
                    .count_with_offsets(&input, &icancel)
                    .map_err(|_| PublicationError::InvalidDocument)?;
                let encoded = policy
                    .tokenizer
                    .encode(&input, &icancel)
                    .map_err(|_| PublicationError::InvalidDocument)?;
                if encoded
                    != std::iter::once(101)
                        .chain(counted.offsets.iter().map(|o| o.id))
                        .chain(std::iter::once(102))
                        .collect::<Vec<_>>()
                    || encoded.len() > 128
                {
                    return invalid();
                }
                let provenance = Provenance::from_chunk(&chunk, &extraction)?.encode()?;
                retained = retained
                    .checked_add(2048 + provenance.len())
                    .ok_or(PublicationError::ResourceLimit)?;
                if retained > super::MAX_BYTES {
                    return Err(PublicationError::ResourceLimit);
                }
                chunks.push(Chunk {
                    id: *id.id.as_bytes(),
                    input: digest(input.as_bytes()),
                    text: digest(chunk.text.as_bytes()),
                    provenance,
                });
                Ok(())
            })();
            result.map_err(|e| {
                callback_error = Some(e);
                PlanningError::Cancelled
            })
        },
    );
    if let Some(e) = callback_error {
        return Err(e);
    }
    let summary = summary.map_err(|_| PublicationError::InvalidDocument)?;
    if chunks.is_empty()
        || summary.emitted_chunks != chunks.len()
        || summary.extraction_state != ExtractionState::Completed
        || summary.extraction_failure.is_some()
    {
        return invalid();
    }
    super::check(cancel, start)?;
    let mut transcript = Transcript::new(b"semantic-extraction-transcript");
    transcript.field(header_bytes);
    transcript.field(&rows);
    let mut path = Transcript::new(b"semantic-native-path");
    path.field(&o.native_path);
    Ok(Receipt {
        observation: o,
        revision: *revision_id.id.as_bytes(),
        source,
        extraction: transcript.finish(),
        rows,
        path: path.finish(),
        header: header_bytes.into(),
        chunks,
    })
}

fn claim(
    c: &mut Connection,
    policy: &Policy,
    file: i64,
    root: i64,
    source: [u8; 32],
    header: &Header,
    cancel: &CancellationToken,
) -> Result<DurableClaim> {
    require_schema(c)?;
    header.validate()?;
    bounded_write(c, cancel, |tx, start| {
        let mut lease = admission(tx, file, MAX_HEADER, policy)?;
        let header = header.encode()?;
        let epoch = policy.check(tx)?;
        let receipt = reconstruct(
            tx,
            observe(tx, file, root)?,
            source,
            &header,
            policy,
            Work { cancel, start },
            &mut |_| Ok(()),
        )?;
        let chunk_bytes = receipt
            .chunks
            .iter()
            .map(|c| 2048 + c.provenance.len())
            .sum();
        let charged = document_size(tx, file, header.len(), chunk_bytes)? * 16 + SCRATCH;
        lease
            .replace(ResourceAmounts::ZERO.with(
                ResourceCategory::RetainedResults,
                ResourceBytes(charged as u64),
            ))
            .map_err(|_| PublicationError::ResourceLimit)?;
        let high: i64 = tx.query_row(
            "SELECT generation_high_water FROM semantic_control WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        let generation = high
            .checked_add(1)
            .ok_or(PublicationError::GenerationOverflow)?;
        tx.execute("INSERT INTO semantic_generations(file_id,generation) VALUES(?1,?2) ON CONFLICT(file_id) DO UPDATE SET generation=excluded.generation",params![file,generation])?;
        // The migration-6 BEFORE INSERT guard rejects replacement attempts,
        // including INSERT .. ON CONFLICT on an existing state. Update first.
        if tx.execute(
            "UPDATE semantic_file_state SET phase='claimed',policy_epoch=?2 WHERE file_id=?1",
            params![file, epoch],
        )? == 0
        {
            tx.execute("INSERT INTO semantic_file_state(file_id,phase,invalidated_through,policy_epoch) VALUES(?1,'claimed',0,?2)",params![file,epoch])?;
        }
        Ok(DurableClaim {
            generation,
            epoch,
            receipt,
            _lease: lease,
        })
    })
}

fn authoritative(
    c: &Connection,
    file: i64,
    generation: i64,
    epoch: i64,
    phase: &str,
) -> Result<()> {
    let valid:bool=c.query_row("SELECT EXISTS(SELECT 1 FROM semantic_generations g JOIN semantic_file_state f ON f.file_id=g.file_id JOIN semantic_control p ON p.id=1 WHERE g.file_id=?1 AND typeof(g.generation)='integer' AND g.generation>0 AND g.generation=?2 AND typeof(p.generation_high_water)='integer' AND g.generation<=p.generation_high_water AND typeof(f.invalidated_through)='integer' AND f.invalidated_through>=0 AND f.invalidated_through<g.generation AND typeof(f.policy_epoch)='integer' AND f.policy_epoch=?3 AND typeof(p.policy_epoch)='integer' AND p.policy_epoch=?3 AND p.policy_epoch>=0 AND f.phase=?4)",params![file,generation,epoch,phase],|r|r.get(0))?;
    if !valid {
        return Err(PublicationError::StaleOrUnauthorized);
    }
    Ok(())
}

fn publish(
    c: &mut Connection,
    claim: &DurableClaim,
    vectors: &[Vec<u8>],
    policy: &Policy,
    cancel: &CancellationToken,
    mut hook: impl FnMut(Boundary) -> Result<()>,
) -> Result<()> {
    require_schema(c)?;
    if vectors.len() != claim.receipt.chunks.len() {
        return invalid();
    }
    for vector in vectors {
        if cancel.is_cancelled() {
            return Err(PublicationError::Cancelled);
        }
        if vector.capacity() > vector_codec::BYTE_LENGTH {
            return Err(PublicationError::ResourceLimit);
        }
        vector_codec::decode(vector, "f32le", 384, 1).map_err(PublicationError::Vector)?;
    }
    bounded_write(c, cancel, |tx, start| {
        let d = &claim.receipt;
        let o = &d.observation;
        if policy.check(tx)? != claim.epoch {
            return Err(PublicationError::Incompatible);
        }
        authoritative(tx, o.file, claim.generation, claim.epoch, "claimed")?;
        let replay = reconstruct(
            tx,
            observe(tx, o.file, o.root)?,
            d.source,
            &d.header,
            policy,
            Work { cancel, start },
            &mut hook,
        )?;
        if replay != *d {
            return Err(PublicationError::StaleOrUnauthorized);
        }
        let retained:i64=tx.query_row("SELECT count(*) FROM embedding_chunks c JOIN embedding_sets s ON s.id=c.set_id WHERE s.file_id<>?1",[o.file],|r|r.get(0))?;
        if retained + vectors.len() as i64 > super::MAX_ACTIVE_VECTORS {
            return Err(PublicationError::ResourceLimit);
        }
        tx.execute("DELETE FROM embedding_sets WHERE file_id=?1", [o.file])?;
        tx.execute("INSERT INTO embedding_sets(file_id,root_id,session_id,observation_id,source_size,modified_s,modified_ns,source_claim_generation,source_byte_digest,extraction_content_digest,extraction_validation_identity,compatibility_identity,schema_version,encoding,dimensions,state) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,1,'f32le',384,'complete')",params![o.file,o.root,o.session,o.observation,o.size,o.modified_s,o.modified_ns,claim.generation,d.source,d.extraction,VALIDATOR,policy.compatibility])?;
        let set = tx.last_insert_rowid();
        tick(cancel, start, Boundary::SetInserted, &mut hook)?;
        tx.execute(
            "INSERT INTO semantic_receipts VALUES(?1,1,?2,?3,?4,?5,?6,?7)",
            params![
                set,
                claim.epoch,
                d.revision,
                d.path,
                d.rows,
                d.chunks.len() as i64,
                d.header
            ],
        )?;
        tick(cancel, start, Boundary::ReceiptInserted, &mut hook)?;
        for (ordinal, (chunk, vector)) in d.chunks.iter().zip(vectors).enumerate() {
            // location_kind is the primary source reference, not an invented
            // location covering structural separators or the whole chunk.
            let provenance = Provenance::decode(&chunk.provenance)?;
            tx.execute("INSERT INTO embedding_chunks(set_id,ordinal,location_kind,location_data,location_version,text_digest,vector) VALUES(?1,?2,?3,?4,1,?5,?6)",params![set,ordinal as i64,provenance.primary_kind,chunk.provenance,chunk.text,vector])?;
            let row = tx.last_insert_rowid();
            tick(cancel, start, Boundary::ChunkInserted(ordinal), &mut hook)?;
            tx.execute(
                "INSERT INTO semantic_chunk_evidence VALUES(?1,?2,?3,?4)",
                params![row, chunk.id, chunk.input, digest(vector)],
            )?;
            tick(
                cancel,
                start,
                Boundary::EvidenceInserted(ordinal),
                &mut hook,
            )?;
        }
        tx.execute(
            "UPDATE semantic_file_state SET phase='published' WHERE file_id=?1",
            [o.file],
        )?;
        tick(cancel, start, Boundary::Published, &mut hook)?;
        Ok(())
    })
}

#[derive(Debug, PartialEq)]
struct Hit {
    file: i64,
    ordinal: usize,
    revision: [u8; 32],
    chunk: [u8; 32],
    score: f64,
}
#[derive(Debug, PartialEq)]
struct Search {
    hits: Vec<Hit>,
    coverage: super::semantic_search::Coverage,
    scanned: usize,
    reserved: usize,
}

/// Durable search owns one deferred read transaction across admission, policy,
/// source rows, identity replay, vector checks and ranking. No Claim catalog.
fn search(
    c: &mut Connection,
    policy: &Policy,
    query: &[f32],
    k: usize,
    budget: usize,
    cancel: &CancellationToken,
    mut hook: impl FnMut(Boundary) -> Result<()>,
) -> Result<Search> {
    require_schema(c)?;
    if !c.is_autocommit() || !(1..=100).contains(&k) {
        return invalid();
    }
    vector_codec::validate(query).map_err(PublicationError::Vector)?;
    // Reuse the bounded SQLite/cancellation/rollback guard. A read transaction
    // must stay deferred to permit separate-connection WAL publication.
    let start = Instant::now();
    super::check(cancel, start)?;
    c.busy_timeout(std::time::Duration::ZERO)?;
    let signal = cancel.clone();
    let mut steps = 0;
    c.progress_handler(
        100,
        Some(move || {
            steps += 100;
            signal.is_cancelled()
                || start.elapsed() >= super::WRITE_DURATION
                || steps >= super::MAX_VM_STEPS
        }),
    )?;
    let guard = super::WriteGuard(c);
    let outcome = (|| {
        let tx = guard.0.unchecked_transaction()?;
        tx.query_row(
            "SELECT generation_high_water FROM semantic_control WHERE id=1",
            [],
            |r| r.get::<_, i64>(0),
        )?;
        tick(cancel, start, Boundary::Snapshot, &mut hook)?;
        // Preflight ALL retained payload sizes before any evidence decoding.
        // Stale/legacy rows count for admission too; they cannot hide large work.
        let (sets,chunks,payload):(i64,i64,i64)=tx.query_row("SELECT (SELECT count(*) FROM embedding_sets),(SELECT count(*) FROM embedding_chunks),coalesce((SELECT length(descriptor) FROM semantic_control WHERE id=1),0)+coalesce((SELECT sum(length(revision_evidence)) FROM semantic_receipts),0)+coalesce((SELECT sum(length(location_data)+length(vector)+512) FROM embedding_chunks),0)+coalesce((SELECT sum(length(CAST(text AS BLOB))+length(location_data)+128) FROM content_segments),0)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        if sets > super::MAX_ACTIVE_VECTORS
            || chunks > super::MAX_ACTIVE_VECTORS
            || !(0..=MAX_EVIDENCE as i64).contains(&payload)
        {
            return Err(PublicationError::ResourceLimit);
        }
        let reserved = (payload as usize)
            .checked_mul(16)
            .and_then(|n| n.checked_add(SCRATCH + k * 256))
            .ok_or(PublicationError::ResourceLimit)?;
        if reserved > budget {
            return Err(PublicationError::ResourceLimit);
        }
        let _lease = policy
            .ledger
            .reserve(ResourceAmounts::ZERO.with(
                ResourceCategory::RetainedResults,
                ResourceBytes(reserved as u64),
            ))
            .map_err(|_| PublicationError::ResourceLimit)?;
        tick(cancel, start, Boundary::Admitted, &mut hook)?;
        let epoch = policy.check(&tx)?;
        let interrupted:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM semantic_file_state f WHERE f.phase='claimed' OR (f.phase='published' AND NOT EXISTS(SELECT 1 FROM embedding_sets s JOIN semantic_receipts r ON r.set_id=s.id WHERE s.file_id=f.file_id)))",[],|r|r.get(0))?;
        if interrupted {
            return Err(PublicationError::StaleOrUnauthorized);
        }
        let mut sets=tx.prepare("SELECT id,file_id,root_id,session_id,observation_id,source_size,modified_s,modified_ns,source_claim_generation,source_byte_digest,extraction_content_digest,extraction_validation_identity,compatibility_identity,schema_version,encoding,dimensions,state FROM embedding_sets ORDER BY file_id,id")?;
        let mut sets = sets.query([])?;
        let mut hits = Vec::with_capacity(k + 1);
        let mut scanned = 0;
        while let Some(set) = sets.next()? {
            super::check(cancel, start)?;
            let set_id: i64 = set.get(0)?;
            let file: i64 = set.get(1)?;
            let root: i64 = set.get(2)?;
            // Conservative whole-query rejection; never return an apparently
            // complete subset when one retained publication lacks evidence.
            let mut receipt_stmt=tx.prepare("SELECT receipt_version,policy_epoch,document_revision_id,native_path_digest,extraction_rows_digest,expected_chunks,revision_evidence FROM semantic_receipts WHERE set_id=?1")?;
            let mut rr = receipt_stmt.query([set_id])?;
            let r = rr.next()?.ok_or(PublicationError::InvalidDocument)?;
            if r.get::<_, i64>(0)? != 1
                || r.get::<_, i64>(1)? != epoch
                || set.get_ref(12)?.as_str().ok() != Some(policy.compatibility.as_str())
            {
                return Err(PublicationError::Incompatible);
            }
            let generation = set.get(8)?;
            authoritative(&tx, file, generation, epoch, "published")?;
            let expected: i64 = r.get(5)?;
            if !(1..=super::MAX_CHUNKS as i64).contains(&expected) {
                return invalid();
            }
            let header = r
                .get_ref(6)?
                .as_blob()
                .map_err(|_| PublicationError::InvalidDocument)?;
            let chunk_bytes:i64=tx.query_row("SELECT coalesce(sum(length(location_data)+2048),0) FROM embedding_chunks WHERE set_id=?1",[set_id],|r|r.get(0))?;
            let chunk_bytes =
                usize::try_from(chunk_bytes).map_err(|_| PublicationError::ResourceLimit)?;
            document_size(&tx, file, header.len(), chunk_bytes)?;
            let o = observe(&tx, file, root)?;
            if set.get::<_, i64>(3)? != o.session
                || set.get::<_, i64>(4)? != o.observation
                || set.get::<_, i64>(5)? != o.size
                || set.get::<_, Option<i64>>(6)? != o.modified_s
                || set.get::<_, Option<i64>>(7)? != o.modified_ns
                || set.get_ref(11)?.as_str().ok() != Some(VALIDATOR)
                || set.get_ref(16)?.as_str().ok() != Some("complete")
            {
                return Err(PublicationError::StaleOrUnauthorized);
            }
            let source: [u8; 32] = set.get(9)?;
            let d = reconstruct(
                &tx,
                o,
                source,
                header,
                policy,
                Work { cancel, start },
                &mut hook,
            )?;
            if d.revision != r.get::<_, [u8; 32]>(2)?
                || d.path != r.get::<_, [u8; 32]>(3)?
                || d.rows != r.get::<_, [u8; 32]>(4)?
                || d.extraction != set.get::<_, [u8; 32]>(10)?
                || d.chunks.len() != expected as usize
            {
                return invalid();
            }
            let mut stmt=tx.prepare("SELECT c.ordinal,c.location_kind,c.location_data,c.location_version,c.text_digest,c.vector,e.chunk_id,e.input_sha256,e.vector_sha256 FROM embedding_chunks c LEFT JOIN semantic_chunk_evidence e ON e.chunk_row_id=c.id WHERE c.set_id=?1 ORDER BY c.ordinal")?;
            let mut rows = stmt.query([set_id])?;
            for (ordinal, expected) in d.chunks.iter().enumerate() {
                super::check(cancel, start)?;
                let row = rows.next()?.ok_or(PublicationError::InvalidDocument)?;
                let provenance = row
                    .get_ref(2)?
                    .as_blob()
                    .map_err(|_| PublicationError::InvalidDocument)?;
                let decoded = Provenance::decode(provenance)?;
                if row.get::<_, i64>(0)? != ordinal as i64
                    || row.get_ref(1)?.as_str().ok() != Some(decoded.primary_kind.as_str())
                    || provenance != expected.provenance
                    || row.get::<_, i64>(3)? != 1
                    || row.get::<_, [u8; 32]>(4)? != expected.text
                    || row.get::<_, Option<[u8; 32]>>(6)? != Some(expected.id)
                    || row.get::<_, Option<[u8; 32]>>(7)? != Some(expected.input)
                {
                    return invalid();
                }
                let bytes = row
                    .get_ref(5)?
                    .as_blob()
                    .map_err(|_| PublicationError::InvalidDocument)?;
                let vector = vector_codec::decode(
                    bytes,
                    set.get_ref(14)?
                        .as_str()
                        .map_err(|_| PublicationError::InvalidDocument)?,
                    set.get(15)?,
                    set.get(13)?,
                )
                .map_err(PublicationError::Vector)?;
                tick(cancel, start, Boundary::VectorDecoded(scanned), &mut hook)?;
                if Some(digest(bytes)) != row.get::<_, Option<[u8; 32]>>(8)? {
                    return invalid();
                }
                let score = super::semantic_search::cosine(
                    query,
                    super::semantic_search::norm_squared(query),
                    &vector,
                );
                hits.push(Hit {
                    file,
                    ordinal,
                    revision: d.revision,
                    chunk: expected.id,
                    score,
                });
                hits.sort_unstable_by(|a, b| {
                    b.score
                        .total_cmp(&a.score)
                        .then(a.file.cmp(&b.file))
                        .then(a.ordinal.cmp(&b.ordinal))
                });
                hits.truncate(k);
                scanned += 1;
            }
            if rows.next()?.is_some() {
                return invalid();
            }
        }
        super::check(cancel, start)?;
        Ok(Search {
            hits,
            coverage: super::semantic_search::Coverage::LastObserved,
            scanned,
            reserved,
        })
    })();
    match outcome {
        Err(PublicationError::ResourceLimit) if cancel.is_cancelled() => {
            Err(PublicationError::Cancelled)
        }
        other => other,
    }
}
