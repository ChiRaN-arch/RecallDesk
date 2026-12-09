use super::*;
use crate::migrations;

pub(super) fn initialize(c: &mut Connection) {
    c.execute_batch(include_str!("../../tests/fixtures/m2_schema.sql"))
        .unwrap();
    c.execute_batch("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;
        INSERT INTO roots VALUES(1,x'0102','synthetic',1,0,1);
        INSERT INTO sessions(id,root_id,state) VALUES(1,1,'completed');
        INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,modified_s,modified_ns,kind,hidden,read_only)
          VALUES(1,x'010203','synthetic',x'01','synthetic','synthetic',12,10,20,'file',0,0);
        INSERT INTO memberships VALUES(1,1,1);").unwrap();
    migrations::migrate_search(c).unwrap();
    migrations::migrate_content(c).unwrap();
    migrations::migrate_content_claims(c).unwrap();
    migrations::migrate_semantic(c).unwrap();
    c.execute_batch("INSERT INTO content_claims VALUES(1,1);
        INSERT INTO content_sources VALUES(1,1,1,1,1,12,10,20,'completed','synthetic-validator/1','');
        INSERT INTO content_segments VALUES(1,1,0,'syntheticone','line',x'01',1);
        INSERT INTO content_segments VALUES(2,1,1,'synthetictwo','line',x'02',1);").unwrap();
}

fn fixture() -> (Connection, Arc<ValidatedDocument>, DocumentResult) {
    let mut c = Connection::open_in_memory().unwrap();
    initialize(&mut c);
    let d = document(&c);
    let r = result(&d);
    (c, d, r)
}

#[test]
fn migration_six_cannot_use_a_live_legacy_claim_to_publish_or_allocate() {
    let (mut c, d, r) = fixture();
    let token = claim(&mut c, d.clone(), &CancellationToken::default()).unwrap();
    publish_ok(&mut c, &token, &r).unwrap();
    migrations::migrate_semantic_evidence(&mut c).unwrap();
    assert!(matches!(
        claim(&mut c, d, &CancellationToken::default()),
        Err(PublicationError::UnsupportedSchema(6))
    ));
    assert_eq!(
        publish_ok(&mut c, &token, &r),
        Err(PublicationError::UnsupportedSchema(6))
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM semantic_receipts"), 0);
}

// The only receipt constructor: fixed, known synthetic extraction/identity
// evidence. These constants are assertions of this trusted fixture, not hashes
// of personal bytes and not an extraction-fidelity proof.
pub(super) fn document(c: &Connection) -> Arc<ValidatedDocument> {
    Arc::new(ValidatedDocument {
        observation: observe(c, 1, 1).unwrap(),
        revision: [1; 32],
        source_digest: [2; 32],
        extraction_digest: [3; 32],
        validation_identity: "synthetic-validator/1:revision-01".into(),
        compatibility: "ab".repeat(32),
        chunks: (0..2)
            .map(|i| ChunkEvidence {
                id: [i + 1; 32],
                text_digest: [i + 3; 32],
                location_kind: "line".into(),
                location: vec![i + 1],
            })
            .collect(),
        extraction_rows: vec![
            ("syntheticone".into(), "line".into(), vec![1]),
            ("synthetictwo".into(), "line".into(), vec![2]),
        ],
    })
}

pub(super) fn result(d: &ValidatedDocument) -> DocumentResult {
    let mut unit = [0.0; vector_codec::DIMENSIONS];
    unit[0] = 1.0;
    DocumentResult {
        complete: true,
        revision: d.revision,
        source_digest: d.source_digest,
        extraction_digest: d.extraction_digest,
        validation_identity: d.validation_identity.clone(),
        compatibility: d.compatibility.clone(),
        encoding: vector_codec::ENCODING.into(),
        dimensions: 384,
        schema_version: 1,
        expected_chunks: d.chunks.len(),
        chunks: d
            .chunks
            .iter()
            .enumerate()
            .map(|(ordinal, evidence)| ChunkResult {
                ordinal,
                evidence: evidence.clone(),
                compatibility: d.compatibility.clone(),
                vector: vector_codec::encode(&unit).unwrap().to_vec(),
            })
            .collect(),
    }
}
fn publish_ok(c: &mut Connection, claim: &Claim, r: &DocumentResult) -> Result<usize> {
    publish(c, claim, r, &CancellationToken::default(), |_, _| Ok(()))
}
fn scalar(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}
fn snapshot(c: &Connection, table: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let mut stmt = c
        .prepare(&format!("SELECT * FROM {table} ORDER BY id"))
        .unwrap();
    let count = stmt.column_count();
    stmt.query_map([], |r| (0..count).map(|i| r.get(i)).collect())
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}
// Eligibility contract probe only: no vector scanning/ranking API. D.5 must
// carry these predicates into its reader, including extraction invalidation.
fn eligible(c: &Connection, claim: &Claim) -> bool {
    let d = &claim.document;
    if observe(c, d.observation.file, d.observation.root)
        .ok()
        .as_ref()
        != Some(&d.observation)
        || validate_extraction(c, d).is_err()
    {
        return false;
    }
    c.query_row("SELECT EXISTS(SELECT 1 FROM embedding_sets s JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation WHERE s.file_id=?1 AND s.compatibility_identity=?2 AND s.observation_id=?3 AND s.state='complete')",
        params![d.observation.file,d.compatibility,d.observation.observation],|r|r.get(0)).unwrap()
}

#[test]
fn complete_publication_and_duplicate_are_atomic() {
    let (mut c, d, r) = fixture();
    let old_fts = snapshot(&c, "content_segments");
    let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
    let bytes = publish_ok(&mut c, &claim, &r).unwrap();
    assert!(bytes > 2 * vector_codec::BYTE_LENGTH && bytes <= MAX_BYTES);
    assert!(eligible(&c, &claim));
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 1);
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_chunks"), 2);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM content_segments_fts WHERE content_segments_fts MATCH 'syntheticone'"
        ),
        1
    );
    let stored = snapshot(&c, "embedding_chunks");
    assert_eq!(
        publish_ok(&mut c, &claim, &r),
        Err(PublicationError::AlreadyPublished)
    );
    assert_eq!(stored, snapshot(&c, "embedding_chunks"));
    assert_eq!(old_fts, snapshot(&c, "content_segments"));
}

