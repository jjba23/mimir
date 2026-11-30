//! Small shared text and filesystem helpers.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// Directories that never contain interesting sources (VCS, build output, dependencies).
pub const SKIP_DIRS: [&str; 17] = [
    ".git",
    "node_modules",
    "target",
    "build",
    "dist",
    "out",
    ".idea",
    ".gradle",
    ".terraform",
    "apm_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".mvn",
    ".next",
    "vendor",
    ".cache",
];

/// Largest file that is read as text.
pub const MAX_FILE: u64 = 300_000;

/// A Kotlin/Java type declaration: modifiers, keyword, name.
pub static CLASS_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?m)^[ \t]*((?:(?:public|private|protected|internal|open|abstract|sealed|data|enum|final|static|annotation|value)\s+)*)",
        r"(class|interface|object|record|enum)\s+([A-Z]\w*)"
    ))
});

/// Compile a regex literal that is known to be valid.
///
/// # Panics
/// Panics when the pattern is invalid, which is a programming error: every caller passes a string literal, and the unit
/// tests exercise each static regex.
#[must_use]
#[allow(clippy::panic)] // constant patterns only; never reachable from user input
pub fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("invalid regex {pattern:?}: {e}"))
}

/// Read a file as text; returns an empty string when it is larger than `limit` bytes or unreadable.
#[must_use]
pub fn read_limit(p: &Path, limit: u64) -> String {
    match fs::metadata(p) {
        Ok(m) if m.len() <= limit => fs::read(p)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Read a file as text with the default size limit.
#[must_use]
pub fn read(p: &Path) -> String {
    read_limit(p, MAX_FILE)
}

/// Whether a directory name is skipped while walking.
#[must_use]
pub fn skip_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name)
}

