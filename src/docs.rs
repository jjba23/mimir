//! Markdown and Org document scanning: structure, prose, links, tasks and definitions.
//!
//! Documentation is where a project explains itself, so this module reads it as data: headings, front matter,
//! code and diagram blocks, tables, checkboxes and TODO states, links, property drawers and the definition
//! conventions people actually use (definition lists, glossary tables, `**Term** — explanation`, "X means Y").
//! Nothing is rendered here; [`crate::analyze`] aggregates the facts and [`crate::render`] presents them.

#![allow(clippy::case_sensitive_file_extension_comparisons)] // the name is lowercased before comparing

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::model::DefinedTerm;
use crate::textutil::{first_sentence, prefix, re, squash};

/// Facts extracted from one documentation file.
#[derive(Debug, Clone, Default)]
pub struct DocFacts {
    /// Relative path of the file.
    pub path: String,
    /// `markdown` or `org`.
    pub format: &'static str,
    /// Title from the front matter, `#+TITLE`, or the first heading.
    pub title: String,
    /// First prose paragraph (max 400 chars).
    pub summary: String,
    /// All headings, cleaned of markup (max 120 chars each).
    pub headings: Vec<String>,
    /// Code-block language -> blocks (unlabelled blocks count as `text`).
    pub code_blocks: BTreeMap<String, usize>,
    /// Diagram language -> blocks (`mermaid`, `plantuml`, ...).
    pub diagrams: BTreeMap<String, usize>,
    /// Tables (Markdown separator rows, Org table blocks).
    pub tables: usize,
    /// Unchecked checkboxes and open TODO states.
    pub tasks_open: usize,
    /// Checked checkboxes and done TODO states.
    pub tasks_done: usize,
    /// Links to files, anchors and ids.
    pub links_internal: usize,
    /// Links to `http(s)://` and `mailto:` targets.
    pub links_external: usize,
    /// Declared keywords and tags, sorted and unique.
    pub keywords: Vec<String>,
    /// Front matter / keyword / property values (first value wins).
    pub front_matter: BTreeMap<String, String>,
    /// Definitions stated in the prose or in a glossary section.
    pub definitions: Vec<DefinedTerm>,
}

/// Diagram languages worth calling out separately from code blocks.
const DIAGRAM_LANGS: &[&str] = &[
    "mermaid",
    "plantuml",
    "graphviz",
    "dot",
    "d2",
    "vega",
    "vega-lite",
    "wavedrom",
    "nomnoml",
];

/// Terms that are headings or filler rather than domain vocabulary.
const GENERIC_TERMS: &[&str] = &[
    "the",
    "this",
    "that",
    "note",
    "notes",
    "example",
    "examples",
    "usage",
    "install",
    "installation",
    "license",
    "licence",
    "summary",
    "overview",
    "introduction",
    "requirements",
    "features",
    "contents",
    "table of contents",
    "readme",
    "todo",
    "changelog",
    "news",
    "contributing",
    "development",
    "testing",
    "configuration",
    "options",
    "commands",
    "references",
    "links",
    "see also",
    "background",
    "motivation",
    "goals",
    "non-goals",
    "design",
    "architecture",
    "api",
    "roadmap",
    "acknowledgements",
    "credits",
    "copyright",
    "status",
    "why",
    "what",
    "how",
    "term",
    "terms",
    "definition",
    "definitions",
    "meaning",
    "description",
    "value",
    "analysis",
    "changes",
    "limits",
    "performance",
    "releasing",
    "projects",
    "project",
    "readme",
];

