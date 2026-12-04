use recalldesk_database::{
    Database, DatabaseOptions, Error, RootOptions, SessionState, decode_native_path,
    encode_native_path,
};
use recalldesk_indexer::CancellationToken;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn fixture() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(".database-test-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap()
}
fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = fixture();
    let root = dir.path().join("files");
    fs::create_dir(&root).unwrap();
    let db = dir.path().join("metadata.sqlite3");
    (dir, root, db)
}
fn options() -> DatabaseOptions {
    DatabaseOptions {
        batch_size: 2,
        ..DatabaseOptions::default()
    }
}

#[test]
fn native_path_round_trip() {
    let path = Path::new("Unicode 文件 / leading ' ; --.txt");
    assert_eq!(decode_native_path(&encode_native_path(path)).unwrap(), path);
    assert!(matches!(
        decode_native_path(&[1, b'X']),
        Err(Error::InvalidPathEncoding)
    ));
}

#[cfg(windows)]
#[test]
fn unpaired_surrogates_and_unc_round_trip() {
    use std::os::windows::ffi::OsStringExt;
    let mut words: Vec<u16> = r"\\server\share\".encode_utf16().collect();
    words.extend([0xd800, b'a' as u16]);
    let path = PathBuf::from(std::ffi::OsString::from_wide(&words));
    assert_eq!(
        decode_native_path(&encode_native_path(&path)).unwrap(),
        path
    );
}

#[test]
fn scan_reopen_upsert_and_root_removal_preserve_originals() {
    let (_fixture, root, dbpath) = setup();
    let name = "文件 '); DROP TABLE files; --.txt";
    let file = root.join(name);
    fs::write(&file, b"original").unwrap();
    let canonical = fs::canonicalize(&file).unwrap();
    let root_id;
    {
        let mut db = Database::open(&dbpath, options()).unwrap();
        root_id = db.register_root(&root, RootOptions::default()).unwrap();
        assert_eq!(
            db.find_root(&fs::canonicalize(&root).unwrap())
                .unwrap()
                .unwrap()
                .id,
            root_id
        );
        assert_eq!(
            root_id,
            db.register_root(&root, RootOptions::default()).unwrap()
        );
        assert_eq!(db.roots().unwrap().len(), 1);
        let scan = db
            .scan_root(root_id, &CancellationToken::default())
            .unwrap();
        assert_eq!(
            (scan.state, scan.files_written),
            (SessionState::Completed, 1)
        );
        assert_eq!(db.membership_count(root_id).unwrap(), 1);
        assert_eq!(db.get_file(&canonical).unwrap().unwrap().size, 8);
    }
    let raw = rusqlite::Connection::open(&dbpath).unwrap();
    let search_name: String = raw
        .query_row("SELECT search_filename FROM files", [], |row| row.get(0))
        .unwrap();
    assert_eq!(search_name, name.to_lowercase());
    drop(raw);
    let mut db = Database::open(&dbpath, options()).unwrap();
    assert_eq!(db.file_count().unwrap(), 1);
    assert_eq!(db.get_file(&canonical).unwrap().unwrap().file_name, name);
    fs::write(&file, b"changed metadata").unwrap();
    db.scan_root(root_id, &CancellationToken::default())
        .unwrap();
    assert_eq!(db.file_count().unwrap(), 1);
    assert_eq!(db.get_file(&canonical).unwrap().unwrap().size, 16);
    db.remove_root(root_id).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"changed metadata");
    assert_eq!(db.file_count().unwrap(), 1);
    assert_eq!(db.purge_unreferenced().unwrap(), 1);
}

#[test]
fn multiple_overlapping_roots_and_no_false_missing() {
    let (_fixture, root, dbpath) = setup();
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("one"), b"x").unwrap();
    let mut db = Database::open(&dbpath, options()).unwrap();
    let parent = db.register_root(&root, RootOptions::default()).unwrap();
    let child = db.register_root(&nested, RootOptions::default()).unwrap();
    db.scan_root(parent, &CancellationToken::default()).unwrap();
    db.scan_root(child, &CancellationToken::default()).unwrap();
    assert_eq!(
        (
            db.file_count().unwrap(),
            db.membership_count(parent).unwrap(),
            db.membership_count(child).unwrap()
        ),
        (1, 1, 1)
    );
    fs::remove_file(nested.join("one")).unwrap();
    db.scan_root(parent, &CancellationToken::default()).unwrap();
    assert_eq!(db.membership_count(parent).unwrap(), 1);
    let changed = RootOptions {
        max_depth: 0,
        ..RootOptions::default()
    };
    db.update_root(parent, changed).unwrap();
    let outcome = db.scan_root(parent, &CancellationToken::default()).unwrap();
    assert_eq!(outcome.state, SessionState::Partial);
    assert_eq!(db.membership_count(parent).unwrap(), 1);
}

