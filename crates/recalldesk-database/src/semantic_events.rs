//! Version-6 semantic barriers used only inside authoritative database writes.
//! No public semantic mutation surface is exposed by this module.
use crate::{Error, Result};
use rusqlite::{OptionalExtension, Transaction, params};

const MAX_ROOT_FILES: i64 = 20_000;

pub(crate) fn invalidate_file(tx: &Transaction<'_>, file: i64) -> Result<()> {
    let current: Option<i64> = tx
        .query_row(
            "SELECT generation FROM semantic_generations WHERE file_id=?1",
            [file],
            |r| r.get(0),
        )
        .optional()?;
    if current.is_none() {
        return Ok(());
    }
    let high: i64 = tx.query_row(
        "SELECT generation_high_water FROM semantic_control WHERE id=1",
        [],
        |r| r.get(0),
    )?;
    let next = high.checked_add(1).ok_or(Error::NumericRange)?;
    if tx.execute(
        "UPDATE semantic_generations SET generation=?1 WHERE file_id=?2",
        params![next, file],
    )? != 1
    {
        return Err(Error::InvalidTransition);
    }
    if tx.execute(
        "UPDATE semantic_file_state SET phase='invalidated',invalidated_through=?1,policy_epoch=(SELECT policy_epoch FROM semantic_control WHERE id=1) WHERE file_id=?2",
        params![next, file],
    )? != 1 {
        return Err(Error::InvalidTransition);
    }
    tx.execute("DELETE FROM embedding_sets WHERE file_id=?1", [file])?;
    Ok(())
}

pub(crate) fn invalidate_root(tx: &Transaction<'_>, root: i64) -> Result<()> {
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM memberships m JOIN semantic_generations g ON g.file_id=m.file_id WHERE m.root_id=?1",
        [root],
        |r| r.get(0),
    )?;
    if count > MAX_ROOT_FILES {
        return Err(Error::ResourceLimit("semantic root invalidation files"));
    }
    let mut stmt = tx.prepare("SELECT m.file_id FROM memberships m JOIN semantic_generations g ON g.file_id=m.file_id WHERE m.root_id=?1 ORDER BY m.file_id")?;
    let files = stmt
        .query_map([root], |r| r.get::<_, i64>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);
    for file in files {
        // A publication owned by another still-authorized root is unaffected
        // by this root's option or membership change. A claimed phase has no
        // durable root identity and must always be invalidated.
        let other_published: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM semantic_file_state f JOIN semantic_generations g ON g.file_id=f.file_id JOIN embedding_sets s ON s.file_id=g.file_id AND s.source_claim_generation=g.generation JOIN semantic_receipts e ON e.set_id=s.id JOIN roots r ON r.id=s.root_id AND r.enabled=1 WHERE f.file_id=?1 AND f.phase='published' AND s.root_id<>?2)",
            params![file, root], |r| r.get(0),
        )?;
        if other_published {
            continue;
        }
        invalidate_file(tx, file)?;
    }
    Ok(())
}

