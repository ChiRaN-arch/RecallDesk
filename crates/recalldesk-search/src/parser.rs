use crate::{
    error::{Result, SearchError},
    types::*,
};
use recalldesk_indexer::CancellationToken;
use time::{Date, OffsetDateTime, UtcOffset};

fn invalid(text: &'static str) -> SearchError {
    SearchError::InvalidQuery(text)
}
pub(crate) fn validate_limits(limits: &SearchLimits) -> Result<()> {
    if limits.max_query_bytes == 0
        || limits.max_query_bytes > 16_384
        || limits.max_tokens == 0
        || limits.max_tokens > 32
        || limits.max_filters > 32
        || limits.max_results == 0
        || limits.max_results > 500
        || limits.max_candidates == 0
        || limits.max_candidates > 10_000
        || limits.max_offset > 10_000
        || !(1024..=64 * 1024 * 1024).contains(&limits.max_candidate_bytes)
        || !(1000..=100_000_000).contains(&limits.max_vm_steps)
        || limits.max_fuzzy_candidates > 1000
        || limits.max_fuzzy_chars > 64
        || limits.max_fuzzy_work > 1_000_000
    {
        return Err(SearchError::InvalidConfiguration(
            "resource limits exceed hard bounds",
        ));
    }
    Ok(())
}
struct Token {
    text: String,
    quoted: bool,
    colon: Option<usize>,
}
pub fn parse_query(
    input: &str,
    context: ParseContext,
    limits: &SearchLimits,
    cancel: &CancellationToken,
) -> Result<SearchQuery> {
    validate_limits(limits)?;
    if cancel.is_cancelled() {
        return Err(SearchError::Cancelled);
    }
    if input.len() > limits.max_query_bytes {
        return Err(invalid("query is too long"));
    }
    let mut tokens = Vec::new();
    let mut text = String::new();
    let mut quoted = false;
    let mut in_quote = false;
    let mut colon = None;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if cancel.is_cancelled() {
            return Err(SearchError::Cancelled);
        }
        match c {
            '\\' if chars.peek().is_some_and(|c| matches!(c, '\\' | '"')) => {
                text.push(chars.next().ok_or(invalid("incomplete escape"))?);
            }
            '"' => {
                in_quote = !in_quote;
                quoted = true;
            }
            c if c.is_whitespace() && !in_quote => {
                if !text.is_empty() || quoted {
                    tokens.push(Token {
                        text: std::mem::take(&mut text),
                        quoted,
                        colon,
                    });
                    quoted = false;
                    colon = None;
                }
            }
            ':' if !in_quote && colon.is_none() => {
                colon = Some(text.len());
                text.push(c);
            }
            '\0' => return Err(invalid("NUL is not allowed")),
            c => text.push(c),
        }
        if tokens.len() > limits.max_tokens {
            return Err(invalid("too many tokens"));
        }
    }
    if in_quote {
        return Err(invalid("unterminated quote"));
    }
    if !text.is_empty() || quoted {
        tokens.push(Token {
            text,
            quoted,
            colon,
        });
    }
    if tokens.len() > limits.max_tokens {
        return Err(invalid("too many tokens"));
    }
    let mut query = SearchQuery {
        limit: 25.min(limits.max_results).min(limits.max_candidates),
        ..SearchQuery::default()
    };
    let mut filters = 0;
    for token in tokens {
        if token.text.is_empty() {
            return Err(invalid("empty quoted token"));
        }
        if let Some(colon) = token.colon {
            filters += 1;
            if filters > limits.max_filters {
                return Err(invalid("too many filters"));
            }
            let (key, value) = token.text.split_at(colon);
            let value = &value[1..];
            if value.is_empty() {
                return Err(invalid("empty filter value"));
            }
            match key.to_lowercase().as_str() {
                "ext" => {
                    let ext = value.trim_start_matches('.');
                    if ext.is_empty() || ext.contains(['/', '\\']) {
                        return Err(invalid("invalid extension"));
                    }
                    query.filters.extensions.push(ext.to_lowercase());
                }
                "path" => query.filters.path_terms.push(value.to_owned()),
                "root" => {
                    let id = value
                        .parse::<i64>()
                        .map_err(|_| invalid("invalid root ID"))?;
                    if id <= 0 {
                        return Err(invalid("root ID must be positive"));
                    }
                    query.filters.roots.push(id);
                }
                "hidden" => {
                    query.filters.hidden = Some(match value {
                        "true" => true,
                        "false" => false,
                        _ => return Err(invalid("hidden must be true or false")),
                    })
                }
                "size" => size_filter(value, &mut query)?,
                "modified" | "created" => {
                    let (from, until) = date_filter(value, context)?;
                    let (a, b) = if key.eq_ignore_ascii_case("created") {
                        (
                            &mut query.filters.created_from,
                            &mut query.filters.created_until,
                        )
                    } else {
                        (
                            &mut query.filters.modified_from,
                            &mut query.filters.modified_until,
                        )
                    };
                    if let Some(from) = from {
                        *a = Some(a.map_or(from, |old| old.max(from)));
                    }
                    if let Some(until) = until {
                        *b = Some(b.map_or(until, |old| old.min(until)));
                    }
                }
                "mode" => {
                    query.mode = match value {
                        "auto" => MatchMode::Auto,
                        "exact" => MatchMode::Exact,
                        "stem" => MatchMode::Stem,
                        "prefix" => MatchMode::Prefix,
                        "substring" => MatchMode::Substring,
                        "tokens" => MatchMode::AllTokens,
                        "phrase" => MatchMode::Phrase,
                        "fuzzy" => MatchMode::Fuzzy,
                        _ => return Err(invalid("unknown matching mode")),
                    }
                }
                "scope" => {
                    query.scope = match value {
                        "filename" => SearchScope::Filename,
                        "path" => SearchScope::Path,
                        "both" => SearchScope::FilenameOrPath,
                        _ => return Err(invalid("unknown scope")),
                    }
                }
                "case" => {
                    query.case_sensitive = match value {
                        "sensitive" => true,
                        "insensitive" => false,
                        _ => return Err(invalid("unknown case setting")),
                    }
                }
                "fuzzy" => {
                    let distance = value
                        .parse::<usize>()
                        .map_err(|_| invalid("invalid fuzzy distance"))?;
                    if !(1..=2).contains(&distance) {
                        return Err(invalid("fuzzy distance must be 1 or 2"));
                    }
                    query.fuzzy_distance = Some(distance);
                }
                "sort" => {
                    let name = if let Some(name) = value.strip_prefix('-') {
                        query.descending = true;
                        name
                    } else {
                        query.descending = false;
                        value
                    };
                    query.sort = match name {
                        "relevance" => SortMode::Relevance,
                        "name" => SortMode::Filename,
                        "size" => SortMode::Size,
                        "modified" => SortMode::Modified,
                        "created" => SortMode::Created,
                        "path" => SortMode::Path,
                        _ => return Err(invalid("unknown sort")),
                    };
                }
                "limit" => {
                    query.limit = value.parse().map_err(|_| invalid("invalid result limit"))?
                }
                "offset" => query.offset = value.parse().map_err(|_| invalid("invalid offset"))?,
                _ => return Err(invalid("unknown operator; quote literal colon text")),
            }
        } else {
            query.terms.push(Term {
                text: token.text,
                quoted: token.quoted,
            });
        }
    }
    validate_query(&query, limits)?;
    Ok(query)
}

