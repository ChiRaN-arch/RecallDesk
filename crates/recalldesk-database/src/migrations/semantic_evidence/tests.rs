use super::*;
use crate::{Database, DatabaseOptions, migrations};
use rusqlite::{params, types::Value};

fn scalar(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn rows(c: &Connection, table: &str) -> Vec<Vec<Value>> {
    let mut s = c
        .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
        .unwrap();
    let columns = s.column_count();
    s.query_map([], |r| (0..columns).map(|i| r.get(i)).collect())
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn historical(c: &mut Connection, version: i64) {
    c.execute_batch(include_str!("../../../tests/fixtures/m2_schema.sql"))
        .unwrap();
    c.execute_batch("PRAGMA foreign_keys=ON;
        INSERT INTO roots VALUES(1,x'01','synthetic',1,0,1);
        INSERT INTO sessions(id,root_id,state) VALUES(1,1,'completed');
        INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only)
          VALUES(1,x'01','synthetic',x'01','synthetic','synthetic',1,'file',0,0);
        INSERT INTO memberships VALUES(1,1,1);").unwrap();
    if version >= 2 {
        migrations::migrate_search(c).unwrap();
    }
    if version >= 3 {
        migrations::migrate_content(c).unwrap();
        c.execute_batch(
            "INSERT INTO content_sources VALUES(1,1,1,1,2,1,NULL,NULL,'completed','synthetic','');
            INSERT INTO content_segments VALUES(1,1,0,'preservedtoken','line',x'01',1);",
        )
        .unwrap();
    }
    if version >= 4 {
        migrations::migrate_content_claims(c).unwrap();
        c.execute_batch("INSERT INTO content_claims VALUES(1,2)")
            .unwrap();
    }
    if version >= 5 {
        migrations::migrate_semantic(c).unwrap();
        c.execute_batch("INSERT INTO semantic_generations VALUES(1,7);
            INSERT INTO embedding_sets VALUES(1,1,1,1,2,1,NULL,NULL,7,zeroblob(32),zeroblob(32),'synthetic','legacy',1,'f32le',384,'complete');
            INSERT INTO embedding_chunks VALUES(1,1,0,'line',x'01',1,zeroblob(32),zeroblob(1536));").unwrap();
    }
}

fn upgrade(c: &mut Connection) {
    migrations::migrate_search(c).unwrap();
    migrations::migrate_content(c).unwrap();
    migrations::migrate_content_claims(c).unwrap();
    migrations::migrate_semantic(c).unwrap();
    migrate_semantic_evidence(c).unwrap();
}

fn legacy() -> Connection {
    let mut c = Connection::open_in_memory().unwrap();
    historical(&mut c, 5);
    c
}

// Only schema-framing fixtures, deliberately NOT valid decoded receipts. D.6.D
// must reject their payloads. No source bytes, inference or identity assertions.
fn envelope(domain: &[u8]) -> Vec<u8> {
    let mut b = b"RecallDesk.Identity\0".to_vec();
    b.extend_from_slice(&1u16.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    b.extend_from_slice(&(domain.len() as u64).to_le_bytes());
    b.extend_from_slice(domain);
    b.push(0);
    b
}

fn staging() -> Connection {
    let mut c = legacy();
    migrate_semantic_evidence(&mut c).unwrap();
    c.execute("UPDATE semantic_control SET policy_epoch=1,compatibility_identity=?1,descriptor_version=1,descriptor=?2", params!["ab".repeat(32), envelope(b"semantic-compatibility-descriptor")]).unwrap();
    c.execute_batch(
        "UPDATE semantic_generations SET generation=8 WHERE file_id=1;
        UPDATE semantic_file_state SET phase='claimed',policy_epoch=1 WHERE file_id=1;
        DELETE FROM embedding_sets;",
    )
    .unwrap();
    c.execute("INSERT INTO embedding_sets VALUES(1,1,1,1,2,1,NULL,NULL,8,zeroblob(32),zeroblob(32),'synthetic',?1,1,'f32le',384,'complete')", ["ab".repeat(32)]).unwrap();
    c
}

fn receipt(c: &Connection, count: i64) -> rusqlite::Result<usize> {
    c.execute(
        "INSERT INTO semantic_receipts VALUES(1,1,1,?1,zeroblob(32),zeroblob(32),?2,?3)",
        params![
            [1u8; 32].as_slice(),
            count,
            envelope(b"semantic-revision-evidence")
        ],
    )
}

fn chunk(c: &Connection, id: i64, ordinal: i64, identity: u8) -> rusqlite::Result<usize> {
    c.execute(
        "INSERT INTO embedding_chunks VALUES(?1,1,?2,'line',?3,1,zeroblob(32),zeroblob(1536))",
        params![id, ordinal, envelope(b"semantic-chunk-provenance")],
    )?;
    c.execute(
        "INSERT INTO semantic_chunk_evidence VALUES(?1,?2,zeroblob(32),zeroblob(32))",
        params![id, [identity; 32].as_slice()],
    )
}

#[test]
fn fresh_initialization_runs_through_six_with_semantics_disabled() {
    let db = Database::open_in_memory(DatabaseOptions::default()).unwrap();
    assert_eq!(scalar(&db.conn, "PRAGMA user_version"), 6);
    assert_eq!(
        scalar(&db.conn, "SELECT count(*) FROM schema_migrations"),
        6
    );
    assert_eq!(
        rows(&db.conn, "semantic_control"),
        vec![vec![
            Value::Integer(1),
            Value::Integer(0),
            Value::Integer(0),
            Value::Null,
            Value::Null,
            Value::Null
        ]]
    );
    for table in [
        "semantic_file_state",
        "semantic_receipts",
        "semantic_chunk_evidence",
    ] {
        assert!(rows(&db.conn, table).is_empty());
    }
    assert_eq!(scalar(&db.conn, "PRAGMA temp_store"), 2);
}

#[test]
fn every_historical_version_preserves_rows_schema_and_fts() {
    for version in 1..=5 {
        let mut c = Connection::open_in_memory().unwrap();
        historical(&mut c, version);
        let mut tables = vec![
            "roots",
            "sessions",
            "files",
            "memberships",
            "schema_migrations",
        ];
        if version >= 3 {
            tables.extend(["content_sources", "content_segments"]);
        }
        if version >= 4 {
            tables.push("content_claims");
        }
        if version >= 5 {
            tables.extend(["semantic_generations", "embedding_sets", "embedding_chunks"]);
        }
        let before: Vec<_> = tables.iter().map(|t| rows(&c, t)).collect();
        let schema: Vec<(String, String)> = c
            .prepare("SELECT name,sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        upgrade(&mut c);
        for (table, expected) in tables.iter().zip(before) {
            if *table == "schema_migrations" {
                assert_eq!(&rows(&c, table)[..version as usize], expected);
            } else {
                assert_eq!(rows(&c, table), expected, "version {version}, {table}");
            }
        }
        for (name, sql) in schema {
            assert_eq!(
                c.query_row("SELECT sql FROM sqlite_master WHERE name=?1", [name], |r| r
                    .get::<_, String>(0))
                    .unwrap(),
                sql
            );
        }
        assert_eq!(scalar(&c, "PRAGMA user_version"), 6);
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM content_segments_fts WHERE content_segments_fts MATCH 'preservedtoken'"
            ),
            i64::from(version >= 3)
        );
        let snapshot = rows(&c, "semantic_control");
        migrate_semantic_evidence(&mut c).unwrap();
        assert_eq!(rows(&c, "semantic_control"), snapshot);
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM schema_migrations WHERE version=6"),
            1
        );
        assert!(
            !c.prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap()
        );
    }
}

#[test]
fn actual_reopening_upgrades_all_versions_and_never_reseeds_authority() {
    for version in 1..=5 {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("synthetic.sqlite3");
        let mut c = Connection::open(&path).unwrap();
        historical(&mut c, version);
        drop(c);
        let db = Database::open(&path, DatabaseOptions::default()).unwrap();
        assert_eq!(scalar(&db.conn, "PRAGMA user_version"), 6);
        db.conn
            .execute_batch("UPDATE semantic_control SET generation_high_water=100,policy_epoch=10")
            .unwrap();
        let before = rows(&db.conn, "schema_migrations");
        drop(db);
        let db = Database::open(&path, DatabaseOptions::default()).unwrap();
        assert_eq!(
            scalar(
                &db.conn,
                "SELECT generation_high_water FROM semantic_control"
            ),
            100
        );
        assert_eq!(
            scalar(&db.conn, "SELECT policy_epoch FROM semantic_control"),
            10
        );
        assert_eq!(rows(&db.conn, "schema_migrations"), before);
        assert_eq!(db.file_count().unwrap(), 1);
        assert!(!db.synthetic_content);
    }
}

#[test]
fn legacy_records_get_barriers_but_no_fabricated_evidence() {
    let mut c = legacy();
    migrate_semantic_evidence(&mut c).unwrap();
    assert_eq!(
        scalar(&c, "SELECT generation_high_water FROM semantic_control"),
        7
    );
    assert_eq!(
        rows(&c, "semantic_file_state"),
        vec![vec![
            Value::Integer(1),
            Value::Text("invalidated".into()),
            Value::Integer(7),
            Value::Integer(0)
        ]]
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_sets"), 1);
    assert_eq!(scalar(&c, "SELECT count(*) FROM embedding_chunks"), 1);
    assert!(rows(&c, "semantic_receipts").is_empty());
    assert!(rows(&c, "semantic_chunk_evidence").is_empty());
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM embedding_sets s JOIN semantic_receipts r ON r.set_id=s.id JOIN semantic_file_state f ON f.file_id=s.file_id AND f.phase='published' JOIN semantic_control p ON p.id=1 AND p.compatibility_identity=s.compatibility_identity AND p.policy_epoch=r.policy_epoch"
        ),
        0
    );
    assert!(
        c.execute_batch("UPDATE semantic_file_state SET phase='published'")
            .is_err()
    );
}

#[test]
fn authority_seeds_maximum_including_zero_duplicates_and_max_i64() {
    for maximum in [0, 7, i64::MAX] {
        let mut c = legacy();
        c.execute_batch("DELETE FROM embedding_sets; DELETE FROM semantic_generations;
            INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only)
            VALUES(2,x'02','synthetic',x'02','synthetic','synthetic',1,'file',0,0);").unwrap();
        c.execute(
            "INSERT INTO semantic_generations VALUES(1,?1),(2,?1)",
            [maximum],
        )
        .unwrap();
        migrate_semantic_evidence(&mut c).unwrap();
        assert_eq!(
            scalar(&c, "SELECT generation_high_water FROM semantic_control"),
            maximum
        );
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM semantic_file_state WHERE phase='invalidated' AND invalidated_through=(SELECT generation_high_water FROM semantic_control)"
            ),
            2
        );
        assert!(
            c.execute(
                "UPDATE semantic_generations SET generation=?1 WHERE file_id=1",
                [maximum]
            )
            .is_err()
        );
        if maximum == i64::MAX {
            assert!(
                c.execute_batch(
                    "UPDATE semantic_generations SET generation=generation+1 WHERE file_id=1"
                )
                .is_err()
            );
            assert_eq!(
                scalar(&c, "SELECT generation_high_water FROM semantic_control"),
                maximum
            );
        }
    }
}

