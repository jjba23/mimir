//! Structure-driven analysis: JVM details, design patterns, architecture styles, component graph and cross-project
//! insights. Port of the matching parts of `mimir/deep.py`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use rayon::prelude::*;
use regex::Regex;

use crate::model::{
    AcronymAgg, ArchInput, ArchStyle, ClassInfo, ComponentEdge, ComponentGraph, ComponentMetric,
    ContextPair, DefinedAgg, Insights, JvmDetails, Pattern, Project, SharedDep, Symbol,
};
use crate::textutil::{CLASS_RE, kdoc_before, re, read};

// ====================================================================== JVM details

/// Framework annotations that are counted as stereotypes.
const STEREOTYPES: [&str; 16] = [
    "RestController",
    "Controller",
    "Service",
    "Component",
    "Repository",
    "Configuration",
    "Entity",
    "Document",
    "KafkaListener",
    "Scheduled",
    "FeignClient",
    "Bean",
    "ControllerAdvice",
    "EnableScheduling",
    "SpringBootApplication",
    "ConfigurationProperties",
];

/// Maximum number of methods recorded per class.
const MAX_METHODS: usize = 20;
/// Maximum number of supertypes recorded per class.
const MAX_SUPERS: usize = 6;

static KT_FUN: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?m)^[ \t]*((?:(?:public|private|protected|internal|override|suspend|inline|open|abstract|operator|infix)\s+)*)",
        r"fun\s+(?:<[^>\n]*>\s*)?(?:[\w.<>?, ]+\.)?(\w+)\s*\("
    ))
});
static JAVA_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?m)^[ \t]*public\s+(?:static\s+)?(?:final\s+)?(?:synchronized\s+)?[\w<>\[\], ?.]+\s+(\w+)\s*\(",
    )
});
static PACKAGE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^package\s+([\w.]+)"));
static IMPORT: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^import\s+([\w.]+)"));
static ANNOTATION_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*@(\w+)"));
static ANNOTATION: LazyLock<Regex> = LazyLock::new(|| re(r"@(\w+)"));
static KAFKA_LISTENER: LazyLock<Regex> =
    LazyLock::new(|| re(r#"@KafkaListener\([^)]*?topics?\s*=\s*\[?\s*"([^"$]+)""#));
static KAFKA_SEND: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)(?:kafkaTemplate|template|producer)\w*\.send\(\s*"([^"$]+)""#));
static CAPS: LazyLock<Regex> = LazyLock::new(|| re(r"\b([A-Z]\w*)\b"));
static KT_SUPER: LazyLock<Regex> = LazyLock::new(|| re(r"(?s):\s*(.+)"));
static PARENS: LazyLock<Regex> = LazyLock::new(|| re(r"\([^()]*\)"));
static ANGLES: LazyLock<Regex> = LazyLock::new(|| re(r"<[^<>]*>"));
static JAVA_EXTENDS: LazyLock<fancy_regex::Regex> = LazyLock::new(|| java_super_re("extends"));
static JAVA_IMPLEMENTS: LazyLock<fancy_regex::Regex> =
    LazyLock::new(|| java_super_re("implements"));

/// Regex for a Java `extends`/`implements` clause (needs lookahead to stop at the next clause).
#[allow(clippy::expect_used)] // only called for the two constant keywords above
fn java_super_re(keyword: &str) -> fancy_regex::Regex {
    let pattern =
        format!(r"(?s){keyword}\s+([\w<>.,\s?]+?)(?=\s+(?:implements|extends|permits)\b|\s*\{{|$)");
    fancy_regex::Regex::new(&pattern).expect("invalid regex")
}

/// Capitalised identifiers of `text`, in order.
fn capitalised(text: &str) -> Vec<String> {
    CAPS.captures_iter(text).map(|c| c[1].to_string()).collect()
}

/// Remove nested-free `<...>` generic arguments once.
fn strip_generics(text: &str) -> String {
    ANGLES.replace_all(text, "").into_owned()
}

/// Header text after the Kotlin primary constructor's parentheses (the whole header when there is no constructor
/// before the first `:`).
fn kotlin_after_constructor(header: &str) -> &str {
    let Some(open) = header.find('(') else {
        return header;
    };
    if header[..open].contains(':') {
        return header;
    }
    let mut depth = 0i32;
    for (j, b) in header.bytes().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return &header[j + 1..];
        }
    }
    ""
}

/// Supertype names (capitalised identifiers) from the text following a class name; at most 6, de-duplicated.
fn supers(header: &str, kotlin: bool) -> Vec<String> {
    let header = header.split('{').next().unwrap_or("");
    let mut names: Vec<String> = Vec::new();
    if kotlin {
        if let Some(c) = KT_SUPER.captures(kotlin_after_constructor(header)) {
            let txt = PARENS.replace_all(&c[1], "");
            names = capitalised(&strip_generics(&txt));
        }
    } else {
        for rx in [&*JAVA_EXTENDS, &*JAVA_IMPLEMENTS] {
            if let Ok(Some(c)) = rx.captures(header) {
                names.extend(capitalised(&strip_generics(&c[1])));
            }
        }
    }
    let mut seen = BTreeSet::new();
    names.retain(|n| seen.insert(n.clone()));
    names.truncate(MAX_SUPERS);
    names
}

/// The at most `n` characters of `text` before byte offset `end` (a char boundary).
fn tail_chars(text: &str, end: usize, n: usize) -> &str {
    let head = text.get(..end).unwrap_or(text);
    match head.char_indices().rev().nth(n.saturating_sub(1)) {
        Some((i, _)) => head.get(i..).unwrap_or(head),
        None => head,
    }
}

/// The at most `n` characters of `text` from byte offset `start` (a char boundary).
fn head_chars(text: &str, start: usize, n: usize) -> &str {
    let tail = text.get(start..).unwrap_or("");
    tail.char_indices()
        .nth(n)
        .map_or(tail, |(i, _)| tail.get(..i).unwrap_or(tail))
}

/// Up to six annotation names found on the last six lines before a declaration starting at `start`.
fn annotations_above(text: &str, start: usize) -> Vec<String> {
    let window = tail_chars(text, start, 400);
    let lines: Vec<&str> = window.lines().collect();
    let last = lines
        .get(lines.len().saturating_sub(6)..)
        .unwrap_or_default();
    let found: BTreeSet<String> = last
        .iter()
        .flat_map(|l| ANNOTATION.captures_iter(l).map(|c| c[1].to_string()))
        .collect();
    found.into_iter().take(6).collect()
}

/// Details of one type declaration found in a file.
struct ClassScan {
    /// Byte offset of the declaration.
    pos: usize,
    /// Index into the caller's `classes` slice.
    target: usize,
    supers: Vec<String>,
    annotations: Vec<String>,
    methods: Vec<(String, String)>,
}

/// Everything extracted from a single JVM source file.
struct FileScan {
    rel: String,
    package: String,
    imports: Vec<String>,
    stereotypes: Vec<String>,
    consumed: Vec<String>,
    produced: Vec<String>,
    classes: Vec<ClassScan>,
}

