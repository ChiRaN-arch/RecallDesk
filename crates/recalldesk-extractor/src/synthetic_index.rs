//! Native, synthetic-only extraction-to-index bridge. No desktop command uses it.
use crate::job::{AdmissionError, ManagedResult};
use crate::resources::ResourceError;
use crate::{
    AuthorizedSourceIdentity, DocumentFormat, ExtractionRequest, ExtractionState, JobId,
    JobManager, ValidatedContentError, encode_index_location,
};
use recalldesk_database::{
    BorrowedContentSegment, CancellationToken, ContentLimits, ContentState, Database,
    Error as DatabaseError, SyntheticContentObservation, SyntheticContentPublication,
};
use std::sync::Arc;

#[derive(Debug)]
pub enum SyntheticIndexError {
    Database(DatabaseError),
    Admission(AdmissionError),
    Resource(ResourceError),
    Pending,
    NoContent(ExtractionState),
    SourceMismatch,
    AlreadyPublished,
}
impl From<DatabaseError> for SyntheticIndexError {
    fn from(e: DatabaseError) -> Self {
        Self::Database(e)
    }
}
impl From<AdmissionError> for SyntheticIndexError {
    fn from(e: AdmissionError) -> Self {
        Self::Admission(e)
    }
}
impl From<ResourceError> for SyntheticIndexError {
    fn from(e: ResourceError) -> Self {
        Self::Resource(e)
    }
}

/// Owns the job association and, once taken, the same reservation-bearing
/// result handle. Neither document text nor request bytes are cloned.
pub struct SyntheticIndexTicket {
    manager: JobManager,
    job_id: JobId,
    observation: SyntheticContentObservation,
    result: Option<Arc<ManagedResult>>,
    published: bool,
}
impl SyntheticIndexTicket {
    pub fn job_id(&self) -> JobId {
        self.job_id
    }
    pub fn cancel(&self) -> bool {
        self.manager.cancel(self.job_id)
    }
    pub fn try_publish(
        &mut self,
        db: &mut Database,
        limits: ContentLimits,
        cancel: &CancellationToken,
    ) -> Result<(), SyntheticIndexError> {
        if self.published {
            return Err(SyntheticIndexError::AlreadyPublished);
        }
        if cancel.is_cancelled() {
            return Err(DatabaseError::Cancelled.into());
        }
        if self.result.is_none() {
            self.result = self.manager.take_result(self.job_id);
        }
        let result = self.result.as_ref().ok_or(SyntheticIndexError::Pending)?;
        let content = result.validated_content().map_err(|e| match e {
            ValidatedContentError::NoContent(state) => SyntheticIndexError::NoContent(state),
            ValidatedContentError::Invalid(_) => SyntheticIndexError::Database(
                DatabaseError::InvalidInput("unvalidated managed result"),
            ),
        })?;
        // ManagedResult retains its output reservation. Charge the same manager
        // for bounded serializer/SQLite parameter staging before allocating.
        let location_stage = u64::try_from(limits.max_location_bytes)
            .map_err(|_| DatabaseError::NumericRange)?
            .checked_mul(2)
            .ok_or(DatabaseError::NumericRange)?;
        let staging = u64::from(self.manager.response_limit())
            .checked_add(location_stage)
            .and_then(|v| v.checked_add(4096))
            .ok_or(DatabaseError::NumericRange)?;
        let _staging = self.manager.reserve_consumer_staging(staging)?;
        let state = match content.result().state {
            ExtractionState::Completed => ContentState::Completed,
            ExtractionState::Partial => ContentState::Partial,
            _ => return Err(SyntheticIndexError::NoContent(content.result().state)),
        };
        let parser = content
            .result()
            .parser_identity
            .as_deref()
            .unwrap_or("worker-validated/1");
        let warnings = format!("count={}", content.result().warnings.len());
        let publication = SyntheticContentPublication {
            observation: &self.observation,
            state,
            parser_identity: parser,
            warning_summary: &warnings,
        };
        db.publish_synthetic_content(
            publication,
            content.segments().len(),
            limits,
            cancel,
            |index| {
                let resolved = content
                    .resolve(index)
                    .map_err(|_| DatabaseError::InvalidInput("invalid resolved segment"))?;
                let (location_kind, location_data) =
                    encode_index_location(&resolved).map_err(|error| match error {
                        crate::IndexLocationError::Oversized => {
                            DatabaseError::ResourceLimit("content location bytes")
                        }
                        _ => DatabaseError::InvalidInput("invalid typed location"),
                    })?;
                Ok(BorrowedContentSegment {
                    text: resolved.text(),
                    location_kind,
                    location_data,
                })
            },
        )?;
        self.published = true;
        self.result.take();
        Ok(())
    }
}
impl Drop for SyntheticIndexTicket {
    fn drop(&mut self) {
        if !self.published {
            self.manager.abandon(self.job_id);
        }
    }
}

