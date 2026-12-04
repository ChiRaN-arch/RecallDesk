use recalldesk_database::{Database, DatabaseOptions, RootOptions, SessionState};
use recalldesk_indexer::{CancellationToken, ScanEvent};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

// Only ever owns the worker created by this test. Killing it releases its OS locks.
struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn abrupt_worker_termination_preserves_committed_batch() {
    let fixture = tempfile::Builder::new()
        .prefix(".database-test-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let root = fixture.path().join("files");
    fs::create_dir(&root).unwrap();
    for n in 0..5 {
        fs::write(root.join(format!("file{n}")), b"unchanged").unwrap();
    }
    let path = fixture.path().join("metadata.sqlite3");
    let options = DatabaseOptions {
        batch_size: 2,
        ..DatabaseOptions::default()
    };
    let mut db = Database::open(&path, options.clone()).unwrap();
    let root_id = db.register_root(&root, RootOptions::default()).unwrap();
    drop(db);
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "recovery_worker", "--ignored", "--nocapture"])
        .env("RECALLDESK_TEST_DATABASE", &path)
        .env("RECALLDESK_TEST_ROOT_ID", root_id.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut worker = Worker(child);
    let output = worker.0.stdout.take().unwrap();
    let (send, receive) = mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            if line.is_ok_and(|line| line == "BATCH_COMMITTED") {
                let _ = send.send(());
                break;
            }
        }
    });
    receive
        .recv_timeout(Duration::from_secs(20))
        .expect("worker did not commit its batch");
    worker.0.kill().unwrap();
    assert!(!worker.0.wait().unwrap().success());
    reader.join().unwrap();
    drop(worker);
    let mut db = Database::open(&path, options).unwrap();
    let session_id = db.session_ids(root_id, 0, 100).unwrap()[0];
    let session = db.session(session_id).unwrap().unwrap();
    assert_eq!(session.state, SessionState::Interrupted);
    assert_eq!(session.files_written, 2);
    assert_eq!(db.membership_count(root_id).unwrap(), 2);
    assert_eq!(db.file_count().unwrap(), 2);
    assert_eq!(
        db.scan_root(root_id, &CancellationToken::default())
            .unwrap()
            .state,
        SessionState::Completed
    );
    assert_eq!(db.file_count().unwrap(), 5);
    for n in 0..5 {
        assert_eq!(
            fs::read(root.join(format!("file{n}"))).unwrap(),
            b"unchanged"
        );
    }
}

#[test]
#[ignore = "subprocess helper, invoked only by recovery test"]
fn recovery_worker() {
    let path = std::path::PathBuf::from(
        std::env::var_os("RECALLDESK_TEST_DATABASE").expect("worker database"),
    );
    let root_id: i64 = std::env::var("RECALLDESK_TEST_ROOT_ID")
        .unwrap()
        .parse()
        .unwrap();
    let mut db = Database::open(
        &path,
        DatabaseOptions {
            batch_size: 2,
            ..DatabaseOptions::default()
        },
    )
    .unwrap();
    db.scan_root_with(root_id, &CancellationToken::default(), |event| {
        if let ScanEvent::Progress(progress) = event
            && progress.files_discovered == 2
        {
            println!("BATCH_COMMITTED");
            std::io::stdout().flush().unwrap();
            // The parent keeps this pipe open until it terminates this worker.
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            panic!("worker was expected to be terminated");
        }
    })
    .unwrap();
}