/// Attach methods to the closest preceding known class declaration (max 20 per class).
fn collect_methods(text: &str, kotlin: bool, spans: &mut [ClassScan]) {
    if spans.is_empty() {
        return;
    }
    let rx: &Regex = if kotlin { &KT_FUN } else { &JAVA_METHOD };
    let name_group = if kotlin { 2 } else { 1 };
    for caps in rx.captures_iter(text) {
        let (Some(whole), Some(name)) = (caps.get(0), caps.get(name_group)) else {
            continue;
        };
        if kotlin && caps.get(1).is_some_and(|m| m.as_str().contains("private")) {
            continue;
        }
        let owner = spans.partition_point(|s| s.pos < whole.start());
        let Some(span) = owner.checked_sub(1).and_then(|i| spans.get_mut(i)) else {
            continue;
        };
        if span.methods.len() < MAX_METHODS {
            span.methods
                .push((name.as_str().to_string(), kdoc_before(text, whole.start())));
        }
    }
}

/// Scan one file; `None` for non-JVM, test, empty or unreadable files.
fn scan_file(root: &Path, path: &Path, index: &HashMap<(&str, &str), usize>) -> Option<FileScan> {
    let kotlin = match path.extension()?.to_str()? {
        "kt" => true,
        "java" => false,
        _ => return None,
    };
    let rel = path.strip_prefix(root).ok()?.to_string_lossy().into_owned();
    if rel.contains("/test/") || rel.contains("src/test") {
        return None;
    }
    let text = read(path);
    if text.is_empty() {
        return None;
    }
    let capture_all =
        |rx: &Regex| -> Vec<String> { rx.captures_iter(&text).map(|c| c[1].to_string()).collect() };
    let mut classes = Vec::new();
    for cm in CLASS_RE.captures_iter(&text) {
        let (Some(whole), Some(name)) = (cm.get(0), cm.get(3)) else {
            continue;
        };
        let Some(&target) = index.get(&(rel.as_str(), name.as_str())) else {
            continue;
        };
        classes.push(ClassScan {
            pos: whole.start(),
            target,
            supers: supers(head_chars(&text, whole.end(), 500), kotlin),
            annotations: annotations_above(&text, whole.start()),
            methods: Vec::new(),
        });
    }
    collect_methods(&text, kotlin, &mut classes);
    Some(FileScan {
        package: PACKAGE
            .captures(&text)
            .map(|c| c[1].to_string())
            .unwrap_or_default(),
        imports: capture_all(&IMPORT),
        stereotypes: capture_all(&ANNOTATION_LINE)
            .into_iter()
            .filter(|a| STEREOTYPES.contains(&a.as_str()))
            .collect(),
        consumed: capture_all(&KAFKA_LISTENER),
        produced: capture_all(&KAFKA_SEND),
        rel,
        classes,
    })
}

/// Scan Kotlin/Java main sources: fill `supers`, `annotations` and `methods` of `classes` (matched by `(path, name)`) and
/// return imports, Kafka topics produced/consumed and framework stereotype counts.
pub fn jvm_details(root: &Path, files: &[PathBuf], classes: &mut [ClassInfo]) -> JvmDetails {
    let scans: Vec<FileScan> = {
        let index: HashMap<(&str, &str), usize> = classes
            .iter()
            .enumerate()
            .map(|(i, c)| ((c.path.as_str(), c.name.as_str()), i))
            .collect();
        files
            .par_iter()
            .filter_map(|p| scan_file(root, p, &index))
            .collect()
    };
    let mut out = JvmDetails::default();
    let (mut produced, mut consumed) = (BTreeSet::new(), BTreeSet::new());
    for scan in scans {
        for a in scan.stereotypes {
            *out.stereotypes.entry(a).or_insert(0) += 1;
        }
        consumed.extend(scan.consumed);
        produced.extend(scan.produced);
        for span in scan.classes {
            let Some(class) = classes.get_mut(span.target) else {
                continue;
            };
            class.supers = span.supers;
            class.annotations = span.annotations;
            class.methods = span.methods;
            if let Some(layer) = annotated_layer(&class.annotations)
                && class.layer == "other"
            {
                class.layer = layer.to_string();
            }
        }
        out.imports.push((scan.rel, scan.package, scan.imports));
    }
    out.produced = produced.into_iter().collect();
    out.consumed = consumed.into_iter().collect();
    out
}

// ====================================================================== design patterns

/// Architectural layer implied by a framework annotation, when the name and path say nothing.
fn annotated_layer(annotations: &[String]) -> Option<&'static str> {
    for a in annotations {
        let layer = match a.as_str() {
            "Entity" | "Document" | "Table" | "Embeddable" | "MappedSuperclass" => "entity",
            "RestController" | "Controller" | "Endpoint" | "RequestMapping" => "entry",
            "Service" | "UseCase" => "service",
            "Repository" | "Dao" => "persistence",
            "Configuration" | "ConfigurationProperties" => "config",
            "Dto" | "DTO" | "Request" | "Response" => "dto",
            _ => continue,
        };
        return Some(layer);
    }
    None
}

type PatternRule = fn(&str, &ClassInfo) -> bool;

/// Name/kind based pattern rules, in report order.
const PATTERN_RULES: [(&str, PatternRule); 22] = [
    ("Factory", |n, _| n.ends_with("Factory")),
    ("Builder", |n, _| n.ends_with("Builder")),
    ("Strategy / Policy", |n, _| {
        ends_any(n, &["Strategy", "Policy"])
    }),
    ("Observer / Listener", |n, _| {
        ends_any(n, &["Listener", "Observer", "Subscriber"])
    }),
    ("Adapter / Port", |n, _| {
        ends_any(n, &["Adapter", "Port", "Gateway", "Client"])
    }),
    ("Decorator / Wrapper", |n, _| {
        ends_any(n, &["Decorator", "Wrapper"])
    }),
    ("Repository / DAO", |n, _| {
        ends_any(n, &["Repository", "Dao"])
    }),
    ("Singleton (object)", |_, c| {
        c.kind.split_whitespace().last() == Some("object") && !c.kind.contains("companion")
    }),
    ("Visitor", |n, _| n.ends_with("Visitor")),
    ("Command", |n, _| ends_any(n, &["Command", "Cmd"])),
    ("Query (CQRS)", |n, _| n.ends_with("Query")),
    ("Facade", |n, _| n.ends_with("Facade")),
    ("Mapper / Converter", |n, _| {
        ends_any(n, &["Mapper", "Converter", "Transformer"])
    }),
    ("Specification / Rule", |n, _| {
        ends_any(n, &["Rule", "Specification", "Validator", "Check"])
    }),
    ("Domain event", |n, _| n.ends_with("Event")),
    ("State", |n, _| n.ends_with("State")),
    ("Chain / Pipeline", |n, _| {
        ends_any(
            n,
            &["Chain", "Pipeline", "Middleware", "Filter", "Interceptor"],
        )
    }),
    ("Value object (data class)", |_, c| {
        c.kind.contains("data") || c.kind == "record"
    }),
    ("Sealed hierarchy (ADT)", |_, c| c.kind.contains("sealed")),
    ("Template method (abstract)", |_, c| {
        c.kind.contains("abstract")
    }),
    ("Enumeration", |_, c| c.kind.contains("enum")),
    ("Exception hierarchy", |n, c| {
        ends_any(n, &["Exception", "Error"]) && !c.supers.is_empty()
    }),
];

/// Whether `name` ends with any of `suffixes`.
fn ends_any(name: &str, suffixes: &[&str]) -> bool {
    suffixes.iter().any(|s| name.ends_with(s))
}

