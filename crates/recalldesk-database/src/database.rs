use crate::{
    Error, Result,
    authorization::{validate_directory_chain, validate_directory_chain_with_cancel},
    decode_native_path, encode_native_path,
};
use recalldesk_indexer::{
    CancellationToken, FileMetadata, ScanConfig, ScanError, ScanEvent, ScanProgress, ScanState,
    scan,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone)]
pub struct DatabaseOptions {
    pub busy_timeout: Duration,
    pub batch_size: usize,
    /// Approximate retained native metadata bytes, separate from SQLite/OS memory.
    pub max_batch_bytes: usize,
}
impl Default for DatabaseOptions {
    fn default() -> Self {
        Self {
            busy_timeout: Duration::from_secs(5),
            batch_size: 500,
            max_batch_bytes: 8 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RootOptions {
    pub max_depth: usize,
    pub exclude_hidden: bool,
    pub enabled: bool,
}
impl Default for RootOptions {
    fn default() -> Self {
        Self {
            max_depth: 64,
            exclude_hidden: true,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Root {
    pub id: i64,
    pub path: PathBuf,
    pub options: RootOptions,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Pending,
    Running,
    Completed,
    Partial,
    Cancelled,
    Failed,
    Interrupted,
}
impl SessionState {
    pub(crate) fn parse(s: &str) -> Result<Self> {
        match s {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "partial" => Ok(Self::Partial),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            "interrupted" => Ok(Self::Interrupted),
            _ => Err(Error::InvalidInput("invalid session state in database")),
        }
    }
}
#[derive(Debug, Clone)]
pub struct Session {
    pub id: i64,
    pub root_id: i64,
    pub state: SessionState,
    pub started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    pub files_written: u64,
    pub files_discovered: u64,
    pub files_skipped: u64,
    pub errors: u64,
}
#[derive(Debug, Clone)]
pub struct StoredFile {
    pub id: i64,
    pub path: PathBuf,
    pub file_name: std::ffi::OsString,
    pub extension: Option<std::ffi::OsString>,
    pub parent: Option<PathBuf>,
    pub size: u64,
    /// Unix seconds and non-negative nanoseconds, or None when unavailable.
    pub created: Option<(i64, u32)>,
    pub modified: Option<(i64, u32)>,
    pub accessed: Option<(i64, u32)>,
    pub hidden: bool,
    pub read_only: bool,
}
#[derive(Debug, Clone)]
pub struct ScanOutcome {
    pub session_id: i64,
    pub state: SessionState,
    pub progress: ScanProgress,
    pub files_written: u64,
}

/// Owns the connection and an exclusive advisory lock for this database lifetime.
pub struct Database {
    pub(crate) conn: Connection,
    _lock: Option<File>,
    options: DatabaseOptions,
    pub(crate) synthetic_content: bool,
}

const APPLICATION_ID: i64 = 0x52444332; // RDC2, independent of schema version.
const SCHEMA: &str = r#"
CREATE TABLE roots(id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE, display_path TEXT NOT NULL, max_depth INTEGER NOT NULL CHECK(max_depth BETWEEN 0 AND 256), exclude_hidden INTEGER NOT NULL CHECK(exclude_hidden IN (0,1)), enabled INTEGER NOT NULL CHECK(enabled IN (0,1)));
CREATE TABLE sessions(id INTEGER PRIMARY KEY, root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE, state TEXT NOT NULL CHECK(state IN ('pending','running','completed','partial','cancelled','failed','interrupted')), started_ms INTEGER, ended_ms INTEGER, files_written INTEGER NOT NULL DEFAULT 0 CHECK(files_written >= 0), files_discovered INTEGER NOT NULL DEFAULT 0 CHECK(files_discovered >= 0), files_skipped INTEGER NOT NULL DEFAULT 0 CHECK(files_skipped >= 0), errors INTEGER NOT NULL DEFAULT 0 CHECK(errors >= 0), UNIQUE(id,root_id));
CREATE TABLE files(id INTEGER PRIMARY KEY, path BLOB NOT NULL UNIQUE, display_path TEXT NOT NULL, filename BLOB NOT NULL, display_filename TEXT NOT NULL, search_filename TEXT NOT NULL, extension BLOB, parent BLOB, size INTEGER NOT NULL CHECK(size >= 0), created_s INTEGER, created_ns INTEGER, modified_s INTEGER, modified_ns INTEGER, accessed_s INTEGER, accessed_ns INTEGER, kind TEXT NOT NULL CHECK(kind = 'file'), hidden INTEGER NOT NULL CHECK(hidden IN (0,1)), read_only INTEGER NOT NULL CHECK(read_only IN (0,1)), availability TEXT NOT NULL DEFAULT 'observed');
CREATE TABLE memberships(root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE, file_id INTEGER NOT NULL REFERENCES files(id), last_session_id INTEGER NOT NULL, PRIMARY KEY(root_id,file_id), FOREIGN KEY(last_session_id,root_id) REFERENCES sessions(id,root_id));
CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_ms INTEGER NOT NULL);
CREATE INDEX memberships_file ON memberships(file_id);
CREATE INDEX sessions_root ON sessions(root_id);
"#;

impl Database {
    pub fn open(path: &Path, options: DatabaseOptions) -> Result<Self> {
        validate_options(&options)?;
        if !path.is_absolute() {
            return Err(Error::InvalidInput("database path must be absolute"));
        }
        let parent = path
            .parent()
            .ok_or(Error::InvalidInput("database path needs a parent"))?;
        let name = path
            .file_name()
            .ok_or(Error::InvalidInput("database path needs a file name"))?;
        validate_directory_chain(parent)?;
        let path = fs::canonicalize(parent)?.join(name);
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if metadata.file_type().is_symlink() {
                return Err(Error::InvalidInput("database cannot be a symbolic link"));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Err(Error::InvalidInput("database cannot be a reparse point"));
                }
            }
        }
        let mut lock_name = path.as_os_str().to_os_string();
        lock_name.push(".lock");
        if let Ok(metadata) = fs::symlink_metadata(PathBuf::from(&lock_name)) {
            if metadata.file_type().is_symlink() {
                return Err(Error::InvalidInput("lock file cannot be a symbolic link"));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Err(Error::InvalidInput("lock file cannot be a reparse point"));
                }
            }
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(PathBuf::from(lock_name))?;
        lock.try_lock()
            .map_err(|_| Error::InvalidInput("database is already locked or lock unavailable"))?;
        let conn = Connection::open(&path)?;
        Self::initialize(conn, Some(lock), options, true)
    }
    pub fn open_in_memory(options: DatabaseOptions) -> Result<Self> {
        validate_options(&options)?;
        let conn = Connection::open_in_memory()?;
        // In-memory callers must not spill metadata sorts into temporary files.
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        Self::initialize(conn, None, options, false)
    }
    /// Session-only storage with a bounded main database page count. SQLite
    /// caches, temporary sorts and caller allocations are additional memory.
    pub fn open_in_memory_limited(options: DatabaseOptions, pages: u32) -> Result<Self> {
        if !(256..=262_144).contains(&pages) {
            return Err(Error::InvalidInput("invalid in-memory page limit"));
        }
        let db = Self::open_in_memory(options)?;
        db.conn.pragma_update(None, "max_page_count", pages)?;
        Ok(db)
    }
    /// Isolated synthetic fixture mode for full-text engineering tests.
    /// The desktop prototype uses `open_in_memory_limited` and cannot publish content.
    pub fn open_synthetic_content_in_memory_limited(
        options: DatabaseOptions,
        pages: u32,
    ) -> Result<Self> {
        let mut db = Self::open_in_memory_limited(options, pages)?;
        db.synthetic_content = true;
        Ok(db)
    }
    fn initialize(
        mut conn: Connection,
        lock: Option<File>,
        options: DatabaseOptions,
        persistent: bool,
    ) -> Result<Self> {
        conn.busy_timeout(options.busy_timeout)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if !(0..=6).contains(&version) {
            return Err(Error::UnsupportedSchema(version));
        }
        let application_id: i64 =
            conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
        if (version == 0 && application_id != 0)
            || (version >= 1 && application_id != APPLICATION_ID)
        {
            return Err(Error::InvalidInput(
                "database application identity does not match RecallDesk",
            ));
        }
        if version == 0 {
            let existing: i64 = conn.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )?;
            if existing != 0 {
                return Err(Error::InvalidInput("unrecognized non-empty database"));
            }
        }
        if version >= 1 {
            let migration_present: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=1)",
                [],
                |row| row.get(0),
            )?;
            if !migration_present {
                return Err(Error::InvalidInput("schema migration record is missing"));
            }
            if version == 2
                && !conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=2)",
                    [],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Err(Error::InvalidInput("search migration record is missing"));
            }
            if version >= 3 {
                for required in 2..=version {
                    let present: bool = conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=?1)",
                        [required],
                        |row| row.get(0),
                    )?;
                    if !present {
                        return Err(Error::InvalidInput("content migration record is missing"));
                    }
                }
            }
        }
        if persistent {
            let mode: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
            if !mode.eq_ignore_ascii_case("wal") {
                let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
                if !mode.eq_ignore_ascii_case("wal") {
                    return Err(Error::InvalidInput("WAL mode unavailable"));
                }
            }
        }
        conn.pragma_update(None, "synchronous", "FULL")?;
        match version {
            0 => {
                let tx = conn.transaction()?;
                tx.execute_batch(SCHEMA)?;
                tx.execute(
                    "INSERT INTO schema_migrations(version, applied_ms) VALUES(1, ?1)",
                    [now_ms()?],
                )?;
                tx.pragma_update(None, "user_version", 1)?;
                tx.pragma_update(None, "application_id", APPLICATION_ID)?;
                tx.commit()?;
            }
            1..=6 => {}
            v => return Err(Error::UnsupportedSchema(v)),
        }
        crate::migrations::migrate_search(&mut conn)?;
        crate::migrations::migrate_content(&mut conn)?;
        crate::migrations::migrate_content_claims(&mut conn)?;
        crate::migrations::migrate_semantic(&mut conn)?;
        crate::migrations::migrate_semantic_evidence(&mut conn)?;
        crate::content::check_integrity(&conn)?;
        crate::query::register_functions(&conn)?;
        // Reopen abandons interrupted semantic claims in the same transaction
        // that disables live discovery sessions.
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE sessions SET state='interrupted', ended_ms=?1 WHERE state='running'",
            [now_ms()?],
        )?;
        crate::semantic_events::recover_claims(&tx)?;
        tx.commit()?;
        Ok(Self {
            conn,
            _lock: lock,
            options,
            synthetic_content: false,
        })
    }
    /// Registers an existing explicit directory; no scan is started.
    pub fn register_root(&mut self, path: &Path, options: RootOptions) -> Result<i64> {
        validate_root_options(options)?;
        if !path.is_absolute() {
            return Err(Error::InvalidInput("root must be absolute"));
        }
        validate_directory_chain(path)?;
        let m = fs::symlink_metadata(path)?;
        if !m.is_dir() || m.file_type().is_symlink() {
            return Err(Error::InvalidInput("root must be a non-link directory"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                return Err(Error::InvalidInput("root must not be a reparse point"));
            }
        }
        let canonical = fs::canonicalize(path)?;
        let blob = encode_native_path(&canonical);
        self.conn.execute("INSERT INTO roots(path, display_path, max_depth, exclude_hidden, enabled) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(path) DO NOTHING", params![blob, canonical.to_string_lossy(), options.max_depth as i64, options.exclude_hidden, options.enabled])?;
        Ok(self.conn.query_row(
            "SELECT id FROM roots WHERE path=?1",
            [encode_native_path(&canonical)],
            |r| r.get(0),
        )?)
    }
    pub fn roots(&self) -> Result<Vec<Root>> {
        let mut statement = self
            .conn
            .prepare("SELECT id,path,max_depth,exclude_hidden,enabled FROM roots ORDER BY id")?;
        let rows = statement.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, bool>(4)?,
            ))
        })?;
        let mut roots = Vec::new();
        for row in rows {
            let (id, path, depth, hidden, enabled) = row?;
            roots.push(Root {
                id,
                path: decode_native_path(&path)?,
                options: RootOptions {
                    max_depth: usize::try_from(depth).map_err(|_| Error::NumericRange)?,
                    exclude_hidden: hidden,
                    enabled,
                },
            });
        }
        Ok(roots)
    }
    pub fn root(&self, id: i64) -> Result<Option<Root>> {
        let row = self
            .conn
            .query_row(
                "SELECT path,max_depth,exclude_hidden,enabled FROM roots WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, Vec<u8>>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, bool>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(path, depth, hidden, enabled)| {
            Ok(Root {
                id,
                path: decode_native_path(&path)?,
                options: RootOptions {
                    max_depth: usize::try_from(depth).map_err(|_| Error::NumericRange)?,
                    exclude_hidden: hidden,
                    enabled,
                },
            })
        })
        .transpose()
    }
    /// Finds a root by its stored canonical native path without accessing the filesystem.
    pub fn find_root(&self, path: &Path) -> Result<Option<Root>> {
        let id = self
            .conn
            .query_row(
                "SELECT id FROM roots WHERE path=?1",
                [encode_native_path(path)],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        match id {
            Some(id) => self.root(id),
            None => Ok(None),
        }
    }
    pub fn update_root(&mut self, id: i64, options: RootOptions) -> Result<()> {
        validate_root_options(options)?;
        let tx = self.conn.transaction()?;
        let previous: Option<(i64, i64, i64)> = tx
            .query_row(
                "SELECT max_depth,exclude_hidden,enabled FROM roots WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let previous = previous.ok_or(Error::UnauthorizedRoot)?;
        if previous
            != (
                options.max_depth as i64,
                i64::from(options.exclude_hidden),
                i64::from(options.enabled),
            )
        {
            crate::semantic_events::invalidate_root(&tx, id)?;
        }
        if tx.execute(
            "UPDATE roots SET max_depth=?1,exclude_hidden=?2,enabled=?3 WHERE id=?4",
            params![
                options.max_depth as i64,
                options.exclude_hidden,
                options.enabled,
                id
            ],
        )? != 1
        {
            return Err(Error::UnauthorizedRoot);
        }
        tx.commit()?;
        Ok(())
    }
    /// Removes memberships and the root; it never accesses original files.
    pub fn remove_root(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        crate::semantic_events::invalidate_root(&tx, id)?;
        if tx.execute("DELETE FROM roots WHERE id=?1", [id])? != 1 {
            return Err(Error::UnauthorizedRoot);
        }
        tx.commit()?;
        Ok(())
    }
    pub fn session(&self, id: i64) -> Result<Option<Session>> {
        let row = self.conn.query_row("SELECT id,root_id,state,started_ms,ended_ms,files_written,files_discovered,files_skipped,errors FROM sessions WHERE id=?1", [id], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,Option<i64>>(4)?,r.get::<_,i64>(5)?,r.get::<_,i64>(6)?,r.get::<_,i64>(7)?,r.get::<_,i64>(8)?))).optional()?;
        row.map(
            |(id, root_id, state, started_ms, ended_ms, files, discovered, skipped, errors)| {
                Ok(Session {
                    id,
                    root_id,
                    state: SessionState::parse(&state)?,
                    started_ms,
                    ended_ms,
                    files_written: u64::try_from(files).map_err(|_| Error::NumericRange)?,
                    files_discovered: u64::try_from(discovered).map_err(|_| Error::NumericRange)?,
                    files_skipped: u64::try_from(skipped).map_err(|_| Error::NumericRange)?,
                    errors: u64::try_from(errors).map_err(|_| Error::NumericRange)?,
                })
            },
        )
        .transpose()
    }
    /// Returns at most 1000 session IDs after the supplied cursor.
    pub fn session_ids(&self, root_id: i64, after: i64, limit: u16) -> Result<Vec<i64>> {
        if limit == 0 || limit > 1000 {
            return Err(Error::InvalidInput(
                "session page size must be between 1 and 1000",
            ));
        }
        let mut statement = self
            .conn
            .prepare("SELECT id FROM sessions WHERE root_id=?1 AND id>?2 ORDER BY id LIMIT ?3")?;
        let rows = statement.query_map(params![root_id, after, i64::from(limit)], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
    }
    pub fn file_count(&self) -> Result<u64> {
        let n: i64 = self
            .conn
            .query_row("SELECT count(*) FROM files", [], |r| r.get(0))?;
        u64::try_from(n).map_err(|_| Error::NumericRange)
    }
    pub fn membership_count(&self, root_id: i64) -> Result<u64> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM memberships WHERE root_id=?1",
            [root_id],
            |r| r.get(0),
        )?;
        u64::try_from(n).map_err(|_| Error::NumericRange)
    }
    pub fn contains_path(&self, path: &Path) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM files WHERE path=?1)",
            [encode_native_path(path)],
            |r| r.get(0),
        )?)
    }
    pub fn get_file(&self, path: &Path) -> Result<Option<StoredFile>> {
        let row = self.conn.query_row("SELECT id,path,filename,extension,parent,size,created_s,created_ns,modified_s,modified_ns,accessed_s,accessed_ns,hidden,read_only FROM files WHERE path=?1", [encode_native_path(path)], |r| {
            Ok((r.get::<_,i64>(0)?,r.get::<_,Vec<u8>>(1)?,r.get::<_,Vec<u8>>(2)?,r.get::<_,Option<Vec<u8>>>(3)?,r.get::<_,Option<Vec<u8>>>(4)?,r.get::<_,i64>(5)?,r.get::<_,Option<i64>>(6)?,r.get::<_,Option<i64>>(7)?,r.get::<_,Option<i64>>(8)?,r.get::<_,Option<i64>>(9)?,r.get::<_,Option<i64>>(10)?,r.get::<_,Option<i64>>(11)?,r.get::<_,bool>(12)?,r.get::<_,bool>(13)?))
        }).optional()?;
        row.map(
            |(
                id,
                path,
                name,
                extension,
                parent,
                size,
                cs,
                cn,
                ms,
                mn,
                as_,
                an,
                hidden,
                read_only,
            )| {
                Ok(StoredFile {
                    id,
                    path: decode_native_path(&path)?,
                    file_name: decode_native_path(&name)?.into_os_string(),
                    extension: extension
                        .map(|v| decode_native_path(&v).map(PathBuf::into_os_string))
                        .transpose()?,
                    parent: parent.map(|v| decode_native_path(&v)).transpose()?,
                    size: u64::try_from(size).map_err(|_| Error::NumericRange)?,
                    created: decode_timestamp(cs, cn)?,
                    modified: decode_timestamp(ms, mn)?,
                    accessed: decode_timestamp(as_, an)?,
                    hidden,
                    read_only,
                })
            },
        )
        .transpose()
    }
    /// Explicitly removes file rows no longer belonging to any registered root.
    pub fn purge_unreferenced(&mut self) -> Result<usize> {
        let tx = self.conn.transaction()?;
        // File deletion cascades semantic rows; global authority remains durable.
        let removed = tx.execute("DELETE FROM files WHERE NOT EXISTS(SELECT 1 FROM memberships WHERE memberships.file_id=files.id)", [])?;
        tx.commit()?;
        Ok(removed)
    }

    pub fn create_session(&mut self, root_id: i64) -> Result<i64> {
        if self.conn.execute("INSERT INTO sessions(root_id,state) SELECT id,'pending' FROM roots WHERE id=?1 AND enabled=1", [root_id])? != 1 { return Err(Error::UnauthorizedRoot); }
        Ok(self.conn.last_insert_rowid())
    }
    pub fn cancel_pending_session(&mut self, session_id: i64) -> Result<()> {
        if self.conn.execute(
            "UPDATE sessions SET state='cancelled',ended_ms=?1 WHERE id=?2 AND state='pending'",
            params![now_ms()?, session_id],
        )? != 1
        {
            return Err(Error::InvalidTransition);
        }
        Ok(())
    }
    /// Creates and runs one session for an enabled root; no files are read by this layer.
    pub fn scan_root(&mut self, root_id: i64, cancel: &CancellationToken) -> Result<ScanOutcome> {
        self.scan_root_with(root_id, cancel, |_| {})
    }
    /// Observes scanner events synchronously; the callback must not retain unbounded results.
    pub fn scan_root_with<F: FnMut(&ScanEvent)>(
        &mut self,
        root_id: i64,
        cancel: &CancellationToken,
        observe: F,
    ) -> Result<ScanOutcome> {
        let session_id = self.create_session(root_id)?;
        self.scan_session_with(session_id, cancel, observe)
    }
    /// Runs a pending session once. A committed batch can survive a later failure.
    pub fn scan_session(
        &mut self,
        session_id: i64,
        cancel: &CancellationToken,
    ) -> Result<ScanOutcome> {
        self.scan_session_with(session_id, cancel, |_| {})
    }
    pub fn scan_session_with<F: FnMut(&ScanEvent)>(
        &mut self,
        session_id: i64,
        cancel: &CancellationToken,
        mut observe: F,
    ) -> Result<ScanOutcome> {
        self.scan_session_with_commits(session_id, cancel, |event, _| observe(event))
    }
    /// Reports actual committed batch counts alongside discovery events.
    pub fn scan_session_with_commits<F: FnMut(&ScanEvent, u64)>(
        &mut self,
        session_id: i64,
        cancel: &CancellationToken,
        mut observe: F,
    ) -> Result<ScanOutcome> {
        let session = self.session(session_id)?.ok_or(Error::InvalidTransition)?;
        if session.state != SessionState::Pending {
            return Err(Error::InvalidTransition);
        }
        let root_id = session.root_id;
        let root = self
            .root(root_id)?
            .filter(|r| r.options.enabled)
            .ok_or(Error::UnauthorizedRoot)?;
        let mut config = ScanConfig::new(vec![root.path.clone()]);
        config.max_depth = root.options.max_depth;
        config.exclude_hidden = root.options.exclude_hidden;
        if self.conn.execute(
            "UPDATE sessions SET state='running',started_ms=?1 WHERE id=?2 AND state='pending'",
            params![now_ms()?, session_id],
        )? != 1
        {
            return Err(Error::InvalidTransition);
        }
        let capacity = self
            .options
            .batch_size
            .min(self.options.max_batch_bytes / std::mem::size_of::<FileMetadata>());
        let mut batch = Vec::with_capacity(capacity);
        let mut batch_bytes = 0usize;
        let mut failure: Option<Error> = None;
        let mut written = 0u64;
        let started = Instant::now();
        let validation = if cancel.is_cancelled() {
            Ok(())
        } else {
            validate_directory_chain_with_cancel(&root.path, Some(cancel))
        };
        let progress = if let Err(source) = validation {
            observe(
                &ScanEvent::Error(ScanError {
                    path: root.path.clone(),
                    operation: "validate root directory chain",
                    source,
                }),
                written,
            );
            let progress = ScanProgress {
                errors: 1,
                elapsed: started.elapsed(),
                state: if cancel.is_cancelled() {
                    ScanState::Cancelled
                } else {
                    ScanState::Completed
                },
                ..ScanProgress::default()
            };
            observe(&ScanEvent::Progress(progress.clone()), written);
            progress
        } else {
            scan(&config, cancel, |event| {
                if let ScanEvent::File(file) = &event
                    && (file.origin_root != root.path
                        || !file.path.starts_with(&root.path)
                        || file.path == root.path)
                {
                    failure = Some(Error::UnauthorizedRoot);
                    cancel.cancel();
                    return;
                }
                observe(&event, written);
                if let ScanEvent::File(file) = event {
                    let bytes = metadata_bytes(&file);
                    if bytes > self.options.max_batch_bytes {
                        failure = Some(Error::InvalidInput(
                            "single metadata record exceeds batch byte limit",
                        ));
                        cancel.cancel();
                        return;
                    }
                    if !batch.is_empty()
                        && batch_bytes.saturating_add(bytes) > self.options.max_batch_bytes
                    {
                        if let Err(error) = self.write_batch(root_id, session_id, &batch) {
                            failure = Some(error);
                            cancel.cancel();
                            return;
                        }
                        written = written.saturating_add(batch.len() as u64);
                        batch.clear();
                        batch_bytes = 0;
                    }
                    batch.push(file);
                    batch_bytes = batch_bytes.saturating_add(bytes);
                    if batch.len() >= self.options.batch_size {
                        match self.write_batch(root_id, session_id, &batch) {
                            Ok(()) => {
                                written = written.saturating_add(batch.len() as u64);
                                batch.clear();
                                batch_bytes = 0;
                            }
                            Err(e) => {
                                failure = Some(e);
                                cancel.cancel();
                            }
                        }
                    }
                }
            })
        };
        if failure.is_none() && !batch.is_empty() {
            match self.write_batch(root_id, session_id, &batch) {
                Ok(()) => written = written.saturating_add(batch.len() as u64),
                Err(e) => failure = Some(e),
            }
        }
        if failure.is_none() && written != progress.files_discovered {
            failure = Some(Error::InvalidInput(
                "discovered and persisted counts do not agree",
            ));
        }
        let state = if failure.is_some() {
            SessionState::Failed
        } else if progress.state == ScanState::Cancelled {
            SessionState::Cancelled
        } else if progress.errors != 0 || progress.files_skipped != 0 {
            SessionState::Partial
        } else {
            SessionState::Completed
        };
        let state_sql = match state {
            SessionState::Failed => "failed",
            SessionState::Cancelled => "cancelled",
            SessionState::Partial => "partial",
            _ => "completed",
        };
        let changed = self.conn.execute("UPDATE sessions SET state=?1,ended_ms=?2,files_discovered=?4,files_skipped=?5,errors=?6 WHERE id=?7 AND root_id=?8 AND files_written=?3 AND state='running'", params![state_sql,now_ms()?,to_i64(written)?,to_i64(progress.files_discovered)?,to_i64(progress.files_skipped)?,to_i64(progress.errors)?,session_id,root_id])?;
        if changed != 1 {
            return Err(Error::InvalidTransition);
        }
        if let Some(e) = failure {
            return Err(e);
        }
        Ok(ScanOutcome {
            session_id,
            state,
            progress,
            files_written: written,
        })
    }

    fn write_batch(&mut self, root_id: i64, session_id: i64, batch: &[FileMetadata]) -> Result<()> {
        let synthetic_content = self.synthetic_content;
        let tx = self.conn.transaction()?;
        let previous: Option<i64> = tx.query_row(
            "SELECT s.files_written FROM sessions s JOIN roots r ON r.id=s.root_id WHERE s.id=?1 AND s.root_id=?2 AND s.state='running' AND r.enabled=1",
            params![session_id, root_id], |row| row.get(0)).optional()?;
        let previous = previous.ok_or(Error::InvalidTransition)?;
        let batch_count = i64::try_from(batch.len()).map_err(|_| Error::NumericRange)?;
        let next = previous
            .checked_add(batch_count)
            .ok_or(Error::NumericRange)?;
        {
            let mut insert = tx.prepare("INSERT INTO files(path,display_path,filename,display_filename,search_filename,extension,parent,size,created_s,created_ns,modified_s,modified_ns,accessed_s,accessed_ns,kind,hidden,read_only,availability) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,'file',?15,?16,'observed') ON CONFLICT(path) DO UPDATE SET display_path=excluded.display_path,filename=excluded.filename,display_filename=excluded.display_filename,search_filename=excluded.search_filename,extension=excluded.extension,parent=excluded.parent,size=excluded.size,created_s=excluded.created_s,created_ns=excluded.created_ns,modified_s=excluded.modified_s,modified_ns=excluded.modified_ns,accessed_s=excluded.accessed_s,accessed_ns=excluded.accessed_ns,hidden=excluded.hidden,read_only=excluded.read_only,availability='observed'")?;
            let mut member = tx.prepare("INSERT INTO memberships(root_id,file_id,last_session_id) SELECT ?1,id,?2 FROM files WHERE path=?3 ON CONFLICT(root_id,file_id) DO UPDATE SET last_session_id=excluded.last_session_id")?;
            for f in batch {
                let path = encode_native_path(&f.path);
                let (cs, cn) = timestamp(f.created)?;
                let (ms, mn) = timestamp(f.modified)?;
                let (as_, an) = timestamp(f.accessed)?;
                let size = to_i64(f.size)?;
                let existing: Option<(i64, i64, Option<i64>, Option<i64>)> = tx
                    .query_row(
                        "SELECT id,size,modified_s,modified_ns FROM files WHERE path=?1",
                        [&path],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?;
                if let Some((file_id, old_size, old_modified_s, old_modified_ns)) = existing {
                    let observation_changed =
                        (old_size, old_modified_s, old_modified_ns) != (size, ms, mn);
                    let membership_changed: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM memberships WHERE root_id=?1 AND file_id=?2 AND last_session_id<>?3)",
                        params![root_id, file_id, session_id], |row| row.get(0),
                    )?;
                    if observation_changed || membership_changed {
                        crate::semantic_events::invalidate_file(&tx, file_id)?;
                    }
                    if synthetic_content {
                        let stale_session: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM content_sources WHERE file_id=?1 AND root_id=?2 AND session_id<>?3)",
                        params![file_id, root_id, session_id],
                        |row| row.get(0),
                    )?;
                        if observation_changed || stale_session {
                            let deleted = if observation_changed {
                                tx.execute(
                                    "DELETE FROM content_sources WHERE file_id=?1",
                                    [file_id],
                                )
                            } else {
                                tx.execute(
                                    "DELETE FROM content_sources WHERE file_id=?1 AND root_id=?2",
                                    params![file_id, root_id],
                                )
                            }
                            .map_err(crate::content::content_sql)?;
                            if deleted > 0 || observation_changed {
                                let generation: Option<i64> = tx
                                    .query_row(
                                        "SELECT generation FROM content_claims WHERE file_id=?1",
                                        [file_id],
                                        |row| row.get(0),
                                    )
                                    .optional()?;
                                if let Some(generation) = generation {
                                    let next =
                                        generation.checked_add(1).ok_or(Error::NumericRange)?;
                                    if tx.execute(
                                    "UPDATE content_claims SET generation=?1 WHERE file_id=?2 AND generation=?3",
                                    params![next, file_id, generation],
                                )? != 1
                                {
                                    return Err(Error::InvalidTransition);
                                }
                                }
                            }
                        }
                    }
                }
                let display_filename = f.file_name.to_string_lossy();
                let changed = insert.execute(params![
                    &path,
                    f.path.to_string_lossy(),
                    encode_native_path(Path::new(&f.file_name)),
                    &display_filename,
                    display_filename.to_lowercase(),
                    f.extension
                        .as_ref()
                        .map(|s| encode_native_path(Path::new(s))),
                    f.parent.as_ref().map(|p| encode_native_path(p)),
                    size,
                    cs,
                    cn,
                    ms,
                    mn,
                    as_,
                    an,
                    f.hidden,
                    f.read_only
                ])?;
                if changed != 1 {
                    return Err(Error::InvalidInput("metadata write was not applied"));
                }
                if member.execute(params![root_id, session_id, &path])? != 1 {
                    return Err(Error::InvalidInput("membership write was not applied"));
                }
            }
        }
        if tx.execute(
            "UPDATE sessions SET files_written=?1 WHERE id=?2 AND root_id=?3 AND state='running'",
            params![next, session_id, root_id],
        )? != 1
        {
            return Err(Error::InvalidTransition);
        }
        tx.commit()?;
        Ok(())
    }
}