#[test]
fn cancellation_sessions_and_disabled_root() {
    let (_fixture, root, dbpath) = setup();
    fs::write(root.join("file"), b"x").unwrap();
    let mut db = Database::open(&dbpath, options()).unwrap();
    let root_id = db.register_root(&root, RootOptions::default()).unwrap();
    let pending = db.create_session(root_id).unwrap();
    assert_eq!(
        db.session(pending).unwrap().unwrap().state,
        SessionState::Pending
    );
    db.cancel_pending_session(pending).unwrap();
    assert!(matches!(
        db.cancel_pending_session(pending),
        Err(Error::InvalidTransition)
    ));
    assert!(matches!(
        db.scan_session(pending, &CancellationToken::default()),
        Err(Error::InvalidTransition)
    ));
    let token = CancellationToken::default();
    token.cancel();
    assert_eq!(
        db.scan_root(root_id, &token).unwrap().state,
        SessionState::Cancelled
    );
    db.update_root(
        root_id,
        RootOptions {
            enabled: false,
            ..RootOptions::default()
        },
    )
    .unwrap();
    assert!(matches!(
        db.create_session(root_id),
        Err(Error::UnauthorizedRoot)
    ));
}

#[test]
fn exclusive_lock_and_interrupted_recovery() {
    let (_fixture, root, dbpath) = setup();
    let mut db = Database::open(&dbpath, options()).unwrap();
    assert!(Database::open(&dbpath, options()).is_err());
    let root_id = db.register_root(&root, RootOptions::default()).unwrap();
    let id = db.create_session(root_id).unwrap();
    drop(db);
    let connection = rusqlite::Connection::open(&dbpath).unwrap();
    connection
        .execute("UPDATE sessions SET state='running' WHERE id=?1", [id])
        .unwrap();
    drop(connection);
    let reopened = Database::open(&dbpath, options()).unwrap();
    assert_eq!(
        reopened.session(id).unwrap().unwrap().state,
        SessionState::Interrupted
    );
}

#[test]
fn incompatible_or_corrupt_database_is_not_recreated() {
    let (_fixture, _root, dbpath) = setup();
    let conn = rusqlite::Connection::open(&dbpath).unwrap();
    conn.execute_batch("CREATE TABLE sentinel(value TEXT); INSERT INTO sentinel VALUES('keep'); PRAGMA user_version=99;").unwrap();
    drop(conn);
    assert!(matches!(
        Database::open(&dbpath, options()),
        Err(Error::UnsupportedSchema(99))
    ));
    let conn = rusqlite::Connection::open(&dbpath).unwrap();
    let value: String = conn
        .query_row("SELECT value FROM sentinel", [], |r| r.get(0))
        .unwrap();
    assert_eq!(value, "keep");
}

#[test]
fn corrupt_database_bytes_are_not_replaced() {
    let (_fixture, _root, dbpath) = setup();
    let bytes = b"not a sqlite database, keep me";
    fs::write(&dbpath, bytes).unwrap();
    assert!(Database::open(&dbpath, options()).is_err());
    assert_eq!(fs::read(&dbpath).unwrap(), bytes);
}

#[test]
fn version_one_without_migration_record_is_rejected() {
    let (_fixture, _root, dbpath) = setup();
    let connection = rusqlite::Connection::open(&dbpath).unwrap();
    connection
        .execute_batch("CREATE TABLE sentinel(value TEXT); PRAGMA user_version=1; PRAGMA application_id=1380205362;")
        .unwrap();
    drop(connection);
    assert!(Database::open(&dbpath, options()).is_err());
    let connection = rusqlite::Connection::open(&dbpath).unwrap();
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='sentinel')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(exists);
}

#[test]
fn failed_batch_rolls_back_and_session_fails() {
    let (_fixture, root, dbpath) = setup();
    fs::write(root.join("a"), b"a").unwrap();
    fs::write(root.join("b"), b"b").unwrap();
    let mut db = Database::open(&dbpath, options()).unwrap();
    let root_id = db.register_root(&root, RootOptions::default()).unwrap();
    drop(db);
    let conn = rusqlite::Connection::open(&dbpath).unwrap();
    conn.execute_batch("CREATE TRIGGER fail_b BEFORE INSERT ON files WHEN NEW.display_filename='b' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;").unwrap();
    drop(conn);
    let mut db = Database::open(&dbpath, options()).unwrap();
    assert!(
        db.scan_root(root_id, &CancellationToken::default())
            .is_err()
    );
    assert_eq!(db.file_count().unwrap(), 0);
    let ids = db.session_ids(root_id, 0, 100).unwrap();
    assert_eq!(
        db.session(ids[0]).unwrap().unwrap().state,
        SessionState::Failed
    );
}

#[test]
fn missing_root_is_partial_and_existing_memberships_remain() {
    let (_fixture, root, dbpath) = setup();
    fs::write(root.join("a"), b"original").unwrap();
    let mut db = Database::open(&dbpath, options()).unwrap();
    let root_id = db.register_root(&root, RootOptions::default()).unwrap();
    db.scan_root(root_id, &CancellationToken::default())
        .unwrap();
    fs::remove_file(root.join("a")).unwrap();
    fs::remove_dir(&root).unwrap();
    let result = db
        .scan_root(root_id, &CancellationToken::default())
        .unwrap();
    assert_eq!(result.state, SessionState::Partial);
    assert!(result.progress.errors > 0);
    assert_eq!(db.membership_count(root_id).unwrap(), 1);
}