/// The caller supplies only synthetic bytes and internal file/root IDs. The
/// database issues the generation and verifies an enabled membership first.
pub fn submit_synthetic_index(
    manager: &JobManager,
    db: &mut Database,
    file_id: i64,
    root_id: i64,
    format_hint: DocumentFormat,
    filename_hint: Option<String>,
    cancel: &CancellationToken,
) -> Result<SyntheticIndexTicket, SyntheticIndexError> {
    let observation = db.claim_synthetic_content(file_id, root_id)?;
    let read = db.read_authorized_file(file_id, root_id, manager.resource_budget(), cancel)?;
    if observation.source_size() != read.metadata.size
        || observation.modified() != read.metadata.modified
    {
        return Err(SyntheticIndexError::SourceMismatch);
    }
    let request = ExtractionRequest {
        job_id: JobId(0),
        source: AuthorizedSourceIdentity {
            file_id: observation.file_id(),
            root_id: observation.root_id(),
            observation_id: observation.generation(),
        },
        format_hint,
        filename_hint,
        bytes: read.bytes,
    };
    let job_id = manager.submit(request)?;
    Ok(SyntheticIndexTicket {
        manager: manager.clone(),
        job_id,
        observation,
        result: None,
        published: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ParserRegistry, ResourceBudget, SyntheticEchoParser};
    use recalldesk_database::{DatabaseOptions, RootOptions};
    use std::time::{Duration, Instant};

    #[test]
    fn inprocess_synthetic_echo_uses_the_same_claim_and_reservations() {
        let dir = tempfile::Builder::new()
            .prefix("m5c-echo-")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let path = dir.path().join("echo.txt");
        std::fs::write(&path, b"echo integration").unwrap();
        let mut db =
            Database::open_synthetic_content_in_memory_limited(DatabaseOptions::default(), 32_768)
                .unwrap();
        let root = db
            .register_root(dir.path(), RootOptions::default())
            .unwrap();
        db.scan_root(root, &CancellationToken::default()).unwrap();
        let file = db
            .get_file(&std::fs::canonicalize(path).unwrap())
            .unwrap()
            .unwrap();
        let mut registry = ParserRegistry::new();
        registry.register(Box::new(SyntheticEchoParser)).unwrap();
        let manager = JobManager::new(ResourceBudget::default(), registry, None).unwrap();
        let mut ticket = submit_synthetic_index(
            &manager,
            &mut db,
            file.id,
            root,
            DocumentFormat::Synthetic,
            None,
            &CancellationToken::default(),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match ticket.try_publish(
                &mut db,
                ContentLimits::default(),
                &CancellationToken::default(),
            ) {
                Ok(()) => break,
                Err(SyntheticIndexError::Pending) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                other => panic!("echo publication: {other:?}"),
            }
        }
        let hits = db
            .search_synthetic_content(
                "integration",
                ContentLimits::default(),
                &CancellationToken::default(),
            )
            .unwrap()
            .0;
        assert_eq!(hits.len(), 1);
        drop(ticket);
        assert_eq!(manager.retained_job_count(), 0);
        manager.shutdown();
    }
}
