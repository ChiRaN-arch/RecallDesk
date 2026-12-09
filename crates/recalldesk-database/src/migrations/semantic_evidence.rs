//! Additive migration 6 only. Historical migrations and semantic writers stay separate.
use crate::{Error, Result};
use rusqlite::{Connection, TransactionBehavior};

pub(crate) fn migrate_semantic_evidence(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version == 6 {
        return Ok(());
    }
    if version != 5 {
        return Err(Error::UnsupportedSchema(version));
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Recheck after acquiring writer ownership. Never adopt an unknown history.
    let locked_version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if locked_version != 5 {
        return Err(Error::UnsupportedSchema(locked_version));
    }
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])?
        || tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM semantic_generations
              WHERE typeof(generation)<>'integer' OR generation<0)
             OR EXISTS(SELECT 1 FROM embedding_sets s
               JOIN semantic_generations g ON g.file_id=s.file_id
               WHERE typeof(s.source_claim_generation)<>'integer'
                 OR s.source_claim_generation<=0 OR s.source_claim_generation>g.generation)",
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(Error::InvalidInput(
            "invalid legacy semantic generation authority",
        ));
    }
    // Install guards only after grandfathering legacy counters (which can be
    // duplicated across files). Their maximum is the floor for all future writes.
    tx.execute_batch(include_str!("../semantic_evidence_schema.sql"))?;
    tx.execute(
        "INSERT INTO schema_migrations(version,applied_ms) VALUES(6,?1)",
        [crate::database::now_ms()?],
    )?;
    tx.pragma_update(None, "user_version", 6)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests;