/// Design patterns and idioms inferred from names, kinds, macros and hooks.
///
/// Patterns are ordered by example count (descending); ties keep first-seen order.
#[must_use]
pub fn design_patterns(classes: &[ClassInfo], symbols: &[Symbol], hooks: usize) -> Vec<Pattern> {
    let mut found: Vec<(String, Vec<String>)> = Vec::new();
    let mut push = |label: &str, example: &str| match found.iter_mut().find(|(l, _)| l == label) {
        Some((_, v)) => v.push(example.to_string()),
        None => found.push((label.to_string(), vec![example.to_string()])),
    };
    for c in classes {
        for (label, rule) in &PATTERN_RULES {
            if rule(&c.name, c) {
                push(label, &c.name);
            }
        }
    }
    let names_of = |kinds: &[&str]| -> Vec<String> {
        symbols
            .iter()
            .filter(|s| kinds.contains(&s.kind.as_str()))
            .map(|s| s.name.clone())
            .collect()
    };
    let macros = names_of(&["syntax", "syntax-rule", "macro"]);
    if !macros.is_empty() {
        found.push(("Macro / embedded DSL".to_string(), macros));
    }
    let generics = names_of(&["generic", "method", "defgeneric", "defmethod"]);
    if !generics.is_empty() {
        found.push((
            "Generic functions (multiple dispatch)".to_string(),
            generics,
        ));
    }
    if hooks > 0 {
        found.push((
            "Hooks / advice (observer)".to_string(),
            vec![format!("{hooks} hook registrations")],
        ));
    }
    found.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    found
        .into_iter()
        .map(|(pattern, v)| Pattern {
            pattern,
            count: v.len(),
            examples: v.into_iter().take(6).collect(),
        })
        .collect()
}

// ====================================================================== architecture

/// Marker for a node not yet visited.
const UNSET_IDX: usize = usize::MAX;

/// Strongly connected components with more than one node (self-loops alone do not count).
///
/// Iterative Tarjan, so arbitrarily deep graphs are safe. Components are emitted in discovery order over the sorted
/// node names; each component is sorted.
#[must_use]
pub fn tarjan(graph: &BTreeMap<String, BTreeSet<String>>) -> Vec<Vec<String>> {
    const UNSET: usize = UNSET_IDX;
    let names: BTreeSet<&str> = graph
        .iter()
        .flat_map(|(k, vs)| std::iter::once(k.as_str()).chain(vs.iter().map(String::as_str)))
        .collect();
    let names: Vec<&str> = names.into_iter().collect();
    let id: HashMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (*n, i)).collect();
    let adj: Vec<Vec<usize>> = names
        .iter()
        .map(|n| {
            graph
                .get(*n)
                .map(|vs| {
                    vs.iter()
                        .filter_map(|v| id.get(v.as_str()).copied())
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect();
    let mut t = Tarjan {
        names: &names,
        adj: &adj,
        index: vec![UNSET; names.len()],
        low: vec![UNSET; names.len()],
        on_stack: vec![false; names.len()],
        stack: Vec::new(),
        counter: 0,
        out: Vec::new(),
    };
    for root in 0..names.len() {
        if t.index.get(root) == Some(&UNSET) {
            t.run(root);
        }
    }
    t.out
}

/// Working state of the iterative Tarjan algorithm.
struct Tarjan<'a> {
    names: &'a [&'a str],
    adj: &'a [Vec<usize>],
    index: Vec<usize>,
    low: Vec<usize>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    counter: usize,
    out: Vec<Vec<String>>,
}

impl Tarjan<'_> {
    /// Set the discovery index of `v` and push it on the component stack.
    fn discover(&mut self, v: usize) {
        if let (Some(i), Some(l), Some(o)) = (
            self.index.get_mut(v),
            self.low.get_mut(v),
            self.on_stack.get_mut(v),
        ) {
            *i = self.counter;
            *l = self.counter;
            *o = true;
        }
        self.counter += 1;
        self.stack.push(v);
    }

    /// Pop the finished component rooted at `v`; keep it when it has more than one node.
    fn emit(&mut self, v: usize) {
        let mut comp = Vec::new();
        while let Some(w) = self.stack.pop() {
            if let Some(o) = self.on_stack.get_mut(w) {
                *o = false;
            }
            if let Some(n) = self.names.get(w) {
                comp.push((*n).to_string());
            }
            if w == v {
                break;
            }
        }
        if comp.len() > 1 {
            comp.sort();
            self.out.push(comp);
        }
    }

    /// Explore everything reachable from `root` without recursion.
    fn run(&mut self, root: usize) {
        let mut calls: Vec<(usize, usize)> = vec![(root, 0)];
        self.discover(root);
        while let Some(frame) = calls.last_mut() {
            let v = frame.0;
            let next = self.adj.get(v).and_then(|a| a.get(frame.1)).copied();
            if let Some(w) = next {
                frame.1 += 1;
                if self.index.get(w) == Some(&UNSET_IDX) {
                    self.discover(w);
                    calls.push((w, 0));
                } else if self.on_stack.get(w) == Some(&true) {
                    let iw = self.index.get(w).copied().unwrap_or(UNSET_IDX);
                    if let Some(l) = self.low.get_mut(v) {
                        *l = (*l).min(iw);
                    }
                }
                continue;
            }
            calls.pop();
            let (lv, iv) = (self.low.get(v).copied(), self.index.get(v).copied());
            if lv == iv {
                self.emit(v);
            }
            if let (Some(&(parent, _)), Some(lv)) = (calls.last(), lv)
                && let Some(l) = self.low.get_mut(parent)
            {
                *l = (*l).min(lv);
            }
        }
    }
}

/// Component (first package segment below `root_pkg`) of a package, `(root)` for the root itself.
fn component_of<'a>(root_pkg: &str, pkg: &'a str) -> Option<&'a str> {
    if pkg == root_pkg {
        return Some("(root)");
    }
    let rest = pkg.strip_prefix(root_pkg)?.strip_prefix('.')?;
    Some(rest.split('.').next().unwrap_or(""))
}

/// Round to two decimals exactly like Python's `round(x, 2)` (correctly rounded, ties to even on the binary value).
fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