#[test]
fn generation_never_reuses_deleted_values_and_rolls_back_atomically() {
    let mut c = legacy();
    migrate_semantic_evidence(&mut c).unwrap();
    {
        let tx = c.transaction().unwrap();
        tx.execute_batch("UPDATE semantic_generations SET generation=8 WHERE file_id=1")
            .unwrap();
        assert_eq!(
            scalar(&tx, "SELECT generation_high_water FROM semantic_control"),
            8
        );
        tx.rollback().unwrap();
    }
    assert_eq!(
        scalar(&c, "SELECT generation_high_water FROM semantic_control"),
        7
    );
    c.execute_batch("DELETE FROM memberships; DELETE FROM files;
        INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only)
        VALUES(1,x'01','synthetic',x'01','synthetic','synthetic',1,'file',0,0);").unwrap();
    assert!(
        c.execute_batch("INSERT INTO semantic_generations VALUES(1,7)")
            .is_err()
    );
    c.execute_batch("INSERT INTO semantic_generations VALUES(1,8)")
        .unwrap();
    assert_eq!(
        scalar(&c, "SELECT generation_high_water FROM semantic_control"),
        8
    );
    assert!(
        c.execute_batch("UPDATE semantic_control SET generation_high_water=7")
            .is_err()
    );
    assert!(c.execute_batch("DELETE FROM semantic_control").is_err());
}