#[test]
fn replacement_removes_all_previous_compatibilities() {
    let (mut c, d, r) = fixture();
    let first = claim(&mut c, d.clone(), &CancellationToken::default()).unwrap();
    publish_ok(&mut c, &first, &r).unwrap();
    let mut next = (*d).clone();
    next.compatibility = "cd".repeat(32);
    let next = Arc::new(next);
    let r = result(&next);
    let second = claim(&mut c, next, &CancellationToken::default()).unwrap();
    assert_eq!(second.generation, first.generation + 1);
    assert!(!eligible(&c, &first));
    publish_ok(&mut c, &second, &r).unwrap();
    assert!(eligible(&c, &second));
    assert!(!eligible(&c, &first));
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 1);
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_chunks"), 2);
}

#[test]
fn incomplete_duplicate_noncontiguous_and_wrong_provenance_rejected() {
    let (mut c, d, r) = fixture();
    let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
    for case in 0..13 {
        let mut bad = r.clone();
        match case {
            0 => bad.complete = false,
            1 => {
                bad.chunks.pop();
            }
            2 => bad.expected_chunks += 1,
            3 => bad.chunks[1].ordinal = 0,
            4 => bad.chunks[1].ordinal = 2,
            5 => bad.chunks[1].evidence.id = bad.chunks[0].evidence.id,
            6 => bad.chunks[0].evidence.text_digest = [9; 32],
            7 => bad.chunks[0].evidence.location = vec![99],
            8 => bad.chunks[0].evidence.location_kind = "page".into(),
            9 => bad.revision = [9; 32],
            10 => bad.source_digest = [9; 32],
            11 => bad.extraction_digest = [9; 32],
            12 => bad.validation_identity = "unvalidated".into(),
            _ => unreachable!(),
        }
        assert_eq!(
            publish_ok(&mut c, &claim, &bad),
            Err(PublicationError::InvalidDocument),
            "case {case}"
        );
        assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
    }
    publish_ok(&mut c, &claim, &r).unwrap();
}

