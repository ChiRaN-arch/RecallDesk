use crate::{
    Database, Error, Result, SessionState, database::decode_timestamp, decode_native_path,
};
use recalldesk_indexer::CancellationToken;
use rusqlite::{Connection, functions::FunctionFlags, params_from_iter, types::Value};
use std::{
    collections::HashSet,
    ffi::OsString,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Debug, Clone)]
pub enum CandidateStage {
    Exact(String),
    Stem(String),
    Prefix(String),
    Contains(Vec<String>),
    Path(Vec<String>),
    PathExact(String),
    PathPrefix(String),
    FuzzyPrefix(String),
    All,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateSort {
    Relevance,
    Filename,
    Size,
    Modified,
    Created,
    Path,
}
#[derive(Debug, Clone, Default)]
pub struct MetadataFilters {
    pub extensions: Vec<String>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub created_from: Option<i64>,
    pub created_until: Option<i64>,
    pub modified_from: Option<i64>,
    pub modified_until: Option<i64>,
    pub roots: Vec<i64>,
    pub hidden: Option<bool>,
    pub path_terms: Vec<String>,
}
#[derive(Debug, Clone)]
pub struct CandidateRequest {
    pub stages: Vec<CandidateStage>,
    pub filters: MetadataFilters,
    pub case_sensitive: bool,
    pub sort: CandidateSort,
    pub descending: bool,
    pub limit: usize,
    pub max_bytes: usize,
    pub fuzzy_limit: usize,
    pub vm_steps: u64,
}
#[derive(Debug, Clone)]
pub struct RootObservation {
    pub root_id: i64,
    pub root_path: PathBuf,
    pub session_id: i64,
    pub state: SessionState,
    pub started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
}
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: i64,
    pub path: PathBuf,
    pub display_filename: String,
    pub search_filename: String,
    pub display_path: String,
    pub extension: Option<OsString>,
    pub size: u64,
    pub created: Option<(i64, u32)>,
    pub modified: Option<(i64, u32)>,
    pub hidden: bool,
    pub observation: RootObservation,
}
#[derive(Debug, Default)]
pub struct CandidateBatch {
    pub candidates: Vec<Candidate>,
    pub candidate_limited: bool,
    pub fuzzy_limited: bool,
    pub work_limited: bool,
    pub memory_limited: bool,
    pub cancelled: bool,
    pub vm_steps_estimate: u64,
}
#[derive(Debug)]
pub struct SqliteCapabilities {
    pub version: String,
    pub fts5: bool,
    pub trigram: bool,
}

pub fn sqlite_capabilities() -> Result<SqliteCapabilities> {
    let conn = Connection::open_in_memory()?;
    let fts5 = conn
        .execute_batch("CREATE VIRTUAL TABLE temp.probe_fts USING fts5(text)")
        .is_ok();
    let trigram = conn
        .execute_batch("CREATE VIRTUAL TABLE temp.probe_tri USING fts5(text, tokenize='trigram')")
        .is_ok();
    Ok(SqliteCapabilities {
        version: rusqlite::version().to_owned(),
        fts5,
        trigram,
    })
}
pub(crate) fn register_functions(conn: &Connection) -> Result<()> {
    conn.create_scalar_function(
        "rd_parent",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        |context| {
            let path = context.get::<String>(0)?;
            Ok(std::path::Path::new(&path)
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned())
                .unwrap_or_default())
        },
    )?;
    conn.create_scalar_function(
        "rd_stem",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        |context| {
            let name = context.get::<String>(0)?;
            Ok(std::path::Path::new(&name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&name)
                .to_owned())
        },
    )?;
    conn.create_scalar_function(
        "rd_lower",
        1,
        FunctionFlags::SQLITE_UTF8
            | FunctionFlags::SQLITE_DETERMINISTIC
            | FunctionFlags::SQLITE_INNOCUOUS,
        |context| Ok(context.get::<String>(0)?.to_lowercase()),
    )?;
    Ok(())
}

