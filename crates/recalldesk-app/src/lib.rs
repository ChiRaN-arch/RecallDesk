//! Controlled session-only application services. No frontend path authorization.
pub mod chunking;
mod demo;
#[cfg(all(windows, feature = "test-hooks", debug_assertions))]
pub mod document_inference;
mod dto;
pub mod identity;
mod search;
pub use dto::*;
use recalldesk_database::{
    CandidateRequest, CandidateSort, CandidateStage, ContentLimits, ContentState, Database,
    DatabaseOptions, MetadataFilters, RootOptions, SyntheticContentPublication,
};
use recalldesk_extractor::{
    SourceLocation, decode_index_location, encode_synthetic_inline_location,
};
use recalldesk_fulltext::FullTextStatus;
use recalldesk_indexer::{CancellationToken, ScanEvent};
use recalldesk_search::SearchEngine;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

pub enum Request {
    Initialize,
    RegisterSelected(PathBuf),
    SetEnabled { id: i64, enabled: bool },
    Remove { id: i64 },
    Scan { id: i64 },
    Search(SearchInput),
    Metadata { id: String, generation: u64 },
    Reset,
    LoadDemo,
    UnloadDemo,
}
struct Task {
    request: Request,
    cancel: CancellationToken,
    reply: oneshot::Sender<Result<Reply>>,
}
#[derive(Default)]
struct Control {
    scan: Option<CancellationToken>,
    search: Option<(u64, CancellationToken)>,
}
struct Inner {
    sender: SyncSender<Task>,
    snapshot: Arc<Mutex<Snapshot>>,
    control: Arc<Mutex<Control>>,
    closing: Arc<AtomicBool>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}
