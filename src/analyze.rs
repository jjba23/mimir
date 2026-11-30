//! Static analysis of one project directory. Port of `mimir/analyze.py`; heuristic, never executes project code.
//!
//! [`analyze_project`] walks the tree once, reading every interesting file a single time, and then runs the deeper
//! extractors from [`crate::deep`] and [`crate::lisp`]. Everything specific to this module is split into small pure
//! helpers that work on already-read data so they can be unit-tested in isolation.
//!
//! Suffix checks such as `rel.ends_with(".MD")` deliberately stay case-sensitive: they mirror the exact
//! `str.endswith` semantics of the Python original (which lists `.md` and `.MD` explicitly), so the lint that
//! suggests `eq_ignore_ascii_case` would change the generated output.
#![allow(clippy::case_sensitive_file_extension_comparisons)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use aho_corasick::{AhoCorasick, MatchKind};
use rayon::prelude::*;
use regex::Regex;

use crate::deep;
use crate::docs;
use crate::lisp;
use crate::model::{
    ArchInput, Architecture, ClassInfo, ConfigKey, Decision, DefinedTerm, Dependency, DocsSummary,
    Edge, Endpoint, External, Glossary, JvmDetails, LispFile, Meta, Module, OrgNote, Project,
    Runtime, Symbol, TermStat, Terms, Todo,
};
use crate::rust;
use crate::textutil::{self, CLASS_RE, MAX_FILE, first, kdoc_before, line_of, prefix, re, squash};

/// File suffix -> language name.
pub const CODE_EXT: &[(&str, &str)] = &[
    (".kt", "Kotlin"),
    (".java", "Java"),
    (".py", "Python"),
    (".js", "JavaScript"),
    (".ts", "TypeScript"),
    (".tsx", "TypeScript"),
    (".jsx", "JavaScript"),
    (".go", "Go"),
    (".tf", "Terraform"),
    (".sh", "Shell"),
    (".scala", "Scala"),
    (".cs", "C#"),
    (".rb", "Ruby"),
    (".rs", "Rust"),
    (".sql", "SQL"),
    (".yml", "YAML"),
    (".yaml", "YAML"),
    (".json", "JSON"),
    (".md", "Markdown"),
    (".MD", "Markdown"),
    (".html", "HTML"),
    (".css", "CSS"),
    (".avsc", "Avro"),
    (".xml", "XML"),
    (".bicep", "Bicep"),
    (".groovy", "Groovy"),
    (".clj", "Clojure"),
    (".el", "Emacs Lisp"),
    (".scm", "Scheme"),
    (".lisp", "Common Lisp"),
    (".org", "Org"),
    (".texi", "Texinfo"),
    (".nix", "Nix"),
];
/// Languages whose lines are not counted as code (unless the file is YAML/Org, see [`counts_loc`]).
pub const LANG_NOT_CODE: &[&str] = &[
    "YAML", "JSON", "Markdown", "XML", "HTML", "CSS", "Org", "Texinfo",
];
/// Suffixes of files that are kept as text for the later extractors.
pub const TEXT_EXT: &[&str] = &[
    ".yml",
    ".yaml",
    ".md",
    ".MD",
    ".xml",
    ".properties",
    ".tf",
    ".gradle",
    ".kts",
    ".json",
    ".toml",
    ".txt",
    ".org",
    ".scm",
    ".el",
    ".nix",
    ".texi",
];
/// At most this many text files are kept per project.
const MAX_TEXT_FILES: usize = 2500;
/// Files this large or larger are not line-counted.
const MAX_LOC_FILE: u64 = 1_500_000;
const MAX_TODOS: usize = 40;

/// Words that carry no domain meaning in class names.
pub const STOP_TERMS: &[&str] = &[
    "service",
    "handler",
    "controller",
    "repository",
    "config",
    "configuration",
    "mapper",
    "impl",
    "test",
    "tests",
    "it",
    "util",
    "utility",
    "utils",
    "factory",
    "builder",
    "exception",
    "error",
    "request",
    "response",
    "dto",
    "entity",
    "model",
    "listener",
    "converter",
    "filter",
    "interceptor",
    "application",
    "abstract",
    "base",
    "default",
    "properties",
    "provider",
    "manager",
    "helper",
    "rule",
    "validator",
    "validation",
    "result",
    "type",
    "types",
    "info",
    "data",
    "list",
    "map",
    "set",
    "get",
    "to",
    "of",
    "and",
    "for",
    "by",
    "with",
    "the",
    "is",
    "in",
    "on",
    "from",
    "new",
    "update",
    "create",
    "delete",
    "read",
    "kt",
    "java",
    "spec",
    "mock",
    "fake",
    "stub",
    "client",
    "api",
    "kafka",
    "mongo",
    "spring",
    "string",
    "object",
    "id",
    "ids",
    "deserializer",
    "serializer",
    "scheduler",
    "job",
    "event",
    "events",
    "message",
    "messages",
    "processor",
];

/// Dependency name fragment -> label shown as a notable technology.
pub const NOTABLE_DEPS: &[(&str, &str)] = &[
    ("spring-boot-starter-web", "Spring MVC"),
    ("spring-boot-starter-webflux", "Spring WebFlux"),
    ("spring-boot-starter-data-mongodb", "Spring Data MongoDB"),
    ("spring-kafka", "Spring Kafka"),
    ("kafka-clients", "Kafka client"),
    ("kafka-avro-serializer", "Confluent Avro"),
    ("avro", "Apache Avro"),
    ("flamingock", "Flamingock"),
    ("mongock", "Mongock"),
    ("springdoc", "OpenAPI (springdoc)"),
    ("openapi-generator", "OpenAPI Generator"),
    ("spring-boot-starter-security", "Spring Security"),
    ("spring-boot-starter-actuator", "Actuator"),
    ("micrometer", "Micrometer metrics"),
    ("spring-boot-starter-validation", "Bean Validation"),
    ("testcontainers", "Testcontainers"),
    ("kotlin-stdlib", "Kotlin"),
    ("jackson", "Jackson"),
    ("azure", "Azure SDK"),
    ("opentelemetry", "OpenTelemetry"),
    ("detekt", "Detekt"),
    ("ktlint", "ktlint"),
    ("sonar", "SonarQube"),
    ("dependency-check", "OWASP Dependency-Check"),
    ("mockk", "MockK"),
    ("junit", "JUnit"),
    ("cucumber", "Cucumber"),
    ("rest-assured", "REST Assured"),
    ("playwright", "Playwright"),
    ("selenium", "Selenium"),
    ("react", "React"),
    ("vue", "Vue"),
    ("angular", "Angular"),
    ("redis", "Redis"),
    ("postgres", "PostgreSQL"),
    ("oracle", "Oracle"),
    ("resilience4j", "Resilience4j"),
    ("tokio", "Tokio"),
    ("axum", "Axum"),
    ("actix-web", "Actix Web"),
    ("rocket", "Rocket"),
    ("warp", "Warp"),
    ("serde", "Serde"),
    ("clap", "Clap"),
    ("thiserror", "thiserror"),
    ("reqwest", "Reqwest"),
    ("sqlx", "SQLx"),
    ("diesel", "Diesel"),
    ("sea-orm", "SeaORM"),
    ("rayon", "Rayon"),
    ("tracing", "Tracing"),
    ("tower", "Tower"),
    ("hyper", "Hyper"),
    ("tonic", "Tonic (gRPC)"),
    ("uuid", "uuid"),
    ("chrono", "Chrono"),
    ("polars", "Polars"),
    ("arrow", "Apache Arrow"),
    ("criterion", "Criterion"),
    ("proptest", "proptest"),
];

/// Class-name suffixes that decide the architectural layer, checked in order.
pub const LAYER_SUFFIX: [(&str, &[&str]); 6] = [
    (
        "entry",
        &[
            "Controller",
            "Handler",
            "Resource",
            "Endpoint",
            "Listener",
            "Consumer",
            "Scheduler",
            "Job",
        ],
    ),
    ("service", &["Service", "Facade", "UseCase", "Processor"]),
    ("rules", &["Rule", "Validator", "Policy", "Check"]),
    ("mapping", &["Mapper", "Converter", "Transformer"]),
    ("persistence", &["Repository", "Dao", "Store"]),
    ("config", &["Config", "Configuration", "Properties"]),
];

// ---------------------------------------------------------------------------------------------------------------------
// Small utilities
// ---------------------------------------------------------------------------------------------------------------------

/// Counter that remembers first-insertion order, so `most_common` breaks ties like Python's `Counter` does.
#[derive(Debug, Default, Clone)]
struct Counter {
    items: Vec<(String, usize)>,
    index: BTreeMap<String, usize>,
}

impl Counter {
    fn add(&mut self, key: &str, n: usize) {
        if let Some(item) = self.index.get(key).and_then(|&i| self.items.get_mut(i)) {
            item.1 += n;
        } else {
            self.index.insert(key.to_string(), self.items.len());
            self.items.push((key.to_string(), n));
        }
    }

    fn total(&self) -> usize {
        self.items.iter().map(|(_, n)| n).sum()
    }

    /// Entries by descending count; ties keep insertion order.
    fn most_common(&self) -> Vec<(String, usize)> {
        let mut v = self.items.clone();
        v.sort_by_key(|a| std::cmp::Reverse(a.1));
        v
    }
}

/// Python's `Path.suffix`: the part of the file name from the last dot (never for a leading dot).
fn suffix(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name.get(i..).unwrap_or(""),
        _ => "",
    }
}

/// Language of a file suffix.
fn language_of(sfx: &str) -> Option<&'static str> {
    CODE_EXT.iter().find(|(e, _)| *e == sfx).map(|(_, l)| *l)
}

/// Whether lines of a file with this language and suffix are counted (YAML and Org are the exceptions).
fn counts_loc(lang: &str, sfx: &str) -> bool {
    !LANG_NOT_CODE.contains(&lang) || matches!(sfx, ".yml" | ".yaml" | ".org")
}

/// Number of lines in `bytes` with universal-newline semantics (`\n`, `\r\n` and lone `\r` end a line).
fn count_lines(bytes: &[u8]) -> usize {
    let mut lines = 0;
    let mut iter = bytes.iter().peekable();
    while let Some(&b) = iter.next() {
        match b {
            b'\n' => lines += 1,
            b'\r' => {
                lines += 1;
                iter.next_if_eq(&&b'\n');
            }
            _ => {}
        }
    }
    if bytes.last().is_some_and(|&b| b != b'\n' && b != b'\r') {
        lines += 1;
    }
    lines
}

/// The first `n` characters of `s` as a slice.
fn char_prefix(s: &str, n: usize) -> &str {
    s.char_indices()
        .nth(n)
        .and_then(|(i, _)| s.get(..i))
        .unwrap_or(s)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

fn insert_tag(tags: &mut BTreeSet<String>, tag: &str) {
    tags.insert(tag.to_string());
}

// ---------------------------------------------------------------------------------------------------------------------
// Classes
// ---------------------------------------------------------------------------------------------------------------------

/// Lower-cased camelCase / digit tokens of an identifier (single characters are dropped).
#[must_use]
pub fn split_camel(name: &str) -> Vec<String> {
    let name = name.replace("GraphQL", "Graphql");
    let chars: Vec<char> = name.chars().collect();
    // End of the run of characters satisfying `pred` that starts at `from`.
    let run_end = |from: usize, pred: fn(&char) -> bool| {
        from + chars.iter().skip(from).take_while(|c| pred(c)).count()
    };
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let end = if c.is_ascii_uppercase() {
            let run = run_end(i, char::is_ascii_uppercase);
            if chars.get(run).is_some_and(char::is_ascii_lowercase) {
                if run - i >= 2 {
                    // `[A-Z]+(?![a-z])` backtracks one letter, which then starts a `[A-Z][a-z]+` word.
                    run - 1
                } else {
                    run_end(run, char::is_ascii_lowercase)
                }
            } else {
                run
            }
        } else if c.is_ascii_lowercase() {
            run_end(i, char::is_ascii_lowercase)
        } else if c.is_ascii_digit() {
            run_end(i, char::is_ascii_digit)
        } else {
            i + 1
        };
        if end > i + 1
            && c.is_ascii_alphanumeric()
            && let Some(word) = chars.get(i..end)
        {
            out.push(word.iter().collect::<String>().to_lowercase());
        }
        i = end;
    }
    out
}

