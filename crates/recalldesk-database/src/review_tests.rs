use super::*;
use recalldesk_indexer::FileKind;

fn fixture() -> (tempfile::TempDir, Database, i64, i64, FileMetadata) {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Database::open(
        &dir.path().join("metadata.sqlite3"),
        DatabaseOptions {
            busy_timeout: Duration::from_millis(20),
            ..DatabaseOptions::default()
        },
    )
    .unwrap();
    let root = db
        .register_root(dir.path(), RootOptions::default())
        .unwrap();
    let session = db.create_session(root).unwrap();
    db.conn
        .execute("UPDATE sessions SET state='running' WHERE id=?1", [session])
        .unwrap();
    let path = db.root(root).unwrap().unwrap().path;
    let metadata = FileMetadata {
        path: path.join("file"),
        file_name: "file".into(),
        extension: None,
        parent: Some(path.clone()),
        size: 1,
        created: None,
        modified: None,
        accessed: None,
        file_type: FileKind::RegularFile,
        hidden: false,
        read_only: false,
        origin_root: path,
    };
    (dir, db, root, session, metadata)
}

#[test]
fn foreign_keys_and_session_membership_ownership_are_enforced() {
    let (dir, mut db, root, session, file) = fixture();
    assert_eq!(
        db.conn
            .pragma_query_value(None, "foreign_keys", |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    db.write_batch(root, session, &[file]).unwrap();
    assert_eq!(db.session(session).unwrap().unwrap().files_written, 1);
    let other = dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let other_root = db.register_root(&other, RootOptions::default()).unwrap();
    let other_session = db.create_session(other_root).unwrap();
    let file_id: i64 = db
        .conn
        .query_row("SELECT id FROM files", [], |r| r.get(0))
        .unwrap();
    assert!(
        db.conn
            .execute(
                "UPDATE memberships SET last_session_id=?1 WHERE root_id=?2 AND file_id=?3",
                params![other_session, root, file_id]
            )
            .is_err()
    );
    assert!(db.write_batch(other_root, session, &[]).is_err());
    let pending = db.create_session(root).unwrap();
    assert!(db.write_batch(root, pending, &[]).is_err());
}

#[test]
fn sqlite_page_limit_simulates_full_disk_and_batch_rolls_back() {
    let (_dir, mut db, root, session, mut file) = fixture();
    let pages: i64 = db
        .conn
        .pragma_query_value(None, "page_count", |r| r.get(0))
        .unwrap();
    db.conn
        .pragma_update(None, "max_page_count", pages)
        .unwrap();
    file.file_name = "x".repeat(8192).into();
    file.path = file.origin_root.join(&file.file_name);
    let error = db.write_batch(root, session, &[file]).unwrap_err();
    assert!(
        matches!(error,Error::Sqlite(rusqlite::Error::SqliteFailure(ref e,_)) if e.code == rusqlite::ErrorCode::DiskFull)
    );
    assert_eq!(db.file_count().unwrap(), 0);
    assert_eq!(db.session(session).unwrap().unwrap().files_written, 0);
    assert_eq!(
        db.session(session).unwrap().unwrap().state,
        SessionState::Running
    );
    db.conn
        .pragma_update(None, "max_page_count", pages + 100)
        .unwrap();
    db.update_root(root, RootOptions::default()).unwrap();
}

#[test]
fn read_only_and_query_only_connections_cannot_report_success() {
    let (dir, mut db, root, session, file) = fixture();
    db.conn.pragma_update(None, "query_only", true).unwrap();
    assert!(db.write_batch(root, session, &[file]).is_err());
    assert_eq!(db.file_count().unwrap(), 0);
    assert_eq!(
        db.session(session).unwrap().unwrap().state,
        SessionState::Running
    );
    drop(db);
    let conn = Connection::open_with_flags(
        dir.path().join("metadata.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert!(Database::initialize(conn, None, DatabaseOptions::default(), true).is_err());
}

#[test]
fn sqlite_writer_contention_is_reported_without_false_completion() {
    let (dir, mut db, root, session, file) = fixture();
    let blocker = Connection::open(dir.path().join("metadata.sqlite3")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let error = db
        .write_batch(root, session, std::slice::from_ref(&file))
        .unwrap_err();
    assert!(
        matches!(error,Error::Sqlite(rusqlite::Error::SqliteFailure(ref e,_)) if e.code == rusqlite::ErrorCode::DatabaseBusy)
    );
    assert_eq!(
        db.session(session).unwrap().unwrap().state,
        SessionState::Running
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    db.write_batch(root, session, &[file]).unwrap();
    assert_eq!(db.file_count().unwrap(), 1);
}

#[test]
fn numeric_overflow_and_invalid_database_paths_fail_safely() {
    let (dir, mut db, root, session, mut file) = fixture();
    file.size = u64::MAX;
    assert!(matches!(
        db.write_batch(root, session, &[file]),
        Err(Error::NumericRange)
    ));
    assert_eq!(db.file_count().unwrap(), 0);
    assert!(Database::open(Path::new("relative.sqlite3"), DatabaseOptions::default()).is_err());
    assert!(
        Database::open(
            &dir.path().join("absent/metadata.sqlite3"),
            DatabaseOptions::default()
        )
        .is_err()
    );
    assert!(Database::open(dir.path(), DatabaseOptions::default()).is_err());
}