#[test]
fn invalid_vectors_and_compatibility_rejected_before_write() {
    let (mut c, d, r) = fixture();
    let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
    for case in 0..9 {
        let mut bad = r.clone();
        let expected = match case {
            0 => {
                bad.chunks[0].vector[0..4].copy_from_slice(&f32::NAN.to_le_bytes());
                PublicationError::Vector(vector_codec::VectorError::NonFinite { index: 0 })
            }
            1 => {
                bad.chunks[0].vector.fill(0);
                PublicationError::Vector(vector_codec::VectorError::ZeroNorm)
            }
            2 => {
                bad.chunks[0].vector[0..4].copy_from_slice(&2f32.to_le_bytes());
                PublicationError::Vector(vector_codec::VectorError::Normalization)
            }
            3 => {
                bad.chunks[0].vector.pop();
                PublicationError::Vector(vector_codec::VectorError::BlobLength)
            }
            4 => {
                bad.encoding = "f32be".into();
                PublicationError::Vector(vector_codec::VectorError::Encoding)
            }
            5 => {
                bad.dimensions = 383;
                PublicationError::Vector(vector_codec::VectorError::Dimensions)
            }
            6 => {
                bad.schema_version = 2;
                PublicationError::Vector(vector_codec::VectorError::SchemaVersion)
            }
            7 => {
                bad.compatibility = "cd".repeat(32);
                PublicationError::Incompatible
            }
            8 => {
                bad.chunks[1].compatibility = "cd".repeat(32);
                PublicationError::Incompatible
            }
            _ => unreachable!(),
        };
        assert_eq!(publish_ok(&mut c, &claim, &bad), Err(expected));
        assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
    }
}

#[test]
fn stale_observation_identity_revision_and_authorization_fail_closed() {
    for sql in [
        "UPDATE content_claims SET generation=2 WHERE file_id=1",
        "UPDATE files SET size=13 WHERE id=1",
        "UPDATE files SET modified_ns=21 WHERE id=1",
        "UPDATE files SET path=x'9999' WHERE id=1",
        "UPDATE content_sources SET parser_identity='changed' WHERE id=1",
        "UPDATE content_segments SET text='changed' WHERE id=1",
        "UPDATE content_sources SET state='partial' WHERE id=1",
        "UPDATE roots SET enabled=0 WHERE id=1",
        "UPDATE sessions SET state='cancelled' WHERE id=1",
        "INSERT INTO sessions(id,root_id,state) VALUES(2,1,'completed'); UPDATE memberships SET last_session_id=2",
        "DELETE FROM memberships",
        "DELETE FROM memberships; DELETE FROM files",
        "DELETE FROM roots",
    ] {
        let (mut c, d, r) = fixture();
        let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
        c.execute_batch(sql).unwrap();
        assert_eq!(
            publish_ok(&mut c, &claim, &r),
            Err(PublicationError::StaleOrUnauthorized),
            "{sql}"
        );
        assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
    }
}