/// Component dependency graph with fan-in/fan-out/instability metrics and cycles.
///
/// Edges: top 150 by weight (ties by name); metrics: top 60 by `-(fan_in + fan_out)` then name; cycles: first 10.
#[must_use]
pub fn component_graph(
    root_pkg: &str,
    imports_by_file: &[(String, String, Vec<String>)],
    module_edges: &[(String, String)],
) -> ComponentGraph {
    let mut edges: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut nodes: BTreeMap<String, usize> = BTreeMap::new();
    if !imports_by_file.is_empty() && !root_pkg.is_empty() {
        for (_rel, pkg, imports) in imports_by_file {
            let Some(a) = component_of(root_pkg, pkg) else {
                continue;
            };
            *nodes.entry(a.to_string()).or_insert(0) += 1;
            for imp in imports {
                let Some((imp_pkg, _)) = imp.rsplit_once('.') else {
                    continue;
                };
                if let Some(b) =
                    component_of(root_pkg, imp_pkg).filter(|b| !b.is_empty() && *b != a)
                {
                    *edges.entry((a.to_string(), b.to_string())).or_insert(0) += 1;
                }
            }
        }
    }
    for (a, b) in module_edges.iter().filter(|(a, b)| a != b) {
        nodes.entry(a.clone()).or_insert(0);
        nodes.entry(b.clone()).or_insert(0);
        *edges.entry((a.clone(), b.clone())).or_insert(0) += 1;
    }

    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut degrees: BTreeMap<&str, (usize, usize)> =
        nodes.keys().map(|k| (k.as_str(), (0, 0))).collect();
    for (a, b) in edges.keys() {
        graph.entry(a.clone()).or_default().insert(b.clone());
        degrees.entry(a).or_default().1 += 1;
        degrees.entry(b).or_default().0 += 1;
    }
    let mut metrics: Vec<ComponentMetric> = degrees
        .iter()
        .map(|(name, &(fan_in, fan_out))| ComponentMetric {
            component: (*name).to_string(),
            fan_in,
            fan_out,
            instability: if fan_in + fan_out > 0 {
                round2(fan_out as f64 / (fan_in + fan_out) as f64)
            } else {
                0.0
            },
            files: nodes.get(*name).copied().unwrap_or(0),
        })
        .collect();
    metrics.sort_by(|a, b| {
        (b.fan_in + b.fan_out)
            .cmp(&(a.fan_in + a.fan_out))
            .then_with(|| a.component.cmp(&b.component))
    });
    metrics.truncate(60);

    let mut ranked: Vec<(&(String, String), &usize)> = edges.iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let edges = ranked
        .into_iter()
        .take(150)
        .map(|((from, to), &weight)| ComponentEdge {
            from: from.clone(),
            to: to.clone(),
            weight,
        })
        .collect();
    let mut cycles = tarjan(&graph);
    cycles.truncate(10);
    ComponentGraph {
        edges,
        metrics,
        cycles,
    }
}

fn style(style: &str, why: impl Into<String>) -> ArchStyle {
    ArchStyle {
        style: style.to_string(),
        why: why.into(),
    }
}

