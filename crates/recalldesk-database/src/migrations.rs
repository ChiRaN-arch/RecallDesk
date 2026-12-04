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
