use recalldesk_indexer::{CancellationToken, ScanConfig, scan};
use std::{fs, time::Duration};

/// Opt-in synthetic benchmark. The temporary fixture is scoped to this test.
#[test]
#[ignore = "synthetic benchmark creates 10000 files"]
fn synthetic_10000_files() {
    let fixture = tempfile::Builder::new()
        .prefix(".benchmark-fixture-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    for directory in 0..100 {
        let path = fixture.path().join(format!("dir{directory}"));
        fs::create_dir(&path).unwrap();
        for file in 0..100 {
            fs::write(path.join(format!("file{file}.txt")), b"test").unwrap();
        }
    }
    let config = ScanConfig::new(vec![fixture.path().to_path_buf()]);
    let mut timings = Vec::<Duration>::new();
    for _ in 0..5 {
        let progress = scan(&config, &CancellationToken::default(), |_| {});
        assert_eq!(
            (
                progress.files_discovered,
                progress.directories_visited,
                progress.errors,
                progress.files_skipped
            ),
            (10_000, 101, 0, 0)
        );
        timings.push(progress.elapsed);
    }
    timings.sort_unstable();
    println!(
        "5 runs, cache state uncontrolled: min={:?} median={:?} max={:?}",
        timings[0], timings[2], timings[4]
    );
}