pub(crate) fn validate_query(query: &SearchQuery, limits: &SearchLimits) -> Result<()> {
    validate_limits(limits)?;
    let filters = &query.filters;
    if query.mode == MatchMode::Stem && query.scope == SearchScope::Path {
        return Err(invalid("stem matching requires filename scope"));
    }
    if query.terms.len() > limits.max_tokens
        || filters.roots.len() > 32
        || filters.extensions.len() > 32
        || filters.path_terms.len() > 32
        || filters.roots.iter().any(|id| *id <= 0)
    {
        return Err(invalid("invalid filter or token count"));
    }
    if query
        .terms
        .iter()
        .map(|term| term.text.as_str())
        .chain(
            filters
                .path_terms
                .iter()
                .chain(&filters.extensions)
                .map(String::as_str),
        )
        .any(|text| text.is_empty() || text.len() > 4096 || text.contains('\0'))
    {
        return Err(invalid("invalid search term or filter text"));
    }
    if filters.extensions.iter().any(|extension| {
        extension.trim_start_matches('.').is_empty() || extension.contains(['/', '\\'])
    }) {
        return Err(invalid("invalid extension"));
    }
    let count = filters.extensions.len()
        + filters.path_terms.len()
        + filters.roots.len()
        + usize::from(filters.min_size.is_some())
        + usize::from(filters.max_size.is_some())
        + usize::from(filters.hidden.is_some())
        + usize::from(filters.created_from.is_some())
        + usize::from(filters.created_until.is_some())
        + usize::from(filters.modified_from.is_some())
        + usize::from(filters.modified_until.is_some());
    let text_size = query.terms.iter().map(|t| t.text.len()).sum::<usize>()
        + query.terms.len().saturating_sub(1)
        + filters
            .path_terms
            .iter()
            .chain(&filters.extensions)
            .map(String::len)
            .sum::<usize>();
    if query.limit == 0
        || query.limit > limits.max_results
        || query.offset > limits.max_offset
        || query.offset.saturating_add(query.limit) > limits.max_candidates
        || query.terms.len() > limits.max_tokens
        || count > limits.max_filters
        || text_size > limits.max_query_bytes
        || query
            .terms
            .iter()
            .any(|t| t.text.is_empty() || t.text.contains('\0'))
    {
        return Err(invalid("query exceeds limits"));
    }
    if filters
        .min_size
        .zip(filters.max_size)
        .is_some_and(|(a, b)| a > b)
        || filters
            .created_from
            .zip(filters.created_until)
            .is_some_and(|(a, b)| a >= b)
        || filters
            .modified_from
            .zip(filters.modified_until)
            .is_some_and(|(a, b)| a >= b)
    {
        return Err(invalid("filter range is empty"));
    }
    if filters
        .min_size
        .into_iter()
        .chain(filters.max_size)
        .any(|v| v > i64::MAX as u64)
    {
        return Err(invalid("size exceeds metadata integer range"));
    }
    if query.fuzzy_distance.is_some_and(|d| !(1..=2).contains(&d)) {
        return Err(invalid("fuzzy distance must be 1 or 2"));
    }
    if query.fuzzy_distance.is_some() || query.mode == MatchMode::Fuzzy {
        if !matches!(query.mode, MatchMode::Auto | MatchMode::Fuzzy) {
            return Err(invalid("fuzzy fallback requires auto or fuzzy mode"));
        }
        if query.scope == SearchScope::Path {
            return Err(invalid("fuzzy search is only supported for filenames"));
        }
        if query.terms.len() != 1
            || query.terms[0].quoted
            || !(3..=limits.max_fuzzy_chars).contains(&query.terms[0].text.chars().count())
            || limits.max_fuzzy_candidates == 0
        {
            return Err(invalid(
                "fuzzy search requires one unquoted token of 3 to 64 characters",
            ));
        }
    }
    Ok(())
}
fn size_filter(value: &str, query: &mut SearchQuery) -> Result<()> {
    let (operator, number) = if let Some(v) = value.strip_prefix(">=") {
        (">=", v)
    } else if let Some(v) = value.strip_prefix("<=") {
        ("<=", v)
    } else if let Some(v) = value.strip_prefix('>') {
        (">", v)
    } else if let Some(v) = value.strip_prefix('<') {
        ("<", v)
    } else {
        ("=", value.strip_prefix('=').unwrap_or(value))
    };
    let split = number
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(number.len());
    let n = number[..split]
        .parse::<u64>()
        .map_err(|_| invalid("invalid size integer"))?;
    let unit = match number[split..].to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "KB" => 1000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        "KIB" => 1024,
        "MIB" => 1024 * 1024,
        "GIB" => 1024 * 1024 * 1024,
        _ => return Err(invalid("unknown size unit")),
    };
    let n = n.checked_mul(unit).ok_or(invalid("size overflow"))?;
    let (min, max) = match operator {
        ">" => (
            Some(n.checked_add(1).ok_or(invalid("size overflow"))?),
            None,
        ),
        ">=" => (Some(n), None),
        "<" => (
            None,
            Some(n.checked_sub(1).ok_or(invalid("empty size range"))?),
        ),
        "<=" => (None, Some(n)),
        _ => (Some(n), Some(n)),
    };
    if let Some(n) = min {
        query.filters.min_size = Some(query.filters.min_size.map_or(n, |old| old.max(n)));
    }
    if let Some(n) = max {
        query.filters.max_size = Some(query.filters.max_size.map_or(n, |old| old.min(n)));
    }
    Ok(())
}
fn date_filter(value: &str, context: ParseContext) -> Result<(Option<i64>, Option<i64>)> {
    let offset = UtcOffset::from_whole_seconds(context.utc_offset_seconds)
        .map_err(|_| invalid("invalid UTC offset"))?;
    let (operator, date) = if let Some(v) = value.strip_prefix(">=") {
        (">=", v)
    } else if let Some(v) = value.strip_prefix('<') {
        ("<", v)
    } else {
        ("day", value)
    };
    let date = if date == "today" {
        OffsetDateTime::from_unix_timestamp(context.reference_unix_seconds)
            .map_err(|_| invalid("invalid reference time"))?
            .checked_to_offset(offset)
            .ok_or(invalid(
                "reference date exceeds supported range at this offset",
            ))?
            .date()
    } else {
        let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
            .map_err(|_| invalid("date format unavailable"))?;
        Date::parse(date, &format).map_err(|_| invalid("date must be YYYY-MM-DD or today"))?
    };
    let start = date
        .with_hms(0, 0, 0)
        .map_err(|_| invalid("invalid date"))?
        .assume_offset(offset)
        .unix_timestamp();
    match operator {
        ">=" => Ok((Some(start), None)),
        "<" => Ok((None, Some(start))),
        _ => {
            let end = date
                .next_day()
                .ok_or(invalid("date overflow"))?
                .with_hms(0, 0, 0)
                .map_err(|_| invalid("date overflow"))?
                .assume_offset(offset)
                .unix_timestamp();
            Ok((Some(start), Some(end)))
        }
    }
}