static MD_HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^(#{1,6})[ \t]+(.+?)[ \t]*#*\s*$"));
static MD_FENCE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*(`{3,}|~{3,})[ \t]*([^\s`]*)"));
static MD_TABLE_SEP: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?m)^[ \t]*\|?[ \t]*:?-{3,}:?[ \t]*(\|[ \t]*:?-{3,}:?[ \t]*)+\|?[ \t]*$")
});
static MD_TASK: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^[ \t]*[-*+][ \t]+\[([ xX\-])\][ \t]*(.*)$"));
static MD_LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\]\(([^)\s]+)"));
static MD_REF_LINK: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*\[[^\]]+\]:[ \t]*(\S+)"));
static MD_INLINE_LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[\[([^\]\[]+)\](?:\[[^\]]*\])?\]"));
static MD_EMPHASIS: LazyLock<Regex> = LazyLock::new(|| re(r"\*\*\*|\*\*|\*|__|~~|`"));
static MD_IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r"!\[([^\]]*)\]\([^)]*\)"));
static MD_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)(?:^|\s)#([A-Za-z][\w-]{1,30})\b"));
static MD_HTML: LazyLock<Regex> = LazyLock::new(|| re(r"</?[A-Za-z][^>]*>"));
static MD_DEF_BOLD: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?m)^\s*[-*+]\s+\*\*([^*\n]{2,40})\*\*\s*(?:[:—–]|-{1,2})\s*(.{10,300})$")
});
static MD_DEF_TICK: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^\s*[-*+]\s+`([^`\n]{2,40})`\s*(?:[:—–]|-{1,2})\s*(.{10,300})$"));
static MD_DEF_PLAIN: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^\s*[-*+]\s+([A-Za-z][\w \-]{1,40})\s*:\s*(.{10,300})$"));
static MD_DEF_LIST: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^([A-Za-z][^\n:]{1,40})\n:[ \t]+(.{10,300})$"));
static MD_DEF_IS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"\b([A-Za-z][A-Za-z0-9]+(?:[ \-][A-Za-z][A-Za-z0-9]+){0,4})\s+(?:is|are|means|refers to|stands for|denotes)\s+(?:a|an|the)?\s*([^.\n]{10,200})",
    )
});
static ORG_HEADING: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^(\*+)[ \t]+(.+?)[ \t]*$"));
static ORG_KEYWORD: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?mi)^#\+([A-Z_]+):[ \t]*(.*?)[ \t]*$"));
static ORG_SRC: LazyLock<Regex> = LazyLock::new(|| re(r"(?mi)^[ \t]*#\+begin_src[ \t]+([\w+-]+)"));
static ORG_CHECK: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*[-+][ \t]+\[([ xX\-])\]"));
static ORG_LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[\[([^\]\[]+)\](?:\[[^\]]*\])?\]"));
static ORG_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*\|.*\|[ \t]*$"));
static ORG_PROPERTIES: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?ms)^[ \t]*:PROPERTIES:[ \t]*\n(.*?)\n[ \t]*:END:"));
static ORG_PROPERTY: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^[ \t]*:([A-Za-z_]+):[ \t]*(.+)$"));
static ORG_TODO_KEYWORDS: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?mi)^#\+(?:SEQ_)?TODO:[ \t]*(.+)$"));
static ORG_DEF: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^[ \t]*[-+*][ \t]+(.+?)[ \t]+::[ \t]+(.+)$"));
static ORG_HEADING_DEF: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^\*+[ \t]+(.+?)\n[ \t]*\n?([A-Z].{20,300})$"));
static DEF_SECTION: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(glossary|terminology|vocabulary|concepts?|ubiquitous language|domain (model|terms?)|definitions?)$",
    )
});
static TABLE_ROW: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?m)^[ \t]*\|[ \t]*([^|\n]{2,50}?)[ \t]*\|[ \t]*([^|\n]{10,300}?)[ \t]*\|")
});

/// Parse one Markdown or Org document; `None` for other files.
#[must_use]
pub fn doc_file(rel: &str, text: &str) -> Option<DocFacts> {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_lowercase();
    if name.ends_with(".md") || name.ends_with(".markdown") {
        Some(markdown_file(rel, text))
    } else if name.ends_with(".org") {
        Some(org_file(rel, text))
    } else {
        None
    }
}

/// Whether `lang` names a diagram language.
fn is_diagram(lang: &str) -> bool {
    DIAGRAM_LANGS.contains(&lang.to_lowercase().as_str())
}

/// Record a code block under its language (or `text`).
fn count_block(
    blocks: &mut BTreeMap<String, usize>,
    diagrams: &mut BTreeMap<String, usize>,
    lang: &str,
) {
    let lang = if lang.is_empty() { "text" } else { lang };
    *blocks.entry(lang.to_lowercase()).or_insert(0) += 1;
    if is_diagram(lang) {
        *diagrams.entry(lang.to_lowercase()).or_insert(0) += 1;
    }
}

/// Classify a link target as internal or external.
fn count_link(target: &str, internal: &mut usize, external: &mut usize) -> bool {
    let t = target.trim();
    if t.is_empty() || t.starts_with('#') {
        return false;
    }
    if t.starts_with("http://") || t.starts_with("https://") || t.starts_with("mailto:") {
        *external += 1;
        return true;
    }
    *internal += 1;
    true
}

/// Strip Markdown inline markup from `s`.
fn strip_markdown(s: &str) -> String {
    let s = MD_IMAGE.replace_all(s, "$1");
    let s = MD_INLINE_LINK.replace_all(&s, "$1");
    let s = MD_LINK.replace_all(&s, "");
    let s = MD_HTML.replace_all(&s, " ");
    let s = MD_EMPHASIS.replace_all(&s, "");
    squash(&s)
}

/// Split a comma/space separated keyword list.
fn split_keywords(s: &str) -> Vec<String> {
    s.split([',', ';', ' '])
        .map(str::trim)
        .filter(|w| !w.is_empty() && w.len() <= 40)
        .map(|w| w.trim_matches(['\'', '"', ':', '#', '[', ']']).to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// YAML front matter at the top of a Markdown file: key -> value, lists joined with commas.
fn front_matter(text: &str) -> (BTreeMap<String, String>, &str) {
    let mut out = BTreeMap::new();
    let trimmed = text.trim_start_matches(['\u{feff}', ' ', '\n', '\r']);
    if !trimmed.starts_with("---") {
        return (out, text);
    }
    let mut lines = trimmed.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    if first.trim() != "---" {
        return (out, text);
    }
    let mut consumed = first.len();
    let mut key = String::new();
    for line in lines {
        consumed += line.len();
        let t = line.trim();
        if t == "---" || t == "..." {
            let rest = trimmed.get(consumed..).unwrap_or_default();
            return (out, rest);
        }
        if let Some((k, v)) = t.split_once(':') {
            let k = k.trim().to_lowercase();
            let v = v.trim();
            if v.starts_with('[') {
                out.insert(k.clone(), split_keywords(v).join(", "));
            } else if v.is_empty() {
                key = k;
            } else {
                out.insert(k, v.trim_matches(['\'', '"']).to_string());
            }
        } else if let Some(item) = t.strip_prefix("- ")
            && !key.is_empty()
        {
            let entry = out.entry(key.clone()).or_default();
            if !entry.is_empty() {
                entry.push_str(", ");
            }
            entry.push_str(item.trim().trim_matches(['\'', '"']));
        }
    }
    (out, trimmed)
}

/// Whether the link whose bracketed text ends right before `before` is an image (`![...](...)`).
fn is_image_link(before: &str) -> bool {
    let b = before.as_bytes();
    let mut depth = 0i32;
    for i in (0..b.len()).rev() {
        match b.get(i) {
            Some(b']') => depth += 1,
            Some(b'[') => {
                if depth == 0 {
                    return i > 0 && b.get(i - 1) == Some(&b'!');
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    false
}

/// Parse a Markdown file.
#[must_use]
pub fn markdown_file(rel: &str, text: &str) -> DocFacts {
    let (meta, body) = front_matter(text);
    let mut f = DocFacts {
        path: rel.to_string(),
        format: "markdown",
        front_matter: meta.clone(),
        ..DocFacts::default()
    };
    let mut keywords: BTreeSet<String> = BTreeSet::new();
    for key in ["keywords", "tags", "topics"] {
        if let Some(v) = meta.get(key) {
            keywords.extend(split_keywords(v));
        }
    }
    if let Some(t) = meta.get("title")
        && !t.is_empty()
    {
        f.title = strip_markdown(t);
    }
    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_len = 0;
    let mut prose = String::with_capacity(body.len());
    for line in body.lines() {
        if let Some(c) = MD_FENCE.captures(line) {
            let marker = c.get(1).map_or("", |m| m.as_str());
            let len = marker.chars().count();
            let ch = marker.chars().next().unwrap_or('`');
            if !in_fence {
                in_fence = true;
                fence_char = ch;
                fence_len = len;
                let lang = c.get(2).map_or("", |m| m.as_str());
                count_block(&mut f.code_blocks, &mut f.diagrams, lang);
            } else if ch == fence_char && len >= fence_len {
                in_fence = false;
            }
            prose.push('\n');
            continue;
        }
        if !in_fence {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    let prose = prose.as_str();
    for c in MD_HEADING.captures_iter(prose) {
        if let Some(title) = c.get(2) {
            let clean = strip_markdown(title.as_str());
            if f.title.is_empty() && c.get(1).is_some_and(|h| h.as_str() == "#") {
                f.title.clone_from(&clean);
            }
            if !clean.is_empty() {
                f.headings.push(prefix(&clean, 120));
            }
        }
    }
    for c in MD_TASK.captures_iter(prose) {
        match c.get(1).map(|m| m.as_str()) {
            Some("x" | "X") => f.tasks_done += 1,
            _ => f.tasks_open += 1,
        }
    }
    for c in MD_LINK.captures_iter(prose) {
        if let Some(target) = c.get(1) {
            let start = c.get(0).map_or(0, |m| m.start());
            let before = prose.get(..start).unwrap_or_default();
            if !is_image_link(before) {
                count_link(
                    target.as_str(),
                    &mut f.links_internal,
                    &mut f.links_external,
                );
            }
        }
    }
    for c in MD_REF_LINK.captures_iter(prose) {
        if let Some(target) = c.get(1) {
            count_link(
                target.as_str(),
                &mut f.links_internal,
                &mut f.links_external,
            );
        }
    }
    f.tables = MD_TABLE_SEP.find_iter(prose).count();
    for c in MD_TAG.captures_iter(prose) {
        if let Some(tag) = c.get(1) {
            keywords.insert(tag.as_str().to_string());
        }
    }
    f.keywords = keywords.into_iter().collect();
    f.summary = markdown_summary(prose);
    f.definitions = markdown_definitions(rel, prose);
    f
}

