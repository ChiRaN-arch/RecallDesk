use crate::{
    CancellationToken, ExclusionReason, FileKind, FileMetadata, ScanConfig, ScanProgress,
    ScanState, config, platform,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

/// Errors are reported in traversal order; filesystem enumeration order is OS-dependent.
#[derive(Debug)]
pub struct ScanError {
    pub path: PathBuf,
    pub operation: &'static str,
    pub source: io::Error,
}

#[derive(Debug)]
pub enum ScanEvent {
    File(FileMetadata),
    Skipped {
        path: PathBuf,
        reason: ExclusionReason,
    },
    Error(ScanError),
    Progress(ScanProgress),
}

fn error<F: FnMut(ScanEvent)>(
    path: &Path,
    operation: &'static str,
    source: io::Error,
    progress: &mut ScanProgress,
    emit: &mut F,
) {
    progress.errors = progress.errors.saturating_add(1);
    emit(ScanEvent::Error(ScanError {
        path: path.to_path_buf(),
        operation,
        source,
    }));
}
fn skip<F: FnMut(ScanEvent)>(
    path: &Path,
    reason: ExclusionReason,
    progress: &mut ScanProgress,
    emit: &mut F,
) {
    progress.files_skipped = progress.files_skipped.saturating_add(1);
    emit(ScanEvent::Skipped {
        path: path.to_path_buf(),
        reason,
    });
}

/// Scans supplied roots synchronously. The callback provides backpressure; it must not retain
/// all events if bounded application memory is required. Errors do not abort other roots.
pub fn scan<F: FnMut(ScanEvent)>(
    config: &ScanConfig,
    cancel: &CancellationToken,
    mut emit: F,
) -> ScanProgress {
    let start = Instant::now();
    let mut progress = ScanProgress::default();
    let mut normalized = config.clone();
    for path in &mut normalized.excluded_paths {
        if cancel.is_cancelled() {
            break;
        }
        if path.is_absolute()
            && let Ok(resolved) = fs::canonicalize(&*path)
        {
            *path = resolved;
        }
    }
    let config = &normalized;
    if config.max_depth > 256
        || config.excluded_paths.iter().any(|p| {
            p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        })
    {
        error(
            Path::new(""),
            "validate configuration",
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "max depth exceeds 256 or exclusion contains parent component",
            ),
            &mut progress,
            &mut emit,
        );
    } else {
        let mut roots = Vec::new();
        for root in &config.roots {
            if cancel.is_cancelled() {
                break;
            }
            if !root.is_absolute() {
                error(
                    root,
                    "validate root",
                    io::Error::new(io::ErrorKind::InvalidInput, "root must be absolute"),
                    &mut progress,
                    &mut emit,
                );
                continue;
            }
            if config::excluded_ancestor(root, config) || config::excluded_path(root, root, config)
            {
                skip(root, ExclusionReason::Path, &mut progress, &mut emit);
                continue;
            }
            let meta = match fs::symlink_metadata(root) {
                Ok(m) => m,
                Err(e) => {
                    error(root, "inspect root", e, &mut progress, &mut emit);
                    continue;
                }
            };
            if platform::is_reparse(&meta) {
                skip(
                    root,
                    ExclusionReason::LinkOrReparsePoint,
                    &mut progress,
                    &mut emit,
                );
                continue;
            }
            if platform::offline(&meta) {
                skip(
                    root,
                    ExclusionReason::OfflinePlaceholder,
                    &mut progress,
                    &mut emit,
                );
                continue;
            }
            if !meta.is_dir() {
                error(
                    root,
                    "validate root",
                    io::Error::new(io::ErrorKind::InvalidInput, "root must be a directory"),
                    &mut progress,
                    &mut emit,
                );
                continue;
            }
            if config.exclude_hidden && root.file_name().is_some_and(|n| platform::hidden(n, &meta))
            {
                skip(root, ExclusionReason::Hidden, &mut progress, &mut emit);
                continue;
            }
            match fs::canonicalize(root) {
                Ok(p)
                    if config::excluded_ancestor(&p, config)
                        || config::excluded_path(&p, &p, config) =>
                {
                    skip(root, ExclusionReason::Path, &mut progress, &mut emit)
                }
                Ok(p) => roots.push(p),
                Err(e) => error(root, "resolve root", e, &mut progress, &mut emit),
            }
        }
        roots.sort_by_key(|p| p.components().count());
        let mut accepted: Vec<PathBuf> = Vec::new();
        for root in roots {
            if cancel.is_cancelled() {
                break;
            }
            if accepted.iter().any(|r| config::starts_with(&root, r)) {
                continue;
            }
            accepted.push(root.clone());
            walk(&root, config, cancel, &mut progress, &mut emit, start);
        }
    }
    progress.elapsed = start.elapsed();
    progress.state = if cancel.is_cancelled() {
        ScanState::Cancelled
    } else {
        ScanState::Completed
    };
    emit(ScanEvent::Progress(progress.clone()));
    progress
}