/// A process restart never restores a publishing capability from persisted
/// claimed state. Bounded recovery consumes new global generations atomically.
pub(crate) fn recover_claims(tx: &Transaction<'_>) -> Result<usize> {
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM semantic_file_state WHERE phase='claimed'",
        [],
        |r| r.get(0),
    )?;
    if count > MAX_ROOT_FILES {
        return Err(Error::ResourceLimit("semantic interrupted claims"));
    }
    let mut stmt = tx.prepare(
        "SELECT file_id FROM semantic_file_state WHERE phase='claimed' ORDER BY file_id",
    )?;
    let files = stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);
    for file in &files {
        invalidate_file(tx, *file)?;
    }
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, DatabaseOptions, RootOptions};
    use rusqlite::Connection;

    fn fixture() -> Database {
        let db = Database::open_in_memory(DatabaseOptions::default()).unwrap();
        db.conn.execute_batch("INSERT INTO roots(id,path,display_path,max_depth,exclude_hidden,enabled) VALUES(1,x'01','one',1,0,1),(2,x'02','two',1,0,1);
            INSERT INTO sessions(id,root_id,state) VALUES(1,1,'completed'),(2,2,'completed');
            INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(1,x'03','file',x'03','file','file',1,'file',0,0),(2,x'04','other',x'04','other','other',1,'file',0,0);
            INSERT INTO memberships VALUES(1,1,1),(2,1,2),(2,2,2);
            INSERT INTO semantic_generations VALUES(1,1),(2,2);
            INSERT INTO semantic_file_state VALUES(1,'invalidated',1,0),(2,'invalidated',2,0);").unwrap();
        db
    }

    fn high(c: &Connection) -> i64 {
        c.query_row(
            "SELECT generation_high_water FROM semantic_control",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn root_barrier_covers_overlap_and_preserves_unrelated_file() {
        let mut db = fixture();
        let tx = db.conn.transaction().unwrap();
        invalidate_root(&tx, 1).unwrap();
        tx.commit().unwrap();
        assert_eq!(high(&db.conn), 3);
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT generation FROM semantic_generations WHERE file_id=2",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            2
        );
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT phase FROM semantic_file_state WHERE file_id=1",
                    [],
                    |r| r.get::<_, String>(0)
                )
                .unwrap(),
            "invalidated"
        );
    }

    #[test]
    fn rollback_and_overflow_preserve_authority_and_membership() {
        let mut db = fixture();
        {
            let tx = db.conn.transaction().unwrap();
            invalidate_root(&tx, 1).unwrap();
            tx.execute("UPDATE roots SET enabled=0 WHERE id=1", [])
                .unwrap();
            // Dropping a transaction models a failure after the barrier.
        }
        assert_eq!(high(&db.conn), 2);
        assert!(
            db.conn
                .query_row("SELECT enabled FROM roots WHERE id=1", [], |r| r
                    .get::<_, bool>(0))
                .unwrap()
        );
        db.conn
            .execute(
                "UPDATE semantic_control SET generation_high_water=9223372036854775807",
                [],
            )
            .unwrap();
        let tx = db.conn.transaction().unwrap();
        assert!(matches!(invalidate_root(&tx, 1), Err(Error::NumericRange)));
        drop(tx);
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT generation FROM semantic_generations WHERE file_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
    }

    #[test]
    fn root_option_change_is_atomic_and_noop_keeps_generation() {
        let mut db = fixture();
        db.update_root(
            1,
            RootOptions {
                max_depth: 1,
                exclude_hidden: false,
                enabled: true,
            },
        )
        .unwrap();
        assert_eq!(high(&db.conn), 2);
        db.update_root(
            1,
            RootOptions {
                max_depth: 1,
                exclude_hidden: false,
                enabled: false,
            },
        )
        .unwrap();
        assert_eq!(high(&db.conn), 3);
        db.update_root(
            1,
            RootOptions {
                max_depth: 1,
                exclude_hidden: false,
                enabled: true,
            },
        )
        .unwrap();
        assert_eq!(high(&db.conn), 4);
    }

    #[test]
    fn synthetic_content_claim_and_delete_share_their_semantic_barriers() {
        let mut db = fixture();
        db.synthetic_content = true;
        let claim = db.claim_synthetic_content(1, 1).unwrap();
        assert_eq!(claim.generation(), 1);
        assert_eq!(high(&db.conn), 3);
        db.conn.execute("INSERT INTO content_sources(file_id,root_id,session_id,observation_id,source_size,state,parser_identity,warning_summary) VALUES(1,1,1,1,1,'completed','synthetic','')", []).unwrap();
        db.delete_synthetic_content(1).unwrap();
        assert_eq!(high(&db.conn), 4);
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM content_sources", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT invalidated_through FROM semantic_file_state WHERE file_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            4
        );
    }

    #[test]
    fn file_purge_and_recreation_never_reuse_global_generation() {
        let mut db = fixture();
        db.remove_root(1).unwrap();
        db.remove_root(2).unwrap();
        db.purge_unreferenced().unwrap();
        let before = high(&db.conn);
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM semantic_generations", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        db.conn.execute("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(1,x'03','file',x'03','file','file',2,'file',0,0)", []).unwrap();
        db.conn
            .execute(
                "INSERT INTO semantic_generations(file_id,generation) VALUES(1,?1)",
                [before + 1],
            )
            .unwrap();
        assert_eq!(high(&db.conn), before + 1);
    }
}
