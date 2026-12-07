//! Benchmark-only adapter to the existing synthetic FullTextEngine/SQLite FTS5.
use std::{
    io::{Read, Write},
    path::PathBuf,
};

struct OwnedFixture(PathBuf);
impl Drop for OwnedFixture {
    fn drop(&mut self) {
        // Canonical path was verified under the workspace crate before ownership.
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("owned benchmark fixture cleanup: {error}");
        }
    }
}

fn read_text(reader: &mut impl Read) -> Result<String, Box<dyn std::error::Error>> {
    let mut header = [0; 4];
    reader.read_exact(&mut header)?;
    let size = u32::from_le_bytes(header) as usize;
    if size > 1 << 20 {
        return Err("benchmark text byte limit".into());
    }
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    Ok(String::from_utf8(bytes)?)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    use recalldesk_database::{
        CancellationToken, ContentSegment, ContentSource, ContentState, Database, DatabaseOptions,
        LocationKind, RootOptions,
    };
    use recalldesk_fulltext::{FullTextEngine, FullTextStatus};
    if !cfg!(debug_assertions) {
        return Err("benchmark adapter requires debug".into());
    }
    // The scanner excludes target ancestors. Use its established owned-fixture
    // convention inside the crate, without weakening any scan exclusions.
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).canonicalize()?;
    let root = target.join(format!(".benchmark-fixture-lexical-{}", std::process::id()));
    std::fs::create_dir(&root)?; // Never adopt an existing directory.
    let root = root.canonicalize()?;
    if !root.starts_with(&target) || root == target {
        return Err("fixture path outside target".into());
    }
    let fixture = OwnedFixture(root);
    let mut input = std::io::stdin().lock();
    let mut count = [0; 4];
    input.read_exact(&mut count)?;
    let count = u32::from_le_bytes(count);
    if count != 600 && count != 156 {
        return Err("unsupported fixed benchmark passage count".into());
    }
    let mut documents = Vec::new();
    for _ in 0..count {
        let id = read_text(&mut input)?;
        if (id.len() != 22 && id.len() != 10)
            || !id.starts_with("d-")
            || !id[2..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("invalid synthetic document ID".into());
        }
        let text = read_text(&mut input)?;
        let path = fixture.0.join(format!("{id}.txt"));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(b"owned synthetic benchmark metadata")?;
        documents.push((id, path, text));
    }
    let mut database =
        Database::open_synthetic_content_in_memory_limited(DatabaseOptions::default(), 32_768)?;
    let token = CancellationToken::default();
    let root_id = database.register_root(&fixture.0, RootOptions::default())?;
    let registered_root = database.root(root_id)?.ok_or("synthetic root absent")?.path;
    let scan = database.scan_root(root_id, &token)?;
    let mut identifiers = std::collections::HashMap::new();
    for (id, path, text) in documents {
        let registered_path = registered_root.join(path.file_name().ok_or("synthetic basename")?);
        let stored = database
            .get_file(&registered_path)?
            .ok_or("synthetic metadata absent")?;
        identifiers.insert(stored.id, id);
        let observation = database.claim_synthetic_content(stored.id, root_id)?;
        database.replace_synthetic_content(
            &ContentSource {
                file_id: stored.id,
                root_id,
                session_id: scan.session_id,
                observation_id: observation.generation(),
                source_size: stored.size,
                modified: stored.modified,
                state: ContentState::Completed,
                parser_identity: "benchmark/synthetic-body-v1".into(),
                warning_summary: String::new(),
                segments: vec![ContentSegment {
                    text,
                    location_kind: LocationKind::Line,
                    location_data: 0u32.to_le_bytes().to_vec(),
                }],
            },
            Default::default(),
            &token,
        )?;
    }
    let engine = FullTextEngine::default();
    println!("RDBM25\tready");
    std::io::stdout().flush()?;
    loop {
        let mut present = [0];
        if input.read(&mut present)? == 0 {
            break;
        }
        if present != *b"Q" {
            return Err("invalid lexical operation".into());
        }
        let text = read_text(&mut input)?;
        // Literal whitespace-delimited parts preserve current AND semantics;
        // punctuation cannot inject query operators or application filters.
        let literal = text
            .split_whitespace()
            .filter(|part| part.chars().any(char::is_alphanumeric))
            .map(|part| format!("\"{}\"", part.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(" ");
        let mut query = engine.parse(&literal, &token)?;
        query.limit = 50; // Existing default max_results; do not raise limits.
        let page = engine.search(&mut database, &query, &token)?;
        if page.status != FullTextStatus::Complete {
            return Err(format!("lexical status {:?}", page.status).into());
        }
        let rows = page
            .results
            .iter()
            .map(|row| {
                let id = identifiers.get(&row.file_id).ok_or("unknown source ID")?;
                Ok(format!("[\"{id}\",{}]", -row.rank))
            })
            .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
        println!("RDBM25\t[{}]", rows.join(","));
        std::io::stdout().flush()?;
    }
    drop(database);
    drop(fixture);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("lexical benchmark: {error}");
        std::process::exit(1);
    }
}
