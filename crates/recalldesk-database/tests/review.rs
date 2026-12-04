use recalldesk_database::{
    Database, DatabaseOptions, RootOptions, SessionState, decode_native_path, encode_native_path,
};
use recalldesk_indexer::CancellationToken;
use std::{fs, path::Path};

fn fixture() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(".database-test-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap()
}

#[test]
fn foreign_application_identity_is_rejected_without_changing_database() {
    let fixture = fixture();
    let path = fixture.path().join("foreign.sqlite3");
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch("PRAGMA application_id=12345;")
        .unwrap();
    drop(connection);
    let before = fs::read(&path).unwrap();
    assert!(Database::open(&path, DatabaseOptions::default()).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!fixture.path().join("foreign.sqlite3-wal").exists());
}

#[test]
fn ignored_metadata_write_cannot_complete_a_scan() {
    let fixture = fixture();
    let root = fixture.path().join("files");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), b"unchanged").unwrap();
    let path = fixture.path().join("metadata.sqlite3");
    let mut db = Database::open(&path, DatabaseOptions::default()).unwrap();
    let root_id = db.register_root(&root, RootOptions::default()).unwrap();
    drop(db);
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection.execute_batch("CREATE TRIGGER ignore_metadata BEFORE INSERT ON files BEGIN SELECT RAISE(IGNORE); END;").unwrap();
    drop(connection);
    let mut db = Database::open(&path, DatabaseOptions::default()).unwrap();
    assert!(
        db.scan_root(root_id, &CancellationToken::default())
            .is_err()
    );
    let session = db.session_ids(root_id, 0, 100).unwrap()[0];
    assert_eq!(
        db.session(session).unwrap().unwrap().state,
        SessionState::Failed
    );
    assert_eq!(db.file_count().unwrap(), 0);
    assert_eq!(fs::read(root.join("file")).unwrap(), b"unchanged");
}

#[test]
fn byte_limit_applies_backpressure_before_record_count_limit() {
    let fixture = fixture();
    let root = fixture.path().join("files");
    fs::create_dir(&root).unwrap();
    for n in 0..3 {
        fs::write(root.join(format!("file{n}")), b"x").unwrap();
    }
    let mut db = Database::open(
        &fixture.path().join("metadata.sqlite3"),
        DatabaseOptions {
            batch_size: 10_000,
            max_batch_bytes: 2048,
            ..DatabaseOptions::default()
        },
    )
    .unwrap();
    let id = db.register_root(&root, RootOptions::default()).unwrap();
    let outcome = db.scan_root(id, &CancellationToken::default()).unwrap();
    assert_eq!((outcome.files_written, db.file_count().unwrap()), (3, 3));
}

#[test]
fn oversized_record_fails_without_truncation_or_successful_session() {
    let fixture = fixture();
    let root = fixture.path().join("files");
    fs::create_dir(&root).unwrap();
    let file = root.join("x".repeat(200));
    fs::write(&file, b"unchanged").unwrap();
    let mut db = Database::open(
        &fixture.path().join("metadata.sqlite3"),
        DatabaseOptions {
            max_batch_bytes: 1024,
            ..DatabaseOptions::default()
        },
    )
    .unwrap();
    let id = db.register_root(&root, RootOptions::default()).unwrap();
    assert!(db.scan_root(id, &CancellationToken::default()).is_err());
    let session = db.session_ids(id, 0, 100).unwrap()[0];
    assert_eq!(
        db.session(session).unwrap().unwrap().state,
        SessionState::Failed
    );
    assert_eq!(db.file_count().unwrap(), 0);
    assert_eq!(fs::read(file).unwrap(), b"unchanged");
}

#[test]
fn deauthorization_retains_metadata_but_prevents_future_scan() {
    let fixture = fixture();
    let root = fixture.path().join("files");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), b"x").unwrap();
    let mut db = Database::open(
        &fixture.path().join("metadata.sqlite3"),
        DatabaseOptions::default(),
    )
    .unwrap();
    let id = db.register_root(&root, RootOptions::default()).unwrap();
    db.scan_root(id, &CancellationToken::default()).unwrap();
    db.update_root(
        id,
        RootOptions {
            enabled: false,
            ..RootOptions::default()
        },
    )
    .unwrap();
    assert!(db.scan_root(id, &CancellationToken::default()).is_err());
    assert_eq!(db.membership_count(id).unwrap(), 1);
    assert!(!db.root(id).unwrap().unwrap().options.enabled);
}

#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let result = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(result.status.success(), "could not create fixture junction");
}

