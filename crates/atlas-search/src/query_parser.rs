//! Defensive pure-Rust user query parser and UTF-8-safe preview snippet builder
//! (spec.md Sections 9.2 & 9.3).
//!
//! Guarantees:
//! - Never fails or panics on malformed user input (unbalanced quotes, stray punctuation,
//!   colon chains, brackets, wildcards, or mixed Korean/English whitespace).
//! - Extracts inline filters (`ext:rs`, `.md`, `target:vocabulary`, `-excluded`, `"phrases"`).
//! - Builds UTF-8 character-boundary-safe preview snippets without logging user content.

use crate::SearchTarget;

/// Structured representation of a sanitized user search query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedSearchInput {
    /// Positive search terms (sanitized of Tantivy syntax metacharacters).
    pub terms: Vec<String>,
    /// Quoted exact phrase strings (sanitized).
    pub phrases: Vec<String>,
    /// Negated terms prefixed with `-` (sanitized).
    pub excluded_terms: Vec<String>,
    /// Inline lowercase file extension hints (e.g. `ext:rs`, `.md`).
    pub inline_extensions: Vec<String>,
    /// Inline target hints (e.g. `target:vocabulary`).
    pub inline_targets: Vec<SearchTarget>,
}

impl ParsedSearchInput {
    /// Returns `true` if no textual terms, phrases, or exclusions were parsed.
    #[must_use]
    pub fn has_text_criteria(&self) -> bool {
        !self.terms.is_empty() || !self.phrases.is_empty() || !self.excluded_terms.is_empty()
    }
}

/// Parses raw user search text defensively into structured terms, phrases, exclusions,
/// and inline extension/target hints.
#[must_use]
pub fn parse_user_query(raw: &str) -> ParsedSearchInput {
    let mut parsed = ParsedSearchInput::default();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return parsed;
    }

    let mut chars = trimmed.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if is_query_whitespace(ch) {
            chars.next();
            continue;
        }

        // Quoted phrase (tolerates unclosed trailing quote)
        if ch == '"' {
            chars.next();
            let mut phrase_buf = String::new();
            for next_ch in chars.by_ref() {
                if next_ch == '"' {
                    break;
                }
                phrase_buf.push(next_ch);
            }
            let cleaned = sanitize_phrase(&phrase_buf);
            if !cleaned.is_empty() {
                push_unique(&mut parsed.phrases, cleaned);
            }
            continue;
        }

        // Unquoted token
        let mut token = String::new();
        while let Some(&next_ch) = chars.peek() {
            if is_query_whitespace(next_ch) || next_ch == '"' {
                break;
            }
            token.push(next_ch);
            chars.next();
        }

        process_token(&token, &mut parsed);
    }

    parsed
}

/// Builds a UTF-8 character-boundary-safe preview snippet centered around the first
/// case-insensitive match of any term in `terms`.
#[must_use]
pub fn build_preview_snippet(text: &str, terms: &[String], max_chars: usize) -> Option<String> {
    if max_chars == 0 {
        return None;
    }

    let normalized = collapse_whitespace(text);
    if normalized.is_empty() {
        return None;
    }

    let chars: Vec<char> = normalized.chars().collect();
    let total = chars.len();
    if total <= max_chars {
        return Some(normalized);
    }

    let match_char_idx = find_first_term_char_index(&chars, terms).unwrap_or(0);
    let half = max_chars / 2;
    let start = if match_char_idx > half {
        (match_char_idx - half).min(total.saturating_sub(max_chars))
    } else {
        0
    };
    let end = (start + max_chars).min(total);

    let slice: String = chars[start..end].iter().collect();
    let mut out = String::with_capacity(slice.len() + 6);
    if start > 0 {
        out.push_str("...");
    }
    out.push_str(slice.trim());
    if end < total {
        out.push_str("...");
    }
    Some(out)
}

fn is_query_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{3000}' || ch == '\u{200B}'
}

fn is_tantivy_special(ch: char) -> bool {
    matches!(
        ch,
        '[' | ']' | '(' | ')' | '{' | '}' | ':' | '*' | '?' | '\\' | '^' | '~' | '!' | '+' | '"'
    )
}

fn sanitize_phrase(raw: &str) -> String {
    let mut buf = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_tantivy_special(ch) || is_query_whitespace(ch) {
            buf.push(' ');
        } else {
            buf.push(ch);
        }
    }
    buf.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sanitize_token_parts(raw: &str) -> Vec<String> {
    let mut buf = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_tantivy_special(ch) || is_query_whitespace(ch) {
            buf.push(' ');
        } else {
            buf.push(ch);
        }
    }
    buf.split_whitespace()
        .map(|part| part.trim_matches(|c| c == '-' || c == '.'))
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

