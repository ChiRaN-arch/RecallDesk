use crate::types::*;
use recalldesk_database::Candidate;
use recalldesk_indexer::CancellationToken;

fn normalize(text: &str, sensitive: bool) -> String {
    if sensitive {
        text.to_owned()
    } else {
        text.to_lowercase()
    }
}
fn stem(name: &str) -> &str {
    name.rsplit_once('.')
        .filter(|(before, _)| !before.is_empty())
        .map_or(name, |(before, _)| before)
}
pub(crate) struct PreparedQuery<'a> {
    query: &'a SearchQuery,
    terms: Vec<String>,
    text: String,
    path_terms: Vec<String>,
}
impl<'a> PreparedQuery<'a> {
    pub(crate) fn new(query: &'a SearchQuery) -> Self {
        let terms: Vec<_> = query
            .terms
            .iter()
            .map(|t| normalize(&t.text, query.case_sensitive))
            .collect();
        let text = terms.join(" ");
        let path_terms = query
            .filters
            .path_terms
            .iter()
            .map(|t| normalize(t, query.case_sensitive))
            .collect();
        Self {
            query,
            terms,
            text,
            path_terms,
        }
    }
}
pub(crate) fn classify(
    candidate: &Candidate,
    prepared: &PreparedQuery<'_>,
    limits: &SearchLimits,
    work: &mut usize,
    cancel: &CancellationToken,
) -> (Option<(MatchCategory, u16, &'static str)>, bool) {
    let query = prepared.query;
    let name = if query.case_sensitive {
        &candidate.display_filename
    } else {
        &candidate.search_filename
    };
    let parent = std::path::Path::new(&candidate.display_path)
        .parent()
        .unwrap_or_else(|| std::path::Path::new(""));
    let path = if query.scope != SearchScope::Filename || !prepared.path_terms.is_empty() {
        normalize(&parent.to_string_lossy(), query.case_sensitive)
    } else {
        String::new()
    };
    if !prepared.path_terms.iter().all(|t| path.contains(t)) {
        return (None, false);
    }
    if query.terms.is_empty() {
        return (
            Some((MatchCategory::Metadata, 0, "metadata filters")),
            false,
        );
    }
    let terms = &prepared.terms;
    let text = &prepared.text;
    let name_enabled = query.scope != SearchScope::Path;
    let path_enabled = query.scope != SearchScope::Filename;
    if name_enabled {
        let exact = name == text;
        let stem_exact = stem(name) == text;
        let prefix = name.starts_with(text);
        let phrase = name.contains(text);
        let all = terms.iter().all(|term| name.contains(term));
        let accepted = match query.mode {
            MatchMode::Exact => exact,
            MatchMode::Stem => stem_exact,
            MatchMode::Prefix => prefix,
            MatchMode::Phrase | MatchMode::Substring => phrase,
            MatchMode::AllTokens => all,
            MatchMode::Auto | MatchMode::Fuzzy => all,
        };
        if accepted {
            let (category, score, explanation) = if exact {
                (MatchCategory::ExactFilename, 800, "exact filename")
            } else if stem_exact {
                (MatchCategory::ExactStem, 700, "exact filename stem")
            } else if prefix {
                (MatchCategory::Prefix, 600, "filename prefix")
            } else if terms.len() == 1
                && !query.terms[0].quoted
                && name
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|word| word == text)
            {
                (MatchCategory::CompleteWord, 500, "complete filename word")
            } else if terms.len() > 1 {
                (MatchCategory::MultipleTokens, 400, "all filename tokens")
            } else {
                (
                    MatchCategory::Substring,
                    300,
                    "literal filename substring or phrase",
                )
            };
            return (Some((category, score, explanation)), false);
        }
    }
    let path_matches = match query.mode {
        MatchMode::Exact => path == *text,
        MatchMode::Prefix => path.starts_with(text),
        MatchMode::Phrase | MatchMode::Substring => path.contains(text),
        MatchMode::Stem => false,
        _ => terms.iter().all(|term| path.contains(term)),
    };
    if path_enabled && path_matches {
        return (
            Some((MatchCategory::Path, 200, "directory path match")),
            false,
        );
    }
    if name_enabled && (query.fuzzy_distance.is_some() || query.mode == MatchMode::Fuzzy) {
        let distance = query.fuzzy_distance.unwrap_or(1);
        for target in [stem(name), name.as_str()] {
            if target.chars().count() > limits.max_fuzzy_chars + distance {
                continue;
            }
            match edit_distance(text, target, distance, work, limits.max_fuzzy_work, cancel) {
                Distance::Matched(d) => {
                    return (
                        Some((
                            MatchCategory::Fuzzy,
                            100 - d as u16,
                            "bounded edit distance",
                        )),
                        false,
                    );
                }
                Distance::Limited => return (None, true),
                Distance::NoMatch => {}
            }
        }
    }
    (None, false)
}
enum Distance {
    Matched(usize),
    NoMatch,
    Limited,
}
fn edit_distance(
    a: &str,
    b: &str,
    max: usize,
    work: &mut usize,
    budget: usize,
    cancel: &CancellationToken,
) -> Distance {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return Distance::NoMatch;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, letter) in a.iter().enumerate() {
        if cancel.is_cancelled() {
            return Distance::Limited;
        }
        current.fill(max + 1);
        current[0] = i + 1;
        let start = (i + 1).saturating_sub(max).max(1);
        let end = (i + 1 + max).min(b.len());
        for j in start..=end {
            if *work >= budget {
                return Distance::Limited;
            }
            *work += 1;
            current[j] = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + usize::from(*letter != b[j - 1]));
        }
        if current.iter().copied().min().unwrap_or(max + 1) > max {
            return Distance::NoMatch;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    if previous[b.len()] <= max {
        Distance::Matched(previous[b.len()])
    } else {
        Distance::NoMatch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_distance_handles_insert_delete_substitute_and_unicode() {
        for (a, b, limit, expected) in [
            ("kitten", "sitten", 1, 1),
            ("kitten", "kitten", 2, 0),
            ("assignment", "assigment", 1, 1),
            ("abc", "acb", 2, 2),
            ("資料", "資科", 1, 1),
            ("école", "écol", 1, 1),
            ("abc", "xabcd", 2, 2),
        ] {
            for (a, b) in [(a, b), (b, a)] {
                let mut work = 0;
                assert!(
                    matches!(edit_distance(a,b,limit,&mut work,1000,&CancellationToken::default()),Distance::Matched(actual) if actual==expected),
                    "{a} {b}"
                );
            }
        }
        let mut work = 0;
        assert!(matches!(
            edit_distance(
                "kitten",
                "sitting",
                2,
                &mut work,
                1000,
                &CancellationToken::default()
            ),
            Distance::NoMatch
        ));
    }
    #[test]
    fn edit_work_and_cancellation_stop_matching() {
        let mut work = 0;
        let token = CancellationToken::default();
        assert!(matches!(
            edit_distance("assignment", "assigment", 2, &mut work, 0, &token),
            Distance::Limited
        ));
        token.cancel();
        assert!(matches!(
            edit_distance("abc", "abc", 1, &mut work, 1000, &token),
            Distance::Limited
        ));
    }
}