#[test]
fn failure_boundaries_restore_bytes_but_do_not_revive_old_generation() {
    for point in [
        Boundary::SetInserted,
        Boundary::ChunkInserted(0),
        Boundary::BeforeCommit,
    ] {
        let (mut c, d, r) = fixture();
        let first = claim(&mut c, d.clone(), &CancellationToken::default()).unwrap();
        publish_ok(&mut c, &first, &r).unwrap();
        let sets = snapshot(&c, "embedding_sets");
        let chunks = snapshot(&c, "embedding_chunks");
        let second = claim(&mut c, d, &CancellationToken::default()).unwrap();
        let error = publish(
            &mut c,
            &second,
            &r,
            &CancellationToken::default(),
            |at, _| {
                if at == point {
                    Err(PublicationError::Injected)
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(error, Err(PublicationError::Injected));
        assert!(c.is_autocommit());
        assert_eq!(sets, snapshot(&c, "embedding_sets"));
        assert_eq!(chunks, snapshot(&c, "embedding_chunks"));
        assert!(!eligible(&c, &first));
        assert_eq!(
            publish_ok(&mut c, &first, &r),
            Err(PublicationError::StaleOrUnauthorized)
        );
        publish_ok(&mut c, &second, &r).unwrap(); // same-claim retry after rollback
        assert!(eligible(&c, &second));
    }
}

#[test]
fn sqlite_insert_and_commit_failures_roll_back() {
    let (mut c, d, r) = fixture();
    let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
    c.execute_batch("CREATE TEMP TRIGGER fail_chunk BEFORE INSERT ON embedding_chunks WHEN new.ordinal=1 BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(matches!(
        publish_ok(&mut c, &claim, &r),
        Err(PublicationError::Sql(_))
    ));
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
    c.execute_batch("DROP TRIGGER fail_chunk").unwrap();
    c.commit_hook(Some(|| true)).unwrap();
    assert!(matches!(
        publish_ok(&mut c, &claim, &r),
        Err(PublicationError::Sql(_))
    ));
    assert!(c.is_autocommit());
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
    c.commit_hook(None::<fn() -> bool>).unwrap();
    publish_ok(&mut c, &claim, &r).unwrap();
}

#[test]
fn cancellation_before_and_at_each_publication_boundary() {
    let (mut c, d, r) = fixture();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        claim(&mut c, d.clone(), &cancelled),
        Err(PublicationError::Cancelled)
    ));
    assert_eq!(scalar(&c, "SELECT count(*) FROM semantic_generations"), 0);
    let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
    assert_eq!(
        publish(&mut c, &claim, &r, &cancelled, |_, _| Ok(())),
        Err(PublicationError::Cancelled)
    );
    for point in [
        Boundary::SetInserted,
        Boundary::ChunkInserted(0),
        Boundary::BeforeCommit,
    ] {
        let token = CancellationToken::default();
        assert_eq!(
            publish(&mut c, &claim, &r, &token, |at, _| {
                if at == point {
                    token.cancel();
                }
                Ok(())
            }),
            Err(PublicationError::Cancelled)
        );
        assert!(c.is_autocommit());
        assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
    }
    // A cancellation arriving inside COMMIT is after the acceptance boundary.
    let late = CancellationToken::default();
    let signal = late.clone();
    c.commit_hook(Some(move || {
        signal.cancel();
        false
    }))
    .unwrap();
    assert!(publish(&mut c, &claim, &r, &late, |_, _| Ok(())).is_ok());
    c.commit_hook(None::<fn() -> bool>).unwrap();
    assert!(late.is_cancelled());
    assert!(eligible(&c, &claim));
}

#[test]
fn limits_and_generation_overflow_preserve_committed_state() {
    let (mut c, d, r) = fixture();
    let first = claim(&mut c, d.clone(), &CancellationToken::default()).unwrap();
    publish_ok(&mut c, &first, &r).unwrap();
    let sets = snapshot(&c, "embedding_sets");
    for case in 0..5 {
        let mut bad = (*d).clone();
        match case {
            0 => bad.observation.size = MAX_SOURCE + 1,
            1 => bad.chunks = vec![bad.chunks[0].clone(); MAX_CHUNKS + 1],
            2 => bad.chunks[0].location = vec![1; MAX_LOCATION + 1],
            3 => bad.extraction_rows[0].0 = "a".repeat(256 * 1024 + 1),
            4 => bad.observation.native_path = vec![1; 64 * 1024 + 1],
            _ => unreachable!(),
        }
        assert!(matches!(
            claim(&mut c, Arc::new(bad), &CancellationToken::default()),
            Err(PublicationError::ResourceLimit)
        ));
        assert!(eligible(&c, &first));
    }
    let mut bad = r.clone();
    bad.chunks[0].vector = vec![0; vector_codec::BYTE_LENGTH + 1];
    assert_eq!(
        publish_ok(&mut c, &first, &bad),
        Err(PublicationError::ResourceLimit)
    );
    c.execute("UPDATE semantic_generations SET generation=?1", [i64::MAX])
        .unwrap();
    assert!(matches!(
        claim(&mut c, d, &CancellationToken::default()),
        Err(PublicationError::GenerationOverflow)
    ));
    assert_eq!(
        scalar(&c, "SELECT generation FROM semantic_generations"),
        i64::MAX
    );
    assert_eq!(sets, snapshot(&c, "embedding_sets"));
    assert!(!eligible(&c, &first));
}