#[test]
fn migration_failure_at_version_record_rolls_back_all_sidecars_and_retry_succeeds() {
    let mut c = legacy();
    let before = rows(&c, "embedding_sets");
    c.execute_batch("CREATE TRIGGER fail_six BEFORE INSERT ON schema_migrations WHEN new.version=6 BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
    assert!(migrate_semantic_evidence(&mut c).is_err());
    assert!(c.is_autocommit());
    assert_eq!(scalar(&c, "PRAGMA user_version"), 5);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM sqlite_master WHERE name IN ('semantic_control','semantic_file_state','semantic_receipts','semantic_chunk_evidence','semantic_file_state_recovery','semantic_evidence_generation_insert')"
        ),
        0
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations WHERE version=6"),
        0
    );
    assert_eq!(rows(&c, "embedding_sets"), before);
    c.execute_batch("DROP TRIGGER fail_six").unwrap();
    migrate_semantic_evidence(&mut c).unwrap();
}

#[test]
fn collision_and_corrupt_legacy_authority_reject_without_partial_upgrade() {
    for fault in [
        "CREATE TABLE semantic_chunk_evidence(collision INTEGER)",
        "PRAGMA ignore_check_constraints=ON; UPDATE semantic_generations SET generation=7.5; PRAGMA ignore_check_constraints=OFF;",
        "PRAGMA foreign_keys=OFF; DELETE FROM files; PRAGMA foreign_keys=ON;",
        "DROP TRIGGER semantic_generation_monotonic; UPDATE semantic_generations SET generation=6;",
    ] {
        let mut c = legacy();
        c.execute_batch(fault).unwrap();
        assert!(migrate_semantic_evidence(&mut c).is_err(), "{fault}");
        assert_eq!(scalar(&c, "PRAGMA user_version"), 5);
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM sqlite_master WHERE name='semantic_control'"
            ),
            0
        );
    }
}

