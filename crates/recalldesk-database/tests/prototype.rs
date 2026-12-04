use recalldesk_database::{Database, DatabaseOptions, RootOptions};
use recalldesk_indexer::{CancellationToken, ScanEvent};

#[test]
fn committed_progress_is_monotonic_and_cancellation_keeps_real_batches() {
    let fixture = tempfile::Builder::new()
        .prefix(".database-test-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    for n in 0..250 {
        std::fs::write(fixture.path().join(format!("file{n}.txt")), b"synthetic").unwrap();
    }
    let mut db = Database::open_in_memory_limited(
        DatabaseOptions {
            batch_size: 100,
            ..DatabaseOptions::default()
        },
        32768,
    )
    .unwrap();
    let root = db
        .register_root(fixture.path(), RootOptions::default())
        .unwrap();
    let session = db.create_session(root).unwrap();
    let token = CancellationToken::default();
    let mut previous = 0;
    let mut saw_commit = false;
    let outcome = db
        .scan_session_with_commits(session, &token, |event, committed| {
            assert!(committed >= previous);
            previous = committed;
            if let ScanEvent::Progress(progress) = event {
                assert!(committed <= progress.files_discovered);
            }
            if committed >= 100 {
                saw_commit = true;
                token.cancel();
            }
        })
        .unwrap();
    assert!(saw_commit);
    assert_eq!(outcome.state, recalldesk_database::SessionState::Cancelled);
    assert!(outcome.files_written >= 100 && outcome.files_written < 250);
    assert_eq!(db.file_count().unwrap(), outcome.files_written);
    assert_eq!(
        std::fs::read(fixture.path().join("file0.txt")).unwrap(),
        b"synthetic"
    );
    assert!(Database::open_in_memory_limited(DatabaseOptions::default(), 0).is_err());
}
