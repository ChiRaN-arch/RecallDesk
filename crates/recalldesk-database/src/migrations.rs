use crate::Result;
use rusqlite::Connection;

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
