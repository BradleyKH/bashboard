//! Reading a free-form name an agent passes to `bb` ("test db", "api server") as keywords.
//! Shared by the resolvers that map such a name to a saved connection or an open pane, so they
//! split and filter it the same way.
//!
//! A query splits on spaces and commas and lowercases. Words that say nothing about which thing
//! is meant ("the", "a") are dropped, unless nothing else is left, so a query made only of
//! filler still has something to match. Each resolver then requires every keyword to match.

/// Words that never say which thing is meant, whatever is being searched for.
const COMMON_FILLER: &[&str] = &["the", "a", "an", "in", "on", "of"];

/// The keywords of `query`. `extra_filler` holds the words that are filler for this caller only
/// ("db" is filler when searching connections but names the Database kind when searching panes).
pub fn keywords(query: &str, extra_filler: &[&str]) -> Vec<String> {
    let words: Vec<String> = query
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let is_filler = |w: &str| COMMON_FILLER.contains(&w) || extra_filler.contains(&w);
    let kept: Vec<String> = words.iter().filter(|w| !is_filler(w)).cloned().collect();
    if kept.is_empty() {
        words
    } else {
        kept
    }
}

/// Whether `word` appears in `haystack` as a substring, ignoring case.
pub fn contains_word(haystack: &str, word: &str) -> bool {
    haystack.to_lowercase().contains(&word.to_lowercase())
}

/// Whether `word` is one whole alphanumeric word of `haystack` ("orders" in "Shop-orders db",
/// not in "reorders"), ignoring case.
pub fn is_whole_word(haystack: &str, word: &str) -> bool {
    let word = word.to_lowercase();
    haystack
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|part| part == word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_spaces_and_commas_and_lowercases() {
        assert_eq!(keywords("Orders,  Staging", &[]), vec!["orders", "staging"]);
        assert_eq!(keywords("", &[]), Vec::<String>::new());
        assert_eq!(keywords(" , ", &[]), Vec::<String>::new());
    }

    #[test]
    fn drops_common_and_caller_filler() {
        assert_eq!(keywords("the test db", &["db"]), vec!["test"]);
        // Without the caller's extra word, "db" is a keyword.
        assert_eq!(keywords("the test db", &[]), vec!["test", "db"]);
    }

    #[test]
    fn keeps_filler_when_nothing_else_is_left() {
        assert_eq!(keywords("the db", &["db"]), vec!["the", "db"]);
        assert_eq!(keywords("A", &[]), vec!["a"]);
    }

    #[test]
    fn contains_word_matches_a_substring_ignoring_case() {
        assert!(contains_word("API Server", "api"));
        assert!(contains_word("API Server", "erv"));
        assert!(contains_word("api", "API"));
        assert!(!contains_word("api", "web"));
    }

    #[test]
    fn is_whole_word_needs_a_word_boundary() {
        assert!(is_whole_word("Shop-orders db", "orders"));
        assert!(is_whole_word("Shop-orders db", "ORDERS"));
        assert!(!is_whole_word("reorders", "orders"));
    }
}