/// Architecture styles detected from layers, packages, topics and project kind.
pub fn architecture_styles(p: &ArchInput<'_>, dirs_all: &BTreeSet<String>) -> Vec<ArchStyle> {
    const HEXAGONAL: [&str; 11] = [
        "port",
        "ports",
        "adapter",
        "adapters",
        "domain",
        "application",
        "infrastructure",
        "infra",
        "core",
        "usecase",
        "usecases",
    ];
    const LAYERS: [&str; 5] = ["entry", "service", "rules", "mapping", "persistence"];
    let mut st = Vec::new();
    let lc = p.layer_counts;
    let layer = |k: &str| lc.get(k).copied().unwrap_or(0) > 0;

    let hexa: BTreeSet<&str> = HEXAGONAL
        .iter()
        .copied()
        .filter(|d| dirs_all.contains(*d))
        .collect();
    if hexa.len() >= 3 {
        st.push(style(
            "Hexagonal / clean architecture",
            format!(
                "packages {}",
                hexa.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    if layer("entry") && (layer("service") || layer("persistence")) {
        let why: Vec<String> = lc
            .iter()
            .filter(|(k, _)| LAYERS.contains(&k.as_str()))
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        st.push(style(
            "Layered (entry → service → persistence)",
            why.join(", "),
        ));
    }
    if !p.topics.is_empty() || !p.topics_consumed.is_empty() || !p.topics_produced.is_empty() {
        st.push(style(
            "Event-driven (Kafka)",
            format!("{} topic(s)", p.topics.len()),
        ));
    }
    let names: BTreeSet<&str> = p.classes.iter().map(|c| c.name.as_str()).collect();
    let count = |suffix: &str| names.iter().filter(|n| n.ends_with(suffix)).count();
    if count("Command") >= 2 && count("Query") >= 1 {
        st.push(style("CQRS", "Command and Query types"));
    }
    if !p.endpoints.is_empty() {
        st.push(style(
            "REST API service",
            format!("{} operations", p.endpoints.len()),
        ));
    }
    if p.classes
        .iter()
        .any(|c| c.name.ends_with("Scheduler") || c.name.ends_with("Job"))
    {
        st.push(style(
            "Scheduled / batch processing",
            "Scheduler/Job classes",
        ));
    }
    if p.modules.len() >= 8 {
        st.push(style(
            &format!("Modular ({} modules)", p.modules.len()),
            "many Scheme/Emacs Lisp modules",
        ));
    }
    let tagged = |t: &str| p.tags.iter().any(|x| x == t);
    if tagged("maak") {
        st.push(style("Task-runner driven (Maak)", "maak.scm"));
    }
    if tagged("emacs") {
        st.push(style("Emacs package / configuration", "Emacs Lisp sources"));
    }
    match p.kind {
        "infra" => {
            let why: Vec<&str> = p
                .tags
                .iter()
                .map(String::as_str)
                .filter(|t| ["terraform", "helm", "bicep", "docker"].contains(t))
                .collect();
            st.push(style("Infrastructure as code", why.join(", ")));
        }
        "tooling" => st.push(style(
            "Tooling / template",
            "template, plugin or workflow project",
        )),
        "docs" => st.push(style(
            "Documentation / knowledge base",
            "docs-heavy content",
        )),
        _ => {}
    }
    if st.is_empty() && !p.classes.is_empty() {
        st.push(style(
            "Library / unstructured code base",
            "no entry points or conventional layers detected",
        ));
    }
    st
}

// ====================================================================== cross-project insights

/// Dependencies used by two or more projects, with version drift; most shared first.
fn shared_dependencies(projects: &[Project]) -> Vec<SharedDep> {
    let mut dep_map: BTreeMap<&str, BTreeMap<&str, BTreeSet<&str>>> = BTreeMap::new();
    for p in projects {
        for d in p.dependencies.iter().filter(|d| d.scope != "managed") {
            let version = if d.version.is_empty() {
                "-"
            } else {
                d.version.as_str()
            };
            dep_map
                .entry(&d.name)
                .or_default()
                .entry(&p.name)
                .or_default()
                .insert(version);
        }
    }
    let mut shared: Vec<SharedDep> = dep_map
        .into_iter()
        .filter(|(_, pv)| pv.len() >= 2)
        .map(|(name, pv)| {
            let versions: BTreeSet<&str> = pv
                .values()
                .flatten()
                .copied()
                .filter(|v| *v != "-")
                .collect();
            SharedDep {
                name: name.to_string(),
                projects: pv
                    .iter()
                    .map(|(k, vs)| {
                        (
                            (*k).to_string(),
                            vs.iter().map(|v| (*v).to_string()).collect(),
                        )
                    })
                    .collect(),
                drift: versions.len() > 1,
                versions: versions.into_iter().map(str::to_string).collect(),
            }
        })
        .collect();
    shared.sort_by_key(|s| std::cmp::Reverse(s.projects.len()));
    shared
}

/// Pairs of projects sharing domain class names (entity-like classes only); top 40 with at least two shared names.
fn context_pairs(projects: &[Project]) -> Vec<ContextPair> {
    let mut owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for p in projects {
        for c in p.classes.iter().filter(|c| is_entity_like(c)) {
            owners.entry(&c.name).or_default().insert(&p.name);
        }
    }
    let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for ps in owners.values() {
        let ps: Vec<&str> = ps.iter().copied().collect();
        for (i, a) in ps.iter().enumerate() {
            for b in ps.iter().skip(i + 1) {
                *counts.entry((a, b)).or_insert(0) += 1;
            }
        }
    }
    let mut ranked: Vec<_> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
        .into_iter()
        .take(40)
        .filter(|(_, shared)| *shared >= 2)
        .map(|((a, b), shared)| ContextPair {
            a: a.to_string(),
            b: b.to_string(),
            shared,
        })
        .collect()
}

fn is_entity_like(c: &ClassInfo) -> bool {
    matches!(c.layer.as_str(), "entity" | "dto")
        || !c.fields.is_empty()
        || !c.values.is_empty()
        || c.kind.contains("struct")
        || c.kind.contains("record")
        || c.kind.contains("interface")
}

/// Top 12 tf-idf keywords per project (`idf = ln((n + 1) / (df + 0.5))`).
fn tfidf_keywords(projects: &[Project]) -> BTreeMap<String, Vec<String>> {
    let n = projects.len().max(1) as f64;
    let mut df: BTreeMap<&str, usize> = BTreeMap::new();
    for p in projects {
        for w in p.keywords.keys() {
            *df.entry(w).or_insert(0) += 1;
        }
    }
    projects
        .iter()
        .map(|p| {
            let mut scored: Vec<(&str, f64)> = p
                .keywords
                .iter()
                .map(|(w, &c)| {
                    (
                        w.as_str(),
                        c as f64
                            * ((n + 1.0) / (df.get(w.as_str()).copied().unwrap_or(0) as f64 + 0.5))
                                .ln(),
                    )
                })
                .collect();
            scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            (
                p.name.clone(),
                scored
                    .into_iter()
                    .take(12)
                    .map(|(w, _)| w.to_string())
                    .collect(),
            )
        })
        .collect()
}

/// Inheritance (`isa`) and field-reference (`has`) edges between classes of the same project.
fn concept_edges(projects: &[Project]) -> Vec<(String, String, String)> {
    static REF: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Z]\w+"));
    let mut edges: BTreeSet<(String, String, String)> = BTreeSet::new();
    for p in projects {
        let names: BTreeSet<&str> = p.classes.iter().map(|c| c.name.as_str()).collect();
        for c in &p.classes {
            if is_entity_like(c) || c.kind.contains("sealed") {
                for (_, ty) in &c.fields {
                    for m in REF.find_iter(ty) {
                        if names.contains(m.as_str()) && m.as_str() != c.name {
                            edges.insert((
                                c.name.clone(),
                                m.as_str().to_string(),
                                "has".to_string(),
                            ));
                        }
                    }
                }
            }
            for s in c
                .supers
                .iter()
                .filter(|s| names.contains(s.as_str()) && **s != c.name)
            {
                edges.insert((s.clone(), c.name.clone(), "isa".to_string()));
            }
        }
    }
    edges.into_iter().collect()
}

/// Cross-project insights: shared dependencies and drift, systems matrix, patterns, styles, context map, tf-idf
/// vocabulary, merged acronyms/definitions and the concept graph.
#[must_use]
pub fn insights(projects: &[Project]) -> Insights {
    let mut ins = Insights {
        shared_deps: shared_dependencies(projects),
        context: context_pairs(projects),
        ..Insights::default()
    };
    ins.keywords = tfidf_keywords(projects);
    ins.concept_edges = concept_edges(projects);
    let mut acronyms: BTreeMap<String, (AcronymAgg, BTreeSet<String>)> = BTreeMap::new();
    let mut defined: BTreeMap<String, (DefinedAgg, BTreeSet<String>)> = BTreeMap::new();
    for p in projects {
        for e in &p.externals {
            ins.externals
                .entry(e.system.clone())
                .or_default()
                .push(p.name.clone());
        }
        for d in &p.patterns {
            ins.patterns
                .entry(d.pattern.clone())
                .or_default()
                .insert(p.name.clone(), d.count);
        }
        ins.styles.insert(
            p.name.clone(),
            p.architecture
                .styles
                .iter()
                .map(|s| s.style.clone())
                .collect(),
        );
        for a in &p.acronyms {
            let (agg, names) = acronyms.entry(a.abbr.clone()).or_default();
            *agg.expansions.entry(a.expansion.clone()).or_insert(0) += 1;
            names.insert(p.name.clone());
        }
        for d in &p.defined_terms {
            defined
                .entry(d.term.clone())
                .or_insert_with(|| {
                    (
                        DefinedAgg {
                            definition: d.definition.clone(),
                            projects: Vec::new(),
                        },
                        BTreeSet::new(),
                    )
                })
                .1
                .insert(p.name.clone());
        }
    }
    ins.acronyms = acronyms
        .into_iter()
        .map(|(k, (mut agg, names))| {
            agg.projects = names.into_iter().collect();
            (k, agg)
        })
        .collect();
    ins.defined = defined
        .into_iter()
        .map(|(k, (mut agg, names))| {
            agg.projects = names.into_iter().collect();
            (k, agg)
        })
        .collect();
    ins
}

#[cfg(test)]
mod tests {
    #[test]
    fn annotations_decide_the_layer_when_names_do_not() {
        assert_eq!(annotated_layer(&["Entity".to_string()]), Some("entity"));
        assert_eq!(annotated_layer(&["Document".to_string()]), Some("entity"));
        assert_eq!(
            annotated_layer(&["RestController".to_string()]),
            Some("entry")
        );
        assert_eq!(annotated_layer(&["Service".to_string()]), Some("service"));
        assert_eq!(
            annotated_layer(&["Repository".to_string()]),
            Some("persistence")
        );
        assert_eq!(annotated_layer(&["Deprecated".to_string()]), None);
    }

    #[test]
    fn tarjan_handles_self_loops_and_edges_to_unknown_nodes() {
        let mut g: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        g.entry("a".into())
            .or_default()
            .extend(["b".to_string(), "a".to_string()]);
        g.entry("b".into()).or_default().insert("a".to_string());
        g.entry("c".into()).or_default().insert("z".to_string());
        assert_eq!(tarjan(&g), vec![vec!["a".to_string(), "b".to_string()]]);
    }
    use super::*;
    use crate::model::{Acronym, DefinedTerm, Dependency, Endpoint, External, Module};
    use std::fs;

    fn class(name: &str, kind: &str) -> ClassInfo {
        ClassInfo {
            name: name.into(),
            kind: kind.into(),
            ..ClassInfo::default()
        }
    }

    fn graph(edges: &[(&str, &str)]) -> BTreeMap<String, BTreeSet<String>> {
        let mut g: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (a, b) in edges {
            g.entry((*a).into()).or_default().insert((*b).into());
        }
        g
    }

    // ---------------------------------------------------------------- supers
    fn sv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn kotlin_supers_skip_constructor_and_generics() {
        assert_eq!(
            supers("(val a: Int, val b: Foo) : Base(a), Marker<Thing> {", true),
            sv(&["Base", "Marker"])
        );
        assert_eq!(supers(" : Parent", true), sv(&["Parent"]));
        assert_eq!(supers("(val a: Int) {", true), Vec::<String>::new());
        assert_eq!(supers("(unclosed", true), Vec::<String>::new());
    }

    #[test]
    fn java_supers_extends_and_implements() {
        assert_eq!(
            supers(" extends Base<T> implements A, B {", false),
            sv(&["Base", "A", "B"])
        );
        assert_eq!(supers(" implements Foo\n", false), sv(&["Foo"]));
        assert_eq!(supers(" {", false), Vec::<String>::new());
    }

    #[test]
    fn supers_are_deduplicated_and_capped() {
        assert_eq!(
            supers(" : A, B, C, D, E, F, G, A", true),
            sv(&["A", "B", "C", "D", "E", "F"])
        );
    }

    #[test]
    fn char_windows_respect_boundaries() {
        let s = "ééé";
        assert_eq!(tail_chars(s, s.len(), 2), "éé");
        assert_eq!(head_chars(s, 0, 2), "éé");
        assert_eq!(head_chars(s, 0, 10), s);
    }

    // ---------------------------------------------------------------- jvm_details
    fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        fs::write(&p, text).expect("write");
        p
    }

    #[test]
    fn jvm_details_kotlin_and_java() {
        let dir = tempfile::tempdir().expect("tmp");
        let root = dir.path();
        let kt = write(
            root,
            "src/main/kotlin/a/Svc.kt",
            "package com.acme.svc\n\nimport com.acme.dom.Order\nimport org.x.Y\n\n@Service\n@Scheduled\nclass Svc(val r: Repo) : Base(), Marker<Order> {\n    /** Handles it. More. */\n    fun handle(o: Order) {}\n    private fun hidden() {}\n    suspend fun <T> List<T>.ext(): Int = 1\n    @KafkaListener(topics = [\"in-topic\"])\n    fun listen() { kafkaTemplate.send(\"out-topic\", x) }\n}\n",
        );
        let java = write(
            root,
            "src/main/java/b/Repo.java",
            "package com.acme.repo;\nimport java.util.List;\n@Repository\npublic class Repo extends Base implements Foo, Bar {\n    public static List<String> findAll() { return null; }\n    void pkgPrivate() {}\n}\n",
        );
        let test = write(root, "src/test/kotlin/T.kt", "package t\nclass Svc\n");
        let readme = write(root, "README.md", "hi");
        let mut classes = vec![
            ClassInfo {
                path: "src/main/kotlin/a/Svc.kt".into(),
                ..class("Svc", "class")
            },
            ClassInfo {
                path: "src/main/java/b/Repo.java".into(),
                ..class("Repo", "class")
            },
            ClassInfo {
                path: "src/main/java/b/Missing.java".into(),
                ..class("Missing", "class")
            },
        ];
        let d = jvm_details(root, &[kt, java, test, readme], &mut classes);

        assert_eq!(d.imports.len(), 2);
        assert_eq!(
            d.imports[0],
            (
                "src/main/kotlin/a/Svc.kt".into(),
                "com.acme.svc".into(),
                sv(&["com.acme.dom.Order", "org.x.Y"])
            )
        );
        assert_eq!(d.consumed, sv(&["in-topic"]));
        assert_eq!(d.produced, sv(&["out-topic"]));
        assert_eq!(d.stereotypes.get("Service"), Some(&1));
        assert_eq!(d.stereotypes.get("Repository"), Some(&1));
        assert_eq!(d.stereotypes.get("Scheduled"), Some(&1));
        assert_eq!(d.stereotypes.get("KafkaListener"), Some(&1));

        let svc = &classes[0];
        assert_eq!(svc.supers, sv(&["Base", "Marker"]));
        assert_eq!(svc.annotations, sv(&["Scheduled", "Service"]));
        let names: Vec<&str> = svc.methods.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["handle", "ext", "listen"]);
        assert_eq!(svc.methods[0].1, "Handles it.");

        let repo = &classes[1];
        assert_eq!(repo.supers, sv(&["Base", "Foo", "Bar"]));
        assert_eq!(repo.annotations, sv(&["Repository"]));
        assert_eq!(
            repo.methods
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            ["findAll"]
        );
        assert_eq!(
            classes[2].methods,
            [] as [(std::string::String, std::string::String); 0]
        );
    }

    #[test]
    fn jvm_details_caps_methods_and_assigns_to_nearest_class() {
        let dir = tempfile::tempdir().expect("tmp");
        let mut text = String::from("package p\nfun topLevel() {}\nclass A {\n");
        for i in 0..25 {
            {
                use std::fmt::Write as _;
                let _ = writeln!(text, "    fun m{i}() {{}}");
            }
        }
        text.push_str("}\nclass B {\n    fun only() {}\n}\n");
        let f = write(dir.path(), "src/main/A.kt", &text);
        let mut classes = vec![
            ClassInfo {
                path: "src/main/A.kt".into(),
                ..class("A", "class")
            },
            ClassInfo {
                path: "src/main/A.kt".into(),
                ..class("B", "class")
            },
        ];
        let _ = jvm_details(dir.path(), &[f], &mut classes);
        assert_eq!(classes[0].methods.len(), 20);
        assert_eq!(
            classes[1].methods,
            vec![("only".to_string(), String::new())]
        );
    }

    #[test]
    fn jvm_details_ignores_files_outside_root_and_empty() {
        let dir = tempfile::tempdir().expect("tmp");
        let other = tempfile::tempdir().expect("tmp");
        let outside = write(other.path(), "X.kt", "package x\nclass X");
        let empty = write(dir.path(), "src/main/E.kt", "");
        let mut classes = Vec::new();
        let d = jvm_details(dir.path(), &[outside, empty], &mut classes);
        assert!(d.imports.is_empty() && d.produced.is_empty() && d.stereotypes.is_empty());
    }

    // ---------------------------------------------------------------- design_patterns
    #[test]
    fn design_patterns_by_name_and_kind() {
        let mut exc = class("BadError", "class");
        exc.supers = sv(&["Exception"]);
        let classes = vec![
            class("UserFactory", "class"),
            class("OrderFactory", "class"),
            class("Config", "object"),
            class("Companion", "companion object"),
            class("Money", "data class"),
            class("Shape", "sealed interface"),
            class("Color", "enum class"),
            class("Plain", "record"),
            class("BareError", "class"),
            exc,
            class("NoKind", ""),
        ];
        let pats = design_patterns(&classes, &[], 0);
        let get = |n: &str| pats.iter().find(|p| p.pattern == n);
        assert_eq!(pats[0].pattern, "Factory");
        assert_eq!(pats[0].count, 2);
        assert_eq!(get("Singleton (object)").map(|p| p.count), Some(1));
        assert_eq!(get("Value object (data class)").map(|p| p.count), Some(2));
        assert_eq!(
            get("Exception hierarchy").map(|p| p.examples.clone()),
            Some(sv(&["BadError"]))
        );
        assert!(get("Sealed hierarchy (ADT)").is_some() && get("Enumeration").is_some());
    }

    #[test]
    fn design_patterns_symbols_hooks_and_example_limit() {
        let classes: Vec<ClassInfo> = (0..9)
            .map(|i| class(&format!("A{i}Builder"), "class"))
            .collect();
        let sym = |n: &str, k: &str| Symbol {
            name: n.into(),
            kind: k.into(),
            ..Symbol::default()
        };
        let symbols = [
            sym("m1", "macro"),
            sym("g1", "defgeneric"),
            sym("f", "function"),
        ];
        let pats = design_patterns(&classes, &symbols, 3);
        assert_eq!(pats[0].examples.len(), 6);
        assert_eq!(pats[0].count, 9);
        let names: Vec<&str> = pats.iter().map(|p| p.pattern.as_str()).collect();
        assert_eq!(
            names,
            [
                "Builder",
                "Macro / embedded DSL",
                "Generic functions (multiple dispatch)",
                "Hooks / advice (observer)"
            ]
        );
        assert_eq!(pats[3].examples, sv(&["3 hook registrations"]));
        assert!(design_patterns(&[], &[], 0).is_empty());
    }

    // ---------------------------------------------------------------- tarjan
    #[test]
    fn tarjan_cycles_self_loops_and_disconnected() {
        let g = graph(&[
            ("a", "b"),
            ("b", "c"),
            ("c", "a"),
            ("c", "d"),
            ("d", "d"),
            ("x", "y"),
            ("y", "x"),
            ("p", "q"),
        ]);
        let mut comps = tarjan(&g);
        comps.sort();
        assert_eq!(comps, vec![sv(&["a", "b", "c"]), sv(&["x", "y"])]);
        assert_eq!(
            tarjan(&BTreeMap::new()),
            [] as [std::vec::Vec<std::string::String>; 0]
        );
        assert_eq!(
            tarjan(&graph(&[("a", "a")])),
            [] as [std::vec::Vec<std::string::String>; 0]
        );
    }

    #[test]
    fn tarjan_is_deterministic_and_deep_safe() {
        let edges: Vec<(String, String)> = (0..10_000)
            .map(|i| (format!("n{i:05}"), format!("n{:05}", i + 1)))
            .collect();
        let mut g: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (a, b) in &edges {
            g.entry(a.clone()).or_default().insert(b.clone());
        }
        assert_eq!(tarjan(&g), [] as [std::vec::Vec<std::string::String>; 0]);
        g.entry("n10000".into())
            .or_default()
            .insert("n00000".into());
        let comps = tarjan(&g);
        assert_eq!(comps.len(), 1);
        assert_eq!(comps[0].len(), 10_001);
        assert_eq!(tarjan(&g), comps);
    }

    // ---------------------------------------------------------------- component_graph
    fn file(pkg: &str, imports: &[&str]) -> (String, String, Vec<String>) {
        (format!("{pkg}.kt"), pkg.to_string(), sv(imports))
    }

    #[test]
    fn component_graph_edges_metrics_and_cycles() {
        let files = vec![
            file("com.a", &["com.a.api.X"]),
            file(
                "com.a.api",
                &["com.a.domain.Y", "com.a.domain.Z", "org.other.Q", "NoDots"],
            ),
            file("com.a.api", &["com.a.domain.Y"]),
            file("com.a.domain", &["com.a.api.X", "com.a.infra.W"]),
            file("com.a.infra", &[]),
            file("org.unrelated", &["com.a.api.X"]),
        ];
        let g = component_graph("com.a", &files, &[]);
        let edge = |a: &str, b: &str| {
            g.edges
                .iter()
                .find(|e| e.from == a && e.to == b)
                .map(|e| e.weight)
        };
        assert_eq!(edge("api", "domain"), Some(3));
        assert_eq!(edge("(root)", "api"), Some(1));
        assert_eq!(edge("domain", "infra"), Some(1));
        assert_eq!(g.edges[0].weight, 3);
        assert_eq!(g.cycles, vec![sv(&["api", "domain"])]);
        let m = |n: &str| g.metrics.iter().find(|m| m.component == n).expect("metric");
        assert_eq!(
            (
                m("api").fan_in,
                m("api").fan_out,
                m("api").instability,
                m("api").files
            ),
            (2, 1, 0.33, 2)
        );
        assert_eq!(m("infra").instability, 0.0);
        assert_eq!(m("infra").files, 1);
        assert_eq!(g.metrics[0].component, "api");
    }

    #[test]
    fn component_graph_module_edges_and_empty_inputs() {
        let g = component_graph(
            "",
            &[file("x", &["y.Z"])],
            &[
                ("m1".into(), "m2".into()),
                ("m1".into(), "m1".into()),
                ("m1".into(), "m2".into()),
            ],
        );
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.edges[0].weight, 2);
        let m1 = g.metrics.iter().find(|m| m.component == "m1").expect("m1");
        assert_eq!((m1.fan_out, m1.instability, m1.files), (1, 1.0, 0));
        let empty = component_graph("com.a", &[], &[]);
        assert!(empty.edges.is_empty() && empty.metrics.is_empty() && empty.cycles.is_empty());
    }

    #[test]
    fn component_graph_limits() {
        let me: Vec<(String, String)> = (0..200)
            .map(|i| (format!("a{i:03}"), format!("b{i:03}")))
            .collect();
        let g = component_graph("", &[], &me);
        assert_eq!(g.edges.len(), 150);
        assert_eq!(g.metrics.len(), 60);
    }

    #[test]
    fn round2_matches_python_semantics() {
        assert_eq!(round2(0.125), 0.12);
        assert_eq!(round2(0.075), 0.07);
        assert_eq!(round2(2.0 / 3.0), 0.67);
    }

    // ---------------------------------------------------------------- architecture_styles
    struct Fixture {
        lc: BTreeMap<String, usize>,
        classes: Vec<ClassInfo>,
        tags: Vec<String>,
        topics: Vec<String>,
        endpoints: Vec<Endpoint>,
        modules: Vec<Module>,
        kind: String,
    }

    impl Fixture {
        fn new(kind: &str) -> Self {
            Fixture {
                lc: BTreeMap::new(),
                classes: vec![],
                tags: vec![],
                topics: vec![],
                endpoints: vec![],
                modules: vec![],
                kind: kind.into(),
            }
        }
        fn styles(&self, dirs: &[&str]) -> Vec<(String, String)> {
            let input = ArchInput {
                layer_counts: &self.lc,
                topics: &self.topics,
                topics_consumed: &[],
                topics_produced: &[],
                endpoints: &self.endpoints,
                classes: &self.classes,
                tags: &self.tags,
                kind: &self.kind,
                modules: &self.modules,
            };
            let dirs: BTreeSet<String> = dirs.iter().map(|s| (*s).to_string()).collect();
            architecture_styles(&input, &dirs)
                .into_iter()
                .map(|s| (s.style, s.why))
                .collect()
        }
    }

    #[test]
    fn styles_hexagonal_layered_events_rest() {
        let mut f = Fixture::new("app");
        f.lc = [("entry", 2), ("service", 3), ("util", 9)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        f.topics = sv(&["t1"]);
        f.endpoints = vec![Endpoint::default(); 2];
        let s = f.styles(&["adapter", "domain", "port", "misc"]);
        assert_eq!(
            s[0],
            (
                "Hexagonal / clean architecture".into(),
                "packages adapter, domain, port".into()
            )
        );
        assert_eq!(
            s[1],
            (
                "Layered (entry → service → persistence)".into(),
                "entry=2, service=3".into()
            )
        );
        assert_eq!(s[2], ("Event-driven (Kafka)".into(), "1 topic(s)".into()));
        assert_eq!(s[3].0, "REST API service");
        assert_eq!(s.len(), 4);
        assert!(
            f.styles(&["adapter", "domain"])
                .iter()
                .all(|(n, _)| !n.starts_with("Hexagonal"))
        );
    }

    #[test]
    fn styles_cqrs_scheduler_and_fallback() {
        let mut f = Fixture::new("app");
        f.classes = ["AddCommand", "DelCommand", "ListQuery", "NightJob"]
            .iter()
            .map(|n| class(n, "class"))
            .collect();
        let names: Vec<String> = f.styles(&[]).into_iter().map(|s| s.0).collect();
        assert_eq!(names, ["CQRS", "Scheduled / batch processing"]);
        f.classes = vec![class("AddCommand", "class"), class("ListQuery", "class")];
        assert!(
            f.styles(&[]).is_empty() || f.styles(&[])[0].0 == "Library / unstructured code base"
        );
        f.classes = vec![class("Plain", "class")];
        assert_eq!(f.styles(&[])[0].0, "Library / unstructured code base");
        assert_eq!(
            Fixture::new("app").styles(&[]),
            [] as [(std::string::String, std::string::String); 0]
        );
    }

    #[test]
    fn styles_kinds_tags_and_modules() {
        let mut f = Fixture::new("infra");
        f.tags = sv(&["terraform", "rust", "docker", "maak", "emacs"]);
        f.modules = vec![Module::default(); 8];
        let s = f.styles(&[]);
        let names: Vec<&str> = s.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "Modular (8 modules)",
                "Task-runner driven (Maak)",
                "Emacs package / configuration",
                "Infrastructure as code"
            ]
        );
        assert_eq!(s[3].1, "terraform, docker");
        assert_eq!(
            Fixture::new("tooling").styles(&[])[0].0,
            "Tooling / template"
        );
        assert_eq!(
            Fixture::new("docs").styles(&[])[0].0,
            "Documentation / knowledge base"
        );
    }

    // ---------------------------------------------------------------- insights
    fn project(name: &str) -> Project {
        Project {
            name: name.into(),
            ..Project::default()
        }
    }

    fn dep(name: &str, version: &str, scope: &str) -> Dependency {
        Dependency {
            name: name.into(),
            version: version.into(),
            scope: scope.into(),
            ..Dependency::default()
        }
    }

    #[test]
    fn insights_shared_deps_and_drift() {
        let mut a = project("a");
        a.dependencies = vec![
            dep("lib", "1.0", "compile"),
            dep("same", "2", "compile"),
            dep("unk", "", "compile"),
            dep("mgd", "1", "managed"),
        ];
        let mut b = project("b");
        b.dependencies = vec![
            dep("lib", "2.0", "compile"),
            dep("same", "2", "compile"),
            dep("unk", "3", "compile"),
            dep("mgd", "2", "managed"),
        ];
        let mut c = project("c");
        c.dependencies = vec![dep("same", "2", "compile")];
        let ins = insights(&[a, b, c]);
        let names: Vec<&str> = ins.shared_deps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["same", "lib", "unk"]);
        let lib = &ins.shared_deps[1];
        assert!(lib.drift);
        assert_eq!(lib.versions, sv(&["1.0", "2.0"]));
        assert!(!ins.shared_deps[0].drift);
        let unk = &ins.shared_deps[2];
        assert!(!unk.drift);
        assert_eq!(unk.projects["a"], sv(&["-"]));
    }

    #[test]
    fn insights_matrices_styles_and_merges() {
        let mut a = project("a");
        a.externals = vec![External {
            system: "Kafka".into(),
            evidence: "x".into(),
        }];
        a.patterns = vec![Pattern {
            pattern: "Factory".into(),
            count: 3,
            examples: vec![],
        }];
        a.architecture.styles = vec![ArchStyle {
            style: "CQRS".into(),
            why: String::new(),
        }];
        a.acronyms = vec![Acronym {
            abbr: "API".into(),
            expansion: "Application Programming Interface".into(),
            file: "f".into(),
        }];
        a.defined_terms = vec![DefinedTerm {
            term: "Order".into(),
            definition: "first".into(),
            file: "f".into(),
        }];
        let mut b = project("b");
        b.externals = a.externals.clone();
        b.acronyms = vec![
            Acronym {
                abbr: "API".into(),
                expansion: "Application Programming Interface".into(),
                file: "g".into(),
            },
            Acronym {
                abbr: "API".into(),
                expansion: "Other".into(),
                file: "g".into(),
            },
        ];
        b.defined_terms = vec![DefinedTerm {
            term: "Order".into(),
            definition: "second".into(),
            file: "g".into(),
        }];
        let ins = insights(&[a, b]);
        assert_eq!(ins.externals["Kafka"], sv(&["a", "b"]));
        assert_eq!(ins.patterns["Factory"]["a"], 3);
        assert_eq!(ins.styles["a"], sv(&["CQRS"]));
        assert_eq!(ins.styles["b"], [] as [std::string::String; 0]);
        let api = &ins.acronyms["API"];
        assert_eq!(api.expansions["Application Programming Interface"], 2);
        assert_eq!(api.best(), "Application Programming Interface");
        assert_eq!(api.projects, sv(&["a", "b"]));
        assert_eq!(ins.defined["Order"].definition, "first");
        assert_eq!(ins.defined["Order"].projects, sv(&["a", "b"]));
    }

    #[test]
    fn insights_context_pairs_need_two_shared() {
        let entity = |n: &str| ClassInfo {
            layer: "entity".into(),
            ..class(n, "class")
        };
        let mut a = project("a");
        a.classes = vec![entity("Order"), entity("Item"), entity("Solo")];
        let mut b = project("b");
        b.classes = vec![entity("Order"), entity("Item")];
        let mut c = project("c");
        c.classes = vec![entity("Order"), class("Item", "class")];
        let ins = insights(&[a, b, c]);
        assert_eq!(ins.context.len(), 1);
        assert_eq!(
            (
                ins.context[0].a.as_str(),
                ins.context[0].b.as_str(),
                ins.context[0].shared
            ),
            ("a", "b", 2)
        );
    }

    #[test]
    fn insights_tfidf_prefers_distinctive_words() {
        let kw = |w: &[(&str, usize)]| {
            w.iter()
                .map(|(k, v)| ((*k).to_string(), *v))
                .collect::<BTreeMap<_, _>>()
        };
        let mut a = project("a");
        a.keywords = kw(&[("common", 10), ("rare", 3)]);
        let mut b = project("b");
        b.keywords = kw(&[("common", 10)]);
        let ins = insights(&[a, b]);
        assert_eq!(ins.keywords["a"], sv(&["rare", "common"]));
        assert_eq!(ins.keywords["b"], sv(&["common"]));
        let many = Project {
            keywords: (0..20).map(|i| (format!("w{i:02}"), 1)).collect(),
            ..project("m")
        };
        assert_eq!(insights(&[many]).keywords["m"].len(), 12);
    }

    #[test]
    fn insights_concept_edges() {
        let mut order = class("Order", "data class");
        order.fields = vec![
            ("lines".into(), "List<Line>".into()),
            ("self".into(), "Order".into()),
            ("x".into(), "Unknown".into()),
        ];
        let line = class("Line", "class");
        let mut special = class("Special", "class");
        special.supers = sv(&["Line", "Special", "External"]);
        let mut a = project("a");
        a.classes = vec![order, line, special];
        let ins = insights(&[a]);
        assert_eq!(
            ins.concept_edges,
            vec![
                ("Line".to_string(), "Special".to_string(), "isa".to_string()),
                ("Order".to_string(), "Line".to_string(), "has".to_string()),
            ]
        );
        assert_eq!(
            insights(&[]).concept_edges,
            [] as [(
                std::string::String,
                std::string::String,
                std::string::String
            ); 0]
        );
    }
}
