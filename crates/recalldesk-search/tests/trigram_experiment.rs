//! Opt-in experiment only: no production schema or synchronization policy.
mod support;
use rusqlite::{Connection, functions::FunctionFlags, params};
use std::{path::Path, time::Instant};
use support::Fixture;

fn setup(conn: &Connection) {
    conn.create_scalar_function(
        "experiment_parent",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let path = ctx.get::<String>(0)?;
            Ok(Path::new(&path)
                .parent()
                .map(|p| p.to_string_lossy().to_lowercase())
                .unwrap_or_default())
        },
    )
    .unwrap();
}
fn create_index(conn: &Connection) {
    // Case-sensitive tokenizer on Rust-lowercased text avoids introducing a
    // different case-folding policy. Full detail permits literal long phrases.
    conn.execute_batch("CREATE VIRTUAL TABLE experiment_trigram USING fts5(filename,parent,tokenize='trigram case_sensitive 1'); INSERT INTO experiment_trigram(rowid,filename,parent) SELECT id,search_filename,experiment_parent(display_path) FROM files;").unwrap();
}
fn query(column: &str, strategy: &str, term: &str) -> (String, String) {
    let source = if column == "parent" {
        "experiment_parent(f.display_path)"
    } else {
        "f.search_filename"
    };
    let index = if strategy == "btree" && column == "filename" {
        " INDEXED BY files_search_filename"
    } else {
        " NOT INDEXED"
    };
    let eligible = term.chars().count() >= 3;
    let (from, predicate, value) = if strategy == "trigram" && eligible {
        (
            "experiment_trigram t JOIN files f ON f.id=t.rowid".to_owned(),
            format!("experiment_trigram MATCH ?1 AND instr({source},?2)>0"),
            format!("{column} : \"{}\"", term.replace('"', "\"\"")),
        )
    } else {
        (
            format!("files f{index}"),
            format!("instr({source},?2)>0 AND ?1 IS NOT NULL"),
            term.to_owned(),
        )
    };
    let order = if strategy == "trigram" && eligible {
        "t.rowid"
    } else {
        "f.id"
    };
    (
        format!(
            "SELECT f.id FROM {from} WHERE {predicate} AND EXISTS(SELECT 1 FROM memberships m JOIN roots r ON r.id=m.root_id AND r.enabled=1 JOIN sessions s ON s.id=m.last_session_id AND s.root_id=m.root_id WHERE m.file_id=f.id) ORDER BY {order} LIMIT 2049"
        ),
        value,
    )
}
fn ids(conn: &Connection, column: &str, strategy: &str, term: &str) -> Vec<i64> {
    let (sql, value) = query(column, strategy, term);
    conn.prepare(&sql)
        .unwrap()
        .query_map(params![value, term], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}
fn checkpoint_size(fixture: &Fixture, conn: &Connection) -> u64 {
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    std::fs::metadata(&fixture.path).unwrap().len()
}
fn update_batch(conn: &mut Connection, indexed: bool, records: usize) -> f64 {
    let start = Instant::now();
    let tx = conn.transaction().unwrap();
    {
        let mut update = tx
            .prepare("UPDATE files SET search_filename=search_filename||'-updated' WHERE id=?1")
            .unwrap();
        let mut sync = tx.prepare("UPDATE experiment_trigram SET filename=(SELECT search_filename FROM files WHERE id=?1) WHERE rowid=?1").unwrap();
        for id in 1..=records as i64 {
            update.execute([id]).unwrap();
            if indexed {
                sync.execute([id]).unwrap();
            }
        }
    }
    tx.commit().unwrap();
    start.elapsed().as_secs_f64() * 1000.0
}

#[test]
#[ignore = "opt-in temporary FTS5 comparison; no production migration"]
fn compare_trigram_with_authorized_btree_and_table_scans() {
    for count in [10_000, 100_000] {
        if std::env::var_os("RECALLDESK_SEARCH_BENCH_SMALL").is_some() && count > 10_000 {
            continue;
        }
        let fixture = Fixture::empty();
        fixture.seed(support::benchmark_records(count));
        let mut conn = fixture.raw();
        setup(&conn);
        let baseline = checkpoint_size(&fixture, &conn);
        let start = Instant::now();
        create_index(&conn);
        let creation = start.elapsed().as_secs_f64() * 1000.0;
        let size = checkpoint_size(&fixture, &conn);
        println!(
            "FTS records={count} db_bytes={size} baseline_bytes={baseline} overhead_bytes={} create_ms={creation:.3}",
            size - baseline
        );
        for (label, column, term) in [
            ("common", "filename", "ignment"),
            ("rare", "filename", "ignment-000000"),
            ("no_match", "filename", "definitely-nonexistent"),
            ("path", "parent", "university"),
            ("short", "filename", "fi"),
            ("unicode_short", "filename", "資料"),
            ("unicode_trigram", "filename", "資料-"),
        ] {
            let expected = ids(&conn, column, "table", term);
            for strategy in ["table", "btree", "trigram"] {
                if label == "common" {
                    let (sql, value) = query(column, strategy, term);
                    let plan = conn
                        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                        .unwrap()
                        .query_map(params![value, term], |r| r.get::<_, String>(3))
                        .unwrap()
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .unwrap();
                    println!("FTS records={count} strategy={strategy} plan={plan:?}");
                }
                let mut timings = Vec::new();
                for _ in 0..20 {
                    let start = Instant::now();
                    let actual = ids(&conn, column, strategy, term);
                    timings.push(start.elapsed().as_secs_f64() * 1000.0);
                    assert_eq!(actual, expected, "{column} {term} {strategy}");
                }
                timings.sort_by(f64::total_cmp);
                let n = timings.len();
                println!(
                    "FTS records={count} case={label} strategy={strategy} min={:.4} median={:.4} p95={:.4} max={:.4} candidates={} results={} complete={} fallback={}",
                    timings[0],
                    (timings[9] + timings[10]) / 2.0,
                    timings[18],
                    timings[n - 1],
                    expected.len().min(2048),
                    expected.len().min(25),
                    expected.len() < 2049,
                    strategy == "trigram" && term.chars().count() < 3
                );
            }
        }
        let mut plain = Vec::new();
        let mut indexed = Vec::new();
        for _ in 0..5 {
            plain.push(update_batch(&mut conn, false, 1000));
            conn.execute_batch("UPDATE files SET search_filename=substr(search_filename,1,length(search_filename)-8) WHERE id<=1000").unwrap();
            indexed.push(update_batch(&mut conn, true, 1000));
            conn.execute_batch("UPDATE files SET search_filename=substr(search_filename,1,length(search_filename)-8) WHERE id<=1000; UPDATE experiment_trigram SET filename=(SELECT search_filename FROM files WHERE files.id=experiment_trigram.rowid) WHERE rowid<=1000").unwrap();
        }
        plain.sort_by(f64::total_cmp);
        indexed.sort_by(f64::total_cmp);
        println!(
            "FTS records={count} update1000_plain_ms={plain:?} update1000_with_manual_sync_ms={indexed:?}"
        );
        conn.execute("UPDATE roots SET enabled=0 WHERE id=?1", [fixture.root_id])
            .unwrap();
        assert!(ids(&conn, "filename", "trigram", "ignment").is_empty());
        // All connections/statements close before TempDir cleanup.
        drop(conn);
    }
}

#[test]
fn experimental_trigram_preserves_literal_punctuation_and_unicode() {
    let fixture = Fixture::new(&[
        "100%_done.txt",
        "a\"quoted.txt",
        "ÉCOLE.txt",
        "資料まとめ.txt",
    ]);
    let conn = fixture.raw();
    setup(&conn);
    create_index(&conn);
    for term in ["%_d", "a\"q", "éco", "資料ま", "txt", "fi", "資料"] {
        assert_eq!(
            ids(&conn, "filename", "trigram", term),
            ids(&conn, "filename", "table", term),
            "{term}"
        );
    }
}