fn process_token(token: &str, parsed: &mut ParsedSearchInput) {
    if token.is_empty() {
        return;
    }

    // Inline extension directive: `ext:rs` or `ext:.rs`
    if let Some(rest) = strip_ascii_prefix_ignore_case(token, "ext:") {
        let ext = normalize_extension_hint(rest);
        if !ext.is_empty() {
            push_unique(&mut parsed.inline_extensions, ext);
            return;
        }
    }

    // Standalone dotted extension hint: `.rs`, `.md`, `.mp3`
    if let Some(rest) = token.strip_prefix('.') {
        if !rest.is_empty() && rest.len() <= 10 && rest.chars().all(|c| c.is_ascii_alphanumeric()) {
            push_unique(&mut parsed.inline_extensions, rest.to_ascii_lowercase());
            return;
        }
    }

    // Inline target directive: `target:vocabulary`, `target:file_name`, etc.
    if let Some(rest) = strip_ascii_prefix_ignore_case(token, "target:") {
        if let Some(target) = parse_target_slug(rest) {
            if !parsed.inline_targets.contains(&target) {
                parsed.inline_targets.push(target);
            }
            return;
        }
    }

    // Negated term: `-draft`
    if let Some(rest) = token.strip_prefix('-') {
        for part in sanitize_token_parts(rest) {
            push_unique(&mut parsed.excluded_terms, part);
        }
        return;
    }

    // Standard positive term(s)
    for part in sanitize_token_parts(token) {
        push_unique(&mut parsed.terms, part);
    }
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() || !s.is_char_boundary(prefix.len()) {
        return None;
    }
    let (head, tail) = s.split_at(prefix.len());
    if head.eq_ignore_ascii_case(prefix) {
        Some(tail)
    } else {
        None
    }
}

fn normalize_extension_hint(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>();
    cleaned.to_ascii_lowercase()
}

fn parse_target_slug(raw: &str) -> Option<SearchTarget> {
    let normalized = raw
        .trim()
        .trim_matches(|c: char| is_tantivy_special(c) || c == '.')
        .to_ascii_lowercase();
    match normalized.as_str() {
        "file_name" | "filename" | "file" => Some(SearchTarget::FileName),
        "file_path" | "filepath" | "path" => Some(SearchTarget::FilePath),
        "extension" | "ext" => Some(SearchTarget::Extension),
        "file_size" | "filesize" | "size" => Some(SearchTarget::FileSize),
        "modified_date" | "modified" | "date" => Some(SearchTarget::ModifiedDate),
        "document_text" | "document" | "doc" | "content" => Some(SearchTarget::DocumentText),
        "note" | "notes" => Some(SearchTarget::Note),
        "graph_node" | "graph" | "node" => Some(SearchTarget::GraphNode),
        "tag" | "tags" => Some(SearchTarget::Tag),
        "collection" | "collections" => Some(SearchTarget::Collection),
        "vocabulary" | "vocab" | "word" => Some(SearchTarget::Vocabulary),
        _ => None,
    }
}

fn push_unique(target: &mut Vec<String>, value: String) {
    if !target.contains(&value) {
        target.push(value);
    }
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split(|c: char| is_query_whitespace(c))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn find_first_term_char_index(haystack: &[char], terms: &[String]) -> Option<usize> {
    let lower_haystack: Vec<String> = haystack
        .iter()
        .map(|c| c.to_lowercase().to_string())
        .collect();

    let mut best: Option<usize> = None;
    for term in terms {
        let needle_chars: Vec<String> = term
            .trim()
            .chars()
            .map(|c| c.to_lowercase().to_string())
            .collect();
        if needle_chars.is_empty() || needle_chars.len() > lower_haystack.len() {
            continue;
        }
        for idx in 0..=lower_haystack.len() - needle_chars.len() {
            if lower_haystack[idx..idx + needle_chars.len()] == needle_chars[..] {
                best = Some(match best {
                    Some(prev) => prev.min(idx),
                    None => idx,
                });
                break;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_terms_phrases_exclusions_extensions_and_targets() {
        let input =
            r#"  rust "local first" -cloud ext:MD .rs target:vocabulary target:file_name 한국어  "#;
        let parsed = parse_user_query(input);

        assert_eq!(parsed.terms, vec!["rust", "한국어"]);
        assert_eq!(parsed.phrases, vec!["local first"]);
        assert_eq!(parsed.excluded_terms, vec!["cloud"]);
        assert_eq!(parsed.inline_extensions, vec!["md", "rs"]);
        assert_eq!(
            parsed.inline_targets,
            vec![SearchTarget::Vocabulary, SearchTarget::FileName]
        );
        assert!(parsed.has_text_criteria());
    }

    #[test]
    fn handles_malformed_queries_and_tantivy_special_chars_without_failing() {
        let malformed = r#"  "unclosed phrase [foo]* (bar)? a:b:c \baz\  "#;
        let parsed = parse_user_query(malformed);
        assert_eq!(parsed.phrases, vec!["unclosed phrase foo bar a b c baz"]);

        let colon_chain = parse_user_query("a:b:c [foo]* (bar)? -~secret!");
        assert_eq!(colon_chain.terms, vec!["a", "b", "c", "foo", "bar"]);
        assert_eq!(colon_chain.excluded_terms, vec!["secret"]);

        let empty = parse_user_query("   \u{3000} \t\n ");
        assert!(!empty.has_text_criteria());
        assert!(empty.inline_extensions.is_empty());
        assert!(empty.inline_targets.is_empty());
    }

    #[test]
    fn builds_utf8_safe_preview_snippets_for_english_and_korean() {
        let text = "Atlas는 로컬 파일 관리자이자 개인 지식 관리 시스템(PKM)으로, 빠른 통합 검색과 2D 지식 그래프를 제공합니다.";
        let snippet = build_preview_snippet(text, &["지식".to_owned()], 20).expect("snippet");
        assert!(snippet.contains("지식"));
        assert!(snippet.starts_with("..."));
        assert!(snippet.ends_with("..."));

        let short =
            build_preview_snippet("Short note", &["note".to_owned()], 50).expect("short snippet");
        assert_eq!(short, "Short note");

        assert_eq!(build_preview_snippet("   ", &["a".to_owned()], 20), None);
        assert_eq!(build_preview_snippet("hello", &["h".to_owned()], 0), None);
    }
}