/// First prose paragraph of an Org body (keywords, drawers, headings, blocks, tables and task lines skipped).
fn org_paragraph(text: &str) -> String {
    static REMOVE: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?is:#\+begin_\w+.*?#\+end_\w+)|(?m:^[ \t]*#\+.*$)|(?ms:^[ \t]*:PROPERTIES:.*?:END:)|(?m:^[ \t]*\*+[ \t]+.*$)|(?m:^[ \t]*\|.*$)|(?m:^[ \t]*[-+][ \t]+\[[ xX-]\].*$)",
        )
    });
    let body = REMOVE.replace_all(text, "\n\n");
    for block in body.split("\n\n") {
        let b = squash(&strip_org(block));
        if b.chars().count() > 40 && !b.starts_with(['#', '*', '|', ':', '-', '[', '+', '=']) {
            return prefix(&b, 400);
        }
    }
    String::new()
}

/// First prose paragraph of a Markdown body (badges, headings, fences and tables skipped).
fn markdown_summary(body: &str) -> String {
    static FENCE_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)```.*?```|~~~.*?~~~"));
    static HTML_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<[^>]+>.*?</[^>]+>"));
    static LINK_ONLY: LazyLock<Regex> = LazyLock::new(|| re(r"^\[[^\]]*\](\([^)]*\))?:?$"));
    let without = FENCE_BLOCK.replace_all(body, "");
    let without = HTML_BLOCK.replace_all(&without, "");
    for block in without.split("\n\n") {
        let text = squash(&strip_markdown(&MD_HEADING.replace_all(block, "")));
        if text.chars().count() < 40 {
            continue;
        }
        if LINK_ONLY.is_match(&text)
            || ["[", "|", "```", "<", "![", "---", ">"]
                .iter()
                .any(|p| text.starts_with(p))
        {
            continue;
        }
        return prefix(&text, 400);
    }
    String::new()
}