fn validate_options(options: &DatabaseOptions) -> Result<()> {
    if options.batch_size == 0 || options.batch_size > 10_000 {
        Err(Error::InvalidInput(
            "batch size must be between 1 and 10000",
        ))
    } else if !(1024..=64 * 1024 * 1024).contains(&options.max_batch_bytes) {
        Err(Error::InvalidInput(
            "batch byte limit must be between 1 KiB and 64 MiB",
        ))
    } else {
        Ok(())
    }
}
fn metadata_bytes(file: &FileMetadata) -> usize {
    // OsStr::len measures native encoded bytes; allow extra capacity for its native
    // representation and allocator growth. This is an estimate, not a hard RSS limit.
    let native = file
        .path
        .as_os_str()
        .len()
        .saturating_add(file.file_name.len())
        .saturating_add(file.extension.as_ref().map_or(0, |p| p.len()))
        .saturating_add(file.parent.as_ref().map_or(0, |p| p.as_os_str().len()))
        .saturating_add(file.origin_root.as_os_str().len());
    native
        .saturating_mul(4)
        .saturating_add(std::mem::size_of::<FileMetadata>())
}
fn validate_root_options(options: RootOptions) -> Result<()> {
    if options.max_depth > 256 {
        Err(Error::InvalidInput("maximum depth is 256"))
    } else {
        Ok(())
    }
}
fn to_i64(n: u64) -> Result<i64> {
    i64::try_from(n).map_err(|_| Error::NumericRange)
}
pub(crate) fn now_ms() -> Result<i64> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::NumericRange)?
        .as_millis();
    i64::try_from(ms).map_err(|_| Error::NumericRange)
}
pub(crate) fn timestamp(t: Option<SystemTime>) -> Result<(Option<i64>, Option<i64>)> {
    let Some(t) = t else {
        return Ok((None, None));
    };
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => Ok((
            Some(to_i64(d.as_secs())?),
            Some(i64::from(d.subsec_nanos())),
        )),
        Err(e) => {
            let d = e.duration();
            let seconds = to_i64(d.as_secs())?;
            if d.subsec_nanos() == 0 {
                Ok((Some(-seconds), Some(0)))
            } else {
                Ok((
                    Some(
                        seconds
                            .checked_neg()
                            .and_then(|v| v.checked_sub(1))
                            .ok_or(Error::NumericRange)?,
                    ),
                    Some(1_000_000_000 - i64::from(d.subsec_nanos())),
                ))
            }
        }
    }
}
pub(crate) fn decode_timestamp(
    seconds: Option<i64>,
    nanos: Option<i64>,
) -> Result<Option<(i64, u32)>> {
    match (seconds, nanos) {
        (None, None) => Ok(None),
        (Some(s), Some(n)) if (0..1_000_000_000).contains(&n) => Ok(Some((
            s,
            u32::try_from(n).map_err(|_| Error::NumericRange)?,
        ))),
        _ => Err(Error::InvalidInput("invalid timestamp in database")),
    }
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod review_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_observation_barrier_is_atomic_and_unchanged_rows_keep_generation() {
        let mut db = Database::open_in_memory(DatabaseOptions::default()).unwrap();
        let path = PathBuf::from("synthetic/file.txt");
        db.conn.execute("INSERT INTO roots(id,path,display_path,max_depth,exclude_hidden,enabled) VALUES(1,?1,'synthetic',1,0,1)", [encode_native_path(Path::new("synthetic"))]).unwrap();
        db.conn
            .execute(
                "INSERT INTO sessions(id,root_id,state,files_written) VALUES(1,1,'running',0)",
                [],
            )
            .unwrap();
        db.conn.execute("INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only) VALUES(1,?1,'synthetic/file.txt',?2,'file.txt','file.txt',1,'file',0,0)", params![encode_native_path(&path),encode_native_path(Path::new("file.txt"))]).unwrap();
        db.conn
            .execute("INSERT INTO memberships VALUES(1,1,1)", [])
            .unwrap();
        db.conn
            .execute("INSERT INTO semantic_generations VALUES(1,1)", [])
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO semantic_file_state VALUES(1,'invalidated',1,0)",
                [],
            )
            .unwrap();
        let mut file = FileMetadata {
            path: path.clone(),
            file_name: "file.txt".into(),
            extension: Some("txt".into()),
            parent: Some(PathBuf::from("synthetic")),
            size: 1,
            file_type: recalldesk_indexer::FileKind::RegularFile,
            created: None,
            modified: None,
            accessed: None,
            hidden: false,
            read_only: false,
            origin_root: PathBuf::from("synthetic"),
        };
        db.write_batch(1, 1, &[file.clone()]).unwrap();
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT generation FROM semantic_generations WHERE file_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        file.size = 2;
        db.conn.execute_batch("CREATE TRIGGER fail_file BEFORE UPDATE ON files BEGIN SELECT RAISE(ABORT,'injected file failure'); END").unwrap();
        assert!(db.write_batch(1, 1, &[file.clone()]).is_err());
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT generation FROM semantic_generations WHERE file_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        assert_eq!(
            db.conn
                .query_row("SELECT size FROM files WHERE id=1", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        db.conn.execute_batch("DROP TRIGGER fail_file").unwrap();
        db.write_batch(1, 1, &[file]).unwrap();
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT generation FROM semantic_generations WHERE file_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            2
        );
        assert_eq!(
            db.conn
                .query_row("SELECT size FROM files WHERE id=1", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
    }

    #[test]
    fn discovery_failure_rolls_back_content_fts_and_semantic_invalidation_together() {
        let mut db =
            Database::open_synthetic_content_in_memory_limited(DatabaseOptions::default(), 32_768)
                .unwrap();
        let path = PathBuf::from("synthetic/file.txt");
        db.conn
            .execute(
                "INSERT INTO roots(id,path,display_path,max_depth,exclude_hidden,enabled)
             VALUES(1,?1,'synthetic',1,0,1)",
                [encode_native_path(Path::new("synthetic"))],
            )
            .unwrap();
        db.conn
            .execute_batch(
                "INSERT INTO sessions(id,root_id,state,files_written) VALUES(1,1,'completed',1);
             INSERT INTO sessions(id,root_id,state,files_written) VALUES(2,1,'running',0);",
            )
            .unwrap();
        db.conn.execute(
            "INSERT INTO files(id,path,display_path,filename,display_filename,search_filename,size,kind,hidden,read_only)
             VALUES(1,?1,'synthetic/file.txt',?2,'file.txt','file.txt',1,'file',0,0)",
            params![
                encode_native_path(&path),
                encode_native_path(Path::new("file.txt"))
            ],
        ).unwrap();
        db.conn.execute_batch(
            "INSERT INTO memberships VALUES(1,1,1);
             INSERT INTO content_claims VALUES(1,1);
             INSERT INTO content_sources(file_id,root_id,session_id,observation_id,source_size,state,parser_identity,warning_summary)
               VALUES(1,1,1,1,1,'completed','synthetic-parser','');
             INSERT INTO content_segments(source_id,ordinal,text,location_kind,location_data,location_version)
               VALUES(1,0,'oldtoken','line',x'01',1);
             INSERT INTO semantic_generations VALUES(1,1);
             INSERT INTO semantic_file_state VALUES(1,'invalidated',1,0);
             CREATE TRIGGER fail_membership_update BEFORE UPDATE ON memberships
               BEGIN SELECT RAISE(ABORT,'injected membership update failure'); END;",
        ).unwrap();
        let file = FileMetadata {
            path,
            file_name: "file.txt".into(),
            extension: Some("txt".into()),
            parent: Some(PathBuf::from("synthetic")),
            size: 2,
            file_type: recalldesk_indexer::FileKind::RegularFile,
            created: None,
            modified: None,
            accessed: None,
            hidden: false,
            read_only: false,
            origin_root: PathBuf::from("synthetic"),
        };
        assert!(db.write_batch(1, 2, std::slice::from_ref(&file)).is_err());

        assert_eq!(
            db.conn
                .query_row("SELECT size FROM files WHERE id=1", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT last_session_id FROM memberships WHERE root_id=1 AND file_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT generation FROM content_claims WHERE file_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT count(*) FROM content_sources WHERE file_id=1",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT count(*) FROM content_segments_fts WHERE content_segments_fts MATCH 'oldtoken'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT count(*) FROM content_segments_fts WHERE content_segments_fts MATCH 'newtoken'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(
            db.conn
                .query_row(
                    "SELECT g.generation,f.phase,f.invalidated_through,p.generation_high_water
                     FROM semantic_generations g JOIN semantic_file_state f ON f.file_id=g.file_id
                     CROSS JOIN semantic_control p WHERE g.file_id=1 AND p.id=1",
                    [],
                    |r| Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    )),
                )
                .unwrap(),
            (1, "invalidated".to_owned(), 1, 1)
        );
        crate::content::check_integrity(&db.conn).unwrap();
    }

    #[test]
    fn prototype_database_keeps_temp_work_in_memory_and_caps_pages() {
        let db = Database::open_in_memory_limited(DatabaseOptions::default(), 32_768).unwrap();
        assert_eq!(
            db.conn
                .pragma_query_value(None, "temp_store", |row| row.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            db.conn
                .pragma_query_value(None, "max_page_count", |row| row.get::<_, i64>(0))
                .unwrap(),
            32_768
        );
        let path: String = db
            .conn
            .query_row(
                "SELECT file FROM pragma_database_list WHERE name='main'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(path.is_empty());
    }

    #[test]
    fn failed_schema_transaction_rolls_back() {
        let mut conn = Connection::open_in_memory().unwrap();
        {
            let tx = conn.transaction().unwrap();
            tx.execute_batch(SCHEMA).unwrap();
            assert!(tx.execute_batch("CREATE TABLE roots(id INTEGER);").is_err());
        }
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='roots'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 0);
    }
    #[test]
    fn timestamp_before_epoch_is_normalized() {
        let time = UNIX_EPOCH - Duration::from_nanos(100);
        assert_eq!(
            timestamp(Some(time)).unwrap(),
            (Some(-1), Some(999_999_900))
        );
        assert!(matches!(
            decode_timestamp(Some(1), Some(1_000_000_000)),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    #[ignore = "opt-in synthetic SQLite benchmark"]
    fn synthetic_database_benchmark() {
        use recalldesk_indexer::FileKind;
        use std::time::Instant;
        fn millis(v: &mut [f64]) -> (f64, f64, f64) {
            v.sort_by(f64::total_cmp);
            (v[0], v[v.len() / 2], v[v.len() - 1])
        }
        let small_review_run = std::env::var_os("RECALLDESK_BENCH_SMALL").is_some();
        for count in [10_000usize, 100_000] {
            if small_review_run && count != 10_000 {
                continue;
            }
            for batch_size in [100usize, 500, 1000] {
                if small_review_run && batch_size != 500 {
                    continue;
                }
                let (mut init, mut insert, mut duplicate, mut update, mut reopen, mut lookup) = (
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                );
                let (mut db_bytes, mut wal_bytes) = (0, 0);
                for _ in 0..3 {
                    let dir = tempfile::tempdir().unwrap();
                    let dbpath = dir.path().join("metadata.sqlite3");
                    let options = DatabaseOptions {
                        batch_size,
                        ..DatabaseOptions::default()
                    };
                    let start = Instant::now();
                    let mut db = Database::open(&dbpath, options.clone()).unwrap();
                    init.push(start.elapsed().as_secs_f64() * 1000.0);
                    let root_id = db
                        .register_root(dir.path(), RootOptions::default())
                        .unwrap();
                    let root = db.roots().unwrap().remove(0).path;
                    let session = db.create_session(root_id).unwrap();
                    db.conn
                        .execute("UPDATE sessions SET state='running' WHERE id=?1", [session])
                        .unwrap();
                    let write = |db: &mut Database, size: u64| {
                        for first in (0..count).step_by(batch_size) {
                            let batch: Vec<FileMetadata> = (first..(first + batch_size).min(count))
                                .map(|i| {
                                    let file_name =
                                        std::ffi::OsString::from(format!("file-{i:06}.txt"));
                                    FileMetadata {
                                        path: root.join(&file_name),
                                        file_name,
                                        extension: Some("txt".into()),
                                        parent: Some(root.clone()),
                                        size,
                                        file_type: FileKind::RegularFile,
                                        created: None,
                                        modified: None,
                                        accessed: None,
                                        hidden: false,
                                        read_only: false,
                                        origin_root: root.clone(),
                                    }
                                })
                                .collect();
                            db.write_batch(root_id, session, &batch).unwrap();
                        }
                    };
                    let start = Instant::now();
                    write(&mut db, 1);
                    insert.push(start.elapsed().as_secs_f64() * 1000.0);
                    let start = Instant::now();
                    write(&mut db, 1);
                    duplicate.push(start.elapsed().as_secs_f64() * 1000.0);
                    let start = Instant::now();
                    write(&mut db, 2);
                    update.push(start.elapsed().as_secs_f64() * 1000.0);
                    let start = Instant::now();
                    assert!(db.contains_path(&root.join("file-000000.txt")).unwrap());
                    lookup.push(start.elapsed().as_secs_f64() * 1000.0);
                    db_bytes = fs::metadata(&dbpath).unwrap().len();
                    let mut wal = dbpath.as_os_str().to_os_string();
                    wal.push("-wal");
                    wal_bytes = fs::metadata(PathBuf::from(wal))
                        .map(|m| m.len())
                        .unwrap_or(0);
                    drop(db);
                    let start = Instant::now();
                    let db = Database::open(&dbpath, options).unwrap();
                    reopen.push(start.elapsed().as_secs_f64() * 1000.0);
                    assert_eq!(db.file_count().unwrap(), count as u64);
                }
                println!(
                    "records={count} batch={batch_size} ms(min,median,max): init={:?} insert={:?} duplicate={:?} update={:?} reopen={:?} lookup={:?}; last_db_bytes={db_bytes} last_wal_bytes={wal_bytes}",
                    millis(&mut init),
                    millis(&mut insert),
                    millis(&mut duplicate),
                    millis(&mut update),
                    millis(&mut reopen),
                    millis(&mut lookup)
                );
            }
        }
    }
}
