//! Bounded synthetic semantic invalidation and fail-closed recovery probes.
//! Logical deletion removes rows; SQLite page/WAL remnants are not forensic erasure.
use super::{PublicationError as E, Result, bounded_write, check};
use crate::CancellationToken;
use rusqlite::{Connection, OptionalExtension, params};

const MAX_FILES: i64 = 20_000;

/// Advance the database-owned per-file generation and optionally remove its
/// publication in the same transaction. Any failure rolls both effects back.
fn invalidate(
    c: &mut Connection,
    file: i64,
    delete: bool,
    cancel: &CancellationToken,
) -> Result<i64> {
    super::require_legacy_lab_schema(c)?;
    bounded_write(c, cancel, |tx, _| {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM files WHERE id=?1)",
            [file],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(E::StaleOrUnauthorized);
        }
        tx.execute("INSERT INTO semantic_generations(file_id,generation) VALUES(?1,0) ON CONFLICT(file_id) DO NOTHING", [file])?;
        if tx.execute("UPDATE semantic_generations SET generation=generation+1 WHERE file_id=?1 AND generation<9223372036854775807", [file])? != 1 {
            return Err(E::GenerationOverflow);
        }
        let generation: i64 = tx.query_row(
            "SELECT generation FROM semantic_generations WHERE file_id=?1",
            [file],
            |r| r.get(0),
        )?;
        if delete {
            tx.execute("DELETE FROM embedding_sets WHERE file_id=?1", [file])?;
        }
        Ok(generation)
    })
}