/// Definitions from Markdown conventions, including any glossary section.
fn markdown_definitions(rel: &str, body: &str) -> Vec<DefinedTerm> {
    let mut out: Vec<DefinedTerm> = Vec::new();
    let mut push = |term: &str, definition: &str| {
        add_definition(&mut out, rel, term, definition);
    };
    for c in MD_DEF_BOLD.captures_iter(body) {
        if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
            push(t.as_str(), d.as_str());
        }
    }
    for c in MD_DEF_TICK.captures_iter(body) {
        if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
            push(t.as_str(), d.as_str());
        }
    }
    for c in MD_DEF_PLAIN.captures_iter(body) {
        if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
            push(t.as_str(), d.as_str());
        }
    }
    for c in MD_DEF_LIST.captures_iter(body) {
        if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
            push(t.as_str(), d.as_str());
        }
    }
    for c in MD_DEF_IS.captures_iter(body) {
        if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
            push(t.as_str(), d.as_str());
        }
    }
    for section in definition_sections(body, true) {
        for c in TABLE_ROW.captures_iter(section) {
            if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
                push(t.as_str(), d.as_str());
            }
        }
        for c in MD_DEF_BOLD.captures_iter(section) {
            if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
                push(t.as_str(), d.as_str());
            }
        }
        for c in MD_DEF_LIST.captures_iter(section) {
            if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
                push(t.as_str(), d.as_str());
            }
        }
    }
    out.truncate(120);
    out
}