#[test]
fn control_rejects_malformed_policy_and_epoch_regression() {
    let c = staging();
    for sql in [
        "UPDATE semantic_control SET policy_epoch=0",
        "UPDATE semantic_control SET generation_high_water=-1",
        "UPDATE semantic_control SET policy_epoch=1.5",
        "UPDATE semantic_control SET descriptor_version=2,policy_epoch=2",
        "UPDATE semantic_control SET descriptor=NULL,policy_epoch=2",
        "UPDATE semantic_control SET descriptor=x'01',policy_epoch=2",
        "UPDATE semantic_control SET descriptor=zeroblob(65537),policy_epoch=2",
        "UPDATE semantic_control SET compatibility_identity=upper(compatibility_identity),policy_epoch=2",
        "INSERT INTO semantic_control VALUES(1,8,1,NULL,NULL,NULL)",
        "INSERT INTO semantic_control VALUES(2,8,1,NULL,NULL,NULL)",
        "INSERT OR REPLACE INTO semantic_control VALUES(1,0,0,NULL,NULL,NULL)",
        "UPDATE semantic_control SET descriptor=descriptor||x'01'",
    ] {
        assert!(c.execute_batch(sql).is_err(), "{sql}");
    }
    let mut blob = envelope(b"semantic-compatibility-descriptor");
    blob[20] = 2;
    assert!(
        c.execute(
            "UPDATE semantic_control SET descriptor=?1,policy_epoch=2",
            [blob]
        )
        .is_err()
    );
    assert!(
        c.execute(
            "UPDATE semantic_control SET compatibility_identity=?1,policy_epoch=2",
            [format!("{}\0", "a".repeat(63))]
        )
        .is_err()
    );
    c.execute_batch("UPDATE semantic_control SET policy_epoch=2")
        .unwrap();
}

