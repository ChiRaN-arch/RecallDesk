use crate::types::*;
use recalldesk_database::{ContentQueryPart, ContentSearchFilters};
use recalldesk_indexer::CancellationToken;

struct Token {
    text: String,
    quoted: bool,
}

fn invalid(message: &'static str) -> FullTextError {
    FullTextError::InvalidQuery(message)
}

pub(crate) fn validate_limits(limits: &FullTextLimits) -> Result<()> {
    if limits.max_query_bytes == 0
        || limits.max_query_bytes > 16_384
        || limits.max_parts == 0
        || limits.max_parts > 32
        || limits.max_filters > 32
        || limits.max_results == 0
        || limits.max_results > 100
        || limits.max_offset > 5_000
        || limits.max_sources == 0
        || limits.max_sources > 5000
        || limits.max_citations_per_source == 0
        || limits.max_citations_per_source > 5
        || !(32..=1024).contains(&limits.max_snippet_bytes)
        || !(1000..=100_000_000).contains(&limits.max_vm_steps)
    {
        return Err(FullTextError::InvalidConfiguration(
            "resource limits exceed hard bounds",
        ));
    }
    Ok(())
}

fn lex(input: &str, cancel: &CancellationToken) -> Result<Vec<Token>> {
    let mut chars = input.chars().peekable();
    let mut tokens = Vec::new();
    while let Some(c) = chars.next() {
        if cancel.is_cancelled() {
            return Err(FullTextError::Cancelled);
        }
        if c.is_whitespace() {
            continue;
        }
        if c == '"' {
            let mut text = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == '"' {
                    closed = true;
                    break;
                }
                if c == '\\' && chars.peek().is_some_and(|next| matches!(next, '"' | '\\')) {
                    text.push(chars.next().ok_or(invalid("incomplete escape"))?);
                } else {
                    text.push(c);
                }
            }
            if !closed {
                return Err(invalid("unterminated phrase"));
            }
            if chars.peek().is_some_and(|next| !next.is_whitespace()) {
                return Err(invalid("phrase must be separated by whitespace"));
            }
            tokens.push(Token { text, quoted: true });
        } else {
            let mut text = String::from(c);
            while let Some(next) = chars.peek().copied() {
                if next.is_whitespace() {
                    break;
                }
                if next == '"' {
                    return Err(invalid("quote must begin a phrase"));
                }
                let next = chars.next().ok_or(invalid("incomplete token"))?;
                if next == '\\'
                    && chars
                        .peek()
                        .is_some_and(|escaped| matches!(escaped, '"' | '\\'))
                {
                    text.push(chars.next().ok_or(invalid("incomplete escape"))?);
                } else {
                    text.push(next);
                }
            }
            tokens.push(Token {
                text,
                quoted: false,
            });
        }
    }
    Ok(tokens)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            c as u32,
            0x0300..=0x036f
                | 0x1ab0..=0x1aff
                | 0x1dc0..=0x1dff
                | 0x20d0..=0x20ff
                | 0xfe20..=0xfe2f
        )
}

fn add_terms(text: &str, parts: &mut Vec<ContentQueryPart>) {
    let mut term = String::new();
    for c in text.chars() {
        if is_word_char(c) {
            term.push(c);
        } else if !term.is_empty() {
            parts.push(ContentQueryPart::Term(std::mem::take(&mut term)));
        }
    }
    if !term.is_empty() {
        parts.push(ContentQueryPart::Term(term));
    }
}

fn parse_size(value: &str) -> Result<u64> {
    let split = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    if split == 0 {
        return Err(invalid("invalid size filter"));
    }
    let number = value[..split]
        .parse::<u64>()
        .map_err(|_| invalid("invalid size filter"))?;
    let multiplier = match value[split..].to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        _ => return Err(invalid("unsupported size unit")),
    };
    let bytes = number
        .checked_mul(multiplier)
        .ok_or(invalid("size filter overflows"))?;
    if bytes > i64::MAX as u64 {
        return Err(invalid("size filter exceeds database range"));
    }
    Ok(bytes)
}

fn parse_size_filter(value: &str, filters: &mut ContentSearchFilters) -> Result<()> {
    let (operator, number) = if let Some(value) = value.strip_prefix(">=") {
        (">=", value)
    } else if let Some(value) = value.strip_prefix("<=") {
        ("<=", value)
    } else if let Some(value) = value.strip_prefix('>') {
        (">", value)
    } else if let Some(value) = value.strip_prefix('<') {
        ("<", value)
    } else if let Some(value) = value.strip_prefix('=') {
        ("=", value)
    } else {
        ("=", value)
    };
    let bytes = parse_size(number)?;
    match operator {
        ">" => {
            filters.min_size = Some(filters.min_size.map_or(bytes.saturating_add(1), |old| {
                old.max(bytes.saturating_add(1))
            }));
        }
        ">=" => filters.min_size = Some(filters.min_size.map_or(bytes, |old| old.max(bytes))),
        "<" => {
            let max = bytes.checked_sub(1).ok_or(invalid("size is below zero"))?;
            filters.max_size = Some(filters.max_size.map_or(max, |old| old.min(max)));
        }
        "<=" => filters.max_size = Some(filters.max_size.map_or(bytes, |old| old.min(bytes))),
        "=" => {
            filters.min_size = Some(filters.min_size.map_or(bytes, |old| old.max(bytes)));
            filters.max_size = Some(filters.max_size.map_or(bytes, |old| old.min(bytes)));
        }
        _ => return Err(invalid("invalid size operator")),
    }
    if filters
        .min_size
        .zip(filters.max_size)
        .is_some_and(|(min, max)| min > max)
    {
        return Err(invalid("contradictory size filters"));
    }
    Ok(())
}