/// The text under every heading that names a glossary/terminology section, until the next heading of the same or a
/// higher level.
fn definition_sections(body: &str, markdown: bool) -> Vec<&str> {
    let mut sections = Vec::new();
    let mut current: Option<(usize, usize)> = None;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let line_start = offset;
        offset += line.len();
        let heading = if markdown {
            MD_HEADING.captures(line).map(|c| {
                (
                    c.get(1).map_or("", |m| m.as_str()).len(),
                    c.get(2).map_or("", |m| m.as_str()).to_string(),
                )
            })
        } else {
            ORG_HEADING.captures(line).map(|c| {
                (
                    c.get(1).map_or("", |m| m.as_str()).len(),
                    c.get(2).map_or("", |m| m.as_str()).to_string(),
                )
            })
        };
        let Some((level, title)) = heading else {
            continue;
        };
        if let Some((start_level, start)) = current
            && level <= start_level
        {
            if let Some(sec) = body.get(start..line_start) {
                sections.push(sec);
            }
            current = None;
        }
        if DEF_SECTION.is_match(strip_markdown(&strip_org(&title)).trim()) {
            current = Some((level, offset));
        }
    }
    if let Some((_, start)) = current
        && let Some(sec) = body.get(start..)
    {
        sections.push(sec);
    }
    sections
}

/// Strip Org markup from `s`.
fn strip_org(s: &str) -> String {
    let s = ORG_LINK.replace_all(s, "$1");
    let s = MD_EMPHASIS.replace_all(&s, "");
    squash(&s)
}

/// Add a definition, skipping noise and preferring the most explanatory wording.
fn add_definition(out: &mut Vec<DefinedTerm>, file: &str, term: &str, definition: &str) {
    let term = strip_markdown(&strip_org(term))
        .trim_matches(['*', '=', '~', '`', ':', '-', ' '])
        .to_string();
    let definition = {
        let d = strip_markdown(&strip_org(definition));
        let d = d
            .trim_matches(['*', '=', '~', '`', ' '])
            .trim_end_matches([':', ',', ';']);
        prefix(&squash(d), 320)
    };
    if !plausible_term(&term) || definition.chars().count() < 10 {
        return;
    }
    if !crate::textutil::looks_like_explanation(&definition) {
        return;
    }
    let low = term.to_lowercase();
    if let Some(existing) = out.iter_mut().find(|d| d.term.to_lowercase() == low) {
        if definition.chars().count() > existing.definition.chars().count() + 10 {
            existing.definition = definition;
            existing.file = file.to_string();
        }
        return;
    }
    out.push(DefinedTerm {
        term,
        definition,
        file: file.to_string(),
    });
}

/// Whether `term` looks like a domain term rather than a heading or a sentence fragment.
fn plausible_term(term: &str) -> bool {
    let count = term.chars().count();
    if !(2..=50).contains(&count) || !term.chars().any(char::is_alphabetic) {
        return false;
    }
    let low = term.to_lowercase();
    if GENERIC_TERMS.contains(&low.as_str()) {
        return false;
    }
    if low.split_whitespace().next().is_some_and(|w| {
        matches!(
            w,
            "the" | "a" | "an" | "it" | "this" | "that" | "these" | "those" | "we" | "you"
        )
    }) {
        return false;
    }
    if low.starts_with("http") || low.contains("://") || low.contains('|') {
        return false;
    }
    // A term is not a sentence: at most four words, and no terminal punctuation.
    if term.split_whitespace().count() > 5 || term.ends_with(['.', '!', '?']) {
        return false;
    }
    true
}

