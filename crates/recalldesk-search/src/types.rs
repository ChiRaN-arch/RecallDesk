use recalldesk_database::{Candidate, CandidateSort, MetadataFilters};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatchMode {
    #[default]
    Auto,
    Exact,
    Stem,
    Prefix,
    Substring,
    AllTokens,
    Phrase,
    Fuzzy,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchScope {
    #[default]
    Filename,
    Path,
    FilenameOrPath,
}
pub use recalldesk_database::{CandidateSort as SortMode, RootObservation};
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub text: String,
    pub quoted: bool,
}
#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub terms: Vec<Term>,
    pub mode: MatchMode,
    pub case_sensitive: bool,
    pub scope: SearchScope,
    pub filters: MetadataFilters,
    pub sort: CandidateSort,
    pub descending: bool,
    pub limit: usize,
    pub offset: usize,
    pub fuzzy_distance: Option<usize>,
}
impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            terms: Vec::new(),
            mode: MatchMode::Auto,
            case_sensitive: false,
            scope: SearchScope::Filename,
            filters: MetadataFilters::default(),
            sort: CandidateSort::Relevance,
            descending: false,
            limit: 25,
            offset: 0,
            fuzzy_distance: None,
        }
    }
}
#[derive(Debug, Clone)]
pub struct SearchLimits {
    pub max_query_bytes: usize,
    pub max_tokens: usize,
    pub max_filters: usize,
    pub max_results: usize,
    pub max_offset: usize,
    pub max_candidates: usize,
    pub max_candidate_bytes: usize,
    pub max_vm_steps: u64,
    pub max_fuzzy_candidates: usize,
    pub max_fuzzy_chars: usize,
    pub max_fuzzy_work: usize,
}
impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            max_query_bytes: 4096,
            max_tokens: 32,
            max_filters: 16,
            max_results: 100,
            max_offset: 1024,
            max_candidates: 2048,
            max_candidate_bytes: 8 * 1024 * 1024,
            max_vm_steps: 5_000_000,
            max_fuzzy_candidates: 256,
            max_fuzzy_chars: 64,
            max_fuzzy_work: 200_000,
        }
    }
}
#[derive(Debug, Clone, Copy)]
pub struct ParseContext {
    pub reference_unix_seconds: i64,
    pub utc_offset_seconds: i32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchCategory {
    Metadata,
    Fuzzy,
    Path,
    Substring,
    MultipleTokens,
    CompleteWord,
    Prefix,
    ExactStem,
    ExactFilename,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    LastObserved,
}
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub metadata: Candidate,
    pub score: u16,
    pub category: MatchCategory,
    pub explanation: &'static str,
    pub freshness: Freshness,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchStatus {
    Complete,
    Limited,
    Cancelled,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitReason {
    Candidates,
    CandidateMemory,
    SqliteWork,
    FuzzyCandidates,
    FuzzyWork,
    FuzzyHeuristic,
}
#[derive(Debug)]
pub struct SearchPage {
    pub results: Vec<SearchResult>,
    pub status: SearchStatus,
    pub limits: Vec<LimitReason>,
    pub candidates_examined: usize,
    pub has_more_in_candidates: bool,
    pub vm_steps_estimate: u64,
}