/// Every file below `root` (sorted, so results are deterministic), skipping build output and VCS directories.
#[must_use]
pub fn walk(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if !skip_dir(&name.to_string_lossy()) {
                    stack.push(path);
                }
            } else if ft.is_file() || ft.is_symlink() {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// First capture group (or the whole match when the regex has no groups) of the first match, or `default`.
#[must_use]
pub fn first(re: &Regex, text: &str, default: &str) -> String {
    re.captures(text)
        .and_then(|c| c.get(1).or_else(|| c.get(0)))
        .map_or_else(|| default.to_string(), |m| m.as_str().to_string())
}

/// The first `n` characters of `s`.
#[must_use]
pub fn prefix(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Collapse all whitespace runs into single spaces.
#[must_use]
pub fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// First sentence of `s` (split after `.`, `!` or `?` followed by whitespace), whitespace-normalised.
#[must_use]
pub fn first_sentence(s: &str) -> String {
    let flat = squash(s);
    let bytes = flat.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if matches!(b, b'.' | b'!' | b'?') && bytes.get(i + 1) == Some(&b' ') {
            return flat[..=i].to_string();
        }
    }
    flat
}

/// 1-based line number of byte offset `pos`.
#[must_use]
#[allow(clippy::naive_bytecount)] // the filter/count loop auto-vectorises; not worth another dependency
pub fn line_of(text: &str, pos: usize) -> usize {
    text.as_bytes()
        .get(..pos)
        .unwrap_or(text.as_bytes())
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

/// Entries of a counter sorted by count (descending) and then key, i.e. `Counter.most_common()`.
#[must_use]
pub fn most_common<K: Clone + Ord>(m: &BTreeMap<K, usize>) -> Vec<(K, usize)> {
    let mut v: Vec<(K, usize)> = m.iter().map(|(k, c)| (k.clone(), *c)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

/// The prefix of `text` up to byte offset `pos`, rounded down to the nearest character boundary
/// (the whole text when `pos` is past the end).
#[must_use]
pub fn head_to(text: &str, pos: usize) -> &str {
    let mut end = pos.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or_default()
}

/// Increment a counter.
pub fn bump(m: &mut BTreeMap<String, usize>, key: &str, by: usize) {
    *m.entry(key.to_string()).or_insert(0) += by;
}

/// Whether `definition` reads like an explanation rather than prose that continues a sentence.
///
/// Definitions are extracted by patterns that also match ordinary sentences ("Markdown is converted in-process",
/// "Changes are listed per release"). Those start with a finite verb, a participle or an adverb; an explanation
/// starts with an article or a noun ("A demand for payment", "The record of ...", "collection of items").
#[must_use]
pub fn looks_like_explanation(definition: &str) -> bool {
    let first = definition
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_lowercase();
    if first.is_empty() || first.ends_with("ed") || first.ends_with("ing") {
        return false;
    }
    !matches!(
        first.as_str(),
        "is" | "are"
            | "was"
            | "were"
            | "has"
            | "have"
            | "had"
            | "can"
            | "will"
            | "would"
            | "should"
            | "may"
            | "might"
            | "must"
            | "in"
            | "on"
            | "for"
            | "with"
            | "from"
            | "to"
            | "by"
            | "when"
            | "while"
            | "if"
            | "after"
            | "before"
            | "heuristic"
            | "static"
            | "optional"
            | "required"
            | "available"
            | "possible"
            | "parallel"
            | "different"
            | "same"
            | "only"
            | "not"
            | "no"
            | "very"
            | "more"
            | "less"
    )
}

/// First sentence of the KDoc/Javadoc comment directly above the declaration at byte offset `pos`
/// (annotation lines between the comment and the declaration are skipped).
pub fn kdoc_before(text: &str, pos: usize) -> String {
    static ANNOTATION: LazyLock<Regex> =
        LazyLock::new(|| re(r"\n[ \t]*@[\w.]+(\([^\n]*\))?[ \t]*$"));
    static STAR: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*\*+ ?"));
    static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[([^\]]+)\]"));
    let mut head = head_to(text, pos).trim_end();
    while let Some(m) = ANNOTATION.find(head) {
        head = head.get(..m.start()).unwrap_or_default().trim_end();
    }
    if !head.ends_with("*/") {
        return String::new();
    }
    let Some(start) = head.rfind("/**") else {
        return String::new();
    };
    let Some(inner) = head.get(start + 3..head.len() - 2) else {
        return String::new();
    };
    let body = STAR.replace_all(inner, "");
    let body = LINK.replace_all(body.trim(), "$1");
    let para = body.split("\n\n").next().unwrap_or("");
    first_sentence(para)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_sentence_splits_on_punctuation_and_space() {
        assert_eq!(first_sentence("Does a thing. More text."), "Does a thing.");
        assert_eq!(first_sentence("No terminator"), "No terminator");
        assert_eq!(first_sentence("v1.2 is fine"), "v1.2 is fine");
    }

    #[test]
    fn kdoc_skips_annotations_and_links() {
        let text = "/** Does [a] thing. More. */\n@Service\nclass A";
        assert_eq!(
            kdoc_before(text, text.find("class").unwrap()),
            "Does a thing."
        );
        assert_eq!(kdoc_before("class A", 0), "");
    }

    #[test]
    fn class_regex_captures_modifiers_keyword_and_name() {
        let c = CLASS_RE.captures("  data class Foo(val a: Int)").unwrap();
        assert_eq!((c[1].trim(), &c[2], &c[3]), ("data", "class", "Foo"));
    }

    #[test]
    fn explanations_start_with_a_noun_not_a_verb() {
        assert!(looks_like_explanation(
            "A demand for payment issued to a customer."
        ));
        assert!(looks_like_explanation(
            "The append-only record of payments."
        ));
        assert!(looks_like_explanation("collection of items to buy"));
        assert!(!looks_like_explanation(
            "listed per release, and within each release"
        ));
        assert!(!looks_like_explanation("converted in-process"));
        assert!(!looks_like_explanation("analysed in parallel processes"));
        assert!(!looks_like_explanation(
            "heuristic and static: regular expressions"
        ));
        assert!(!looks_like_explanation("are written by the generator"));
    }

    #[test]
    fn most_common_orders_by_count_then_key() {
        let mut m = BTreeMap::new();
        bump(&mut m, "b", 2);
        bump(&mut m, "a", 2);
        bump(&mut m, "c", 5);
        assert_eq!(
            most_common(&m),
            vec![
                ("c".to_string(), 5),
                ("a".to_string(), 2),
                ("b".to_string(), 2)
            ]
        );
    }

    #[test]
    fn line_of_counts_newlines() {
        assert_eq!(line_of("a\nb\nc", 4), 3);
    }
}