#[test]
fn retained_result_capacity_and_receipt_uniqueness_are_bounded() {
    let (mut c, d, _) = fixture();
    let mut duplicate = (*d).clone();
    duplicate.chunks[1].id = duplicate.chunks[0].id;
    assert!(matches!(
        claim(&mut c, Arc::new(duplicate), &CancellationToken::default()),
        Err(PublicationError::InvalidDocument)
    ));
    let mut many = (*d).clone();
    many.chunks = (0..MAX_CHUNKS)
        .map(|i| {
            let mut chunk = d.chunks[0].clone();
            chunk.id[..8].copy_from_slice(&(i as u64).to_le_bytes());
            chunk
        })
        .collect();
    let many = Arc::new(many);
    let r = result(&many);
    let claim = claim(&mut c, many, &CancellationToken::default()).unwrap();
    assert_eq!(
        publish_ok(&mut c, &claim, &r),
        Err(PublicationError::ResourceLimit)
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
}

// Explicitly authorized, owned disposable SQLite WAL fixture. No production
// Database::open path or global configuration is changed. TempDir only removes
// the directory it created after all connections have been dropped.
pub(super) fn disk_fixture() -> (
    tempfile::TempDir,
    Connection,
    Connection,
    Arc<ValidatedDocument>,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("synthetic-publication.sqlite3");
    let mut a = Connection::open(&path).unwrap();
    initialize(&mut a);
    a.pragma_update(None, "journal_mode", "WAL").unwrap();
    let b = Connection::open(&path).unwrap();
    b.execute_batch("PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;")
        .unwrap();
    b.busy_timeout(Duration::ZERO).unwrap();
    let d = document(&a);
    (dir, a, b, d)
}

#[test]
fn independent_writers_cannot_overwrite_newer_generation() {
    let (_dir, mut a, mut b, d) = disk_fixture();
    let r = result(&d);
    let old = claim(&mut a, d.clone(), &CancellationToken::default()).unwrap();
    let new = claim(&mut b, d.clone(), &CancellationToken::default()).unwrap();
    assert_eq!(
        publish_ok(&mut a, &old, &r),
        Err(PublicationError::StaleOrUnauthorized)
    );
    publish(&mut b, &new, &r, &CancellationToken::default(), |at, _| {
        if at == Boundary::SetInserted {
            assert!(matches!(
                claim(&mut a, d.clone(), &CancellationToken::default()),
                Err(PublicationError::Busy)
            ));
            assert_eq!(publish_ok(&mut a, &old, &r), Err(PublicationError::Busy));
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        publish_ok(&mut a, &old, &r),
        Err(PublicationError::StaleOrUnauthorized)
    );
    assert_eq!(
        publish_ok(&mut a, &new, &r),
        Err(PublicationError::AlreadyPublished)
    );
    assert_eq!(
        scalar(&a, "SELECT source_claim_generation FROM embedding_sets"),
        new.generation
    );
}

#[test]
fn separate_reader_sees_only_committed_sets_and_keeps_snapshot() {
    let (_dir, mut writer, reader, d) = disk_fixture();
    let r = result(&d);
    let first = claim(&mut writer, d.clone(), &CancellationToken::default()).unwrap();
    publish_ok(&mut writer, &first, &r).unwrap();
    let sets = snapshot(&reader, "embedding_sets");
    let chunks = snapshot(&reader, "embedding_chunks");
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(snapshot(&reader, "embedding_sets"), sets); // establish WAL snapshot
    let next = claim(&mut writer, d, &CancellationToken::default()).unwrap();
    publish(
        &mut writer,
        &next,
        &r,
        &CancellationToken::default(),
        |_, _| {
            assert_eq!(snapshot(&reader, "embedding_sets"), sets);
            assert_eq!(snapshot(&reader, "embedding_chunks"), chunks);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(snapshot(&reader, "embedding_sets"), sets);
    reader.execute_batch("COMMIT").unwrap();
    assert_ne!(snapshot(&reader, "embedding_sets"), sets);
    assert_eq!(scalar(&reader, "SELECT count(*) FROM embedding_chunks"), 2);
    assert!(eligible(&reader, &next));
}

#[test]
fn new_reader_during_uncommitted_first_publication_sees_nothing() {
    let (_dir, mut writer, reader, d) = disk_fixture();
    let r = result(&d);
    let claim = claim(&mut writer, d, &CancellationToken::default()).unwrap();
    publish(
        &mut writer,
        &claim,
        &r,
        &CancellationToken::default(),
        |_, _| {
            assert_eq!(scalar(&reader, "SELECT count(*) FROM embedding_sets"), 0);
            assert_eq!(scalar(&reader, "SELECT count(*) FROM embedding_chunks"), 0);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(scalar(&reader, "SELECT count(*) FROM embedding_sets"), 1);
    assert_eq!(scalar(&reader, "SELECT count(*) FROM embedding_chunks"), 2);
}

#[test]
fn bounded_sql_work_rolls_back_and_removes_progress_hook() {
    let (mut c, d, r) = fixture();
    let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
    assert_eq!(
        publish(
            &mut c,
            &claim,
            &r,
            &CancellationToken::default(),
            |at, tx| {
                if at == Boundary::SetInserted {
                    tx.query_row("WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n WHERE x<10000000) SELECT sum(x) FROM n",[],|row|row.get::<_,i64>(0))?;
                }
                Ok(())
            }
        ),
        Err(PublicationError::ResourceLimit)
    );
    assert!(c.is_autocommit());
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
    publish_ok(&mut c, &claim, &r).unwrap();
}

#[test]
fn database_vector_ceiling_rejects_replacement_without_deleting_previous_rows() {
    let (mut c, d, r) = fixture();
    let first = claim(&mut c, d.clone(), &CancellationToken::default()).unwrap();
    publish_ok(&mut c, &first, &r).unwrap();
    c.execute_batch("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(2,x'04','synthetic',x'04','synthetic','synthetic',12,'file',0,0);
        INSERT INTO memberships VALUES(1,2,1); INSERT INTO semantic_generations VALUES(2,1);
        INSERT INTO embedding_sets SELECT 2,2,root_id,session_id,observation_id,source_size,modified_s,modified_ns,source_claim_generation,source_byte_digest,extraction_content_digest,extraction_validation_identity,compatibility_identity,schema_version,encoding,dimensions,state FROM embedding_sets WHERE id=1;
        WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n WHERE x<19999)
        INSERT INTO embedding_chunks(set_id,ordinal,location_kind,location_data,location_version,text_digest,vector)
        SELECT 2,n.x,c.location_kind,c.location_data,c.location_version,c.text_digest,c.vector FROM n CROSS JOIN embedding_chunks c WHERE c.id=1;").unwrap();
    let previous = snapshot(&c, "embedding_sets");
    let next = claim(&mut c, d, &CancellationToken::default()).unwrap();
    assert_eq!(
        publish_ok(&mut c, &next, &r),
        Err(PublicationError::ResourceLimit)
    );
    assert_eq!(previous, snapshot(&c, "embedding_sets"));
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM embedding_chunks WHERE set_id=1"),
        2
    );
    assert!(!eligible(&c, &first));
}

#[test]
fn validation_failure_preserves_a_still_valid_committed_set() {
    let (mut c, d, r) = fixture();
    let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
    publish_ok(&mut c, &claim, &r).unwrap();
    let before = snapshot(&c, "embedding_sets");
    let mut invalid = r.clone();
    invalid.complete = false;
    assert_eq!(
        publish_ok(&mut c, &claim, &invalid),
        Err(PublicationError::InvalidDocument)
    );
    assert!(eligible(&c, &claim));
    assert_eq!(before, snapshot(&c, "embedding_sets"));
}

#[test]
fn deadline_and_sql_cancellation_are_cooperative_and_retryable() {
    for cancel_sql in [false, true] {
        let (mut c, d, r) = fixture();
        let claim = claim(&mut c, d, &CancellationToken::default()).unwrap();
        let token = CancellationToken::default();
        let failure = publish(&mut c, &claim, &r, &token, |at, tx| {
            if at == Boundary::SetInserted {
                if cancel_sql {
                    token.cancel();
                    tx.query_row("WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n WHERE x<10000000) SELECT sum(x) FROM n",[],|row|row.get::<_,i64>(0))?;
                } else {
                    std::thread::sleep(WRITE_DURATION);
                }
            }
            Ok(())
        });
        assert_eq!(
            failure,
            Err(if cancel_sql {
                PublicationError::Cancelled
            } else {
                PublicationError::ResourceLimit
            })
        );
        assert!(c.is_autocommit());
        assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 0);
        publish_ok(&mut c, &claim, &r).unwrap();
    }
}
