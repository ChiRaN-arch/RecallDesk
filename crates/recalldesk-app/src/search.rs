use crate::dto::*;
use recalldesk_fulltext::{FullTextEngine, FullTextError, FullTextLimits, FullTextQuery};
use recalldesk_search::{CancellationToken, ParseContext, SearchEngine, SearchQuery, SortMode};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn build_query(input: &SearchInput, cancel: &CancellationToken) -> Result<SearchQuery> {
    if input.request_id == 0
        || input.request_id > 9_007_199_254_740_991
        || input.text.len() > 4096
        || input.extension.len() > 32
        || input.modified.len() > 10
        || !(-86_399..=86_399).contains(&input.utc_offset_seconds)
    {
        return Err(AppError::new(
            "invalid_query",
            "Search input exceeds prototype limits.",
        ));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| AppError::worker())?
        .as_secs();
    let context = ParseContext {
        reference_unix_seconds: i64::try_from(now).map_err(|_| AppError::worker())?,
        utc_offset_seconds: input.utc_offset_seconds,
    };
    let engine = SearchEngine::default();
    let mut query = engine
        .parse(&input.text, context, cancel)
        .map_err(map_search)?;
    if input.text.trim().is_empty() {
        query.filters.hidden = Some(false);
    }
    let extensions: &[&str] = match input.category.as_str() {
        "all" => &[],
        "documents" => &["pdf", "doc", "docx", "txt", "md", "odt", "rtf"],
        "images" => &["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"],
        "audio" => &["mp3", "wav", "flac", "ogg", "m4a", "aac"],
        "video" => &["mp4", "mkv", "mov", "avi", "webm"],
        "code" => &[
            "rs", "ts", "tsx", "js", "jsx", "py", "c", "cpp", "h", "java",
        ],
        "archives" => &["zip", "7z", "tar", "gz", "rar", "xz"],
        _ => return Err(AppError::new("invalid_query", "Unsupported file category.")),
    };
    // Toolbar filters narrow the parsed query; extensions are an explicit
    // override because OR-merging category groups would misleadingly broaden it.
    if !input.extension.is_empty() {
        query.filters.extensions = vec![input.extension.trim_start_matches('.').to_lowercase()];
    } else if !extensions.is_empty() {
        query.filters.extensions = extensions.iter().map(|s| (*s).to_owned()).collect();
    }
    if let Some(root) = input.root_id {
        query.filters.roots = vec![root];
    }
    let (min, max) = match input.size.as_str() {
        "any" => (None, None),
        "small" => (None, Some(1_000_000)),
        "medium" => (Some(1_000_001), Some(100_000_000)),
        "large" => (Some(100_000_001), None),
        _ => return Err(AppError::new("invalid_query", "Unsupported size filter.")),
    };
    if let Some(min) = min {
        query.filters.min_size = Some(query.filters.min_size.map_or(min, |n| n.max(min)));
    }
    if let Some(max) = max {
        query.filters.max_size = Some(query.filters.max_size.map_or(max, |n| n.min(max)));
    }
    if !input.modified.is_empty() {
        let date = engine
            .parse(&format!("modified:{}", input.modified), context, cancel)
            .map_err(map_search)?;
        if let Some(from) = date.filters.modified_from {
            query.filters.modified_from = Some(
                query
                    .filters
                    .modified_from
                    .map_or(from, |old| old.max(from)),
            );
        }
        if let Some(until) = date.filters.modified_until {
            query.filters.modified_until = Some(
                query
                    .filters
                    .modified_until
                    .map_or(until, |old| old.min(until)),
            );
        }
    }
    query.sort = match input.sort.as_str() {
        "relevance" => SortMode::Relevance,
        "name" => SortMode::Filename,
        "size" => SortMode::Size,
        "modified" => SortMode::Modified,
        _ => return Err(AppError::new("invalid_query", "Unsupported sort mode.")),
    };
    query.descending = matches!(input.sort.as_str(), "size" | "modified");
    query.limit = input.limit;
    query.offset = input.offset;
    if input.fuzzy
        && query.fuzzy_distance.is_none()
        && matches!(
            query.mode,
            recalldesk_search::MatchMode::Auto | recalldesk_search::MatchMode::Fuzzy
        )
        && query.scope != recalldesk_search::SearchScope::Path
        && query.terms.len() == 1
        && !query.terms[0].quoted
        && (3..=64).contains(&query.terms[0].text.chars().count())
    {
        query.fuzzy_distance = Some(1);
    }
    engine.candidate_request(&query).map_err(map_search)?;
    Ok(query)
}