/// Parse an Org file.
#[must_use]
pub fn org_file(rel: &str, text: &str) -> DocFacts {
    let mut f = DocFacts {
        path: rel.to_string(),
        format: "org",
        ..DocFacts::default()
    };
    let mut meta = BTreeMap::new();
    for c in ORG_KEYWORD.captures_iter(text) {
        if let (Some(k), Some(v)) = (c.get(1), c.get(2)) {
            meta.entry(k.as_str().to_lowercase())
                .or_insert_with(|| v.as_str().trim().to_string());
        }
    }
    let (open, done) = todo_keywords(text);
    for c in ORG_HEADING.captures_iter(text) {
        let Some(raw) = c.get(2) else { continue };
        let (keyword, title) = split_org_heading(raw.as_str(), &open, &done);
        if !title.is_empty() {
            f.headings.push(prefix(&title, 120));
        }
        if let Some(kw) = keyword {
            if open.contains(&kw) {
                f.tasks_open += 1;
            } else if done.contains(&kw) {
                f.tasks_done += 1;
            }
        }
    }
    for line in text.lines() {
        if let Some(c) = ORG_SRC.captures(line)
            && let Some(lang) = c.get(1)
        {
            count_block(&mut f.code_blocks, &mut f.diagrams, lang.as_str());
        }
    }
    for c in ORG_CHECK.captures_iter(text) {
        match c.get(1).map(|m| m.as_str()) {
            Some("x" | "X") => f.tasks_done += 1,
            _ => f.tasks_open += 1,
        }
    }
    for c in ORG_LINK.captures_iter(text) {
        if let Some(target) = c.get(1) {
            let t = target.as_str();
            let internal = t.starts_with("file:")
                || t.starts_with('#')
                || t.starts_with("id:")
                || (!t.contains("://") && !t.starts_with("mailto:"));
            if !(t.starts_with("file:")) {
                count_link(t, &mut f.links_internal, &mut f.links_external);
            } else if internal {
                f.links_internal += 1;
            }
        }
    }
    let mut tables = 0;
    let mut in_table = false;
    for line in text.lines() {
        if ORG_TABLE.is_match(line) {
            if !in_table {
                tables += 1;
                in_table = true;
            }
        } else {
            in_table = false;
        }
    }
    f.tables = tables;
    for c in ORG_PROPERTIES.captures_iter(text) {
        if let Some(body) = c.get(1) {
            for p in ORG_PROPERTY.captures_iter(body.as_str()) {
                if let (Some(k), Some(v)) = (p.get(1), p.get(2)) {
                    meta.entry(k.as_str().to_lowercase())
                        .or_insert_with(|| v.as_str().trim().to_string());
                }
            }
        }
    }
    for key in ["keywords", "filetags"] {
        if let Some(v) = meta.get(key) {
            let tags = if key == "filetags" {
                v.split(':')
                    .map(str::trim)
                    .filter(|w| !w.is_empty())
                    .map(str::to_string)
                    .collect()
            } else {
                split_keywords(v)
            };
            f.keywords.extend(tags);
        }
    }
    f.keywords.sort();
    f.keywords.dedup();
    f.title = meta
        .get("title")
        .map(|t| strip_org(t))
        .filter(|t| !t.is_empty())
        .or_else(|| f.headings.first().cloned())
        .unwrap_or_default();
    f.summary = org_paragraph(text);
    if let Some(desc) = meta.get("description") {
        f.front_matter
            .insert("description".to_string(), strip_org(desc));
    }
    for key in ["author", "date", "language", "subtitle", "category"] {
        if let Some(v) = meta.get(key) {
            f.front_matter.insert(key.to_string(), v.clone());
        }
    }
    f.definitions = org_definitions(rel, text);
    f
}