pub fn parse_query(
    input: &str,
    limits: &FullTextLimits,
    cancel: &CancellationToken,
) -> Result<FullTextQuery> {
    validate_limits(limits)?;
    if cancel.is_cancelled() {
        return Err(FullTextError::Cancelled);
    }
    if input.len() > limits.max_query_bytes {
        return Err(invalid("query is too long"));
    }
    if input
        .chars()
        .any(|c| c == '\0' || (c.is_control() && !c.is_whitespace()))
    {
        return Err(invalid("control characters are not allowed"));
    }

    let mut query = FullTextQuery {
        parts: Vec::new(),
        filters: ContentSearchFilters::default(),
        limit: limits.max_results.min(50),
        offset: 0,
    };
    let mut filter_count = 0usize;
    for token in lex(input, cancel)? {
        if token.text.is_empty() {
            return Err(invalid("empty phrase"));
        }
        if token.quoted {
            if !token.text.chars().any(is_word_char) {
                return Err(invalid("phrase contains no searchable terms"));
            }
            query.parts.push(ContentQueryPart::Phrase(token.text));
            continue;
        }
        if let Some((key, value)) = token.text.split_once(':') {
            filter_count += 1;
            if filter_count > limits.max_filters {
                return Err(invalid("too many filters"));
            }
            if value.is_empty() {
                return Err(invalid("empty filter value"));
            }
            match key.to_ascii_lowercase().as_str() {
                "root" => {
                    let id = value
                        .parse::<i64>()
                        .map_err(|_| invalid("invalid root ID"))?;
                    if id <= 0 {
                        return Err(invalid("root ID must be positive"));
                    }
                    query.filters.root_ids.push(id);
                }
                "ext" => {
                    let extension = value.trim_start_matches('.');
                    if extension.is_empty()
                        || extension.len() > 255
                        || extension
                            .chars()
                            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
                    {
                        return Err(invalid("invalid extension"));
                    }
                    query.filters.extensions.push(extension.to_lowercase());
                }
                "state" => {
                    let state = match value {
                        "completed" => recalldesk_database::ContentState::Completed,
                        "partial" => recalldesk_database::ContentState::Partial,
                        _ => return Err(invalid("state must be completed or partial")),
                    };
                    if query.filters.state.is_some_and(|old| old != state) {
                        return Err(invalid("contradictory extraction states"));
                    }
                    query.filters.state = Some(state);
                }
                "hidden" => {
                    let hidden = match value {
                        "true" => true,
                        "false" => false,
                        _ => return Err(invalid("hidden must be true or false")),
                    };
                    if query.filters.hidden.is_some_and(|old| old != hidden) {
                        return Err(invalid("contradictory hidden filters"));
                    }
                    query.filters.hidden = Some(hidden);
                }
                "size" => parse_size_filter(value, &mut query.filters)?,
                "limit" => {
                    query.limit = value
                        .parse::<usize>()
                        .map_err(|_| invalid("invalid result limit"))?;
                }
                "offset" => {
                    query.offset = value
                        .parse::<usize>()
                        .map_err(|_| invalid("invalid result offset"))?;
                }
                _ => return Err(invalid("unknown filter; quote literal colon text")),
            }
            continue;
        }
        add_terms(&token.text, &mut query.parts);
        if query.parts.len() > limits.max_parts {
            return Err(invalid("too many terms or phrases"));
        }
    }
    if query.parts.len() > limits.max_parts {
        return Err(invalid("too many terms or phrases"));
    }
    if query.parts.is_empty() {
        return Err(invalid("query has no searchable terms"));
    }
    query.filters.root_ids.sort_unstable();
    query.filters.root_ids.dedup();
    query.filters.extensions.sort_unstable();
    query.filters.extensions.dedup();
    validate_query(&query, limits)?;
    Ok(query)
}

pub(crate) fn validate_query(query: &FullTextQuery, limits: &FullTextLimits) -> Result<()> {
    validate_limits(limits)?;
    if query.parts.len() > limits.max_parts
        || query.limit == 0
        || query.limit > limits.max_results
        || query.offset > limits.max_offset
        || query.offset > limits.max_sources
        || query.filters.root_ids.len() > 32
        || query.filters.root_ids.iter().any(|id| *id <= 0)
        || query.filters.extensions.len() > 32
        || query.filters.extensions.iter().any(|ext| {
            ext.is_empty()
                || ext.len() > 255
                || ext
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        })
        || query
            .filters
            .min_size
            .zip(query.filters.max_size)
            .is_some_and(|(min, max)| min > max)
    {
        return Err(invalid("query exceeds configured limits"));
    }
    Ok(())
}