fn bind(values: &mut Vec<Value>, value: impl Into<Value>) -> String {
    values.push(value.into());
    format!("?{}", values.len())
}
fn normalized(text: &str, sensitive: bool) -> String {
    if sensitive {
        text.to_owned()
    } else {
        text.to_lowercase()
    }
}
fn prefix_end(text: &str) -> Option<String> {
    let mut chars: Vec<char> = text.chars().collect();
    while let Some(last) = chars.pop() {
        let mut next = u32::from(last) + 1;
        if next == 0xd800 {
            next = 0xe000;
        }
        if let Some(c) = char::from_u32(next) {
            chars.push(c);
            return Some(chars.into_iter().collect());
        }
    }
    None
}
fn validate(request: &CandidateRequest) -> Result<()> {
    if request.limit == 0
        || request.limit > 10_000
        || !(1024..=64 * 1024 * 1024).contains(&request.max_bytes)
        || request.fuzzy_limit > 1000
        || request.stages.len() > 6
        || request.stages.is_empty()
        || (request.fuzzy_limit == 0
            && request
                .stages
                .iter()
                .any(|stage| matches!(stage, CandidateStage::FuzzyPrefix(_))))
        || !(1000..=100_000_000).contains(&request.vm_steps)
    {
        return Err(Error::InvalidInput("candidate limits are invalid"));
    }
    let f = &request.filters;
    if f.roots.len() > 32
        || f.roots.iter().any(|id| *id <= 0)
        || f.extensions.len() > 32
        || f.path_terms.len() > 32
        || f.min_size.zip(f.max_size).is_some_and(|(a, b)| a > b)
        || f.min_size
            .into_iter()
            .chain(f.max_size)
            .any(|size| size > i64::MAX as u64)
        || f.created_from
            .zip(f.created_until)
            .is_some_and(|(a, b)| a >= b)
        || f.modified_from
            .zip(f.modified_until)
            .is_some_and(|(a, b)| a >= b)
    {
        return Err(Error::InvalidInput("candidate filters are invalid"));
    }
    let mut text: Vec<&str> = f
        .extensions
        .iter()
        .chain(&f.path_terms)
        .map(String::as_str)
        .collect();
    for stage in &request.stages {
        match stage {
            CandidateStage::Exact(s)
            | CandidateStage::Stem(s)
            | CandidateStage::Prefix(s)
            | CandidateStage::PathExact(s)
            | CandidateStage::PathPrefix(s)
            | CandidateStage::FuzzyPrefix(s) => text.push(s),
            CandidateStage::Contains(s) | CandidateStage::Path(s) => {
                if s.is_empty() || s.len() > 32 {
                    return Err(Error::InvalidInput("invalid token count"));
                }
                text.extend(s.iter().map(String::as_str));
            }
            CandidateStage::All => {}
        }
    }
    if text
        .iter()
        .any(|s| s.is_empty() || s.len() > 4096 || s.contains('\0'))
        || text.iter().map(|s| s.len()).sum::<usize>() > 32_768
    {
        return Err(Error::InvalidInput("candidate text exceeds limits"));
    }
    Ok(())
}