static CTOR_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| re(r"\A\s*(<[^>(]*>)?\s*(@\w+\s*)*(constructor)?\s*\z"));
static CTOR_FIELD: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:val|var)\s+(\w+)\s*:\s*([\w.<>?, ]+?)(?:\s*=|,|\n|$)"));

/// Primary-constructor `val`/`var` properties of the class whose declaration ends at byte `end` (at most 14).
pub fn ctor_fields(text: &str, end: usize) -> Vec<(String, String)> {
    let Some(rest) = text.get(end..) else {
        return Vec::new();
    };
    let Some(rel) = rest.find('(') else {
        return Vec::new();
    };
    let open = end + rel;
    if !rest.get(..rel).is_some_and(|p| CTOR_PREFIX.is_match(p)) {
        return Vec::new();
    }
    let mut depth = 0usize;
    let mut close = text.len();
    for (i, b) in text.bytes().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close = i;
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(args) = text.get(open + 1..close) else {
        return Vec::new();
    };
    CTOR_FIELD
        .captures_iter(args)
        .take(14)
        .map(|m| (m[1].to_string(), m[2].trim().to_string()))
        .collect()
}

static ENUM_CUT: LazyLock<Regex> = LazyLock::new(|| re(r";|\n\s*(?:fun|val|companion)\b|\}"));
static ENUM_COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)//.*|/\*.*?\*/"));
static ENUM_VALUE: LazyLock<Regex> = LazyLock::new(|| re(r"\b([A-Z][A-Z0-9_]{2,})\b"));

/// Constants of the enum whose declaration ends at byte `end` (at most 25).
pub fn enum_values(text: &str, end: usize) -> Vec<String> {
    let Some(rest) = text.get(end..) else {
        return Vec::new();
    };
    let Some(rel) = rest.find('{') else {
        return Vec::new();
    };
    let (head, body) = rest.split_at_checked(rel).unwrap_or(("", ""));
    if rel > 120 && head.chars().take(121).count() > 120 {
        return Vec::new();
    }
    let chunk = char_prefix(body.get(1..).unwrap_or(""), 1500);
    let chunk = ENUM_CUT
        .find(chunk)
        .and_then(|m| chunk.get(..m.start()))
        .unwrap_or(chunk);
    let cleaned = ENUM_COMMENT.replace_all(chunk, "");
    ENUM_VALUE
        .captures_iter(&cleaned)
        .take(25)
        .map(|m| m[1].to_string())
        .collect()
}

/// Architectural layer of a class from its name suffix, falling back to its path.
#[must_use]
pub fn layer_of(name: &str, path: &str) -> String {
    if let Some((layer, _)) = LAYER_SUFFIX
        .iter()
        .find(|(_, sfx)| sfx.iter().any(|s| name.ends_with(s)))
    {
        return (*layer).to_string();
    }
    let low = path.to_lowercase();
    for (key, layer) in [
        ("/entity/", "entity"),
        ("/model/", "entity"),
        ("/domain/", "entity"),
        ("/dto/", "dto"),
    ] {
        if low.contains(key) {
            return layer.to_string();
        }
    }
    "other".to_string()
}

/// Project kind (`app`, `infra`, `docs`, `test`, `tooling`, `other`) from its name, tags and language file counts.
#[must_use]
pub fn detect_kind(
    name: &str,
    tags: &BTreeSet<String>,
    language_files: &BTreeMap<String, usize>,
) -> String {
    let low = name.to_lowercase();
    let has = |t: &[&str]| t.iter().any(|x| tags.contains(*x));
    let org = language_files.get("Org").copied().unwrap_or(0);
    let total: usize = language_files.values().sum();
    let kind = if org > 0
        && !has(&["guile", "emacs", "kotlin", "java", "node", "python"])
        && org * 2 >= total
    {
        "docs"
    } else if has(&["guile", "emacs"])
        && !(low.contains("infrastructure") || tags.contains("terraform"))
    {
        "app"
    } else if low.contains("infrastructure")
        || low.contains("provision")
        || tags.contains("terraform")
        || tags.contains("helm-only")
    {
        "infra"
    } else if low.contains("runbook") || low.contains("mirror") || low.contains("docs") {
        "docs"
    } else if low.contains("test-automation")
        || low.ends_with("-test")
        || tags.contains("playwright")
    {
        "test"
    } else if low.contains("maven-plugin") || low.contains("template") || low.contains("workflows")
    {
        "tooling"
    } else if has(&["kotlin", "java", "node", "python", "rust"]) {
        "app"
    } else {
        "other"
    };
    kind.to_string()
}

/// Whether a source path belongs to test code.
fn is_test_path(rel: &str) -> bool {
    rel.contains("/test/") || rel.contains("src/test")
}

static PKG_DIR: LazyLock<Regex> =
    LazyLock::new(|| re(r"src/(?:main|test)/(?:kotlin|java)/(.+)/[^/]+$"));