#[test]
fn lifecycle_rejects_invalid_phases_watermarks_epochs_and_edges() {
    let c = staging();
    for sql in [
        "UPDATE semantic_file_state SET phase='other'",
        "UPDATE semantic_file_state SET phase='published'",
        "UPDATE semantic_file_state SET invalidated_through=8",
        "UPDATE semantic_file_state SET invalidated_through=6",
        "UPDATE semantic_file_state SET invalidated_through=-1",
        "UPDATE semantic_file_state SET policy_epoch=2",
        "UPDATE semantic_file_state SET policy_epoch=0",
        "UPDATE semantic_file_state SET phase='invalidated',invalidated_through=7",
        "DELETE FROM semantic_file_state",
        "INSERT INTO semantic_file_state VALUES(1,'invalidated',8,1)",
        "INSERT INTO semantic_file_state VALUES(999,'invalidated',0,0)",
        "INSERT OR REPLACE INTO semantic_file_state VALUES(1,'claimed',0,1)",
    ] {
        assert!(c.execute_batch(sql).is_err(), "{sql}");
    }
    c.execute_batch("UPDATE semantic_file_state SET phase='invalidated',invalidated_through=8")
        .unwrap();
    assert!(
        c.execute_batch("UPDATE semantic_file_state SET phase='published'")
            .is_err()
    );
    assert!(
        c.execute_batch("UPDATE semantic_file_state SET phase='claimed'")
            .is_err()
    );
    c.execute_batch(
        "UPDATE semantic_generations SET generation=9 WHERE file_id=1;
        UPDATE semantic_file_state SET phase='claimed'",
    )
    .unwrap();
}

#[test]
fn receipts_reject_invalid_versions_counts_storage_and_frames() {
    for count in [0, -1, 1025, i64::MAX] {
        assert!(receipt(&staging(), count).is_err());
    }
    for (column, value) in [
        ("receipt_version", "2"),
        ("policy_epoch", "2"),
        ("document_revision_id", "zeroblob(32)"),
        ("native_path_digest", "zeroblob(31)"),
        ("extraction_rows_digest", "'text'"),
        ("expected_chunks", "1.5"),
        ("revision_evidence", "x'01'"),
        ("revision_evidence", "zeroblob(2097153)"),
    ] {
        let c = staging();
        let columns = [
            "set_id",
            "receipt_version",
            "policy_epoch",
            "document_revision_id",
            "native_path_digest",
            "extraction_rows_digest",
            "expected_chunks",
            "revision_evidence",
        ];
        let mut values = [
            "1",
            "1",
            "1",
            "?1",
            "zeroblob(32)",
            "zeroblob(32)",
            "1",
            "?2",
        ];
        values[columns.iter().position(|v| *v == column).unwrap()] = value;
        let sql = format!("INSERT INTO semantic_receipts VALUES({})", values.join(","));
        // Named ?1/?2 can disappear when replacing a column; bind by index only
        // when present, avoiding parameter-count errors as constraint evidence.
        let mut stmt = c.prepare(&sql).unwrap();
        if stmt.parameter_count() >= 1 {
            stmt.raw_bind_parameter(1, [1u8; 32].as_slice()).unwrap();
        }
        if stmt.parameter_count() >= 2 {
            stmt.raw_bind_parameter(2, envelope(b"semantic-revision-evidence"))
                .unwrap();
        }
        let error = stmt.raw_execute().unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation),
            "{column}: {error}"
        );
    }
    let c = staging();
    receipt(&c, 1).unwrap();
    assert!(receipt(&c, 1).is_err());
    assert!(
        c.execute_batch("UPDATE semantic_receipts SET expected_chunks=2")
            .is_err()
    );
}

#[test]
fn chunk_uniqueness_attachment_frames_and_publication_completeness() {
    let c = staging();
    receipt(&c, 2).unwrap();
    assert!(
        c.execute_batch(
            "INSERT INTO semantic_chunk_evidence VALUES(999,zeroblob(32),zeroblob(32),zeroblob(32))"
        )
        .is_err()
    );
    chunk(&c, 1, 0, 1).unwrap();
    assert!(
        c.execute_batch("UPDATE semantic_file_state SET phase='published'")
            .is_err()
    );
    assert!(chunk(&c, 2, 1, 1).is_err());
    c.execute(
        "INSERT INTO semantic_chunk_evidence VALUES(2,?1,zeroblob(32),zeroblob(32))",
        [[2u8; 32].as_slice()],
    )
    .unwrap();
    c.execute_batch("UPDATE semantic_file_state SET phase='published'")
        .unwrap();
    for sql in [
        "UPDATE embedding_chunks SET ordinal=9 WHERE id=1",
        "UPDATE embedding_sets SET observation_id=3",
        "UPDATE semantic_chunk_evidence SET input_sha256=zeroblob(32)",
        "DELETE FROM embedding_chunks WHERE id=1",
        "DELETE FROM semantic_chunk_evidence WHERE chunk_row_id=1",
        "DELETE FROM semantic_receipts",
        "UPDATE semantic_file_state SET phase='claimed'",
    ] {
        assert!(c.execute_batch(sql).is_err(), "{sql}");
    }
}

