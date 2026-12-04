use recalldesk_database::{Database, DatabaseOptions};
use recalldesk_search::{CancellationToken, ParseContext, SearchEngine};
fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let flag = args
        .next()
        .ok_or("usage: search --test-database ABSOLUTE_PATH QUERY [--show-paths]")?;
    if flag != "--test-database" {
        return Err("an explicit --test-database argument is required".into());
    }
    let path = std::path::PathBuf::from(args.next().ok_or("missing database path")?);
    if !path.is_absolute() || !path.is_file() {
        return Err("supply an existing absolute test database path".into());
    }
    let text = args
        .next()
        .ok_or("missing query")?
        .into_string()
        .map_err(|_| "query must be Unicode")?;
    let show = match args.next() {
        None => false,
        Some(flag) if flag == "--show-paths" => true,
        _ => return Err("unknown argument".into()),
    };
    if args.next().is_some() {
        return Err("too many arguments".into());
    }
    let mut db = Database::open(&path, DatabaseOptions::default())?;
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
    )?;
    let token = CancellationToken::default();
    let engine = SearchEngine::default();
    let query = engine.parse(
        &text,
        ParseContext {
            reference_unix_seconds: now,
            utc_offset_seconds: 0,
        },
        &token,
    )?;
    let page = engine.search(&mut db, &query, &token)?;
    println!(
        "status={:?} results={} candidates={} limits={:?}; metadata is last observed, not currently verified",
        page.status,
        page.results.len(),
        page.candidates_examined,
        page.limits
    );
    if show {
        for result in page.results {
            println!(
                "id={} category={:?} path={}",
                result.metadata.id,
                result.category,
                result.metadata.path.display()
            );
        }
    }
    Ok(())
}