/// Package directory (slash separated) of a main-source Kotlin/Java file.
fn package_dir(rel: &str) -> Option<&str> {
    if is_test_path(rel) {
        return None;
    }
    PKG_DIR
        .captures(rel)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

/// Type declarations of a main-source file as [`ClassInfo`] (with `KDoc`, enum values and data-class fields).
fn extract_classes(rel: &str, text: &str, out: &mut Vec<ClassInfo>) {
    let entity_path =
        rel.contains("/entity/") || rel.contains("/model/") || rel.contains("/domain/");
    let layer_path = format!("/{rel}");
    for cm in CLASS_RE.captures_iter(text) {
        let (Some(whole), Some(kw), Some(cname)) = (cm.get(0), cm.get(2), cm.get(3)) else {
            continue;
        };
        let mods: Vec<&str> = cm
            .get(1)
            .map_or("", |m| m.as_str())
            .split_whitespace()
            .collect();
        let kind = if mods.is_empty() {
            kw.as_str().to_string()
        } else {
            format!("{} {}", mods.join(" "), kw.as_str())
        };
        let mut entry = ClassInfo {
            name: cname.as_str().to_string(),
            kind,
            path: rel.to_string(),
            doc: kdoc_before(text, whole.start()),
            layer: layer_of(cname.as_str(), &layer_path),
            ..ClassInfo::default()
        };
        if entry.kind.contains("enum") {
            entry.values = enum_values(text, whole.end());
        } else if entry.kind.contains("data") || entity_path {
            entry.fields = ctor_fields(text, whole.end());
        }
        out.push(entry);
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Endpoints, topics, collections
// ---------------------------------------------------------------------------------------------------------------------

static SPRING_MAPPING: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"@(Get|Post|Put|Patch|Delete|Request)Mapping\(?\s*(?:value\s*=\s*|path\s*=\s*)?\[?\s*"([^"]*)""#,
    )
});
static TOPIC_ATTR: LazyLock<Regex> = LazyLock::new(|| re(r#"topics?\s*=\s*\[?\s*"([^"$]+)""#));
static DOCUMENT_ATTR: LazyLock<Regex> =
    LazyLock::new(|| re(r#"@Document\(\s*(?:collection\s*=\s*|value\s*=\s*)?"([^"]+)""#));

/// Spring endpoints, Kafka topics and Mongo collections declared in a Kotlin/Java source file.
fn jvm_signals(
    rel: &str,
    text: &str,
    endpoints: &mut Vec<Endpoint>,
    topics: &mut BTreeSet<String>,
    collections: &mut BTreeSet<String>,
) {
    if text.contains("Mapping") {
        for m in SPRING_MAPPING.captures_iter(text) {
            endpoints.push(Endpoint {
                method: m[1].to_uppercase().replace("REQUEST", "ANY"),
                path: m[2].to_string(),
                src: rel.to_string(),
            });
        }
    }
    if text.contains("topic") {
        topics.extend(TOPIC_ATTR.captures_iter(text).map(|m| m[1].to_string()));
    }
    if text.contains("@Document") {
        collections.extend(DOCUMENT_ATTR.captures_iter(text).map(|m| m[1].to_string()));
    }
}

static OPENAPI_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)^openapi:\s*['"]?3"#));
static OPENAPI_PATH: LazyLock<Regex> = LazyLock::new(|| re(r"^  (/[^\s:]*):\s*$"));
static OPENAPI_METHOD: LazyLock<Regex> =
    LazyLock::new(|| re(r"^    (get|post|put|patch|delete):\s*$"));
static OPENAPI_TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*title:\s*(.+)$"));
static YAML_TOPIC: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*topics?:\s*([\w.\-]+)\s*$"));

fn is_yaml(rel: &str) -> bool {
    rel.ends_with(".yml") || rel.ends_with(".yaml")
}

/// Endpoints and title of an `OpenAPI` 3 document (`None` when the text is not one).
fn openapi_endpoints(rel: &str, text: &str) -> Option<(Vec<Endpoint>, Option<String>)> {
    if !is_yaml(rel) || !OPENAPI_HEAD.is_match(char_prefix(text, 400)) {
        return None;
    }
    let mut cur: Option<&str> = None;
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(c) = OPENAPI_PATH.captures(line) {
            cur = c.get(1).map(|m| m.as_str());
        } else if let (Some(c), Some(path)) = (OPENAPI_METHOD.captures(line), cur) {
            out.push(Endpoint {
                method: c[1].to_uppercase(),
                path: path.to_string(),
                src: rel.to_string(),
            });
        }
    }
    let title = OPENAPI_TITLE
        .captures(text)
        .map(|c| c[1].trim().trim_matches(['"', '\'']).to_string());
    Some((out, title))
}

/// Kafka topics named in YAML/properties files (`topic: some.topic-name`).
fn config_topics(rel: &str, text: &str, topics: &mut BTreeSet<String>) {
    if !(is_yaml(rel) || rel.ends_with(".properties")) {
        return;
    }
    for m in YAML_TOPIC.captures_iter(text) {
        if m[1].contains('.') || m[1].contains('-') {
            topics.insert(m[1].to_string());
        }
    }
}

/// Drop repeated `(method, path)` endpoints, keeping the first occurrence.
fn dedup_endpoints(endpoints: Vec<Endpoint>) -> Vec<Endpoint> {
    let mut seen = BTreeSet::new();
    endpoints
        .into_iter()
        .filter(|e| seen.insert((e.method.clone(), e.path.clone())))
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// Documentation and build metadata
// ---------------------------------------------------------------------------------------------------------------------

static MD_TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^#\s+(.+)$"));
static MD_HEADING_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^#.*$"));
static MD_BLOCKS: LazyLock<Regex> = LazyLock::new(|| re(r"\n\s*\n"));
static MD_SUBHEADING: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^#{2,3}\s+(.+)$"));
static RELEASE_FILE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(changelog|news|release[-_]?notes)\.(md|org|txt)$"));
static VISION_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^vision\.(md|org)$"));
static VISION_NOISE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[#*].*$"));

/// Title, first real paragraph (max 400 chars) and `##`/`###` headings (max 25) of a Markdown README.
pub fn markdown_meta(readme: &str, name: &str) -> (String, String, Vec<String>) {
    let title = first(&MD_TITLE, readme, name).trim().to_string();
    let stripped = MD_HEADING_LINE.replace_all(readme, "");
    let summary = MD_BLOCKS
        .split(&stripped)
        .map(squash)
        .find(|b| {
            b.chars().count() > 40 && !["[![", "|", "```", "<"].iter().any(|p| b.starts_with(p))
        })
        .map_or_else(String::new, |b| prefix(&b, 400));
    let headings = MD_SUBHEADING
        .captures_iter(readme)
        .take(25)
        .map(|c| c[1].to_string())
        .collect();
    (title, summary, headings)
}

/// Fill the README, release and vision parts of `meta` from the text files.
fn extract_doc_meta(texts: &[(String, String)], name: &str, meta: &mut Meta) {
    let readme = texts.iter().find(|(r, _)| {
        matches!(
            r.to_lowercase().as_str(),
            "readme.md" | "readme.markdown" | "readme.org"
        )
    });
    match readme {
        Some((r, t)) if r.to_lowercase().ends_with(".org") => {
            let om = lisp::org_summary(t);
            meta.readme_title = om.title.unwrap_or_else(|| name.to_string());
            meta.readme_summary = om.summary;
            meta.readme_headings = om.headings;
            if let Some(sub) = om.subtitle.filter(|s| !s.is_empty()) {
                meta.description = Some(sub);
            }
        }
        other => {
            let (title, summary, headings) =
                markdown_meta(other.map_or("", |(_, t)| t.as_str()), name);
            meta.readme_title = title;
            meta.readme_summary = summary;
            meta.readme_headings = headings;
        }
    }
    if let Some((_, t)) = texts.iter().find(|(r, _)| RELEASE_FILE.is_match(r)) {
        meta.releases = lisp::release_headings(t);
    }
    if let Some((_, t)) = texts.iter().rev().find(|(r, _)| VISION_FILE.is_match(r)) {
        meta.vision = Some(prefix(&squash(&VISION_NOISE.replace_all(t, "")), 400));
    }
}

static ARTIFACT_ID: LazyLock<Regex> = LazyLock::new(|| re(r"<artifactId>([^<]+)</artifactId>"));
static GROUP_ID: LazyLock<Regex> = LazyLock::new(|| re(r"<groupId>([^<]+)</groupId>"));
static POM_DESCRIPTION: LazyLock<Regex> =
    LazyLock::new(|| re(r"<description>([^<]+)</description>"));
static POM_PARENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<parent>.*?</parent>"));
static GRADLE_COORD: LazyLock<Regex> =
    LazyLock::new(|| re(r#"["']([\w.\-]+:[\w.\-]+)(?::[^"']*)?["']"#));
static NPM_DEP: LazyLock<Regex> = LazyLock::new(|| re(r#""([@\w/.\-]+)"\s*:\s*"[~^]?[\d*]"#));
static NPM_DESCRIPTION: LazyLock<Regex> = LazyLock::new(|| re(r#""description"\s*:\s*"([^"]+)""#));
static CATALOG_DESCRIPTION: LazyLock<Regex> = LazyLock::new(|| re(r"description:\s*(.+)"));

/// Collect dependency names from build files and fill artifact/group/description of `meta`.
fn extract_build_meta(texts: &[(String, String)], meta: &mut Meta) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    for (rel, t) in texts {
        if rel.ends_with("pom.xml") && rel.matches('/').count() <= 1 {
            deps.extend(ARTIFACT_ID.captures_iter(t).map(|m| m[1].to_string()));
            if meta.artifact.is_none() {
                let head = POM_PARENT.replace_all(t, "");
                let grab = |r: &Regex| r.captures(&head).map(|c| c[1].to_string());
                meta.artifact = Some(grab(&ARTIFACT_ID).unwrap_or_default());
                meta.group = Some(grab(&GROUP_ID).unwrap_or_default());
                if let Some(d) = grab(&POM_DESCRIPTION) {
                    meta.description = Some(d.trim().to_string());
                }
            }
        } else if rel.ends_with("build.gradle") || rel.ends_with("build.gradle.kts") {
            deps.extend(GRADLE_COORD.captures_iter(t).map(|m| m[1].to_string()));
        } else if rel.ends_with("package.json") {
            deps.extend(NPM_DEP.captures_iter(t).map(|m| m[1].to_string()));
            if meta.description.is_none()
                && let Some(d) = NPM_DESCRIPTION.captures(t)
            {
                meta.description = Some(d[1].to_string());
            }
        } else if rel.ends_with("Cargo.toml") {
            let info = rust::cargo_manifest(rel, t);
            deps.extend(info.deps.into_iter().map(|d| d.name));
            if meta.artifact.as_deref().is_none_or(str::is_empty) && !info.package.is_empty() {
                meta.artifact = Some(info.package);
            }
            if meta.description.as_deref().is_none_or(str::is_empty) && !info.description.is_empty()
            {
                meta.description = Some(info.description);
            }
        }
    }
    if meta.description.as_deref().is_none_or(str::is_empty) {
        let from_catalog = meta
            .catalog
            .as_deref()
            .and_then(|c| CATALOG_DESCRIPTION.captures(c));
        if let Some(d) = from_catalog {
            meta.description = Some(d[1].trim().trim_matches(['"', '\'']).to_string());
        }
    }
    deps
}

/// Labels of well-known technologies among the dependency names (sorted, unique).
pub fn notable_deps(deps: &BTreeSet<String>) -> Vec<String> {
    let lows: Vec<String> = deps.iter().map(|d| d.to_lowercase()).collect();
    let labels: BTreeSet<&str> = NOTABLE_DEPS
        .iter()
        .filter(|(key, _)| lows.iter().any(|d| d.contains(key)))
        .map(|(_, label)| *label)
        .collect();
    labels.into_iter().map(str::to_string).collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// Lisp family, Org notes, TODOs
// ---------------------------------------------------------------------------------------------------------------------

static LISP_TEST_PATH: LazyLock<Regex> =
    LazyLock::new(|| re(r"(^|/)(tests?|spec)(/|$)|-tests?\.(scm|el)$|^test-"));
static TODO_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:TODO|FIXME|HACK|XXX)\b[:()\w]*[ \t]+(\S.{4,110})"));

/// Whether a Scheme/Elisp path is test code.
fn is_lisp_test(rel: &str) -> bool {
    LISP_TEST_PATH.is_match(rel)
}

/// Aggregated results of the per-file Scheme / Emacs Lisp extractors.
#[derive(Debug, Default)]
struct LispAgg {
    modules: Vec<Module>,
    symbols: Vec<Symbol>,
    imports: Counter,
    own: BTreeSet<String>,
    tests: usize,
    test_files: Vec<String>,
    hooks: usize,
    file_imports: Vec<(String, Vec<String>)>,
}

impl LispAgg {
    /// Merge the result for one file; records are appended to `classes`.
    fn absorb(&mut self, rel: &str, res: LispFile, classes: &mut Vec<ClassInfo>) {
        let is_test = is_lisp_test(rel);
        if is_test {
            self.test_files.push(rel.to_string());
        }
        self.tests += res.tests;
        if is_test {
            return;
        }
        self.modules.extend(res.modules);
        self.symbols.extend(res.symbols);
        classes.extend(res.records);
        for (k, n) in &res.imports {
            self.imports.add(k, *n);
        }
        self.own.extend(res.own.iter().cloned());
        self.hooks += res.hooks;
        if let Some(first) = res.own.first() {
            self.file_imports.push((first.clone(), res.import_names));
        }
    }

    /// `(importer, imported)` pairs between modules defined in this project.
    fn module_edges(&self) -> Vec<(String, String)> {
        let mut edges = Vec::new();
        for (node, imps) in &self.file_imports {
            let unique: BTreeSet<&String> = imps.iter().collect();
            edges.extend(
                unique
                    .into_iter()
                    .filter(|i| self.own.contains(*i) && *i != node)
                    .map(|i| (node.clone(), i.clone())),
            );
        }
        edges
    }

    /// The most imported external modules (max 15).
    fn uses(&self) -> Vec<String> {
        let own_roots: BTreeSet<&str> = self
            .own
            .iter()
            .map(|o| o.split_whitespace().next().unwrap_or(""))
            .collect();
        self.imports
            .most_common()
            .into_iter()
            .map(|(k, _)| k)
            .filter(|k| {
                !own_roots.contains(k.split_whitespace().next().unwrap_or(""))
                    && !self.own.contains(k)
            })
            .take(15)
            .collect()
    }
}

/// Aggregated results of the per-file Rust scanner.
#[derive(Debug, Default)]
struct RustAgg {
    modules: Vec<Module>,
    symbols: Vec<Symbol>,
    classes: Vec<ClassInfo>,
    imports: Counter,
    own: BTreeSet<String>,
    file_imports: Vec<(String, Vec<String>)>,
    tests: usize,
    test_files: Vec<String>,
}

impl RustAgg {
    /// Merge one file's facts.
    fn absorb(&mut self, rel: &str, f: rust::RustFile) {
        self.tests += f.tests;
        if f.is_test {
            self.test_files.push(rel.to_string());
            return;
        }
        self.modules.extend(f.modules);
        self.symbols.extend(f.symbols);
        self.classes.extend(f.classes);
        self.own.insert(f.own.clone());
        for (k, n) in &f.imports {
            self.imports.add(k, *n);
        }
        let imported: Vec<String> = f
            .import_paths
            .iter()
            .map(|p| import_root(p))
            .filter(|p| !p.is_empty())
            .collect();
        self.file_imports.push((f.own, imported));
    }

    /// `(importer, imported)` pairs between modules defined in this project.
    fn module_edges(&self) -> Vec<(String, String)> {
        let mut edges = Vec::new();
        for (node, imps) in &self.file_imports {
            let unique: BTreeSet<&String> = imps.iter().collect();
            edges.extend(
                unique
                    .into_iter()
                    .filter(|i| self.own.contains(*i) && *i != node)
                    .map(|i| (node.clone(), i.clone())),
            );
        }
        edges
    }

    /// The most used external crates (max 15).
    fn uses(&self) -> Vec<String> {
        self.imports
            .most_common()
            .into_iter()
            .map(|(k, _)| k)
            .take(15)
            .collect()
    }
}

/// First module segment of a normalized `use` path.
fn import_root(path: &str) -> String {
    let p = path.strip_prefix("crate::").unwrap_or(path);
    let p = p.strip_prefix("self::").unwrap_or(p);
    let p = p.strip_prefix("super::").unwrap_or(p);
    p.split("::").next().unwrap_or("").to_string()
}

/// Percentage of public symbols that carry a docstring (rounded half to even), `None` without public symbols.
fn documented_pct(symbols: &[Symbol]) -> Option<u32> {
    let public = symbols.iter().filter(|s| s.public).count();
    if public == 0 {
        return None;
    }
    let documented = symbols
        .iter()
        .filter(|s| s.public && !s.doc.is_empty())
        .count();
    Some((100.0 * documented as f64 / public as f64).round_ties_even() as u32)
}

/// Aggregate the documentation facts of all text files, and the definitions their prose states.
fn collect_docs(texts: &[(String, String)]) -> (DocsSummary, Vec<DefinedTerm>) {
    let mut summary = DocsSummary::default();
    let mut keywords: BTreeSet<String> = BTreeSet::new();
    let mut definitions: Vec<DefinedTerm> = Vec::new();
    for (rel, t) in texts {
        let Some(f) = docs::doc_file(rel, t) else {
            continue;
        };
        summary.files += 1;
        match f.format {
            "markdown" => summary.markdown += 1,
            "org" => summary.org += 1,
            _ => {}
        }
        summary.headings += f.headings.len();
        for (lang, n) in f.code_blocks {
            *summary.code_blocks.entry(lang).or_insert(0) += n;
        }
        for (lang, n) in f.diagrams {
            *summary.diagrams.entry(lang).or_insert(0) += n;
        }
        summary.tables += f.tables;
        summary.tasks_open += f.tasks_open;
        summary.tasks_done += f.tasks_done;
        summary.links_internal += f.links_internal;
        summary.links_external += f.links_external;
        for (k, v) in f.front_matter {
            summary.front_matter.entry(k).or_insert(v);
        }
        keywords.extend(f.keywords);
        merge_definitions(&mut definitions, f.definitions);
    }
    summary.keywords = keywords.into_iter().collect();
    definitions.sort_by_key(|d| d.term.to_lowercase());
    definitions.truncate(160);
    (summary, definitions)
}

/// Merge definitions by term, preferring the most explanatory wording.
fn merge_definitions(base: &mut Vec<DefinedTerm>, extra: Vec<DefinedTerm>) {
    for d in extra {
        let low = d.term.to_lowercase();
        if let Some(existing) = base.iter_mut().find(|e| e.term.to_lowercase() == low) {
            if d.definition.chars().count() > existing.definition.chars().count() + 10 {
                *existing = d;
            }
        } else {
            base.push(d);
        }
    }
}

/// One note per Org file (except the README): title and open/done TODO counts, most open first.
fn org_notes(texts: &[(String, String)]) -> Vec<OrgNote> {
    let mut notes: Vec<OrgNote> = texts
        .iter()
        .filter(|(rel, _)| rel.ends_with(".org") && rel.to_lowercase() != "readme.org")
        .map(|(rel, t)| {
            let om = lisp::org_summary(t);
            let title = om
                .title
                .filter(|t| !t.is_empty())
                .or_else(|| om.headings.first().cloned())
                .unwrap_or_else(|| rel.clone());
            OrgNote {
                path: rel.clone(),
                title,
                open: om.todo_open,
                done: om.todo_done,
            }
        })
        .collect();
    notes.sort_by(|a, b| b.open.cmp(&a.open).then_with(|| a.path.cmp(&b.path)));
    notes
}

/// Append `TODO`/`FIXME`/`HACK`/`XXX` comments of a source-like file (documents are skipped), up to 40 overall.
fn collect_todos(rel: &str, text: &str, todos: &mut Vec<Todo>) {
    const DOC_EXT: [&str; 7] = [".md", ".org", ".json", ".yml", ".yaml", ".xml", ".txt"];
    if todos.len() >= MAX_TODOS || DOC_EXT.iter().any(|e| rel.ends_with(e)) {
        return;
    }
    for m in TODO_RE.find_iter(text) {
        todos.push(Todo {
            path: rel.to_string(),
            line: line_of(text, m.start()),
            text: m.as_str().trim().to_string(),
        });
        if todos.len() >= MAX_TODOS {
            break;
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Root package
// ---------------------------------------------------------------------------------------------------------------------

fn has_prefix(parts: &[&str], prefix: &[String]) -> bool {
    parts.len() >= prefix.len() && parts.iter().zip(prefix).all(|(a, b)| *a == b)
}

/// The "common package" of the main sources and the file counts per sub-package below it.
///
/// Starts from the busiest package, shortens it until it covers at least 60% of the files, then descends while a
/// single child holds everything.
fn root_package(pkg_dirs: &Counter) -> (String, Counter) {
    let parts: Vec<(Vec<&str>, usize)> = pkg_dirs
        .items
        .iter()
        .map(|(k, n)| (k.split('/').collect(), *n))
        .collect();
    let mut sub = Counter::default();
    let Some(mut top) = parts.first() else {
        return (String::new(), sub);
    };
    for p in &parts {
        if p.1 > top.1 {
            top = p;
        }
    }
    let total = pkg_dirs.total();
    let mut common: Vec<String> = top.0.iter().map(|s| (*s).to_string()).collect();
    while !common.is_empty() {
        let covered: usize = parts
            .iter()
            .filter(|(ps, _)| has_prefix(ps, &common))
            .map(|(_, n)| n)
            .sum();
        if covered as f64 >= 0.6 * total as f64 {
            break;
        }
        common.pop();
    }
    loop {
        let mut kids = Counter::default();
        for (ps, n) in &parts {
            if has_prefix(ps, &common)
                && let Some(kid) = ps.get(common.len())
            {
                kids.add(kid, *n);
            }
        }
        match kids.items.as_slice() {
            [(only, _)] => common.push(only.clone()),
            _ => break,
        }
    }
    for (ps, n) in &parts {
        if has_prefix(ps, &common) {
            sub.add(ps.get(common.len()).copied().unwrap_or("(root)"), *n);
        } else {
            sub.add(
                &format!("(other) {}", ps.first().copied().unwrap_or("")),
                *n,
            );
        }
    }
    (common.join("."), sub)
}

// ---------------------------------------------------------------------------------------------------------------------
// File scan
// ---------------------------------------------------------------------------------------------------------------------

/// Everything gathered in the single pass over the files.
#[derive(Debug, Default)]
struct Scan {
    lang_loc: Counter,
    lang_files: BTreeMap<String, usize>,
    tags: BTreeSet<String>,
    texts: Vec<(String, String)>,
    classes: Vec<ClassInfo>,
    endpoints: Vec<Endpoint>,
    topics: BTreeSet<String>,
    collections: BTreeSet<String>,
    manifests: Vec<String>,
    meta: Meta,
    pkg_dirs: Counter,
    rust: RustAgg,
}

/// Manifest/infra tags of a file by its base name and suffix (and `rel` for workflows).
fn tag_file(
    base: &str,
    sfx: &str,
    rel: &str,
    tags: &mut BTreeSet<String>,
    manifests: &mut Vec<String>,
) {
    let mut manifest = |tag: &str, tags: &mut BTreeSet<String>| {
        insert_tag(tags, tag);
        manifests.push(rel.to_string());
    };
    match base {
        "pom.xml" => manifest("maven", tags),
        "build.gradle" | "build.gradle.kts" => manifest("gradle", tags),
        "Cargo.toml" => manifest("cargo", tags),
        "package.json" => manifest("node", tags),
        "pyproject.toml" | "requirements.txt" | "setup.py" => manifest("python", tags),
        "Dockerfile" => manifest("docker", tags),
        "Chart.yaml" => manifest("helm", tags),
        "mkdocs.yml" => insert_tag(tags, "techdocs"),
        "catalog-info.yaml" => {}
        _ if sfx == ".tf" => insert_tag(tags, "terraform"),
        _ if sfx == ".bicep" => insert_tag(tags, "bicep"),
        _ => {}
    }
    if rel.contains(".github/workflows") {
        insert_tag(tags, "github-actions");
    }
    match sfx {
        ".kt" => insert_tag(tags, "kotlin"),
        ".java" => insert_tag(tags, "java"),
        ".rs" => insert_tag(tags, "rust"),
        ".el" => insert_tag(tags, "emacs"),
        ".scm" => insert_tag(tags, "guile"),
        ".nix" => insert_tag(tags, "nix"),
        _ => {}
    }
    if matches!(base, "guix.scm" | "manifest.scm" | "channels.scm") {
        insert_tag(tags, "guix");
    }
    if base == "maak.scm" {
        insert_tag(tags, "maak");
    }
    if base.to_lowercase().contains("playwright") {
        insert_tag(tags, "playwright");
    }
}

fn is_text_file(base: &str, sfx: &str) -> bool {
    TEXT_EXT.contains(&sfx) || base == "Dockerfile"
}

/// Number of files processed in parallel before their results are folded (bounds peak memory).
const SCAN_CHUNK: usize = 256;

/// Facts extracted from one Kotlin/Java/Rust source file (pure, so it can be computed in parallel).
#[derive(Debug, Default)]
struct SourceFacts {
    pkg: Option<String>,
    classes: Vec<ClassInfo>,
    endpoints: Vec<Endpoint>,
    topics: BTreeSet<String>,
    collections: BTreeSet<String>,
    rust: Option<rust::RustFile>,
}

impl SourceFacts {
    fn extract(rel: &str, text: &str) -> Self {
        let mut facts = Self {
            pkg: package_dir(rel).map(str::to_string),
            ..Self::default()
        };
        if !is_test_path(rel) {
            extract_classes(rel, text, &mut facts.classes);
        }
        jvm_signals(
            rel,
            text,
            &mut facts.endpoints,
            &mut facts.topics,
            &mut facts.collections,
        );
        if rel.ends_with(".rs") {
            facts.rust = Some(rust::rust_file(rel, text));
        }
        facts
    }
}

/// Per-file result of the parallel phase; folded into [`Scan`] in file order.
#[derive(Debug, Default)]
struct FileFacts {
    rel: String,
    base: String,
    /// Language and line count when the file was line-counted.
    loc: Option<(&'static str, usize)>,
    /// Decoded text, kept only when the file belongs to the text set (subject to the cap, applied when folding).
    text: Option<String>,
    /// `Some` for `catalog-info.yaml` (empty when it was too large to read).
    catalog: Option<String>,
    source: Option<SourceFacts>,
}

/// Read `path` with one `open` + `fstat`, returning its bytes when its size satisfies `accept`.
///
/// `Err(size)` carries the size (or `u64::MAX` when unknown) of a file that was rejected or could not be opened.
fn read_if(path: &Path, accept: impl Fn(u64) -> bool) -> Result<Option<Vec<u8>>, u64> {
    let Some((file, size)) = fs::File::open(path)
        .ok()
        .and_then(|f| f.metadata().ok().map(|m| (f, m.len())))
    else {
        return Err(u64::MAX);
    };
    if !accept(size) {
        return Err(size);
    }
    let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    Ok(file.take(size).read_to_end(&mut bytes).ok().map(|_| bytes))
}

/// Read and analyze one file. `text_room` says whether the text set still had room when the chunk started.
fn scan_file(root: &Path, path: &Path, text_room: bool) -> FileFacts {
    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned();
    let base = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let sfx = suffix(&base);
    let lang = language_of(sfx);
    let wants_loc = lang.is_some_and(|l| counts_loc(l, sfx));
    let wants_text = is_text_file(&base, sfx) && text_room;
    let wants_src = matches!(sfx, ".kt" | ".java" | ".rs");
    let is_catalog = base == "catalog-info.yaml";
    let mut facts = FileFacts::default();
    if wants_loc || wants_text || wants_src || is_catalog {
        let accept = |size: u64| {
            (wants_loc && size < MAX_LOC_FILE)
                || ((wants_text || wants_src || is_catalog) && size <= MAX_FILE)
        };
        match read_if(path, accept) {
            Err(_) => facts.catalog = is_catalog.then(String::new),
            Ok(None) => {}
            Ok(Some(bytes)) => fill_facts(
                &mut facts,
                bytes,
                &rel,
                lang.filter(|_| wants_loc),
                (wants_text, wants_src, is_catalog),
            ),
        }
    }
    facts.rel = rel;
    facts.base = base;
    facts
}

/// Decode the bytes of a successfully read file into `facts` (`flags` = wants text / source / is catalog).
fn fill_facts(
    facts: &mut FileFacts,
    bytes: Vec<u8>,
    rel: &str,
    loc_lang: Option<&'static str>,
    (wants_text, wants_src, is_catalog): (bool, bool, bool),
) {
    let size = bytes.len() as u64;
    if let Some(l) = loc_lang.filter(|_| size < MAX_LOC_FILE) {
        facts.loc = Some((l, count_lines(&bytes)));
    }
    if !(wants_text || wants_src || is_catalog) || size > MAX_FILE {
        return;
    }
    let text = bytes_to_string(bytes);
    if is_catalog {
        facts.catalog = Some(text.clone());
    }
    if text.is_empty() {
        return;
    }
    if wants_src {
        facts.source = Some(SourceFacts::extract(rel, &text));
    }
    if wants_text {
        facts.text = Some(text);
    }
}

impl Scan {
    /// Scan all `files`: the per-file work runs in parallel in chunks, results are folded in file order.
    fn run(root: &Path, files: &[PathBuf]) -> Self {
        let mut scan = Self::default();
        for chunk in files.chunks(SCAN_CHUNK) {
            let room = scan.texts.len() < MAX_TEXT_FILES;
            let facts: Vec<FileFacts> =
                chunk.par_iter().map(|p| scan_file(root, p, room)).collect();
            for f in facts {
                scan.fold(f);
            }
        }
        scan
    }

    /// Merge the facts of one file: language stats, tags, text capture and source extraction.
    fn fold(&mut self, f: FileFacts) {
        let sfx = suffix(&f.base);
        if let Some(l) = language_of(sfx) {
            *self.lang_files.entry(l.to_string()).or_insert(0) += 1;
        }
        tag_file(&f.base, sfx, &f.rel, &mut self.tags, &mut self.manifests);
        if let Some((lang, lines)) = f.loc {
            self.lang_loc.add(lang, lines);
        }
        if f.catalog.is_some() {
            self.meta.catalog = f.catalog;
        }
        if let Some(src) = f.source {
            if let Some(pkg) = src.pkg {
                self.pkg_dirs.add(&pkg, 1);
            }
            self.classes.extend(src.classes);
            self.endpoints.extend(src.endpoints);
            self.topics.extend(src.topics);
            self.collections.extend(src.collections);
            if let Some(rf) = src.rust {
                self.rust.absorb(&f.rel, rf);
            }
        }
        if let Some(text) = f.text
            && self.texts.len() < MAX_TEXT_FILES
        {
            self.texts.push((f.rel, text));
        }
    }
}

fn bytes_to_string(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Sorted names of the visible, non-skipped sub-directories of `path`.
fn visible_dirs(path: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(path) else {
        return Vec::new();
    };
    let mut dirs: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !textutil::skip_dir(n) && !n.starts_with('.'))
        .collect();
    dirs.sort();
    dirs
}

/// Files whose dependencies are parsed by [`deep::parse_deps`].
fn is_dependency_manifest(rel: &str) -> bool {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    matches!(
        base,
        "pom.xml"
            | "Cargo.toml"
            | "package.json"
            | "requirements.txt"
            | "manifest.scm"
            | "elpaca-lock.eld"
            | "flake.nix"
            | "channels.scm"
    ) || base.starts_with("build.gradle")
}

/// Whether a text file is configuration worth scanning for external systems.
fn is_config_text(rel: &str) -> bool {
    const EXT: [&str; 8] = [
        ".yml",
        ".yaml",
        ".properties",
        ".toml",
        ".tf",
        ".gradle",
        ".kts",
        ".xml",
    ];
    (EXT.iter().any(|e| rel.ends_with(e)) || rel.contains("Dockerfile"))
        && !rel.ends_with("catalog-info.yaml")
        && !rel.ends_with("mkdocs.yml")
        && !rel.contains("catalog")
        && !rel.contains("suppress")
        && ![".agents", ".claude", ".github/ISSUE", "docs/"]
            .iter()
            .any(|p| rel.starts_with(p))
}

/// Unique dependencies by `(name, version, scope)`.
fn unique_dependencies(deps: Vec<Dependency>) -> Vec<Dependency> {
    let mut seen = BTreeSet::new();
    deps.into_iter()
        .filter(|d| seen.insert((d.name.clone(), d.version.clone(), d.scope.clone())))
        .collect()
}

/// Run the Scheme / Emacs Lisp extractors over the text files; records are appended to `classes`.
fn collect_lisp(texts: &[(String, String)], classes: &mut Vec<ClassInfo>) -> LispAgg {
    let mut agg = LispAgg::default();
    for (rel, t) in texts {
        let res = if rel.ends_with(".scm") {
            lisp::scheme_file(rel, t)
        } else if rel.ends_with(".el") {
            lisp::elisp_file(rel, t)
        } else {
            continue;
        };
        agg.absorb(rel, res, classes);
    }
    agg
}

/// `OpenAPI` endpoints/titles and configured Kafka topics found in the text files.
fn collect_api_and_topics(
    texts: &[(String, String)],
    endpoints: &mut Vec<Endpoint>,
    topics: &mut BTreeSet<String>,
    meta: &mut Meta,
) {
    for (rel, t) in texts {
        if let Some((eps, title)) = openapi_endpoints(rel, t) {
            endpoints.extend(eps);
            meta.api_titles.extend(title);
        }
        config_topics(rel, t, topics);
    }
}

/// Class count per architectural layer.
fn count_layers(classes: &[ClassInfo]) -> BTreeMap<String, usize> {
    let mut layer_counts = BTreeMap::new();
    for c in classes {
        textutil::bump(&mut layer_counts, &c.layer, 1);
    }
    layer_counts
}

/// Unique dependencies declared in the dependency manifests among the text files.
fn collect_dependencies(texts: &[(String, String)]) -> Vec<Dependency> {
    let deps: Vec<Dependency> = texts
        .iter()
        .filter(|(rel, _)| is_dependency_manifest(rel))
        .flat_map(|(rel, t)| deep::parse_deps(rel, t))
        .collect();
    unique_dependencies(deps)
}

/// External systems evidenced by dependency names and configuration texts.
fn external_systems_of(texts: &[(String, String)], dependencies: &[Dependency]) -> Vec<External> {
    let cfg_texts: Vec<(String, String)> = texts
        .iter()
        .filter(|(r, _)| is_config_text(r))
        .cloned()
        .collect();
    let dep_names: Vec<String> = dependencies.iter().map(|d| d.name.clone()).collect();
    deep::external_systems(&dep_names, &cfg_texts)
}

/// Lower-cased directory names: all package path segments plus the visible top-level directories.
fn all_dir_names(pkg_dirs: &Counter, dirs: &[String]) -> BTreeSet<String> {
    pkg_dirs
        .items
        .iter()
        .flat_map(|(k, _)| k.split('/').map(str::to_lowercase))
        .chain(dirs.iter().map(|d| d.to_lowercase()))
        .collect()
}

/// Results of the independent whole-text analyses, computed concurrently.
struct TextAnalyses {
    hosts: Vec<(String, usize)>,
    config: Vec<ConfigKey>,
    runtime: Runtime,
    decisions: Vec<Decision>,
    keywords: BTreeMap<String, usize>,
    glossary: Glossary,
}

impl TextAnalyses {
    fn run(texts: &[(String, String)]) -> Self {
        let ((hosts, config), ((runtime, decisions), (keywords, glossary))) = rayon::join(
            || {
                rayon::join(
                    || deep::outbound_hosts(texts, 15),
                    || deep::env_and_config(texts),
                )
            },
            || {
                rayon::join(
                    || rayon::join(|| deep::runtime_info(texts), || deep::decisions(texts)),
                    || {
                        rayon::join(
                            || deep::keyword_counts(texts, 80),
                            || deep::glossary_terms(texts),
                        )
                    },
                )
            },
        );
        Self {
            hosts,
            config,
            runtime,
            decisions,
            keywords,
            glossary,
        }
    }
}

/// Analyze one project directory (sorted, deterministic output). `Project::texts` is filled for the linker.
#[must_use]
pub fn analyze_project(path: &Path) -> Project {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let files: Vec<PathBuf> = textutil::walk(path);
    let Scan {
        lang_loc,
        lang_files,
        mut tags,
        texts,
        mut classes,
        mut endpoints,
        mut topics,
        collections,
        manifests,
        mut meta,
        pkg_dirs,
        rust: rust_agg,
    } = Scan::run(path, &files);
    let rust_edges = rust_agg.module_edges();
    let rust_uses = rust_agg.uses();
    classes.extend(rust_agg.classes);

    extract_doc_meta(&texts, &name, &mut meta);
    let deps = extract_build_meta(&texts, &mut meta);
    let notable = notable_deps(&deps);
    let (docs_summary, doc_definitions) = collect_docs(&texts);

    let lisp_agg = collect_lisp(&texts, &mut classes);
    let mut module_edges = lisp_agg.module_edges();
    module_edges.extend(rust_edges);
    let mut uses = lisp_agg.uses();
    uses.extend(rust_uses);
    uses.sort();
    uses.dedup();
    uses.truncate(15);
    if !uses.is_empty() {
        meta.uses = uses;
    }
    let hooks = lisp_agg.hooks;
    let mut modules = lisp_agg.modules;
    modules.extend(rust_agg.modules);
    let mut symbols = lisp_agg.symbols;
    symbols.extend(rust_agg.symbols);
    symbols.truncate(800);
    if symbols.iter().any(|s| s.public) {
        meta.documented_pct = documented_pct(&symbols);
    }
    let tests = lisp_agg.tests + rust_agg.tests;
    let mut test_files = lisp_agg.test_files;
    test_files.extend(rust_agg.test_files);
    test_files.truncate(30);
    let mut org_notes = org_notes(&texts);
    let org_note_count = org_notes.len();
    let org_open = org_notes.iter().map(|n| n.open).sum();
    org_notes.truncate(60);
    let mut todos = Vec::new();
    for (rel, t) in &texts {
        collect_todos(rel, t, &mut todos);
    }
    collect_api_and_topics(&texts, &mut endpoints, &mut topics, &mut meta);

    let (root_pkg, sub) = root_package(&pkg_dirs);
    let endpoints = dedup_endpoints(endpoints);
    let dirs = visible_dirs(path);
    let has_lang_tag = ["kotlin", "java", "node", "python", "rust"]
        .iter()
        .any(|t| tags.contains(*t));
    if !tags.contains("terraform") && tags.contains("helm") && !has_lang_tag {
        insert_tag(&mut tags, "helm-only");
    }

    let jd: JvmDetails = if tags.contains("kotlin") || tags.contains("java") {
        deep::jvm_details(path, &files, &mut classes)
    } else {
        JvmDetails::default()
    };
    let layer_counts = count_layers(&classes);
    let mut dependencies = collect_dependencies(&texts);
    let externals = external_systems_of(&texts, &dependencies);
    dependencies.truncate(400);

    let all_dirs = all_dir_names(&pkg_dirs, &dirs);
    let kind = detect_kind(&name, &tags, &lang_files);
    let tag_list: Vec<String> = tags.into_iter().collect();
    let topic_list: Vec<String> = topics.into_iter().collect();
    let styles = deep::architecture_styles(
        &ArchInput {
            layer_counts: &layer_counts,
            topics: &topic_list,
            topics_consumed: &jd.consumed,
            topics_produced: &jd.produced,
            endpoints: &endpoints,
            classes: &classes,
            tags: &tag_list,
            kind: &kind,
            modules: &modules,
        },
        &all_dirs,
    );
    let components = deep::component_graph(&root_pkg, &jd.imports, &module_edges);
    let patterns = deep::design_patterns(&classes, &symbols, hooks);
    let analyses = TextAnalyses::run(&texts);
    let mut glossary = analyses.glossary;
    merge_definitions(&mut glossary.defined, doc_definitions);
    let mut own_names: BTreeSet<String> = BTreeSet::new();
    for candidate in [&name, &meta.readme_title] {
        if !candidate.trim().is_empty() {
            own_names.insert(candidate.trim().to_lowercase());
        }
    }
    if let Some(artifact) = &meta.artifact
        && !artifact.trim().is_empty()
    {
        own_names.insert(artifact.trim().to_lowercase());
    }
    glossary
        .defined
        .retain(|d| !own_names.contains(&d.term.to_lowercase()));

    Project {
        name,
        path: path.to_string_lossy().into_owned(),
        kind,
        tags: tag_list,
        languages: lang_loc.most_common(),
        language_files: lang_files,
        total_files: files.len(),
        meta,
        root_package: root_pkg,
        packages: sub.most_common(),
        classes,
        layer_counts,
        endpoints,
        topics: topic_list,
        collections: collections.into_iter().collect(),
        notable_deps: notable,
        dirs,
        manifests,
        modules,
        symbols,
        tests,
        test_files,
        org_notes,
        org_note_count,
        org_open,
        todos,
        dependencies,
        externals,
        hosts: analyses.hosts,
        config: analyses.config,
        architecture: Architecture {
            styles,
            components,
            stereotypes: jd.stereotypes,
        },
        patterns,
        runtime: analyses.runtime,
        decisions: analyses.decisions,
        acronyms: glossary.acronyms,
        defined_terms: glossary.defined,
        docs: docs_summary,
        keywords: analyses.keywords,
        topics_produced: jd.produced,
        topics_consumed: jd.consumed,
        texts,
        edges: Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Linker
// ---------------------------------------------------------------------------------------------------------------------

/// Pattern ids of the whole-word occurrences of the automaton's names in `text`, in text order.
///
/// Equivalent to scanning with `(?<![\w-])(name1|name2|…)(?![\w-])` where longer names are listed first: candidates
/// failing the boundary check are discarded, then the scan takes, from left to right, the longest remaining candidate
/// that starts after the previous match.
fn word_matches(ac: &AhoCorasick, text: &str) -> Vec<usize> {
    let mut cands: Vec<(usize, usize, usize)> = ac
        .find_overlapping_iter(text)
        .filter(|m| {
            text.get(..m.start())
                .is_none_or(|s| s.chars().next_back().is_none_or(|c| !is_word_char(c)))
                && text
                    .get(m.end()..)
                    .is_none_or(|s| s.chars().next().is_none_or(|c| !is_word_char(c)))
        })
        .map(|m| (m.start(), m.end(), m.pattern().as_usize()))
        .collect();
    cands.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut out = Vec::new();
    let mut pos = 0;
    for (start, end, pat) in cands {
        if start >= pos {
            out.push(pat);
            pos = end;
        }
    }
    out
}

/// Outgoing references of `p` to the other projects in `names`, found by scanning `p.texts` for whole-word names.
pub fn link_one(p: &Project, names: &[String]) -> Vec<Edge> {
    let others: Vec<&str> = names
        .iter()
        .filter(|n| **n != p.name && !n.is_empty())
        .map(String::as_str)
        .collect();
    if others.is_empty() {
        return Vec::new();
    }
    let Ok(ac) = AhoCorasick::builder()
        .match_kind(MatchKind::Standard)
        .build(&others)
    else {
        return Vec::new();
    };
    let mut hits: BTreeMap<&str, Vec<(&str, usize)>> = BTreeMap::new();
    for (rel, t) in &p.texts {
        for pat in word_matches(&ac, t) {
            let Some(&other) = others.get(pat) else {
                continue;
            };
            let per_file = hits.entry(other).or_default();
            match per_file.last_mut() {
                Some((r, n)) if *r == rel.as_str() => *n += 1,
                _ => per_file.push((rel.as_str(), 1)),
            }
        }
    }
    hits.into_iter()
        .map(|(other, mut files)| {
            let weight = files.iter().map(|(_, n)| n).sum();
            files.sort_by_key(|a| std::cmp::Reverse(a.1));
            Edge {
                from: p.name.clone(),
                to: other.to_string(),
                weight,
                evidence: files
                    .iter()
                    .take(3)
                    .map(|(r, _)| (*r).to_string())
                    .collect(),
            }
        })
        .collect()
}

/// Worker entry point: analyze, resolve outgoing references into `Project::edges`, then drop `Project::texts`.
#[must_use]
pub fn analyze_linked(path: &Path, names: &[String]) -> Project {
    let mut p = analyze_project(path);
    p.edges = link_one(&p, names);
    p.texts = Vec::new();
    p
}

/// Domain term statistics from class names (camelCase tokens weighted by entity-ness).
#[must_use]
pub fn term_stats(projects: &[Project]) -> Terms {
    let mut terms = Terms::new();
    for p in projects {
        for c in &p.classes {
            let weight = if matches!(c.layer.as_str(), "entity" | "dto")
                || !c.fields.is_empty()
                || !c.values.is_empty()
            {
                3
            } else {
                1
            };
            for tok in split_camel(&c.name) {
                if STOP_TERMS.contains(&tok.as_str()) || tok.chars().all(|ch| ch.is_ascii_digit()) {
                    continue;
                }
                let t: &mut TermStat = terms.entry(tok).or_default();
                t.score += weight;
                *t.projects.entry(p.name.clone()).or_insert(0) += 1;
                if t.classes.len() < 6 && !t.classes.contains(&c.name) {
                    t.classes.push(c.name.clone());
                }
            }
        }
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn suffix_follows_python() {
        assert_eq!(suffix("a.kt"), ".kt");
        assert_eq!(suffix(".gitignore"), "");
        assert_eq!(suffix("Dockerfile"), "");
        assert_eq!(suffix("a.tar.gz"), ".gz");
        assert_eq!(suffix("a."), "");
    }

    #[test]
    fn count_lines_universal_newlines() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"a"), 1);
        assert_eq!(count_lines(b"a\n"), 1);
        assert_eq!(count_lines(b"a\nb"), 2);
        assert_eq!(count_lines(b"a\r\nb\r\n"), 2);
        assert_eq!(count_lines(b"a\rb"), 2);
        assert_eq!(count_lines(b"\n\n"), 2);
    }

    #[test]
    fn loc_conditions() {
        assert!(counts_loc("Kotlin", ".kt"));
        assert!(!counts_loc("Markdown", ".md"));
        assert!(counts_loc("YAML", ".yml"));
        assert!(counts_loc("Org", ".org"));
        assert!(!counts_loc("JSON", ".json"));
        assert_eq!(language_of(".MD"), Some("Markdown"));
        assert_eq!(language_of(".zzz"), None);
    }

    #[test]
    fn split_camel_matches_regex() {
        let rx = fancy_regex::Regex::new(r"[A-Z]+(?![a-z])|[A-Z]?[a-z]+|\d+").unwrap();
        for name in [
            "ContractRequestHandler",
            "HTTPServerConfig",
            "XMLParser",
            "getUserById",
            "ABC",
            "A",
            "aB",
            "Foo2Bar",
            "v2Api",
            "GraphQLClient",
            "snake_case_name",
            "ABCdef",
            "IOError",
            "x",
            "Ünïcode",
            "",
        ] {
            let normalized = name.replace("GraphQL", "Graphql");
            let expected: Vec<String> = rx
                .find_iter(&normalized)
                .map(|m| m.unwrap().as_str().to_string())
                .filter(|p| p.chars().count() > 1)
                .map(|p| p.to_lowercase())
                .collect();
            assert_eq!(split_camel(name), expected, "{name}");
        }
    }

    #[test]
    fn split_camel_examples() {
        assert_eq!(
            split_camel("ContractRequestHandler"),
            ["contract", "request", "handler"]
        );
        assert_eq!(split_camel("HTTPServer"), ["http", "server"]);
        assert_eq!(split_camel("GraphQLClient"), ["graphql", "client"]);
    }

    #[test]
    fn layers_by_suffix_then_path() {
        assert_eq!(layer_of("OrderController", "/a/b"), "entry");
        assert_eq!(layer_of("PricingService", "/a"), "service");
        assert_eq!(layer_of("NotNull", "/a"), "other");
        assert_eq!(layer_of("PriceRule", "/a"), "rules");
        assert_eq!(layer_of("ToDto", "/x"), "other");
        assert_eq!(
            layer_of("Order", "/src/main/kotlin/x/Entity/Order.kt"),
            "entity"
        );
        assert_eq!(layer_of("OrderDto", "/x/dto/o.kt"), "dto");
        assert_eq!(layer_of("OrderMapper", "/x/entity/o.kt"), "mapping");
    }

    #[test]
    fn ctor_fields_reads_properties() {
        let text = "data class Foo(\n  val id: String,\n  var tags: List<String>? = null,\n  val n: Map<String, Int>\n)";
        let end = text.find("Foo").unwrap() + 3;
        let f = ctor_fields(text, end);
        assert_eq!(
            f,
            vec![
                ("id".to_string(), "String".to_string()),
                ("tags".to_string(), "List<String>?".to_string()),
                ("n".to_string(), "Map<String".to_string()),
            ]
        );
    }

    #[test]
    fn ctor_fields_requires_simple_prefix() {
        let text = "class Foo : Bar(val x: Int)";
        assert_eq!(
            ctor_fields(text, text.find("Foo").unwrap() + 3),
            [] as [(std::string::String, std::string::String); 0]
        );
        let text = "class Foo @Inject constructor(val x: Int)";
        assert_eq!(
            ctor_fields(text, 9),
            vec![("x".to_string(), "Int".to_string())]
        );
        assert_eq!(
            ctor_fields("class Foo", 9),
            [] as [(std::string::String, std::string::String); 0]
        );
    }

    #[test]
    fn enum_values_stops_at_semicolon_and_skips_comments() {
        let text = "enum class S {\n  NEW, IN_PROGRESS, DONE; // trailing\n  fun x() = 1\n}";
        assert_eq!(enum_values(text, 12), ["NEW", "IN_PROGRESS", "DONE"]);
        let text = "enum class S { /* AAA */ OPEN, CLOSED }";
        assert_eq!(enum_values(text, 12), ["OPEN", "CLOSED"]);
        assert_eq!(
            enum_values("enum class S", 12),
            [] as [std::string::String; 0]
        );
        let far = format!("enum class S{} {{ ABC }}", " ".repeat(200));
        assert_eq!(enum_values(&far, 12), [] as [std::string::String; 0]);
    }

    #[test]
    fn extract_classes_collects_kinds_and_docs() {
        let src = "package x\n\n/** An order. More. */\n@Entity\ndata class Order(val id: String)\n\nenum class State { OPEN, CLOSED }\ninterface Repo\nclass PlainService\n";
        let mut out = Vec::new();
        extract_classes("src/main/kotlin/x/Order.kt", src, &mut out);
        let names: Vec<_> = out
            .iter()
            .map(|c| (c.name.as_str(), c.kind.as_str(), c.layer.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("Order", "data class", "other"),
                ("State", "enum class", "other"),
                ("Repo", "interface", "other"),
                ("PlainService", "class", "service"),
            ]
        );
        assert_eq!(out[0].doc, "An order.");
        assert_eq!(
            out[0].fields,
            vec![("id".to_string(), "String".to_string())]
        );
        assert_eq!(out[1].values, ["OPEN", "CLOSED"]);
    }

    #[test]
    fn extract_classes_entity_path_gets_fields() {
        let mut out = Vec::new();
        extract_classes(
            "src/main/kotlin/x/entity/Order.kt",
            "class Order(val id: Int)",
            &mut out,
        );
        assert_eq!(out[0].fields.len(), 1);
        assert_eq!(out[0].layer, "entity");
        let mut out = Vec::new();
        extract_classes("entity/Order.kt", "class Order(val id: Int)", &mut out);
        assert_eq!(
            out[0].fields,
            [] as [(std::string::String, std::string::String); 0]
        );
        assert_eq!(out[0].layer, "entity");
    }

    #[test]
    fn detect_kind_rules() {
        let lf = |pairs: &[(&str, usize)]| -> BTreeMap<String, usize> {
            pairs.iter().map(|(k, v)| ((*k).to_string(), *v)).collect()
        };
        let none = BTreeMap::new();
        assert_eq!(
            detect_kind("notes", &set(&[]), &lf(&[("Org", 3), ("Markdown", 1)])),
            "docs"
        );
        assert_eq!(
            detect_kind("notes", &set(&["kotlin"]), &lf(&[("Org", 3)])),
            "app"
        );
        assert_eq!(detect_kind("x", &set(&["guile"]), &none), "app");
        assert_eq!(
            detect_kind("x-infrastructure", &set(&["guile"]), &none),
            "infra"
        );
        assert_eq!(detect_kind("x", &set(&["terraform"]), &none), "infra");
        assert_eq!(detect_kind("x", &set(&["helm-only"]), &none), "infra");
        assert_eq!(detect_kind("dr-runbooks", &set(&[]), &none), "docs");
        assert_eq!(
            detect_kind("a-test-automation", &set(&["kotlin"]), &none),
            "test"
        );
        assert_eq!(detect_kind("a-test", &set(&["java"]), &none), "test");
        assert_eq!(
            detect_kind("x", &set(&["playwright", "node"]), &none),
            "test"
        );
        assert_eq!(
            detect_kind("tech-nl-github-workflows", &set(&[]), &none),
            "tooling"
        );
        assert_eq!(detect_kind("svc", &set(&["java"]), &none), "app");
        assert_eq!(detect_kind("svc", &set(&[]), &none), "other");
        assert_eq!(
            detect_kind("n", &set(&[]), &lf(&[("Org", 1), ("Python", 3)])),
            "other"
        );
    }

    #[test]
    fn spring_signals() {
        let src = r#"
@RestController
@RequestMapping("/api")
class A {
  @GetMapping(value = "/items")
  @PostMapping(path = ["/items/{id}"])
  @KafkaListener(topics = ["orders.v1"])
  @KafkaListener(topics = "${dyn}")
  @Document(collection = "orders")
  @Document("other")
}"#;
        let (mut eps, mut topics, mut cols) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
        jvm_signals("A.kt", src, &mut eps, &mut topics, &mut cols);
        let got: Vec<_> = eps
            .iter()
            .map(|e| (e.method.as_str(), e.path.as_str()))
            .collect();
        assert_eq!(
            got,
            [("ANY", "/api"), ("GET", "/items"), ("POST", "/items/{id}")]
        );
        assert_eq!(topics, set(&["orders.v1"]));
        assert_eq!(cols, set(&["orders", "other"]));
    }

    #[test]
    fn openapi_extraction() {
        let spec = "openapi: '3.0.1'\ninfo:\n  title: \"Contract Service\"\npaths:\n  /a/{id}:\n    get:\n    delete:\n  /b:\n    post:\n    parameters:\n";
        let (eps, title) = openapi_endpoints("api.yaml", spec).unwrap();
        let got: Vec<_> = eps
            .iter()
            .map(|e| format!("{} {}", e.method, e.path))
            .collect();
        assert_eq!(got, ["GET /a/{id}", "DELETE /a/{id}", "POST /b"]);
        assert_eq!(title.as_deref(), Some("Contract Service"));
        assert!(openapi_endpoints("api.json", spec).is_none());
        assert!(openapi_endpoints("x.yml", "swagger: '2.0'").is_none());
    }

    #[test]
    fn config_topics_need_separator_and_extension() {
        let mut t = BTreeSet::new();
        config_topics(
            "application.yml",
            "kafka:\n  topic: orders.v1\n  topics: plain\n  topic: a-b\n",
            &mut t,
        );
        assert_eq!(t, set(&["orders.v1", "a-b"]));
        let mut t = BTreeSet::new();
        config_topics("a.txt", "topic: orders.v1\n", &mut t);
        assert!(t.is_empty());
    }

    #[test]
    fn dedup_keeps_first() {
        let mk = |m: &str, p: &str, s: &str| Endpoint {
            method: m.into(),
            path: p.into(),
            src: s.into(),
        };
        let out = dedup_endpoints(vec![
            mk("GET", "/a", "1"),
            mk("GET", "/a", "2"),
            mk("POST", "/a", "3"),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].src, "1");
    }

    #[test]
    fn markdown_meta_extracts_title_summary_headings() {
        let readme = "# My Title\n\n[![badge](x)](y)\n\nShort.\n\nThis is the first real paragraph of the readme, long enough.\nSecond line.\n\n## Usage\n### Deep\n#### Skip\n";
        let (t, s, h) = markdown_meta(readme, "fallback");
        assert_eq!(t, "My Title");
        assert_eq!(
            s,
            "This is the first real paragraph of the readme, long enough. Second line."
        );
        assert_eq!(h, ["Usage", "Deep"]);
        let (t, s, h) = markdown_meta("", "fallback");
        assert_eq!((t.as_str(), s.as_str(), h.len()), ("fallback", "", 0));
    }

    #[test]
    fn build_meta_from_pom_gradle_npm() {
        let pom = "<project><parent><artifactId>boot-parent</artifactId><groupId>org.p</groupId></parent><groupId>com.x</groupId><artifactId>svc</artifactId><description> A service </description><dependencies><dependency><artifactId>spring-kafka</artifactId></dependency></dependencies></project>";
        let gradle = "implementation(\"io.mockk:mockk:1.0\")\nimplementation 'org.a:b'";
        let npm =
            r#"{"description": "web app", "dependencies": {"react": "^18.0.0", "@x/y": "~1.2"}}"#;
        let texts = vec![
            ("pom.xml".to_string(), pom.to_string()),
            (
                "deep/er/pom.xml".to_string(),
                "<artifactId>ignored</artifactId>".to_string(),
            ),
            ("build.gradle.kts".to_string(), gradle.to_string()),
            ("web/package.json".to_string(), npm.to_string()),
        ];
        let mut meta = Meta::default();
        let deps = extract_build_meta(&texts, &mut meta);
        assert_eq!(meta.artifact.as_deref(), Some("svc"));
        assert_eq!(meta.group.as_deref(), Some("com.x"));
        assert_eq!(meta.description.as_deref(), Some("A service"));
        assert!(
            deps.contains("spring-kafka")
                && deps.contains("io.mockk:mockk")
                && deps.contains("org.a:b")
        );
        assert!(deps.contains("react") && deps.contains("@x/y") && !deps.contains("ignored"));
        assert_eq!(notable_deps(&deps), ["MockK", "React", "Spring Kafka"]);
    }

    #[test]
    fn description_falls_back_to_catalog_and_package_json() {
        let mut meta = Meta {
            catalog: Some("spec:\n  description: \"Cool thing\"\n".into()),
            ..Meta::default()
        };
        extract_build_meta(&[], &mut meta);
        assert_eq!(meta.description.as_deref(), Some("Cool thing"));
        let mut meta = Meta::default();
        extract_build_meta(
            &[(
                "package.json".into(),
                r#"{"description": "from npm"}"#.into(),
            )],
            &mut meta,
        );
        assert_eq!(meta.description.as_deref(), Some("from npm"));
    }

    #[test]
    fn notable_deps_sorted_unique() {
        let deps = set(&["jackson-core", "jackson-databind", "azure-x", "unrelated"]);
        assert_eq!(notable_deps(&deps), ["Azure SDK", "Jackson"]);
    }

    #[test]
    fn root_package_common_prefix() {
        let mut c = Counter::default();
        c.add("com/ahold/rbp/ctms/handler", 10);
        c.add("com/ahold/rbp/ctms/service", 5);
        c.add("com/ahold/rbp/ctms", 1);
        c.add("example/other", 2);
        let (root, sub) = root_package(&c);
        assert_eq!(root, "com.ahold.rbp.ctms");
        assert_eq!(
            sub.most_common(),
            vec![
                ("handler".into(), 10),
                ("service".into(), 5),
                ("(other) example".into(), 2),
                ("(root)".into(), 1)
            ]
        );
    }

    #[test]
    fn root_package_shortens_when_split() {
        let mut c = Counter::default();
        c.add("com/a/x", 3);
        c.add("com/a/y", 3);
        c.add("com/b", 1);
        let (root, _) = root_package(&c);
        assert_eq!(root, "com.a");
        let (root, sub) = root_package(&Counter::default());
        assert!(root.is_empty() && sub.items.is_empty());
    }

    #[test]
    fn root_package_first_max_wins_ties() {
        let mut c = Counter::default();
        c.add("zeta/one", 3);
        c.add("zeta/two", 3);
        c.add("alpha/x", 3);
        let (root, _) = root_package(&c);
        assert_eq!(root, "zeta");
    }

    #[test]
    fn counter_most_common_is_stable() {
        let mut c = Counter::default();
        c.add("b", 1);
        c.add("a", 1);
        c.add("c", 3);
        c.add("b", 1);
        assert_eq!(
            c.most_common(),
            vec![("c".into(), 3), ("b".into(), 2), ("a".into(), 1)]
        );
    }

    #[test]
    fn todos_limited_and_documents_skipped() {
        let mut todos = Vec::new();
        collect_todos("README.md", "TODO: write docs here", &mut todos);
        assert!(todos.is_empty());
        collect_todos(
            "a.scm",
            "(define x 1)\n;; TODO(me): fix this properly\n;; FIXME ab\n",
            &mut todos,
        );
        assert_eq!(todos.len(), 1);
        assert_eq!(
            (todos[0].line, todos[0].text.as_str()),
            (2, "TODO(me): fix this properly")
        );
        let many = "TODO: something here\n".repeat(100);
        collect_todos("b.kt", &many, &mut todos);
        assert_eq!(todos.len(), MAX_TODOS);
    }

    #[test]
    fn lisp_test_paths() {
        assert!(is_lisp_test("tests/a.scm"));
        assert!(is_lisp_test("src/foo-test.el"));
        assert!(is_lisp_test("test-foo.el"));
        assert!(is_lisp_test("spec/x.el"));
        assert!(!is_lisp_test("src/attest.scm"));
        assert!(!is_lisp_test("src/a/test-b.el"));
    }

    fn lisp(own: &str, imports: &[&str], tests: usize) -> LispFile {
        LispFile {
            own: vec![own.to_string()],
            import_names: imports.iter().map(|s| (*s).to_string()).collect(),
            imports: imports.iter().map(|s| ((*s).to_string(), 1)).collect(),
            tests,
            ..LispFile::default()
        }
    }

    #[test]
    fn lisp_agg_edges_uses_tests() {
        let mut agg = LispAgg::default();
        let mut classes = Vec::new();
        agg.absorb(
            "src/a.scm",
            lisp("(app a)", &["(app b)", "(ice-9 match)", "(app a)"], 0),
            &mut classes,
        );
        agg.absorb(
            "src/b.scm",
            lisp("(app b)", &["(ice-9 match)", "(srfi srfi-1)"], 1),
            &mut classes,
        );
        agg.absorb(
            "tests/t.scm",
            lisp("(app t)", &["(app a)"], 4),
            &mut classes,
        );
        assert_eq!(agg.tests, 5);
        assert_eq!(agg.test_files, ["tests/t.scm"]);
        assert_eq!(
            agg.module_edges(),
            vec![("(app a)".to_string(), "(app b)".to_string())]
        );
        assert_eq!(agg.uses(), ["(ice-9 match)", "(srfi srfi-1)"]);
    }

    #[test]
    fn documented_pct_rounds_half_even() {
        let sym = |public: bool, doc: &str| Symbol {
            public,
            doc: doc.into(),
            ..Symbol::default()
        };
        assert_eq!(documented_pct(&[]), None);
        assert_eq!(documented_pct(&[sym(false, "x")]), None);
        assert_eq!(
            documented_pct(&[sym(true, "d"), sym(true, ""), sym(false, "")]),
            Some(50)
        );
        let eight: Vec<Symbol> = (0..8)
            .map(|i| sym(true, if i == 0 { "d" } else { "" }))
            .collect();
        assert_eq!(documented_pct(&eight), Some(12)); // 12.5 -> 12 like Python's round()
    }

    #[test]
    fn tag_file_chain() {
        let mut tags = BTreeSet::new();
        let mut manifests = Vec::new();
        tag_file("pom.xml", ".xml", "svc/pom.xml", &mut tags, &mut manifests);
        tag_file(
            "ci.yml",
            ".yml",
            ".github/workflows/ci.yml",
            &mut tags,
            &mut manifests,
        );
        tag_file(
            "manifest.scm",
            ".scm",
            "manifest.scm",
            &mut tags,
            &mut manifests,
        );
        tag_file(
            "MyPlaywrightTest.ts",
            ".ts",
            "t/MyPlaywrightTest.ts",
            &mut tags,
            &mut manifests,
        );
        tag_file("main.tf", ".tf", "main.tf", &mut tags, &mut manifests);
        assert_eq!(
            tags,
            set(&[
                "maven",
                "github-actions",
                "guile",
                "guix",
                "playwright",
                "terraform"
            ])
        );
        assert_eq!(manifests, ["svc/pom.xml"]);
    }

    #[test]
    fn config_text_filter() {
        assert!(is_config_text("src/main/resources/application.yml"));
        assert!(is_config_text("deploy/Dockerfile"));
        assert!(!is_config_text("catalog-info.yaml"));
        assert!(!is_config_text("docs/a.yml"));
        assert!(!is_config_text("owasp-suppress.xml"));
        assert!(!is_config_text("README.md"));
        assert!(is_dependency_manifest("a/build.gradle.kts"));
        assert!(!is_dependency_manifest("a/pom.xml.bak"));
    }

    fn project_with_texts(name: &str, texts: &[(&str, &str)]) -> Project {
        Project {
            name: name.to_string(),
            texts: texts
                .iter()
                .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
                .collect(),
            ..Project::default()
        }
    }

    #[test]
    fn linker_whole_words_and_longest_name() {
        let p = project_with_texts(
            "me",
            &[
                (
                    "a.md",
                    "uses foo-bar and foo, also foo-baz? foo_x xfoo foo.\nsee (foo) and foo-bar",
                ),
                ("b.md", "foo foo foo"),
            ],
        );
        let names: Vec<String> = ["me", "foo", "foo-bar", "bar"]
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        let edges = link_one(&p, &names);
        let got: Vec<_> = edges.iter().map(|e| (e.to.as_str(), e.weight)).collect();
        assert_eq!(got, [("foo", 6), ("foo-bar", 2)]);
        assert_eq!(edges[0].evidence, ["a.md", "b.md"]);
        assert_eq!(edges[0].from, "me");
    }

    #[test]
    fn linker_equivalent_to_lookaround_regex() {
        let names = ["foo", "foo-bar", "foo.bar", "a b", "bar", "ünï"];
        let ac = AhoCorasick::builder()
            .match_kind(MatchKind::Standard)
            .build(names)
            .unwrap();
        let mut sorted = names.to_vec();
        sorted.sort_by_key(|n| std::cmp::Reverse(n.len()));
        let pat = sorted
            .iter()
            .map(|n| fancy_regex::escape(n).into_owned())
            .collect::<Vec<_>>()
            .join("|");
        let rx = fancy_regex::Regex::new(&format!(r"(?<![\w-])({pat})(?![\w-])")).unwrap();
        for text in [
            "foo foo-bar foo.bar foo-baz foo.bar-x a b a bc ünï ünïx",
            "xfoo foo_ foo.bar.foo bar-foo bar foo-bar-foo",
            "(foo)[foo-bar]\"foo.bar\" a b-c",
            "",
            "bar",
        ] {
            let expected: Vec<&str> = rx.find_iter(text).map(|m| m.unwrap().as_str()).collect();
            let got: Vec<&str> = word_matches(&ac, text)
                .into_iter()
                .map(|i| names[i])
                .collect();
            assert_eq!(got, expected, "{text:?}");
        }
    }

    #[test]
    fn linker_without_others_is_empty() {
        let p = project_with_texts("solo", &[("a", "solo")]);
        assert!(link_one(&p, &["solo".to_string()]).is_empty());
        assert!(link_one(&p, &[]).is_empty());
    }

    #[test]
    fn term_stats_weights_and_limits() {
        let class = |n: &str, layer: &str, fields: bool| ClassInfo {
            name: n.into(),
            layer: layer.into(),
            fields: if fields {
                vec![("a".into(), "b".into())]
            } else {
                vec![]
            },
            ..ClassInfo::default()
        };
        let p1 = Project {
            name: "p1".into(),
            classes: vec![
                class("ContractService", "service", false),
                class("ContractEntity", "entity", false),
                class("Agreement2Dto", "dto", true),
            ],
            ..Project::default()
        };
        let p2 = Project {
            name: "p2".into(),
            classes: vec![class("ContractHandler", "entry", false)],
            ..Project::default()
        };
        let terms = term_stats(&[p1, p2]);
        assert_eq!(terms["contract"].score, 1 + 3 + 1);
        assert_eq!(terms["contract"].projects["p1"], 2);
        assert_eq!(terms["contract"].projects["p2"], 1);
        assert_eq!(
            terms["contract"].classes,
            ["ContractService", "ContractEntity", "ContractHandler"]
        );
        assert_eq!(terms["agreement"].score, 3);
        assert!(
            !terms.contains_key("service")
                && !terms.contains_key("dto")
                && !terms.contains_key("2")
        );
    }

    #[test]
    fn scan_files_end_to_end_on_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("proj");
        let w = |rel: &str, body: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        };
        w(
            "README.md",
            "# Proj\n\nA project readme paragraph that is definitely longer than forty characters.\n\n## Usage\n",
        );
        w(
            "pom.xml",
            "<artifactId>proj</artifactId><groupId>g</groupId>",
        );
        w(
            "src/main/kotlin/com/acme/app/Svc.kt",
            "package com.acme.app\nclass OrderService\n@GetMapping(\"/x\")\n",
        );
        w(
            "src/main/kotlin/com/acme/app/Dto.kt",
            "data class OrderDto(val id: String)\n",
        );
        w("src/test/kotlin/com/acme/app/SvcTest.kt", "class SvcTest\n");
        w(
            "deploy/openapi.yaml",
            "openapi: 3.0.0\npaths:\n  /y:\n    get:\n",
        );
        w("node_modules/skip/index.js", "x\n");
        w("big.json", &"a\n".repeat(10));
        let files = textutil::walk(&root);
        let scan = Scan::run(&root, &files);
        assert_eq!(files.len(), 7);
        assert_eq!(scan.tags, set(&["maven", "kotlin"]));
        assert_eq!(scan.lang_files["Kotlin"], 3);
        assert_eq!(scan.lang_loc.most_common()[0], ("Kotlin".to_string(), 5));
        assert!(
            scan.lang_loc.index.contains_key("YAML") && !scan.lang_loc.index.contains_key("JSON")
        );
        assert_eq!(scan.manifests, ["pom.xml"]);
        let names: Vec<_> = scan.classes.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["OrderDto", "OrderService"]);
        assert_eq!(scan.endpoints.len(), 1);
        assert_eq!(scan.pkg_dirs.items, vec![("com/acme/app".to_string(), 2)]);
        let (root_pkg, _) = root_package(&scan.pkg_dirs);
        assert_eq!(root_pkg, "com.acme.app");
        let text_names: Vec<_> = scan.texts.iter().map(|(r, _)| r.as_str()).collect();
        assert_eq!(
            text_names,
            ["README.md", "big.json", "deploy/openapi.yaml", "pom.xml"]
        );
        let mut meta = Meta::default();
        extract_doc_meta(&scan.texts, "proj", &mut meta);
        assert_eq!(meta.readme_title, "Proj");
        let deps = extract_build_meta(&scan.texts, &mut meta);
        assert!(deps.contains("proj"));
        assert_eq!(visible_dirs(&root), ["deploy", "src"]);
    }

    #[test]
    fn catalog_text_is_kept_in_meta() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("catalog-info.yaml"), "description: hi\n").unwrap();
        let scan = Scan::run(dir.path(), &[dir.path().join("catalog-info.yaml")]);
        assert_eq!(scan.meta.catalog.as_deref(), Some("description: hi\n"));
        assert_eq!(scan.texts.len(), 1);
    }

    #[test]
    fn char_prefix_respects_boundaries() {
        assert_eq!(char_prefix("héllo", 2), "hé");
        assert_eq!(char_prefix("ab", 5), "ab");
    }

    #[test]
    fn extractors_tolerate_bad_offsets() {
        // Offsets inside a multibyte char or past the end must not panic.
        assert_eq!(ctor_fields("é(val a: Int)", 1).len(), 0);
        assert_eq!(ctor_fields("x", 99).len(), 0);
        assert_eq!(enum_values("é{A_B}", 1).len(), 0);
        assert_eq!(enum_values("x", 99).len(), 0);
        assert_eq!(enum_values("enum E {A_B, C_D}", 6), ["A_B", "C_D"]);
        assert_eq!(
            ctor_fields("class A(val x: Int)", 7),
            [("x".into(), "Int".into())]
        );
        assert_eq!(ctor_fields("class A)(val x: Int", 7).len(), 0);
    }

    #[test]
    fn read_if_checks_size_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.txt");
        fs::write(&p, "abc").unwrap();
        assert_eq!(read_if(&p, |s| s <= 3).unwrap().unwrap(), b"abc");
        assert_eq!(read_if(&p, |s| s < 3).unwrap_err(), 3);
        assert_eq!(
            read_if(&dir.path().join("nope"), |_| true).unwrap_err(),
            u64::MAX
        );
        // A directory opens but cannot be read.
        assert!(
            read_if(dir.path(), |_| true).is_ok_and(|b| b.is_none())
                || read_if(dir.path(), |_| true).is_err()
        );
    }

    #[test]
    fn scan_respects_text_cap_in_file_order() {
        let dir = tempfile::tempdir().unwrap();
        let n = MAX_TEXT_FILES + SCAN_CHUNK + 5;
        let files: Vec<PathBuf> = (0..n)
            .map(|i| {
                let p = dir.path().join(format!("f{i:05}.txt"));
                fs::write(&p, "x\n").unwrap();
                p
            })
            .collect();
        let scan = Scan::run(dir.path(), &files);
        assert_eq!(scan.texts.len(), MAX_TEXT_FILES);
        assert_eq!(scan.texts[0].0, "f00000.txt");
        assert_eq!(
            scan.texts[MAX_TEXT_FILES - 1].0,
            format!("f{:05}.txt", MAX_TEXT_FILES - 1)
        );
    }

    #[test]
    fn analyze_project_survives_odd_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("odd-proj");
        let mut deep_dir = root.clone();
        for i in 0..40 {
            deep_dir.push(format!("d{i}"));
        }
        fs::create_dir_all(&deep_dir).unwrap();
        fs::create_dir_all(root.join("src/main/kotlin/é")).unwrap();
        let w = |rel: &str, bytes: &[u8]| fs::write(root.join(rel), bytes).unwrap();
        w("blob.bin", &[0, 159, 146, 150, 255, 0]);
        w("bad.md", &[0xff, 0xfe, b'#', b' ', 0xc3]);
        w("bad.kt", &[b'c', b'l', 0xe9, b'\n', 0xff]);
        w("empty.kt", b"");
        w("empty.yaml", b"");
        w("empty.org", b"");
        w("catalog-info.yaml", b"");
        w("日本語.md", "# 見出し\n\n本文本文本文本文本文本文本文本文本文本文本文本文本文本文本文本文本文本文本文\n".as_bytes());
        w(
            "src/main/kotlin/é/Ünï.kt",
            "package é\nenum class E { A_B, C_D\n".as_bytes(),
        );
        w("src/main/kotlin/é/T.kt", b"data class T(val a: Int\n");
        w("ünï.scm", b"(define-module (a b)\n(use-modules (c d)");
        w("x.el", b"(defun");
        w("pom.xml", b"<artifactId>");
        w("Dockerfile", &[0xff, b'F']);
        fs::write(deep_dir.join("deep.txt"), "TODO: something deep here\n").unwrap();
        let p = analyze_project(&root);
        assert_eq!(p.name, "odd-proj");
        assert!(p.total_files >= 14);
        let linked = analyze_linked(&root, &["other".to_string()]);
        assert_eq!(linked.texts.len(), 0);
    }
}