/// Invalidate a bounded set of files authorized by a root. This is suitable for
/// disable/revoke events; callers must invoke it before restoring authorization.
fn invalidate_root(c: &mut Connection, root: i64, cancel: &CancellationToken) -> Result<usize> {
    super::require_legacy_lab_schema(c)?;
    bounded_write(c, cancel, |tx, start| {
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM memberships WHERE root_id=?1",
            [root],
            |r| r.get(0),
        )?;
        if count > MAX_FILES {
            return Err(E::ResourceLimit);
        }
        let mut stmt =
            tx.prepare("SELECT file_id FROM memberships WHERE root_id=?1 ORDER BY file_id")?;
        let files = stmt
            .query_map([root], |r| r.get::<_, i64>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for file in &files {
            check(cancel, start)?;
            tx.execute("INSERT INTO semantic_generations(file_id,generation) VALUES(?1,0) ON CONFLICT(file_id) DO NOTHING", [file])?;
            if tx.execute("UPDATE semantic_generations SET generation=generation+1 WHERE file_id=?1 AND generation<9223372036854775807", [file])? != 1 { return Err(E::GenerationOverflow); }
            tx.execute("DELETE FROM embedding_sets WHERE file_id=?1", [file])?;
        }
        Ok(files.len())
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Recovery {
    Empty,
    RejectedIncomplete,
    RejectedCorrupt,
    RejectedUnverifiable,
}

/// Check persisted rows only against independently authoritative current rows.
/// Migration 5 lacks revision/chunk IDs and expected counts, so it cannot mint a
/// D.4 receipt; even structurally valid rows are quarantined from reconstruction.
fn reconstruct(
    c: &Connection,
    file: i64,
    compatibility: &str,
    max_chunks: usize,
) -> Result<Recovery> {
    if c.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? != 5 {
        return Ok(Recovery::RejectedUnverifiable);
    }
    let set: Option<(i64, i64, i64, i64, String, i64)> = c.query_row(
        "SELECT s.id,s.root_id,s.session_id,s.observation_id,s.compatibility_identity,s.source_claim_generation
         FROM embedding_sets s JOIN semantic_generations g ON g.file_id=s.file_id AND g.generation=s.source_claim_generation
         JOIN files f ON f.id=s.file_id AND f.size=s.source_size AND f.modified_s IS s.modified_s AND f.modified_ns IS s.modified_ns
         JOIN memberships m ON m.file_id=s.file_id AND m.root_id=s.root_id AND m.last_session_id=s.session_id
         JOIN roots r ON r.id=m.root_id AND r.enabled=1
         JOIN content_claims cc ON cc.file_id=s.file_id AND cc.generation=s.observation_id
         JOIN content_sources cs ON cs.file_id=s.file_id AND cs.root_id=s.root_id AND cs.session_id=s.session_id AND cs.observation_id=s.observation_id AND cs.state='completed' AND cs.source_size=s.source_size AND cs.modified_s IS s.modified_s AND cs.modified_ns IS s.modified_ns
         WHERE s.file_id=?1 AND s.compatibility_identity=?2 AND s.state='complete' LIMIT 1",
        params![file, compatibility], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?;
    let Some((set, _, _, _, _, _)) = set else {
        return Ok(Recovery::Empty);
    };
    let count: i64 = c.query_row(
        "SELECT count(*) FROM embedding_chunks WHERE set_id=?1",
        [set],
        |r| r.get(0),
    )?;
    if count <= 0 || count as usize > max_chunks || count as usize > 1024 {
        return Ok(Recovery::RejectedIncomplete);
    }
    let integrity: bool = c.query_row("SELECT NOT EXISTS(SELECT 1 FROM embedding_chunks WHERE set_id=?1 AND (length(vector)<>1536 OR length(text_digest)<>32 OR location_version<>1 OR length(location_data)=0)) AND (SELECT min(ordinal) FROM embedding_chunks WHERE set_id=?1)=0 AND (SELECT max(ordinal) FROM embedding_chunks WHERE set_id=?1)=(SELECT count(*)-1 FROM embedding_chunks WHERE set_id=?1)", [set], |r| r.get(0))?;
    if !integrity {
        return Ok(Recovery::RejectedCorrupt);
    }
    Ok(Recovery::RejectedUnverifiable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic_publication::semantic_search::tests::{connection, publish_values, unit};

    #[test]
    fn migration_six_cannot_use_legacy_lifecycle_or_reconstruction_probes() {
        let mut c = connection();
        publish_values(&mut c, 1, &[unit(0, 1.0)]);
        crate::migrations::migrate_semantic_evidence(&mut c).unwrap();
        assert_eq!(
            invalidate(&mut c, 1, true, &CancellationToken::default()),
            Err(E::UnsupportedSchema(6))
        );
        assert_eq!(
            invalidate_root(&mut c, 1, &CancellationToken::default()),
            Err(E::UnsupportedSchema(6))
        );
        assert_eq!(
            reconstruct(&c, 1, &"ab".repeat(32), 1024).unwrap(),
            Recovery::RejectedUnverifiable
        );
    }

    #[test]
    fn invalidation_supersedes_claim_and_is_idempotent_with_logical_delete() {
        let mut c = connection();
        let claim = publish_values(&mut c, 1, &[unit(0, 1.0)]);
        let before: i64 = c
            .query_row(
                "SELECT generation FROM semantic_generations WHERE file_id=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(before > 0);
        let next = invalidate(&mut c, 1, true, &CancellationToken::default()).unwrap();
        assert!(next > before);
        assert_eq!(
            c.query_row::<i64, _, _>(
                "SELECT count(*) FROM embedding_sets WHERE file_id=1",
                [],
                |r| r.get(0)
            )
            .unwrap(),
            0
        );
        let stale_result = super::super::tests::result(&claim.document);
        assert_eq!(
            super::super::publish(
                &mut c,
                &claim,
                &stale_result,
                &CancellationToken::default(),
                |_, _| Ok(())
            ),
            Err(E::StaleOrUnauthorized)
        );
        assert_eq!(
            invalidate(&mut c, 1, true, &CancellationToken::default()).unwrap(),
            next + 1
        );
    }

    #[test]
    fn reconstruction_rejects_unverifiable_migration_five_receipt() {
        let mut c = connection();
        publish_values(&mut c, 1, &[unit(0, 1.0)]);
        let compatibility = "ab".repeat(32);
        assert_eq!(
            reconstruct(&c, 1, &compatibility, 1024).unwrap(),
            Recovery::RejectedUnverifiable
        );
        assert_eq!(reconstruct(&c, 1, "wrong", 1024).unwrap(), Recovery::Empty);
        assert_eq!(
            reconstruct(&c, 1, &compatibility, 0).unwrap(),
            Recovery::RejectedIncomplete
        );
    }

    #[test]
    fn root_invalidation_is_atomic_and_overflow_rolls_back_prior_files() {
        let mut c = connection();
        c.execute("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(2,x'02','x',x'02','x','x',1,'file',0,0)", []).unwrap();
        c.execute("INSERT INTO memberships VALUES(1,2,1)", [])
            .unwrap();
        c.execute("INSERT INTO semantic_generations VALUES(1,1)", [])
            .unwrap();
        c.execute(
            "INSERT INTO semantic_generations VALUES(2,9223372036854775807)",
            [],
        )
        .unwrap();
        assert_eq!(
            invalidate_root(&mut c, 1, &CancellationToken::default()),
            Err(E::GenerationOverflow)
        );
        assert_eq!(
            c.query_row::<i64, _, _>(
                "SELECT generation FROM semantic_generations WHERE file_id=1",
                [],
                |r| r.get(0)
            )
            .unwrap(),
            1
        );
    }
}