#[test]
fn explicit_sensitive_root_cannot_persist_files() {
    let (_fixture, root, dbpath) = setup();
    let sensitive = root.join("AppData");
    fs::create_dir(&sensitive).unwrap();
    fs::write(sensitive.join("secret"), b"private").unwrap();
    let mut db = Database::open(&dbpath, options()).unwrap();
    let root_id = db
        .register_root(&sensitive, RootOptions::default())
        .unwrap();
    let result = db
        .scan_root(root_id, &CancellationToken::default())
        .unwrap();
    assert_eq!(result.state, SessionState::Partial);
    assert_eq!(db.file_count().unwrap(), 0);
}

#[test]
fn cancellation_during_ingestion_flushes_pending_batch_without_reconciliation() {
    let (_fixture, root, dbpath) = setup();
    for i in 0..20 {
        fs::write(root.join(format!("file{i}")), b"data").unwrap();
    }
    let mut db = Database::open(&dbpath, options()).unwrap();
    let id = db.register_root(&root, RootOptions::default()).unwrap();
    let token = CancellationToken::default();
    let mut files_seen = 0;
    let outcome = db
        .scan_root_with(id, &token, |event| {
            if matches!(event, recalldesk_indexer::ScanEvent::File(_)) {
                files_seen += 1;
                if files_seen == 3 {
                    token.cancel();
                }
            }
        })
        .unwrap();
    assert_eq!(
        (
            outcome.state,
            outcome.files_written,
            db.membership_count(id).unwrap()
        ),
        (SessionState::Cancelled, 3, 3)
    );
}

#[test]
fn interrupted_scan_retains_committed_batches_without_completing_session() {
    let (_fixture, root, dbpath) = setup();
    for i in 0..5 {
        fs::write(root.join(format!("file{i}")), b"data").unwrap();
    }
    let mut db = Database::open(&dbpath, options()).unwrap();
    let id = db.register_root(&root, RootOptions::default()).unwrap();
    let mut seen = 0;
    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = db.scan_root_with(id, &CancellationToken::default(), |event| {
            if matches!(event, recalldesk_indexer::ScanEvent::File(_)) {
                seen += 1;
                if seen == 3 {
                    panic!("simulate interrupted observer");
                }
            }
        });
    }));
    assert!(interrupted.is_err());
    let session = db.session_ids(id, 0, 100).unwrap()[0];
    assert_eq!(
        db.session(session).unwrap().unwrap().state,
        SessionState::Running
    );
    assert_eq!(db.file_count().unwrap(), 2);
    drop(db);
    let db = Database::open(&dbpath, options()).unwrap();
    assert_eq!(
        db.session(session).unwrap().unwrap().state,
        SessionState::Interrupted
    );
    assert_eq!(db.membership_count(id).unwrap(), 2);
}

#[cfg(windows)]
#[test]
fn inaccessible_subtree_does_not_remove_previously_observed_membership() {
    use std::process::Command;
    struct RestoreAcl {
        path: PathBuf,
        principal: String,
    }
    impl Drop for RestoreAcl {
        fn drop(&mut self) {
            let status = Command::new("icacls.exe")
                .arg(&self.path)
                .args(["/remove:d", &self.principal])
                .output();
            if !status.is_ok_and(|output| output.status.success()) {
                eprintln!("Failed to restore temporary fixture ACL");
            }
        }
    }
    let (_fixture, root, dbpath) = setup();
    let blocked = root.join("blocked");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("inside"), b"content").unwrap();
    let mut db = Database::open(&dbpath, options()).unwrap();
    let id = db.register_root(&root, RootOptions::default()).unwrap();
    assert_eq!(
        db.scan_root(id, &CancellationToken::default())
            .unwrap()
            .state,
        SessionState::Completed
    );
    let who = Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .unwrap();
    assert!(who.status.success());
    let text = String::from_utf8(who.stdout).unwrap();
    let sid = text.trim().trim_matches('"').split("\",\"").nth(1).unwrap();
    let principal = format!("*{sid}");
    let guard = RestoreAcl {
        path: blocked.clone(),
        principal: principal.clone(),
    };
    let applied = Command::new("icacls.exe")
        .arg(&blocked)
        .args(["/deny", &format!("{principal}:(OI)(CI)(RX)")])
        .output()
        .unwrap();
    assert!(applied.status.success());
    let mut permission_denied = false;
    let result = db.scan_root_with(id, &CancellationToken::default(), |event| {
        if let recalldesk_indexer::ScanEvent::Error(error) = event
            && error.source.kind() == std::io::ErrorKind::PermissionDenied
        {
            permission_denied = true;
        }
    });
    let restored = Command::new("icacls.exe")
        .arg(&blocked)
        .args(["/remove:d", &principal])
        .output()
        .unwrap();
    drop(guard);
    assert!(restored.status.success());
    let result = result.unwrap();
    assert!(permission_denied);
    assert_eq!(result.state, SessionState::Partial);
    assert_eq!(db.membership_count(id).unwrap(), 1);
    assert_eq!(fs::read(blocked.join("inside")).unwrap(), b"content");
}