#[derive(Clone)]
pub struct Service(Arc<Inner>);
fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    mutex.lock().map_err(|_| AppError::worker())
}
impl Service {
    pub fn new() -> Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Task>(4);
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
        let control = Arc::new(Mutex::new(Control::default()));
        let closing = Arc::new(AtomicBool::new(false));
        let (state, jobs, stop) = (snapshot.clone(), control.clone(), closing.clone());
        let worker = thread::Builder::new()
            .name("recalldesk-database".into())
            .spawn(move || {
                let mut owner = Owner::default();
                while !stop.load(Ordering::Acquire) {
                    let task = match receiver.recv_timeout(Duration::from_millis(100)) {
                        Ok(task) => task,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => break,
                    };
                    let is_scan = matches!(task.request, Request::Scan { .. } | Request::LoadDemo);
                    let mutation =
                        !matches!(&task.request, Request::Search(_) | Request::Metadata { .. });
                    let search_id = match &task.request {
                        Request::Search(input) => Some(input.request_id),
                        _ => None,
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        owner.execute(task.request, &task.cancel, &state)
                    }));
                    let failed = result.is_err();
                    let result = result.unwrap_or_else(|_| Err(AppError::worker()));
                    if mutation
                        && !failed
                        && result.is_err()
                        && owner.db.is_some()
                        && let Err(error) = owner.snapshot(&state)
                        && let Ok(mut status) = state.lock()
                    {
                        status.ready = false;
                        status.error = Some(error);
                    }
                    if let Ok(mut control) = jobs.lock() {
                        if is_scan {
                            control.scan = None;
                        }
                        if search_id.is_some_and(|id| {
                            control
                                .search
                                .as_ref()
                                .is_some_and(|(active, _)| *active == id)
                        }) {
                            control.search = None;
                        }
                    }
                    let _ = task.reply.send(result);
                    if failed {
                        if let Ok(mut status) = state.lock() {
                            status.ready = false;
                            status.error = Some(AppError::worker());
                        }
                        stop.store(true, Ordering::Release);
                        break;
                    }
                }
                owner.db = None;
                let cleanup_error = owner.clear_demo().err();
                if let Ok(mut status) = state.lock() {
                    status.ready = false;
                    if cleanup_error.is_some() {
                        status.error = cleanup_error;
                    }
                }
            })
            .map_err(|_| AppError::worker())?;
        Ok(Self(Arc::new(Inner {
            sender,
            snapshot,
            control,
            closing,
            worker: Mutex::new(Some(worker)),
        })))
    }
    pub fn status(&self) -> Result<Snapshot> {
        Ok(lock(&self.0.snapshot)?.clone())
    }
    pub fn submit(&self, request: Request) -> Result<oneshot::Receiver<Result<Reply>>> {
        if self.0.closing.load(Ordering::Acquire) {
            return Err(AppError::worker());
        }
        let mut control = lock(&self.0.control)?;
        if control.scan.is_some() {
            return Err(AppError::busy());
        }
        let cancel = CancellationToken::default();
        let scan = matches!(request, Request::Scan { .. } | Request::LoadDemo);
        if let Request::Search(input) = &request {
            if input.generation != lock(&self.0.snapshot)?.generation {
                return Err(AppError::new(
                    "stale_generation",
                    "Authorization or index changed. Refresh the search.",
                ));
            }
            match input.mode {
                SearchMode::Filename => {
                    search::build_query(input, &cancel)?;
                }
                SearchMode::Content => {
                    if !lock(&self.0.snapshot)?.demo_loaded {
                        return Err(AppError::new(
                            "content_unavailable",
                            "Full-text search is available only in the isolated synthetic demo.",
                        ));
                    }
                    search::build_content_query(input, &cancel)?;
                }
            }
            if control
                .search
                .as_ref()
                .is_some_and(|(id, _)| *id >= input.request_id)
            {
                return Err(AppError::new(
                    "stale_request",
                    "A newer search is already active.",
                ));
            }
        }
        if let Some((_, token)) = &control.search {
            token.cancel();
        }
        let (reply, receiver) = oneshot::channel();
        let search_id = match &request {
            Request::Search(input) => Some(input.request_id),
            _ => None,
        };
        match self.0.sender.try_send(Task {
            request,
            cancel: cancel.clone(),
            reply,
        }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return Err(AppError::busy()),
            Err(_) => return Err(AppError::worker()),
        }
        if scan {
            control.scan = Some(cancel.clone());
        }
        if let Some(id) = search_id {
            control.search = Some((id, cancel));
        }
        Ok(receiver)
    }
    pub fn cancel_scan(&self) -> Result<()> {
        if let Some(token) = &lock(&self.0.control)?.scan {
            token.cancel();
        }
        Ok(())
    }
    pub fn cancel_search(&self, id: u64) -> Result<()> {
        if let Some((active, token)) = &lock(&self.0.control)?.search
            && *active == id
        {
            token.cancel();
        }
        Ok(())
    }
    pub fn shutdown(&self) -> Result<()> {
        self.0.stop()
    }
}
impl Inner {
    fn stop(&self) -> Result<()> {
        self.closing.store(true, Ordering::Release);
        {
            let control = lock(&self.control)?;
            if let Some(token) = &control.scan {
                token.cancel();
            }
            if let Some((_, token)) = &control.search {
                token.cancel();
            }
        }
        if let Some(worker) = lock(&self.worker)?.take() {
            worker.join().map_err(|_| AppError::worker())?;
        }
        if let Some(error) = lock(&self.snapshot)?.error.clone() {
            return Err(error);
        }
        Ok(())
    }
}
impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[derive(Default)]
struct Owner {
    db: Option<Database>,
    generation: u64,
    demo: Option<(i64, tempfile::TempDir, PathBuf)>,
    scans: HashMap<i64, ScanDto>,
    page: Vec<FileDto>,
}
impl Owner {
    fn db(&mut self) -> Result<&mut Database> {
        self.db.as_mut().ok_or(AppError::new(
            "database_unavailable",
            "Initialize the session-only prototype index first.",
        ))
    }
    fn changed(&mut self) -> Result<()> {
        self.generation = self.generation.checked_add(1).ok_or(AppError::worker())?;
        self.page.clear();
        Ok(())
    }
    fn snapshot(&mut self, state: &Mutex<Snapshot>) -> Result<Snapshot> {
        let demo_id = self.demo.as_ref().map(|(id, _, _)| *id);
        let roots = self
            .db()?
            .roots()?
            .into_iter()
            .map(|root| RootDto {
                id: root.id,
                display_path: if Some(root.id) == demo_id {
                    "Synthetic demonstration".into()
                } else {
                    root.path.to_string_lossy().into_owned()
                },
                enabled: root.options.enabled,
                synthetic: Some(root.id) == demo_id,
                last_scan: self.scans.get(&root.id).cloned(),
            })
            .collect();
        let records = self.db()?.file_count()?;
        let mut status = lock(state)?;
        status.ready = true;
        status.generation = self.generation;
        status.roots = roots;
        status.records = records;
        status.demo_loaded = self.demo.is_some();
        status.error = None;
        Ok(status.clone())
    }
    fn initialize(&mut self) -> Result<()> {
        // A hard main-database page cap of 128 MiB at SQLite's 4 KiB page size.
        // SQLite temporary sorts stay in RAM; no personal metadata database file.
        self.db = Some(Database::open_synthetic_content_in_memory_limited(
            DatabaseOptions {
                batch_size: 100,
                ..DatabaseOptions::default()
            },
            32_768,
        )?);
        self.changed()?;
        self.scans.clear();
        Ok(())
    }
    fn execute(
        &mut self,
        request: Request,
        cancel: &CancellationToken,
        state: &Mutex<Snapshot>,
    ) -> Result<Reply> {
        match request {
            Request::Initialize => {
                if self.db.is_none() {
                    self.initialize()?;
                }
            }
            Request::RegisterSelected(path) => {
                if self.demo.is_some() {
                    return Err(AppError::new(
                        "demo_active",
                        "Unload the synthetic demonstration before selecting personal folders.",
                    ));
                }
                if self.db()?.roots()?.len() >= 32 {
                    return Err(AppError::new(
                        "root_limit",
                        "The prototype supports at most 32 selected folders.",
                    ));
                }
                self.db()?.register_root(&path, RootOptions::default())?;
                self.changed()?;
            }
            Request::SetEnabled { id, enabled } => {
                let root = self.db()?.root(id)?.ok_or(AppError::new(
                    "not_found",
                    "Folder is no longer registered.",
                ))?;
                self.db()?.update_root(
                    id,
                    RootOptions {
                        enabled,
                        ..root.options
                    },
                )?;
                self.changed()?;
            }
            Request::Remove { id } => {
                self.db()?.root(id)?.ok_or(AppError::new(
                    "not_found",
                    "Folder is no longer registered.",
                ))?;
                self.db()?.remove_root(id)?;
                self.db()?.purge_unreferenced()?;
                self.scans.remove(&id);
                self.changed()?;
                if self.demo.as_ref().is_some_and(|(root, _, _)| *root == id) {
                    self.clear_demo()?;
                }
            }
            Request::Reset => {
                self.initialize()?;
                self.clear_demo()?;
                lock(state)?.scan = ScanDto {
                    state: "idle".into(),
                    ..ScanDto::default()
                };
            }
            Request::LoadDemo => {
                if self.demo.is_none() {
                    if !self.db()?.roots()?.is_empty() {
                        return Err(AppError::new(
                            "folders_active",
                            "Remove or reset selected folders before loading the isolated synthetic demo.",
                        ));
                    }
                    let fixture = demo::create()?;
                    let id = self
                        .db()?
                        .register_root(fixture.path(), RootOptions::default())?;
                    let root = self.db()?.root(id)?.ok_or(AppError::worker())?.path;
                    self.demo = Some((id, fixture, root));
                    self.changed()?;
                    self.snapshot(state)?;
                    self.scan(id, cancel, state)?;
                    if let Err(error) = self.index_demo_content(id, cancel) {
                        self.db()?.remove_root(id)?;
                        self.db()?.purge_unreferenced()?;
                        self.scans.remove(&id);
                        self.clear_demo()?;
                        self.changed()?;
                        return Err(error);
                    }
                    if self
                        .scans
                        .get(&id)
                        .is_some_and(|scan| scan.committed == 0 && scan.skipped > 0)
                    {
                        self.db()?.remove_root(id)?;
                        self.db()?.purge_unreferenced()?;
                        self.scans.remove(&id);
                        self.clear_demo()?;
                        self.changed()?;
                        return Err(AppError::new(
                            "demo_location",
                            "The working directory is excluded by discovery policy. Launch the development prototype from its workspace.",
                        ));
                    }
                }
            }
            Request::UnloadDemo => {
                if let Some((id, _, _)) = &self.demo {
                    let id = *id;
                    self.db()?.remove_root(id)?;
                    self.db()?.purge_unreferenced()?;
                    self.scans.remove(&id);
                    self.changed()?;
                    self.clear_demo()?;
                }
            }
            Request::Scan { id } => {
                self.scan(id, cancel, state)?;
                if self
                    .demo
                    .as_ref()
                    .is_some_and(|(demo_id, _, _)| *demo_id == id)
                    && !cancel.is_cancelled()
                {
                    self.index_demo_content(id, cancel)?;
                }
            }
            Request::Metadata { id, generation } => {
                if generation != self.generation {
                    return Err(AppError::new(
                        "stale_generation",
                        "Search results are no longer authorized for this index generation.",
                    ));
                }
                let file = self
                    .page
                    .iter()
                    .find(|f| f.id == id)
                    .cloned()
                    .ok_or(AppError::new(
                        "not_found",
                        "Select a result from the current search page.",
                    ))?;
                if !self
                    .db()?
                    .root(file.root_id)?
                    .is_some_and(|r| r.options.enabled)
                {
                    return Err(AppError::new(
                        "unauthorized",
                        "The result's folder is disabled or removed.",
                    ));
                }
                return Ok(Reply::Metadata(file));
            }
            Request::Search(input) => return self.search(input, cancel),
        }
        Ok(Reply::Status(self.snapshot(state)?))
    }
    fn clear_demo(&mut self) -> Result<()> {
        if let Some((_, fixture, _)) = self.demo.take() {
            fixture.close().map_err(|_| {
                AppError::new(
                    "cleanup",
                    "Synthetic fixture cleanup failed. A temporary synthetic directory may remain.",
                )
            })?;
        }
        Ok(())
    }
    fn index_demo_content(&mut self, root_id: i64, cancel: &CancellationToken) -> Result<()> {
        let candidates = self.db()?.search_candidates(
            &CandidateRequest {
                stages: vec![CandidateStage::All],
                filters: MetadataFilters {
                    roots: vec![root_id],
                    hidden: Some(false),
                    ..MetadataFilters::default()
                },
                case_sensitive: false,
                sort: CandidateSort::Filename,
                descending: false,
                limit: 128,
                max_bytes: 1024 * 1024,
                fuzzy_limit: 0,
                vm_steps: 1_000_000,
            },
            cancel,
        )?;
        if candidates.cancelled || cancel.is_cancelled() {
            return Err(AppError::new(
                "cancelled",
                "Demo content setup was cancelled.",
            ));
        }
        if candidates.candidate_limited || candidates.work_limited || candidates.memory_limited {
            return Err(AppError::new(
                "content_setup_limited",
                "Synthetic demo content setup reached a configured resource limit.",
            ));
        }
        for candidate in candidates.candidates {
            if cancel.is_cancelled() {
                return Err(AppError::new(
                    "cancelled",
                    "Demo content setup was cancelled.",
                ));
            }
            let text = format!(
                "RecallDesk synthetic demonstration fixture. {} Synthetic local full-text sample.",
                candidate.display_filename
            );
            let (location_kind, location_data) =
                encode_synthetic_inline_location(&SourceLocation::Line {
                    number: 1,
                    start_byte: 0,
                    end_byte: text.len() as u64,
                })
                .map_err(|_| {
                    AppError::new(
                        "content_location",
                        "Could not encode a synthetic source location.",
                    )
                })?;
            let observation = self.db()?.claim_synthetic_content(candidate.id, root_id)?;
            self.db()?.publish_synthetic_content(
                SyntheticContentPublication {
                    observation: &observation,
                    state: ContentState::Completed,
                    parser_identity: "synthetic/demo-v1",
                    warning_summary: "",
                },
                1,
                ContentLimits::default(),
                cancel,
                |_| {
                    Ok(recalldesk_database::BorrowedContentSegment {
                        text: &text,
                        location_kind,
                        location_data: location_data.clone(),
                    })
                },
            )?;
        }
        Ok(())
    }
    fn scan(&mut self, id: i64, cancel: &CancellationToken, state: &Mutex<Snapshot>) -> Result<()> {
        let session = self.db()?.create_session(id)?;
        self.changed()?;
        {
            let mut snapshot = lock(state)?;
            snapshot.generation = self.generation;
            snapshot.scan = ScanDto {
                state: "running".into(),
                root_id: Some(id),
                ..ScanDto::default()
            };
        }
        let mut last = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let result = self
            .db()?
            .scan_session_with_commits(session, cancel, |event, committed| {
                if let ScanEvent::Progress(progress) = event
                    && last.elapsed() >= Duration::from_millis(100)
                {
                    if let Ok(mut snapshot) = state.lock() {
                        snapshot.scan = ScanDto {
                            state: "running".into(),
                            root_id: Some(id),
                            discovered: progress.files_discovered,
                            committed,
                            skipped: progress.files_skipped,
                            errors: progress.errors,
                            directories: progress.directories_visited,
                            elapsed_ms: progress.elapsed.as_secs_f64() * 1000.0,
                        };
                    }
                    last = Instant::now();
                }
            });
        let session = self.db()?.session(session)?.ok_or(AppError::worker())?;
        let dto = ScanDto {
            state: if result.is_err() {
                "failed".into()
            } else {
                format!("{:?}", session.state).to_lowercase()
            },
            root_id: Some(id),
            discovered: session.files_discovered,
            committed: session.files_written,
            skipped: session.files_skipped,
            errors: session.errors,
            directories: result
                .as_ref()
                .map_or(0, |out| out.progress.directories_visited),
            elapsed_ms: session
                .started_ms
                .zip(session.ended_ms)
                .map_or(0.0, |(a, b)| (b - a).max(0) as f64),
        };
        lock(state)?.scan = dto.clone();
        self.scans.insert(id, dto);
        self.snapshot(state)?;
        result.map_err(AppError::from)?;
        Ok(())
    }
    fn search(&mut self, input: SearchInput, cancel: &CancellationToken) -> Result<Reply> {
        if input.generation != self.generation {
            return Err(AppError::new(
                "stale_generation",
                "The index changed. Refresh the search.",
            ));
        }
        if input.mode == SearchMode::Content {
            return self.search_content(input, cancel);
        }
        let start = Instant::now();
        let query = search::build_query(&input, cancel)?;
        let page = SearchEngine::default()
            .search(self.db()?, &query, cancel)
            .map_err(search::map_search)?;
        let demo_id = self.demo.as_ref().map(|(id, _, _)| *id);
        let results = page
            .results
            .into_iter()
            .map(|result| {
                let meta = result.metadata;
                let synthetic = Some(meta.observation.root_id) == demo_id;
                let path = if synthetic {
                    self.demo
                        .as_ref()
                        .and_then(|(_, _, root)| meta.path.strip_prefix(root).ok())
                        .unwrap_or(&meta.path)
                        .to_string_lossy()
                        .into_owned()
                } else {
                    meta.display_path.clone()
                };
                let parent = std::path::Path::new(&path)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                FileDto {
                    id: meta.id.to_string(),
                    filename: meta.display_filename,
                    display_path: path,
                    parent,
                    extension: meta.extension.map(|s| s.to_string_lossy().into_owned()),
                    size: meta.size,
                    created_ms: ms(meta.created),
                    modified_ms: ms(meta.modified),
                    observed_ms: meta.observation.started_ms,
                    root_id: meta.observation.root_id,
                    root_display_path: if synthetic {
                        "Synthetic demonstration".into()
                    } else {
                        meta.observation.root_path.to_string_lossy().into_owned()
                    },
                    reason: result.explanation.into(),
                    freshness: "LastObserved",
                    synthetic,
                    content: None,
                }
            })
            .collect::<Vec<_>>();
        self.page = results.clone();
        Ok(Reply::Page(PageDto {
            request_id: input.request_id,
            generation: self.generation,
            mode: input.mode,
            results,
            state: format!("{:?}", page.status).to_lowercase(),
            limits: page.limits.iter().map(|r| format!("{r:?}")).collect(),
            candidates: page.candidates_examined,
            has_more: page.has_more_in_candidates,
            backend_ms: start.elapsed().as_secs_f64() * 1000.0,
        }))
    }