/// Open and done TODO keywords of an Org file (defaults plus `#+TODO:`/`#+SEQ_TODO:`).
fn todo_keywords(text: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut open: BTreeSet<String> = ["TODO", "NEXT", "WAIT", "WAITING", "HOLD", "IN-PROGRESS"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut done: BTreeSet<String> = ["DONE", "CANCELLED", "CANCELED", "CLOSED"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if let Some(c) = ORG_TODO_KEYWORDS.captures(text)
        && let Some(list) = c.get(1)
    {
        open.clear();
        done.clear();
        let mut target = &mut open;
        for w in list.as_str().split_whitespace() {
            if w == "|" {
                target = &mut done;
                continue;
            }
            let name = w.split('(').next().unwrap_or(w);
            if !name.is_empty() {
                target.insert(name.to_string());
            }
        }
    }
    (open, done)
}

/// Split an Org heading into its TODO keyword (when it is one of `open`/`done`) and its cleaned title.
fn split_org_heading(
    raw: &str,
    open: &BTreeSet<String>,
    done: &BTreeSet<String>,
) -> (Option<String>, String) {
    let mut rest = raw.trim();
    let first = rest.split_whitespace().next().unwrap_or("");
    let bare = first.split('(').next().unwrap_or(first);
    let keyword = (open.contains(bare) || done.contains(bare)).then(|| bare.to_string());
    if !first.is_empty() && keyword.is_some() {
        rest = rest.get(first.len()..).unwrap_or_default().trim_start();
    }
    // Priority cookie `[#A]`.
    if rest.starts_with("[#") && rest.get(2..3).is_some() {
        rest = rest.get(4..).unwrap_or_default().trim_start();
    }
    // Trailing tags `:tag:other:`.
    if rest.ends_with(':')
        && let Some(at) = rest.rfind(" :")
        && rest.get(at..).is_some_and(|t| t.matches(':').count() >= 2)
    {
        rest = rest.get(..at).unwrap_or(rest);
    }
    (keyword, strip_org(rest).trim().to_string())
}

/// Definitions from Org description lists, glossary sections and heading + paragraph pairs.
fn org_definitions(rel: &str, text: &str) -> Vec<DefinedTerm> {
    let mut out: Vec<DefinedTerm> = Vec::new();
    let mut push = |term: &str, definition: &str| add_definition(&mut out, rel, term, definition);
    for c in ORG_DEF.captures_iter(text) {
        if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
            push(t.as_str(), d.as_str());
        }
    }
    for c in ORG_HEADING_DEF.captures_iter(text) {
        if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
            push(t.as_str(), d.as_str());
        }
    }
    for section in definition_sections(text, false) {
        for c in TABLE_ROW.captures_iter(section) {
            if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
                push(t.as_str(), d.as_str());
            }
        }
        for c in ORG_DEF.captures_iter(section) {
            if let (Some(t), Some(d)) = (c.get(1), c.get(2)) {
                push(t.as_str(), d.as_str());
            }
        }
    }
    out.truncate(120);
    out
}