#[cfg(windows)]
#[test]
fn ancestor_junction_is_rejected_for_roots_and_database_storage() {
    let fixture = fixture();
    let outside = fixture.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::create_dir(outside.join("nested")).unwrap();
    let link = fixture.path().join("alias");
    junction(&link, &outside);
    let mut db = Database::open(
        &fixture.path().join("metadata.sqlite3"),
        DatabaseOptions::default(),
    )
    .unwrap();
    assert!(
        db.register_root(&link.join("nested"), RootOptions::default())
            .is_err()
    );
    assert!(Database::open(&link.join("other.sqlite3"), DatabaseOptions::default()).is_err());
    assert!(!outside.join("other.sqlite3").exists());
    assert_eq!(db.roots().unwrap().len(), 0);
}

#[cfg(windows)]
#[test]
fn replacing_registered_ancestor_with_junction_prevents_ingestion() {
    let fixture = fixture();
    let parent = fixture.path().join("parent");
    fs::create_dir(&parent).unwrap();
    let root = parent.join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("original"), b"original").unwrap();
    let outside = fixture.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::create_dir(outside.join("root")).unwrap();
    fs::write(outside.join("root/unapproved"), b"private").unwrap();
    let mut db = Database::open(
        &fixture.path().join("metadata.sqlite3"),
        DatabaseOptions::default(),
    )
    .unwrap();
    let id = db.register_root(&root, RootOptions::default()).unwrap();
    db.scan_root(id, &CancellationToken::default()).unwrap();
    let saved = fixture.path().join("saved");
    fs::rename(&parent, &saved).unwrap();
    junction(&parent, &outside);
    let result = db.scan_root(id, &CancellationToken::default()).unwrap();
    assert_eq!(result.state, SessionState::Partial);
    assert_eq!(result.files_written, 0);
    assert_eq!(db.file_count().unwrap(), 1);
    fs::remove_dir(&parent).unwrap();
    fs::rename(&saved, &parent).unwrap();
    assert_eq!(fs::read(root.join("original")).unwrap(), b"original");
}

#[cfg(windows)]
#[test]
fn drive_unc_long_and_case_variant_encodings_remain_exact() {
    for path in [
        r"C:\".to_string(),
        r"\\server\share\".to_string(),
        format!(r"\\?\C:\{}file", "directory\\".repeat(100)),
    ] {
        let native = Path::new(&path);
        assert_eq!(
            decode_native_path(&encode_native_path(native)).unwrap(),
            native
        );
    }
    assert_ne!(
        encode_native_path(Path::new(r"C:\Files\Name")),
        encode_native_path(Path::new(r"C:\Files\name"))
    );
}

#[test]
fn hard_linked_files_keep_distinct_path_records() {
    let fixture = fixture();
    let root = fixture.path().join("files");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("original"), b"unchanged").unwrap();
    fs::hard_link(root.join("original"), root.join("alias")).unwrap();
    let mut db = Database::open(
        &fixture.path().join("metadata.sqlite3"),
        DatabaseOptions::default(),
    )
    .unwrap();
    let id = db.register_root(&root, RootOptions::default()).unwrap();
    assert_eq!(
        db.scan_root(id, &CancellationToken::default())
            .unwrap()
            .files_written,
        2
    );
    assert_eq!(db.file_count().unwrap(), 2);
    assert_eq!(fs::read(root.join("original")).unwrap(), b"unchanged");
}

#[test]
fn failed_completion_commit_never_reports_success() {
    let fixture = fixture();
    let root = fixture.path().join("files");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file"), b"unchanged").unwrap();
    let path = fixture.path().join("metadata.sqlite3");
    let mut db = Database::open(&path, DatabaseOptions::default()).unwrap();
    let root_id = db.register_root(&root, RootOptions::default()).unwrap();
    drop(db);
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection.execute_batch("CREATE TRIGGER fail_completion BEFORE UPDATE OF state ON sessions WHEN NEW.state='completed' BEGIN SELECT RAISE(ABORT,'synthetic finalization failure'); END;").unwrap();
    drop(connection);
    let mut db = Database::open(&path, DatabaseOptions::default()).unwrap();
    assert!(
        db.scan_root(root_id, &CancellationToken::default())
            .is_err()
    );
    let session_id = db.session_ids(root_id, 0, 100).unwrap()[0];
    let session = db.session(session_id).unwrap().unwrap();
    assert_eq!(
        (session.state, session.files_written),
        (SessionState::Running, 1)
    );
    drop(db);
    let db = Database::open(&path, DatabaseOptions::default()).unwrap();
    assert_eq!(
        db.session(session_id).unwrap().unwrap().state,
        SessionState::Interrupted
    );
    assert_eq!(db.file_count().unwrap(), 1);
}