    fn search_content(&mut self, input: SearchInput, cancel: &CancellationToken) -> Result<Reply> {
        if self.demo.is_none() {
            return Err(AppError::new(
                "content_unavailable",
                "Full-text search is available only in the isolated synthetic demo.",
            ));
        }
        if input.generation != self.generation {
            return Err(AppError::new(
                "stale_generation",
                "The index changed. Refresh the search.",
            ));
        }
        let start = Instant::now();
        let (engine, query) = search::build_content_query(&input, cancel)?;
        let page = engine
            .search(self.db()?, &query, cancel)
            .map_err(search::map_fulltext)?;
        let candidate_count = page.results.len();
        let fulltext_has_more = page.has_more;
        let root_path = self.demo.as_ref().map(|(_, _, path)| path.as_path());
        let mut results = Vec::with_capacity(page.results.len());
        let mut response_bytes = 0usize;
        const MAX_RESPONSE_BYTES: usize = 512 * 1024;
        for source in page.results {
            if cancel.is_cancelled() {
                break;
            }
            let decoded_citations = source
                .citations
                .into_iter()
                .map(|citation| {
                    let decoded =
                        decode_index_location(citation.location_kind, &citation.location_data)
                            .map_err(|_| {
                                AppError::new(
                                    "invalid_content_location",
                                    "A stored full-text match has an invalid source location.",
                                )
                            })?;
                    let summary = bounded_text(&location_summary(&decoded.location), 128);
                    Ok(ContentCitationDto {
                        snippet: bounded_text(&citation.snippet, 512),
                        highlights: citation
                            .highlights
                            .into_iter()
                            .map(|range| ContentHighlightDto {
                                start_char: range.start_char,
                                end_char: range.end_char,
                            })
                            .collect(),
                        location: ContentLocationDto {
                            location: decoded.location,
                            summary,
                        },
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let display_path = root_path
                .and_then(|root| {
                    std::path::Path::new(&source.display_path)
                        .strip_prefix(root)
                        .ok()
                })
                .unwrap_or_else(|| std::path::Path::new(&source.display_path))
                .to_string_lossy()
                .into_owned();
            let display_path = bounded_text(&display_path, 1024);
            let parent = std::path::Path::new(&display_path)
                .parent()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default();
            let filename = bounded_text(&source.display_filename, 512);
            let content = ContentPresentationDto {
                state: match source.state {
                    ContentState::Completed => "completed",
                    ContentState::Partial => "partial",
                }
                .into(),
                warning_summary: bounded_text(&source.warning_summary, 256),
                citations: decoded_citations,
            };
            let estimated_bytes = filename.len()
                + display_path.len()
                + parent.len().min(512)
                + content.warning_summary.len()
                + content
                    .citations
                    .iter()
                    .map(|citation| {
                        citation.snippet.len()
                            + citation.location.summary.len()
                            + citation.highlights.len() * 16
                            + 128
                    })
                    .sum::<usize>()
                + 1024;
            if response_bytes.saturating_add(estimated_bytes) > MAX_RESPONSE_BYTES {
                break;
            }
            response_bytes += estimated_bytes;
            let parent = bounded_text(&parent, 512);
            results.push(FileDto {
                id: source.file_id.to_string(),
                filename,
                display_path,
                parent,
                extension: source.extension,
                size: source.size,
                created_ms: ms(source.created),
                modified_ms: ms(source.modified),
                observed_ms: None,
                root_id: source.root_id,
                root_display_path: "Synthetic demonstration".into(),
                reason: "full-text relevance".into(),
                freshness: "LastObserved",
                synthetic: true,
                content: Some(content),
            });
        }
        self.page = results.clone();
        let cancelled = cancel.is_cancelled() || page.status == FullTextStatus::Cancelled;
        let has_more = fulltext_has_more || results.len() < candidate_count;
        Ok(Reply::Page(PageDto {
            request_id: input.request_id,
            generation: self.generation,
            mode: SearchMode::Content,
            results,
            state: if cancelled {
                "cancelled"
            } else {
                match page.status {
                    FullTextStatus::Complete => "complete",
                    FullTextStatus::Limited => "limited",
                    FullTextStatus::Cancelled => "cancelled",
                }
            }
            .into(),
            limits: page
                .limits
                .iter()
                .map(|reason| format!("{reason:?}"))
                .collect(),
            candidates: candidate_count,
            has_more,
            backend_ms: start.elapsed().as_secs_f64() * 1000.0,
        }))
    }
}

fn bounded_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn location_summary(location: &SourceLocation) -> String {
    match location {
        SourceLocation::Line { number, .. } => format!("Line {number}"),
        SourceLocation::LineRange { start, end } => format!("Lines {start}–{end}"),
        SourceLocation::ByteRange { start, end } => format!("Bytes {start}–{end}"),
        SourceLocation::Page { number } => format!("Page {number}"),
        SourceLocation::Paragraph { index } => format!("Paragraph {}", index + 1),
        SourceLocation::Heading { index, level } => {
            format!("Heading {index} · level {level}")
        }
        SourceLocation::TableParagraph {
            table,
            row,
            cell,
            paragraph,
            ..
        } => format!(
            "Table {} · row {} · cell {} · paragraph {}",
            table + 1,
            row + 1,
            cell + 1,
            paragraph + 1
        ),
        SourceLocation::DocumentPart { part_id, .. } => {
            format!("Document part {}", part_id.0)
        }
        SourceLocation::SpreadsheetCell {
            worksheet_id,
            row,
            column,
            ..
        } => format!(
            "Sheet {} · row {} · column {}",
            worksheet_id.0,
            row + 1,
            column + 1
        ),
        SourceLocation::PresentationText {
            slide_id,
            paragraph,
            ..
        }
        | SourceLocation::PresentationTableCell {
            slide_id,
            paragraph,
            ..
        } => format!("Slide {} · paragraph {}", slide_id.0, paragraph + 1),
        SourceLocation::Section { name, index } => {
            format!("Section {name} · {}", index + 1)
        }
        SourceLocation::Sheet { name, row, column } => {
            format!("Sheet {name} · row {} · column {}", row + 1, column + 1)
        }
        SourceLocation::Cell { row, column } => {
            format!("Row {} · column {}", row + 1, column + 1)
        }
        SourceLocation::Slide { number } => format!("Slide {number}"),
    }
}
fn ms(value: Option<(i64, u32)>) -> Option<f64> {
    value.map(|(s, n)| s as f64 * 1000.0 + f64::from(n) / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scan_cancellation_before_traversal_is_deterministic_and_restores_worker() {
        let fixture = tempfile::tempdir().unwrap();
        std::fs::write(fixture.path().join("untouched"), b"original").unwrap();
        let service = Service::new().unwrap();
        service
            .submit(Request::Initialize)
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();
        service
            .submit(Request::RegisterSelected(fixture.path().to_path_buf()))
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();
        let id = service.status().unwrap().roots[0].id;
        // Hold only the status lock: the worker reaches its pre-traversal update,
        // while cancellation remains available through an independent lock.
        let guard = service.0.snapshot.lock().unwrap();
        let pending = service.submit(Request::Scan { id }).unwrap();
        service.cancel_scan().unwrap();
        drop(guard);
        let Reply::Status(status) = pending.blocking_recv().unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(status.scan.state, "cancelled");
        assert_eq!(status.scan.committed, 0);
        service
            .submit(Request::Reset)
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();
        assert_eq!(
            std::fs::read(fixture.path().join("untouched")).unwrap(),
            b"original"
        );
    }
    #[test]
    fn queue_is_bounded_and_shutdown_drops_pending_replies() {
        let service = Service::new().unwrap();
        let guard = service.0.snapshot.lock().unwrap();
        let mut pending = Vec::new();
        for _ in 0..8 {
            match service.submit(Request::Initialize) {
                Ok(reply) => pending.push(reply),
                Err(error) => {
                    assert_eq!(error.code, "busy");
                    break;
                }
            }
        }
        assert!(!pending.is_empty() && pending.len() <= 5);
        drop(guard);
        service.shutdown().unwrap();
        assert!(service.submit(Request::Initialize).is_err());
    }
    #[test]
    fn search_cancellation_targets_only_the_matching_request() {
        let service = Service::new().unwrap();
        let token = CancellationToken::default();
        service.0.control.lock().unwrap().search = Some((42, token.clone()));
        service.cancel_search(41).unwrap();
        assert!(!token.is_cancelled());
        service.cancel_search(42).unwrap();
        assert!(token.is_cancelled());
    }
    #[test]
    fn synthetic_fixture_is_removed_on_close() {
        let fixture = demo::create().unwrap();
        let path = fixture.path().to_path_buf();
        assert!(path.exists());
        fixture.close().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn memory_full_scan_fails_without_sticking_in_running_and_reset_recovers() {
        let fixture = tempfile::Builder::new()
            .prefix(".desktop-test-")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        for n in 0..1000 {
            std::fs::write(
                fixture
                    .path()
                    .join(format!("{}-{n}.txt", "synthetic".repeat(15))),
                b"",
            )
            .unwrap();
        }
        let mut owner = Owner {
            db: Some(
                Database::open_in_memory_limited(
                    DatabaseOptions {
                        batch_size: 100,
                        ..DatabaseOptions::default()
                    },
                    256,
                )
                .unwrap(),
            ),
            ..Owner::default()
        };
        let state = Mutex::new(Snapshot::default());
        let token = CancellationToken::default();
        owner
            .execute(
                Request::RegisterSelected(fixture.path().to_path_buf()),
                &token,
                &state,
            )
            .unwrap();
        let id = state.lock().unwrap().roots[0].id;
        assert!(owner.execute(Request::Scan { id }, &token, &state).is_err());
        assert_eq!(state.lock().unwrap().scan.state, "failed");
        owner
            .execute(Request::Reset, &CancellationToken::default(), &state)
            .unwrap();
        let status = state.lock().unwrap();
        assert!(status.ready);
        assert_eq!(status.records, 0);
        assert_eq!(status.scan.state, "idle");
    }
}