fn walk<F: FnMut(ScanEvent)>(
    root: &Path,
    config: &ScanConfig,
    cancel: &CancellationToken,
    progress: &mut ScanProgress,
    emit: &mut F,
    start: Instant,
) {
    let reader = match fs::read_dir(root) {
        Ok(r) => r,
        Err(e) => {
            error(root, "read directory", e, progress, emit);
            return;
        }
    };
    progress.directories_visited = progress.directories_visited.saturating_add(1);
    let mut stack = vec![(root.to_path_buf(), 0usize, reader)];
    while let Some((dir, depth, reader)) = stack.last_mut() {
        if cancel.is_cancelled() {
            break;
        }
        let entry = match reader.next() {
            Some(Ok(e)) => e,
            Some(Err(e)) => {
                error(dir, "read entry", e, progress, emit);
                continue;
            }
            None => {
                stack.pop();
                continue;
            }
        };
        let entry_depth = *depth + 1;
        let path = entry.path();
        if entry_depth > config.max_depth {
            skip(&path, ExclusionReason::DepthLimit, progress, emit);
            continue;
        }
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                error(&path, "read metadata", e, progress, emit);
                continue;
            }
        };
        if platform::is_reparse(&meta) {
            skip(&path, ExclusionReason::LinkOrReparsePoint, progress, emit);
            continue;
        }
        if platform::offline(&meta) {
            skip(&path, ExclusionReason::OfflinePlaceholder, progress, emit);
            continue;
        }
        let name = entry.file_name();
        let hidden = platform::hidden(&name, &meta);
        if config.exclude_hidden && hidden {
            skip(&path, ExclusionReason::Hidden, progress, emit);
            continue;
        }
        if config::excluded_path(&path, root, config) {
            skip(&path, ExclusionReason::Path, progress, emit);
            continue;
        }
        if meta.is_dir() {
            if config::excluded_dir(&name, config) {
                skip(&path, ExclusionReason::DirectoryName, progress, emit);
                continue;
            }
            match fs::read_dir(&path) {
                Ok(r) => {
                    progress.directories_visited = progress.directories_visited.saturating_add(1);
                    stack.push((path, entry_depth, r));
                }
                Err(e) => error(&path, "read directory", e, progress, emit),
            }
        } else if meta.is_file() {
            if config::excluded_extension(&path, config) {
                skip(&path, ExclusionReason::Extension, progress, emit);
                continue;
            }
            progress.files_discovered = progress.files_discovered.saturating_add(1);
            progress.total_bytes = progress.total_bytes.saturating_add(meta.len());
            let item = FileMetadata {
                path: path.clone(),
                file_name: name,
                extension: path.extension().map(ToOwned::to_owned),
                parent: path.parent().map(ToOwned::to_owned),
                size: meta.len(),
                file_type: FileKind::RegularFile,
                created: meta.created().ok(),
                modified: meta.modified().ok(),
                accessed: meta.accessed().ok(),
                hidden,
                read_only: meta.permissions().readonly(),
                origin_root: root.to_path_buf(),
            };
            emit(ScanEvent::File(item));
        } else {
            skip(&path, ExclusionReason::UnsupportedType, progress, emit);
        }
        progress.elapsed = start.elapsed();
        emit(ScanEvent::Progress(progress.clone()));
    }
}