#[test]
fn chunk_evidence_rejects_malformed_shapes_and_provenance_bounds() {
    for location in [vec![1], vec![0; 16385], envelope(b"wrong-domain")] {
        let c = staging();
        receipt(&c, 1).unwrap();
        c.execute(
            "INSERT INTO embedding_chunks VALUES(1,1,0,'line',?1,1,zeroblob(32),zeroblob(1536))",
            [location],
        )
        .unwrap();
        assert!(
            c.execute(
                "INSERT INTO semantic_chunk_evidence VALUES(1,?1,zeroblob(32),zeroblob(32))",
                [[1u8; 32].as_slice()]
            )
            .is_err()
        );
    }
    for column in 0..3 {
        for value in ["zeroblob(31)", "zeroblob(33)", "'text'", "NULL"] {
            let c = staging();
            receipt(&c, 1).unwrap();
            chunk(&c, 1, 0, 1).unwrap();
            c.execute_batch("DELETE FROM semantic_chunk_evidence")
                .unwrap();
            let mut values = ["?1"; 3];
            values[column] = value;
            let error = c
                .execute(
                    &format!(
                        "INSERT INTO semantic_chunk_evidence VALUES(1,{})",
                        values.join(",")
                    ),
                    [[1u8; 32].as_slice()],
                )
                .unwrap_err();
            assert_eq!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::ConstraintViolation)
            );
        }
    }
}

#[test]
fn evidence_size_boundaries_use_correct_frames_to_isolate_length_checks() {
    for size in [65536, 65537] {
        let c = staging();
        let mut blob = envelope(b"semantic-compatibility-descriptor");
        blob.resize(size, 0);
        assert_eq!(
            c.execute(
                "UPDATE semantic_control SET descriptor=?1,policy_epoch=2",
                [blob]
            )
            .is_ok(),
            size == 65536
        );
    }
    for size in [2097152, 2097153] {
        let c = staging();
        let mut blob = envelope(b"semantic-revision-evidence");
        blob.resize(size, 0);
        assert_eq!(
            c.execute(
                "INSERT INTO semantic_receipts VALUES(1,1,1,?1,zeroblob(32),zeroblob(32),1,?2)",
                params![[1u8; 32].as_slice(), blob]
            )
            .is_ok(),
            size == 2097152
        );
    }
    for size in [16384, 16385] {
        let c = staging();
        receipt(&c, 1).unwrap();
        let mut blob = envelope(b"semantic-chunk-provenance");
        blob.resize(size, 0);
        c.execute(
            "INSERT INTO embedding_chunks VALUES(1,1,0,'line',?1,1,zeroblob(32),zeroblob(1536))",
            [blob],
        )
        .unwrap();
        assert_eq!(
            c.execute(
                "INSERT INTO semantic_chunk_evidence VALUES(1,?1,zeroblob(32),zeroblob(32))",
                [[1u8; 32].as_slice()]
            )
            .is_ok(),
            size == 16384
        );
    }
}

#[test]
fn evidence_cascades_without_orphans_and_control_survives_file_purge() {
    for delete in [
        "DELETE FROM embedding_sets",
        "DELETE FROM memberships; DELETE FROM files",
    ] {
        let c = staging();
        receipt(&c, 1).unwrap();
        chunk(&c, 1, 0, 1).unwrap();
        c.execute_batch("UPDATE semantic_file_state SET phase='published'")
            .unwrap();
        c.execute_batch(delete).unwrap();
        assert!(rows(&c, "semantic_receipts").is_empty());
        assert!(rows(&c, "semantic_chunk_evidence").is_empty());
        assert_eq!(
            scalar(&c, "SELECT generation_high_water FROM semantic_control"),
            8
        );
        assert!(
            !c.prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap()
        );
    }
    let c = staging();
    assert!(c.execute_batch("INSERT INTO semantic_receipts VALUES(999,1,1,zeroblob(32),zeroblob(32),zeroblob(32),1,x'01')").is_err());
}