fn sql(
    request: &CandidateRequest,
    stage: &CandidateStage,
    excluded: &[i64],
    limit: usize,
) -> (String, Vec<Value>) {
    let mut values = Vec::new();
    let column = if request.case_sensitive {
        "f.display_filename"
    } else {
        "f.search_filename"
    };
    let path_column = if request.case_sensitive {
        "rd_parent(f.display_path)"
    } else {
        "rd_lower(rd_parent(f.display_path))"
    };
    let mut filter = "rx.enabled=1".to_owned();
    if !request.filters.roots.is_empty() {
        let args = request
            .filters
            .roots
            .iter()
            .map(|id| bind(&mut values, *id))
            .collect::<Vec<_>>()
            .join(",");
        filter.push_str(&format!(" AND rx.id IN ({args})"));
    }
    let index = match stage {
        CandidateStage::All if !request.filters.extensions.is_empty() => {
            " INDEXED BY files_search_filename"
        }
        CandidateStage::Exact(_)
        | CandidateStage::Stem(_)
        | CandidateStage::Prefix(_)
        | CandidateStage::Contains(_)
        | CandidateStage::FuzzyPrefix(_) => {
            if request.case_sensitive {
                " INDEXED BY files_display_filename"
            } else {
                " INDEXED BY files_search_filename"
            }
        }
        _ => "",
    };
    const COLUMNS: &str = "f.id,f.path,f.display_filename,f.display_path,f.extension,f.size,f.created_s,f.created_ns,f.modified_s,f.modified_ns,f.hidden,m.root_id,r.path,m.last_session_id,s.state,s.started_ms,s.ended_ms,f.search_filename";
    let columns = if request.sort == CandidateSort::Relevance {
        COLUMNS
    } else {
        "f.id,m.root_id"
    };
    let mut query = format!(
        "SELECT {columns} FROM files f{index} JOIN memberships m ON m.file_id=f.id JOIN roots r ON r.id=m.root_id AND r.enabled=1 JOIN sessions s ON s.id=m.last_session_id AND s.root_id=m.root_id WHERE m.root_id=(SELECT min(mx.root_id) FROM memberships mx JOIN roots rx ON rx.id=mx.root_id WHERE mx.file_id=f.id AND {filter})"
    );
    match stage {
        CandidateStage::Exact(text) => {
            let p = bind(&mut values, normalized(text, request.case_sensitive));
            query.push_str(&format!(" AND {column}={p}"));
        }
        CandidateStage::Stem(text)
        | CandidateStage::Prefix(text)
        | CandidateStage::FuzzyPrefix(text) => {
            let text = if matches!(stage, CandidateStage::Stem(_)) {
                let target = bind(&mut values, normalized(text, request.case_sensitive));
                query.push_str(&format!(" AND rd_stem({column})={target}"));
                format!("{}.", normalized(text, request.case_sensitive))
            } else {
                normalized(text, request.case_sensitive)
            };
            let p = bind(&mut values, text.clone());
            query.push_str(&format!(" AND {column}>={p}"));
            if let Some(end) = prefix_end(&text) {
                let p = bind(&mut values, end);
                query.push_str(&format!(" AND {column}<{p}"));
            }
        }
        CandidateStage::Contains(terms) | CandidateStage::Path(terms) => {
            let selected = if matches!(stage, CandidateStage::Path(_)) {
                path_column
            } else {
                column
            };
            for term in terms {
                let p = bind(&mut values, normalized(term, request.case_sensitive));
                query.push_str(&format!(" AND instr({selected},{p})>0"));
            }
        }
        CandidateStage::PathExact(text) | CandidateStage::PathPrefix(text) => {
            let p = bind(&mut values, normalized(text, request.case_sensitive));
            if matches!(stage, CandidateStage::PathExact(_)) {
                query.push_str(&format!(" AND {path_column}={p}"));
            } else {
                query.push_str(&format!(" AND instr({path_column},{p})=1"));
            }
        }
        CandidateStage::All => {}
    }
    for term in &request.filters.path_terms {
        let p = bind(&mut values, normalized(term, request.case_sensitive));
        query.push_str(&format!(" AND instr({path_column},{p})>0"));
    }
    if !request.filters.extensions.is_empty() {
        let conditions = request
            .filters
            .extensions
            .iter()
            .map(|extension| {
                let p = bind(
                    &mut values,
                    format!(".{}", extension.trim_start_matches('.').to_lowercase()),
                );
                format!("substr(f.search_filename,-length({p}))={p}")
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        query.push_str(&format!(" AND ({conditions}) AND f.extension IS NOT NULL"));
    }
    for (column, value, comparison) in [
        ("f.size", request.filters.min_size.map(|n| n as i64), ">="),
        ("f.size", request.filters.max_size.map(|n| n as i64), "<="),
        ("f.created_s", request.filters.created_from, ">="),
        ("f.created_s", request.filters.created_until, "<"),
        ("f.modified_s", request.filters.modified_from, ">="),
        ("f.modified_s", request.filters.modified_until, "<"),
    ] {
        if let Some(value) = value {
            let p = bind(&mut values, value);
            query.push_str(&format!(" AND {column}{comparison}{p}"));
        }
    }
    if let Some(hidden) = request.filters.hidden {
        let p = bind(&mut values, i64::from(hidden));
        query.push_str(&format!(" AND f.hidden={p}"));
    }
    if !excluded.is_empty() {
        let args = excluded
            .iter()
            .map(|id| bind(&mut values, *id))
            .collect::<Vec<_>>()
            .join(",");
        query.push_str(&format!(" AND f.id NOT IN ({args})"));
    }
    let key = match request.sort {
        CandidateSort::Relevance => {
            if index.is_empty() {
                "f.id"
            } else {
                column
            }
        }
        CandidateSort::Filename => column,
        CandidateSort::Size => "f.size",
        CandidateSort::Modified => "f.modified_s",
        CandidateSort::Created => "f.created_s",
        CandidateSort::Path => "f.display_path",
    };
    let direction = if request.descending && request.sort != CandidateSort::Relevance {
        "DESC"
    } else {
        "ASC"
    };
    let p = bind(&mut values, limit as i64);
    let subsecond = match request.sort {
        CandidateSort::Modified => format!(",f.modified_ns {direction}"),
        CandidateSort::Created => format!(",f.created_ns {direction}"),
        _ => String::new(),
    };
    let order = format!(" ORDER BY {key} {direction} NULLS LAST{subsecond},f.id ASC");
    if request.sort == CandidateSort::Relevance {
        query.push_str(&format!("{order} LIMIT {p}"));
    } else {
        // Sort only IDs and the selected authorized root before fetching wide
        // native/display metadata. Recheck membership in the same snapshot.
        query = format!(
            "WITH selected AS MATERIALIZED ({query}{order} LIMIT {p}) SELECT {COLUMNS} FROM selected c JOIN files f ON f.id=c.id JOIN memberships m ON m.file_id=f.id AND m.root_id=c.root_id JOIN roots r ON r.id=m.root_id AND r.enabled=1 JOIN sessions s ON s.id=m.last_session_id AND s.root_id=m.root_id{order}"
        );
    }
    (query, values)
}

struct ResetProgress<'a>(&'a mut Connection);
impl ResetProgress<'_> {
    fn clear(&mut self) -> Result<()> {
        self.0.progress_handler(0, None::<fn() -> bool>)?;
        Ok(())
    }
}
impl Drop for ResetProgress<'_> {
    fn drop(&mut self) {
        let _ = self.0.progress_handler(0, None::<fn() -> bool>);
    }
}

