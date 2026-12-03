use recalldesk_indexer::{CancellationToken, ScanConfig, scan};
use std::{env, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let path = args.next().ok_or("provide one explicit directory")?;
    if args.next().is_some() {
        return Err("provide exactly one directory".into());
    }
    let root = PathBuf::from(path);
    if !root.is_absolute() {
        return Err("directory must be absolute".into());
    }
    let result = scan(
        &ScanConfig::new(vec![root]),
        &CancellationToken::default(),
        |_| {},
    );
    println!(
        "files={} directories={} skipped={} errors={} elapsed={:?} files_per_second={:.2}",
        result.files_discovered,
        result.directories_visited,
        result.files_skipped,
        result.errors,
        result.elapsed,
        result.files_discovered as f64 / result.elapsed.as_secs_f64().max(f64::EPSILON)
    );
    if result.errors > 0 {
        return Err("scan reported errors".into());
    }
    Ok(())
}
