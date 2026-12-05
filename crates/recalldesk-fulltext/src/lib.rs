//! Bounded FTS5 query parsing and file-level ranking.
mod parser;
mod types;

pub use parser::parse_query;
pub use recalldesk_database::CancellationToken;
pub use types::*;

use recalldesk_database::{ContentSearchRequest, Database};

#[derive(Default)]
pub struct FullTextEngine {
    limits: FullTextLimits,
}

impl FullTextEngine {
    pub fn new(limits: FullTextLimits) -> Result<Self> {
        parser::validate_limits(&limits)?;
        Ok(Self { limits })
    }

    pub fn parse(&self, input: &str, cancel: &CancellationToken) -> Result<FullTextQuery> {
        parse_query(input, &self.limits, cancel)
    }

    pub fn search(
        &self,
        database: &mut Database,
        query: &FullTextQuery,
        cancel: &CancellationToken,
    ) -> Result<FullTextPage> {
        parser::validate_query(query, &self.limits)?;
        if cancel.is_cancelled() {
            return Ok(FullTextPage::cancelled());
        }
        if query.parts.is_empty() {
            return Ok(FullTextPage::default());
        }
        let batch = database.search_synthetic_content_sources(
            &ContentSearchRequest {
                parts: query.parts.clone(),
                filters: query.filters.clone(),
                limit: query.limit,
                offset: query.offset,
                max_sources: self.limits.max_sources,
                max_citations_per_source: self.limits.max_citations_per_source,
                max_snippet_bytes: self.limits.max_snippet_bytes,
                max_vm_steps: self.limits.max_vm_steps,
            },
            cancel,
        )?;
        let mut limits = Vec::new();
        if batch.source_limited {
            limits.push(FullTextLimitReason::Sources);
        }
        if batch.work_limited {
            limits.push(FullTextLimitReason::SqliteWork);
        }
        let status = if batch.cancelled || cancel.is_cancelled() {
            FullTextStatus::Cancelled
        } else if limits.is_empty() {
            FullTextStatus::Complete
        } else {
            FullTextStatus::Limited
        };
        Ok(FullTextPage {
            results: batch.sources,
            status,
            limits,
            has_more: batch.has_more,
            vm_steps_estimate: batch.vm_steps_estimate,
        })
    }
}