impl Database {
    pub fn search_candidates(
        &mut self,
        request: &CandidateRequest,
        cancel: &CancellationToken,
    ) -> Result<CandidateBatch> {
        validate(request)?;
        if cancel.is_cancelled() {
            return Ok(CandidateBatch {
                cancelled: true,
                ..CandidateBatch::default()
            });
        }
        let steps = Arc::new(AtomicU64::new(0));
        let work = steps.clone();
        let token = cancel.clone();
        let budget = request.vm_steps;
        self.conn.progress_handler(
            1000,
            Some(move || token.is_cancelled() || work.fetch_add(1000, Ordering::Relaxed) >= budget),
        )?;
        let mut reset = ResetProgress(&mut self.conn);
        let transaction = reset.0.unchecked_transaction()?;
        let result = match retrieve(&transaction, request, cancel) {
            Err(Error::Sqlite(rusqlite::Error::SqliteFailure(error, _)))
                if error.code == rusqlite::ErrorCode::OperationInterrupted =>
            {
                Ok(CandidateBatch {
                    cancelled: cancel.is_cancelled(),
                    work_limited: !cancel.is_cancelled(),
                    ..CandidateBatch::default()
                })
            }
            result => result,
        };
        // Read-only snapshot: dropping rolls it back and then the guard restores
        // the connection's handler, including on error or unwinding.
        drop(transaction);
        reset.clear()?;
        result.map(|mut batch| {
            batch.vm_steps_estimate = steps.load(Ordering::Relaxed);
            batch
        })
    }
    /// Diagnostic plan details contain SQL identifiers, not bound query values.
    pub fn explain_candidates(&self, request: &CandidateRequest) -> Result<Vec<String>> {
        validate(request)?;
        let mut plans = Vec::new();
        for stage in &request.stages {
            let (sql, values) = sql(request, stage, &[], request.limit + 1);
            let mut statement = self.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
            let rows = statement.query_map(params_from_iter(values.iter()), |row| {
                row.get::<_, String>(3)
            })?;
            plans.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        Ok(plans)
    }
}
fn retrieve(
    conn: &Connection,
    request: &CandidateRequest,
    cancel: &CancellationToken,
) -> Result<CandidateBatch> {
    let mut batch = CandidateBatch::default();
    let mut seen = HashSet::new();
    let mut retained_bytes = 0usize;
    for stage in &request.stages {
        if cancel.is_cancelled() {
            batch.cancelled = true;
            break;
        }
        let remaining = request.limit - batch.candidates.len();
        if remaining == 0 {
            batch.candidate_limited = true;
            break;
        }
        let cap = if matches!(stage, CandidateStage::FuzzyPrefix(_)) {
            remaining.min(request.fuzzy_limit)
        } else {
            remaining
        };
        if cap == 0 {
            continue;
        }
        let excluded: Vec<i64> = batch.candidates.iter().map(|c| c.id).collect();
        let (query, values) = sql(request, stage, &excluded, cap + 1);
        let mut statement = conn.prepare(&query)?;
        let mut rows = statement.query(params_from_iter(values.iter()))?;
        let mut count = 0;
        loop {
            let row = match rows.next() {
                Ok(Some(row)) => row,
                Ok(None) => break,
                Err(rusqlite::Error::SqliteFailure(error, _))
                    if error.code == rusqlite::ErrorCode::OperationInterrupted =>
                {
                    batch.cancelled = cancel.is_cancelled();
                    batch.work_limited = !batch.cancelled;
                    break;
                }
                Err(error) => return Err(error.into()),
            };
            if cancel.is_cancelled() {
                batch.cancelled = true;
                break;
            }
            count += 1;
            if count > cap {
                if matches!(stage, CandidateStage::FuzzyPrefix(_)) {
                    batch.fuzzy_limited = true;
                } else {
                    batch.candidate_limited = true;
                }
                break;
            }
            let mut row_bytes = std::mem::size_of::<Candidate>() + 128;
            for column in [1, 2, 3, 4, 12, 17] {
                let length = match row.get_ref(column)? {
                    rusqlite::types::ValueRef::Blob(value)
                    | rusqlite::types::ValueRef::Text(value) => value.len(),
                    _ => 0,
                };
                row_bytes = row_bytes.saturating_add(length.saturating_mul(4));
            }
            if retained_bytes.saturating_add(row_bytes) > request.max_bytes {
                batch.memory_limited = true;
                break;
            }
            retained_bytes = retained_bytes.saturating_add(row_bytes);
            let id: i64 = row.get(0)?;
            if !seen.insert(id) {
                continue;
            }
            let native: Vec<u8> = row.get(1)?;
            let extension: Option<Vec<u8>> = row.get(4)?;
            let root: Vec<u8> = row.get(12)?;
            let state: String = row.get(14)?;
            batch.candidates.push(Candidate {
                id,
                path: decode_native_path(&native)?,
                display_filename: row.get(2)?,
                search_filename: row.get(17)?,
                display_path: row.get(3)?,
                extension: extension
                    .map(|data| decode_native_path(&data).map(PathBuf::into_os_string))
                    .transpose()?,
                size: u64::try_from(row.get::<_, i64>(5)?).map_err(|_| Error::NumericRange)?,
                created: decode_timestamp(row.get(6)?, row.get(7)?)?,
                modified: decode_timestamp(row.get(8)?, row.get(9)?)?,
                hidden: row.get(10)?,
                observation: RootObservation {
                    root_id: row.get(11)?,
                    root_path: decode_native_path(&root)?,
                    session_id: row.get(13)?,
                    state: SessionState::parse(&state)?,
                    started_ms: row.get(15)?,
                    ended_ms: row.get(16)?,
                },
            });
        }
        if batch.cancelled || batch.work_limited || batch.memory_limited {
            break;
        }
    }
    batch.cancelled |= cancel.is_cancelled();
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_inside_sqlite_execution_restores_connection() {
        let mut db = Database::open_in_memory(crate::DatabaseOptions::default()).unwrap();
        let path = std::env::temp_dir().join("synthetic-name");
        let blob = crate::encode_native_path(&path);
        db.conn.execute("INSERT INTO roots(id,path,display_path,max_depth,exclude_hidden,enabled) VALUES(1,?1,'synthetic',64,1,1)",[&blob]).unwrap();
        db.conn.execute_batch("INSERT INTO sessions(id,root_id,state,started_ms,ended_ms) VALUES(1,1,'completed',1,2)").unwrap();
        db.conn.execute("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(1,?1,'synthetic/name',?1,'name','name',1,'file',0,0)",[&blob]).unwrap();
        db.conn
            .execute_batch("INSERT INTO memberships VALUES(1,1,1)")
            .unwrap();
        let token = CancellationToken::default();
        let signal = token.clone();
        db.conn
            .create_scalar_function("rd_lower", 1, FunctionFlags::SQLITE_UTF8, move |context| {
                signal.cancel();
                Ok(context.get::<String>(0)?.to_lowercase())
            })
            .unwrap();
        let request = CandidateRequest {
            stages: vec![CandidateStage::Path(vec!["no-match".into()])],
            filters: MetadataFilters::default(),
            case_sensitive: false,
            sort: CandidateSort::Relevance,
            descending: false,
            limit: 10,
            max_bytes: 1024 * 1024,
            fuzzy_limit: 0,
            vm_steps: 100_000,
        };
        let result = db.search_candidates(&request, &token).unwrap();
        assert!(token.is_cancelled() && result.cancelled);
        assert_eq!(db.file_count().unwrap(), 1);
    }
}
