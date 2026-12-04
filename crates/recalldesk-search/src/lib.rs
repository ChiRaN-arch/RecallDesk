//! Bounded filename and historical metadata search. No filesystem probes or logging.
mod error;
mod matching;
mod parser;
mod types;
pub use error::{Result, SearchError};
pub use parser::parse_query;
use recalldesk_database::{CandidateRequest, CandidateStage, Database};
pub use recalldesk_indexer::CancellationToken;
pub use types::*;

#[derive(Default)]
pub struct SearchEngine {
    limits: SearchLimits,
}
impl SearchEngine {
    pub fn new(limits: SearchLimits) -> Result<Self> {
        parser::validate_limits(&limits)?;
        Ok(Self { limits })
    }
    pub fn parse(
        &self,
        text: &str,
        context: ParseContext,
        cancel: &CancellationToken,
    ) -> Result<SearchQuery> {
        parse_query(text, context, &self.limits, cancel)
    }
    pub fn candidate_request(&self, query: &SearchQuery) -> Result<Option<CandidateRequest>> {
        parser::validate_query(query, &self.limits)?;
        if query.terms.is_empty()
            && query.filters.extensions.is_empty()
            && query.filters.path_terms.is_empty()
            && query.filters.roots.is_empty()
            && query.filters.min_size.is_none()
            && query.filters.max_size.is_none()
            && query.filters.created_from.is_none()
            && query.filters.created_until.is_none()
            && query.filters.modified_from.is_none()
            && query.filters.modified_until.is_none()
            && query.filters.hidden.is_none()
        {
            return Ok(None);
        }
        let text = query
            .terms
            .iter()
            .map(|t| t.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let terms: Vec<String> = query.terms.iter().map(|t| t.text.clone()).collect();
        let mut stages = Vec::new();
        if query.terms.is_empty() {
            stages.push(CandidateStage::All);
        } else {
            if query.scope != SearchScope::Path {
                match query.mode {
                    MatchMode::Exact => stages.push(CandidateStage::Exact(text.clone())),
                    MatchMode::Stem => {
                        // A full filename containing an extension cannot equal
                        // this stem; do not let those rows consume its budget.
                        if std::path::Path::new(&text).extension().is_none() {
                            stages.push(CandidateStage::Exact(text.clone()));
                        }
                        stages.push(CandidateStage::Stem(text.clone()));
                    }
                    MatchMode::Prefix => stages.push(CandidateStage::Prefix(text.clone())),
                    MatchMode::Phrase | MatchMode::Substring => {
                        stages.push(CandidateStage::Contains(vec![text.clone()]))
                    }
                    _ => {
                        let fuzzy =
                            query.fuzzy_distance.is_some() || query.mode == MatchMode::Fuzzy;
                        if query.sort == SortMode::Relevance || fuzzy {
                            stages.push(CandidateStage::Exact(text.clone()));
                            stages.push(CandidateStage::Stem(text.clone()));
                            stages.push(CandidateStage::Prefix(text.clone()));
                        }
                        if !fuzzy {
                            stages.push(CandidateStage::Contains(terms.clone()));
                        }
                    }
                }
            }
            if query.scope != SearchScope::Filename {
                match query.mode {
                    MatchMode::Exact => stages.push(CandidateStage::PathExact(text.clone())),
                    MatchMode::Prefix => stages.push(CandidateStage::PathPrefix(text.clone())),
                    MatchMode::Phrase | MatchMode::Substring => {
                        stages.push(CandidateStage::Path(vec![text.clone()]))
                    }
                    MatchMode::Stem => {}
                    _ => stages.push(CandidateStage::Path(terms)),
                }
            }
            if query.fuzzy_distance.is_some() || query.mode == MatchMode::Fuzzy {
                stages.push(CandidateStage::FuzzyPrefix(
                    text.chars()
                        .take(if text.chars().count() >= 5 { 2 } else { 1 })
                        .collect(),
                ));
            }
        }
        Ok(Some(CandidateRequest {
            stages,
            filters: query.filters.clone(),
            case_sensitive: query.case_sensitive,
            sort: query.sort,
            descending: query.descending,
            limit: self.limits.max_candidates,
            max_bytes: self.limits.max_candidate_bytes,
            fuzzy_limit: self.limits.max_fuzzy_candidates,
            vm_steps: self.limits.max_vm_steps,
        }))
    }
    pub fn search(
        &self,
        db: &mut Database,
        query: &SearchQuery,
        cancel: &CancellationToken,
    ) -> Result<SearchPage> {
        let request = self.candidate_request(query)?;
        let mut page = SearchPage {
            results: Vec::new(),
            status: SearchStatus::Complete,
            limits: Vec::new(),
            candidates_examined: 0,
            has_more_in_candidates: false,
            vm_steps_estimate: 0,
        };
        if cancel.is_cancelled() {
            page.status = SearchStatus::Cancelled;
            return Ok(page);
        }
        let Some(request) = request else {
            return Ok(page);
        };
        let batch = db.search_candidates(&request, cancel)?;
        page.vm_steps_estimate = batch.vm_steps_estimate;
        if batch.candidate_limited {
            page.limits.push(LimitReason::Candidates);
        }
        if batch.fuzzy_limited {
            page.limits.push(LimitReason::FuzzyCandidates);
        }
        if batch.work_limited {
            page.limits.push(LimitReason::SqliteWork);
        }
        if batch.memory_limited {
            page.limits.push(LimitReason::CandidateMemory);
        }
        let mut work = 0;
        let mut fuzzy_limited = false;
        let prepared = matching::PreparedQuery::new(query);
        for metadata in batch.candidates {
            if cancel.is_cancelled() {
                break;
            }
            page.candidates_examined += 1;
            let (matched, limited) =
                matching::classify(&metadata, &prepared, &self.limits, &mut work, cancel);
            fuzzy_limited |= limited;
            if let Some((category, score, explanation)) = matched {
                page.results.push(SearchResult {
                    metadata,
                    category,
                    score,
                    explanation,
                    freshness: Freshness::LastObserved,
                });
            }
        }
        if fuzzy_limited {
            page.limits.push(LimitReason::FuzzyWork);
        }
        if query.fuzzy_distance.is_some() || query.mode == MatchMode::Fuzzy {
            page.limits.push(LimitReason::FuzzyHeuristic);
        }
        page.results.sort_by(|a, b| compare(a, b, query));
        page.status = if batch.cancelled || cancel.is_cancelled() {
            SearchStatus::Cancelled
        } else if !page.limits.is_empty() {
            SearchStatus::Limited
        } else {
            SearchStatus::Complete
        };
        page.has_more_in_candidates = page.results.len() > query.offset.saturating_add(query.limit);
        page.results = page
            .results
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .collect();
        Ok(page)
    }
}
fn compare(a: &SearchResult, b: &SearchResult, query: &SearchQuery) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn optional(a: Option<(i64, u32)>, b: Option<(i64, u32)>, descending: bool) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) => {
                if descending {
                    b.cmp(&a)
                } else {
                    a.cmp(&b)
                }
            }
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (None, None) => Ordering::Equal,
        }
    }
    let mut order = match query.sort {
        SortMode::Relevance => b.score.cmp(&a.score),
        SortMode::Filename => {
            if query.case_sensitive {
                a.metadata
                    .display_filename
                    .cmp(&b.metadata.display_filename)
            } else {
                a.metadata.search_filename.cmp(&b.metadata.search_filename)
            }
        }
        SortMode::Size => a.metadata.size.cmp(&b.metadata.size),
        SortMode::Path => a.metadata.display_path.cmp(&b.metadata.display_path),
        SortMode::Modified => optional(a.metadata.modified, b.metadata.modified, query.descending),
        SortMode::Created => optional(a.metadata.created, b.metadata.created, query.descending),
    };
    if query.descending
        && !matches!(
            query.sort,
            SortMode::Relevance | SortMode::Modified | SortMode::Created
        )
    {
        order = order.reverse();
    }
    order.then_with(|| a.metadata.id.cmp(&b.metadata.id))
}
