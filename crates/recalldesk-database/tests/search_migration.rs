use recalldesk_database::{
    CandidateRequest, CandidateSort, CandidateStage, Database, DatabaseOptions, MetadataFilters,
    encode_native_path,
};
use recalldesk_indexer::CancellationToken;
use rusqlite::params;

fn m2() -> (tempfile::TempDir, std::path::PathBuf) {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("metadata.sqlite3");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(include_str!("fixtures/m2_schema.sql"))
        .unwrap();
    let root = std::fs::canonicalize(fixture.path()).unwrap();
    let file = root.join("existing.txt");
    conn.execute("INSERT INTO roots(id,path,display_path,max_depth,exclude_hidden,enabled) VALUES(1,?1,?2,64,1,1)",params![encode_native_path(&root),root.to_string_lossy()]).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions(id,root_id,state,started_ms,ended_ms) VALUES(1,1,'completed',1,2);",
    )
    .unwrap();
    conn.execute("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(1,?1,?2,?3,'existing.txt','existing.txt',1,'file',0,0)",params![encode_native_path(&file),file.to_string_lossy(),encode_native_path(std::path::Path::new("existing.txt"))]).unwrap();
    conn.execute_batch("INSERT INTO memberships VALUES(1,1,1)")
        .unwrap();
    drop(conn);
    (fixture, path)
}

#[test]
fn actual_m2_migrates_without_losing_metadata_or_membership() {
    let (_fixture, path) = m2();
    let mut db = Database::open(&path, DatabaseOptions::default()).unwrap();
    assert_eq!(
        (db.file_count().unwrap(), db.membership_count(1).unwrap()),
        (1, 1)
    );
    let request = CandidateRequest {
        stages: vec![CandidateStage::Exact("existing.txt".into())],
        filters: MetadataFilters::default(),
        case_sensitive: false,
        sort: CandidateSort::Relevance,
        descending: false,
        limit: 10,
        max_bytes: 1024 * 1024,
        fuzzy_limit: 0,
        vm_steps: 100_000,
    };
    assert_eq!(
        db.search_candidates(&request, &CancellationToken::default())
            .unwrap()
            .candidates
            .len(),
        1
    );
    drop(db);
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        6
    );
    let indexes:i64=conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN ('files_search_filename','files_display_filename')",[],|r|r.get(0)).unwrap();
    assert_eq!(indexes, 2);
    drop(conn);
    assert_eq!(
        Database::open(&path, DatabaseOptions::default())
            .unwrap()
            .file_count()
            .unwrap(),
        1
    );
}

#[test]
fn failed_second_index_rolls_back_first_index_and_version() {
    let (_fixture, path) = m2();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE files_display_filename(collision INTEGER)")
        .unwrap();
    drop(conn);
    assert!(Database::open(&path, DatabaseOptions::default()).is_err());
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='index' AND name='files_search_filename'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM schema_migrations WHERE version=2",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    conn.execute_batch("DROP TABLE files_display_filename")
        .unwrap();
    drop(conn);
    assert_eq!(
        Database::open(&path, DatabaseOptions::default())
            .unwrap()
            .file_count()
            .unwrap(),
        1
    );
}