/// First sentence of a definition, for one-line displays.
#[must_use]
pub fn one_sentence(text: &str) -> String {
    first_sentence(&squash(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_structure_and_metadata() {
        let doc = r"---
title: Billing service
description: Invoices and payments
tags: [billing, payments, money]
---

# Billing

[![build](badge.svg)](https://example.com/ci)

The billing service turns usage into invoices and keeps the ledger of payments
in one place. It is the system of record for money.

## Usage

```sh
mimir --no-video
```

```mermaid
flowchart LR
```

| Term | Meaning |
|---|---|
| Invoice | A demand for payment |
| Ledger | The record of payments |

- [x] read the ledger
- [ ] send the invoice

See [the docs](./docs/ledger.md) and [upstream](https://example.com).
";
        let f = markdown_file("README.md", doc);
        assert_eq!(f.title, "Billing service");
        assert_eq!(
            f.front_matter.get("description"),
            Some(&"Invoices and payments".to_string())
        );
        assert_eq!(f.headings, ["Billing", "Usage"]);
        assert!(f.summary.contains("turns usage into invoices"));
        assert_eq!(f.code_blocks.get("sh"), Some(&1));
        assert_eq!(f.code_blocks.get("mermaid"), Some(&1));
        assert_eq!(f.diagrams.get("mermaid"), Some(&1));
        assert_eq!(f.tables, 1);
        assert_eq!((f.tasks_open, f.tasks_done), (1, 1));
        assert_eq!((f.links_internal, f.links_external), (1, 2));
        assert_eq!(f.keywords, ["billing", "money", "payments"]);
    }

    #[test]
    fn markdown_definition_styles() {
        let doc = r"# Domain

- **Invoice** — A demand for payment issued to a customer.
- `Ledger` — The append-only record of every payment.
- Payment: Money moving from a customer to the company.

Invoice
: A demand for payment issued to a customer.

A settlement is the final resolution of a payment between two parties.

## Glossary

| Term | Definition |
|---|---|
| Merchant | The party that receives the payment |
| Chargeback | A payment reversed by the card issuer |
";
        let f = markdown_file("docs/domain.md", doc);
        let terms: Vec<_> = f.definitions.iter().map(|d| d.term.as_str()).collect();
        for expected in [
            "Invoice",
            "Ledger",
            "Payment",
            "settlement",
            "Merchant",
            "Chargeback",
        ] {
            assert!(terms.contains(&expected), "missing {expected} in {terms:?}");
        }
        let invoice = f.definitions.iter().find(|d| d.term == "Invoice").unwrap();
        assert!(invoice.definition.contains("demand for payment"));
    }

    #[test]
    fn markdown_ignores_noise_and_survives_garbage() {
        let f = markdown_file("README.md", "");
        assert!(f.title.is_empty() && f.summary.is_empty());
        let f = markdown_file(
            "README.md",
            "---\ntitle: x\n---\n\n# Title\n\n- Note: this is not a term.\n",
        );
        assert!(f.definitions.is_empty());
    }

    #[test]
    fn org_structure_tasks_and_custom_keywords() {
        let doc = r"#+TITLE: Ledger design
#+SUBTITLE: How money is recorded
#+KEYWORDS: ledger, money, payments
#+TODO: TODO NEXT | DONE CANCELED

* Introduction
The ledger is the system of record for every payment in the company.

* TODO Write the migration
** NEXT Check the balances
* DONE Ship the first version
* CANCELED Remove the old book

- [X] backfill
- [ ] verify
";
        let f = org_file("docs/ledger.org", doc);
        assert_eq!(f.title, "Ledger design");
        assert_eq!(
            f.headings,
            [
                "Introduction",
                "Write the migration",
                "Check the balances",
                "Ship the first version",
                "Remove the old book"
            ]
        );
        assert_eq!(f.tasks_open, 3);
        assert_eq!(f.tasks_done, 3);
        assert!(f.summary.contains("system of record"));
        assert_eq!(f.keywords, ["ledger", "money", "payments"]);
        assert_eq!(
            f.front_matter.get("subtitle"),
            Some(&"How money is recorded".to_string())
        );
    }

    #[test]
    fn org_source_blocks_links_tables_and_definitions() {
        let doc = r#"#+TITLE: Domain
#+FILETAGS: :billing:domain:

* Glossary

- Invoice :: A demand for payment issued to a customer.
- Ledger :: The append-only record of every payment.

| Term | Definition |
|---|---|
| Merchant | The party that receives a payment |

#+begin_src mermaid
flowchart LR
#+end_src

#+begin_src elisp
(message "hi")
#+end_src

See [[file:docs/ledger.md][the ledger]] and [[https://example.com][upstream]].

* Ledger
The append-only record of every payment, kept for seven years.
"#;
        let f = org_file("docs/domain.org", doc);
        assert_eq!(f.code_blocks.get("mermaid"), Some(&1));
        assert_eq!(f.code_blocks.get("elisp"), Some(&1));
        assert_eq!(f.diagrams.get("mermaid"), Some(&1));
        assert!(f.tables >= 1);
        assert_eq!((f.links_internal, f.links_external), (1, 1));
        assert_eq!(f.keywords, ["billing", "domain"]);
        let terms: Vec<_> = f.definitions.iter().map(|d| d.term.as_str()).collect();
        for expected in ["Invoice", "Ledger", "Merchant"] {
            assert!(terms.contains(&expected), "missing {expected} in {terms:?}");
        }
    }

    #[test]
    fn fenced_blocks_do_not_leak_headings_tasks_or_links() {
        let doc = "# Real\n\n```md\n# Not a heading\n- [ ] not a task\n[not a link](https://example.com)\n```\n\n- [ ] real task\n";
        let f = markdown_file("x.md", doc);
        assert_eq!(f.headings, ["Real"]);
        assert_eq!((f.tasks_open, f.tasks_done), (1, 0));
        assert_eq!(f.links_external, 0);
        assert_eq!(f.code_blocks.get("md"), Some(&1));
    }

    #[test]
    fn org_keeps_uppercase_headings_and_fast_todo_keys() {
        let doc = "#+TODO: TODO(t) NEXT(n) | DONE(d)\n\n* API Reference\n* TODO(t) write the client\n* DONE(d) ship it\n";
        let f = org_file("x.org", doc);
        assert_eq!(f.headings, ["API Reference", "write the client", "ship it"]);
        assert_eq!((f.tasks_open, f.tasks_done), (1, 1));
    }

    #[test]
    fn org_survives_degenerate_input() {
        for doc in ["", "*", "* TODO", ":PROPERTIES:\n", "#+TODO:", "| a |"] {
            let f = org_file("x.org", doc);
            assert!(f.definitions.len() < 10);
        }
    }

    #[test]
    fn doc_file_dispatches_by_extension() {
        assert!(doc_file("README.md", "# x").is_some());
        assert!(doc_file("NOTES.MD", "# x").is_some());
        assert!(doc_file("x.org", "* x").is_some());
        assert!(doc_file("x.rs", "fn main() {}").is_none());
        assert!(doc_file("x.txt", "hello").is_none());
    }
}
