use crate::Result;
use rusqlite::Connection;

mod semantic_evidence;
pub(crate) use semantic_evidence::migrate_semantic_evidence;

// Additive and inert: no semantic mutation API is enabled by this migration.
pub(crate) fn migrate_semantic(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version >= 5 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch(include_str!("semantic_schema.sql"))?;
    tx.execute(
        "INSERT INTO schema_migrations(version,applied_ms) VALUES(5,?1)",
        [super::database::now_ms()?],
    )?;
    tx.pragma_update(None, "user_version", 5)?;
    tx.commit()?;
    Ok(())
}

// Migration 1 remains the historical M2 schema. These indexes directly cover
// authoritative columns, so no separate search table can become stale.
pub(crate) fn migrate_search(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 2 {
        let tx = conn.transaction()?;
        tx.execute_batch("CREATE INDEX files_search_filename ON files(search_filename,id); CREATE INDEX files_display_filename ON files(display_filename,id);")?;
        tx.execute(
            "INSERT INTO schema_migrations(version,applied_ms) VALUES(2,?1)",
            [super::database::now_ms()?],
        )?;
        tx.pragma_update(None, "user_version", 2)?;
        tx.commit()?;
    }
    Ok(())
}

// M5.B schema is inert for on-disk databases: content mutations are permitted
// only by the synthetic in-memory API. Historical migrations stay unchanged.
pub(crate) fn migrate_content(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version >= 3 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TABLE content_sources(
            id INTEGER PRIMARY KEY,
            file_id INTEGER NOT NULL UNIQUE REFERENCES files(id) ON DELETE CASCADE,
            root_id INTEGER NOT NULL,
            session_id INTEGER NOT NULL,
            observation_id INTEGER NOT NULL CHECK(observation_id >= 0),
            source_size INTEGER NOT NULL CHECK(source_size >= 0),
            modified_s INTEGER, modified_ns INTEGER,
            state TEXT NOT NULL CHECK(state IN ('completed','partial')),
            parser_identity TEXT NOT NULL,
            warning_summary TEXT NOT NULL,
            FOREIGN KEY(root_id,file_id) REFERENCES memberships(root_id,file_id) ON DELETE CASCADE,
            FOREIGN KEY(session_id,root_id) REFERENCES sessions(id,root_id)
        );
        CREATE TABLE content_segments(
            id INTEGER PRIMARY KEY,
            source_id INTEGER NOT NULL REFERENCES content_sources(id) ON DELETE CASCADE,
            ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
            text TEXT NOT NULL,
            location_kind TEXT NOT NULL,
            location_data BLOB NOT NULL,
            location_version INTEGER NOT NULL CHECK(location_version = 1),
            UNIQUE(source_id,ordinal)
        );
        CREATE INDEX content_segments_source ON content_segments(source_id,ordinal);
        CREATE VIRTUAL TABLE content_segments_fts USING fts5(text, content='content_segments', content_rowid='id', tokenize='unicode61');
        CREATE TRIGGER content_segments_ai AFTER INSERT ON content_segments BEGIN
            INSERT INTO content_segments_fts(rowid,text) VALUES(new.id,new.text);
        END;
        CREATE TRIGGER content_segments_ad AFTER DELETE ON content_segments BEGIN
            INSERT INTO content_segments_fts(content_segments_fts,rowid,text) VALUES('delete',old.id,old.text);
        END;
        CREATE TRIGGER content_segments_au AFTER UPDATE ON content_segments BEGIN
            INSERT INTO content_segments_fts(content_segments_fts,rowid,text) VALUES('delete',old.id,old.text);
            INSERT INTO content_segments_fts(rowid,text) VALUES(new.id,new.text);
        END;",
    )?;
    tx.execute(
        "INSERT INTO schema_migrations(version,applied_ms) VALUES(3,?1)",
        [super::database::now_ms()?],
    )?;
    tx.pragma_update(None, "user_version", 3)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn migrate_content_claims(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version >= 4 {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch("CREATE TABLE content_claims(file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE, generation INTEGER NOT NULL CHECK(generation BETWEEN 0 AND 9223372036854775807));")?;
    tx.execute(
        "INSERT INTO schema_migrations(version,applied_ms) VALUES(4,?1)",
        [super::database::now_ms()?],
    )?;
    tx.pragma_update(None, "user_version", 4)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod semantic_tests {
    use super::*;

    fn historical(version: i64) -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        c.execute_batch(include_str!("../tests/fixtures/m2_schema.sql"))
            .unwrap();
        c.execute_batch("PRAGMA foreign_keys=ON; INSERT INTO roots VALUES(1,x'01','synthetic',1,0,1); INSERT INTO sessions(id,root_id,state) VALUES(1,1,'completed'); INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(1,x'01','synthetic',x'01','synthetic','synthetic',1,'file',0,0); INSERT INTO memberships VALUES(1,1,1);").unwrap();
        if version >= 2 {
            migrate_search(&mut c).unwrap();
        }
        if version >= 3 {
            migrate_content(&mut c).unwrap();
            c.execute_batch("INSERT INTO content_sources VALUES(1,1,1,1,0,1,NULL,NULL,'completed','synthetic',''); INSERT INTO content_segments VALUES(1,1,0,'preservedtoken','line',x'01',1);").unwrap();
        }
        if version >= 4 {
            migrate_content_claims(&mut c).unwrap();
        }
        c
    }

    #[test]
    fn semantic_historical_and_idempotent() {
        for version in 1..=4 {
            let mut c = historical(version);
            migrate_search(&mut c).unwrap();
            migrate_content(&mut c).unwrap();
            migrate_content_claims(&mut c).unwrap();
            migrate_semantic(&mut c).unwrap();
            migrate_semantic(&mut c).unwrap();
            assert_eq!(
                c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                5
            );
            assert_eq!(
                c.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                1
            );
            assert_eq!(c.query_row("SELECT count(*) FROM content_segments_fts WHERE content_segments_fts MATCH 'preservedtoken'", [], |r| r.get::<_, i64>(0)).unwrap(), i64::from(version >= 3));
        }
    }

    #[test]
    fn semantic_failure_rolls_back() {
        let mut c = historical(4);
        c.execute_batch("CREATE TABLE embedding_chunks(collision INTEGER)")
            .unwrap();
        assert!(migrate_semantic(&mut c).is_err());
        assert_eq!(
            c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            4
        );
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='semantic_generations'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM schema_migrations WHERE version=5",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        c.execute_batch("DROP TABLE embedding_chunks").unwrap();
        migrate_semantic(&mut c).unwrap();
    }

    #[test]
    fn semantic_constraints() {
        let mut c = historical(4);
        migrate_semantic(&mut c).unwrap();
        c.execute_batch("INSERT INTO semantic_generations VALUES(1,1)")
            .unwrap();
        let set = "INSERT INTO embedding_sets VALUES(1,1,1,1,0,1,NULL,NULL,1,zeroblob(32),zeroblob(32),'validated','compatible',1,'f32le',384,'complete')";
        c.execute_batch(set).unwrap();
        assert!(c.execute_batch(set).is_err());
        assert!(
            c.execute_batch("UPDATE embedding_sets SET source_claim_generation=2")
                .is_err()
        );
        assert!(
            c.execute_batch("UPDATE semantic_generations SET generation=0")
                .is_err()
        );
        for length in [0, 1535, 1537] {
            assert!(c.execute("INSERT INTO embedding_chunks VALUES(1,1,0,'line',x'01',1,zeroblob(32),zeroblob(?1))", [length]).is_err());
        }
        let chunk =
            "INSERT INTO embedding_chunks VALUES(1,1,0,'line',x'01',1,zeroblob(32),zeroblob(1536))";
        c.execute_batch(chunk).unwrap();
        assert!(c.execute_batch("INSERT INTO embedding_chunks SELECT 2,set_id,ordinal,location_kind,location_data,location_version,text_digest,vector FROM embedding_chunks").is_err());
        assert!(
            c.execute_batch("UPDATE embedding_chunks SET set_id=999")
                .is_err()
        );
        c.execute_batch(
            "UPDATE semantic_generations SET generation=2; DELETE FROM semantic_generations",
        )
        .unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM embedding_chunks", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