pub(crate) fn build_content_query(
    input: &SearchInput,
    cancel: &CancellationToken,
) -> Result<(FullTextEngine, FullTextQuery)> {
    if input.request_id == 0
        || input.request_id > 9_007_199_254_740_991
        || input.text.len() > 4096
        || input.extension.len() > 32
        || !input.modified.is_empty()
        || input.limit == 0
        || input.limit > 100
        || input.offset > 512
        || input.root_id.is_some_and(|id| id <= 0)
        || input.sort != "relevance"
    {
        return Err(AppError::new(
            "invalid_query",
            "Content search input exceeds limits or requests an unsupported filter or sort.",
        ));
    }
    let limits = FullTextLimits {
        max_results: 100,
        max_offset: 512,
        max_sources: 512,
        max_citations_per_source: 1,
        ..FullTextLimits::default()
    };
    let engine = FullTextEngine::new(limits).map_err(map_fulltext)?;
    let mut query = engine.parse(&input.text, cancel).map_err(map_fulltext)?;
    query.limit = input.limit;
    query.offset = input.offset;
    if let Some(root_id) = input.root_id {
        query.filters.root_ids = vec![root_id];
    }
    if !input.extension.is_empty() {
        query.filters.extensions = vec![input.extension.trim_start_matches('.').to_lowercase()];
    } else if input.category != "all" {
        query.filters.extensions = match input.category.as_str() {
            "documents" => ["pdf", "doc", "docx", "txt", "md", "odt", "rtf"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            "images" => ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            "audio" => ["mp3", "wav", "flac", "ogg", "m4a", "aac"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            "video" => ["mp4", "mkv", "mov", "avi", "webm"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            "code" => [
                "rs", "ts", "tsx", "js", "jsx", "py", "c", "cpp", "h", "java",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            "archives" => ["zip", "7z", "tar", "gz", "rar", "xz"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            _ => {
                return Err(AppError::new("invalid_query", "Unsupported file category."));
            }
        };
    }
    let (min, max) = match input.size.as_str() {
        "any" => (None, None),
        "small" => (None, Some(1_000_000)),
        "medium" => (Some(1_000_001), Some(100_000_000)),
        "large" => (Some(100_000_001), None),
        _ => return Err(AppError::new("invalid_query", "Unsupported size filter.")),
    };
    if let Some(min) = min {
        query.filters.min_size = Some(query.filters.min_size.map_or(min, |old| old.max(min)));
    }
    if let Some(max) = max {
        query.filters.max_size = Some(query.filters.max_size.map_or(max, |old| old.min(max)));
    }
    if query.filters.hidden.is_none() {
        query.filters.hidden = Some(false);
    }
    Ok((engine, query))
}

pub(crate) fn map_fulltext(error: FullTextError) -> AppError {
    match error {
        FullTextError::InvalidQuery(_) => AppError::new(
            "invalid_query",
            "The full-text query is invalid or exceeds limits.",
        ),
        FullTextError::InvalidConfiguration(_) => AppError::worker(),
        FullTextError::Cancelled => AppError::new("cancelled", "Search was cancelled."),
        FullTextError::Database(error) => error.into(),
    }
}

pub(crate) fn map_search(error: recalldesk_search::SearchError) -> AppError {
    use recalldesk_search::SearchError;
    match error {
        SearchError::InvalidQuery(message) => AppError::new("invalid_query", message),
        SearchError::Cancelled => AppError::new("cancelled", "Search was cancelled."),
        SearchError::Database(error) => error.into(),
        SearchError::InvalidConfiguration(_) => AppError::worker(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fuzzy_preference_is_a_fallback_without_breaking_typing_or_explicit_modes() {
        for (text, expected) in [
            ("p", None),
            ("project notes", None),
            ("project mode:prefix", None),
            ("project scope:path", None),
            ("project fuzzy:2", Some(2)),
            ("project", Some(1)),
        ] {
            let input = SearchInput {
                request_id: 1,
                generation: 0,
                mode: SearchMode::Filename,
                text: text.into(),
                category: "all".into(),
                extension: String::new(),
                size: "any".into(),
                modified: String::new(),
                root_id: None,
                sort: "relevance".into(),
                limit: 25,
                offset: 0,
                fuzzy: true,
                utc_offset_seconds: 0,
            };
            assert_eq!(
                build_query(&input, &CancellationToken::default())
                    .unwrap()
                    .fuzzy_distance,
                expected,
                "{text}"
            );
        }
    }
}
