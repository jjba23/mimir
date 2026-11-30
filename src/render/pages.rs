//! Markdown pages (project, index, system, architecture, domain, glossary) and the search index.
//!
//! Every section is its own small function returning `Vec<String>` (lines/blocks that are later joined with `\n`,
//! exactly like the Python reference). Section functions never call the diagram generators themselves: the
//! already-rendered diagram sources travel in a [`Ctx`], so they stay pure and unit-testable; [`build_site`] does
//! the wiring and runs the independent per-project work in parallel.

use std::collections::{BTreeMap, HashMap};
use std::fmt::{Display, Write as _};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;

use super::{KINDS, concepts, kind_label, mermaid, mid, svg};
use crate::model::{ClassInfo, Edge, Insights, Page, Project, Site, Terms};
use crate::textutil::{most_common, prefix};

/// Number of concepts kept per project for pages and the search index (the longest list any consumer needs).
const CONCEPT_CAP: usize = 200;

/// Mermaid sources of one project, computed once and shared by the page and the `diagrams/*.mmd` files.
#[derive(Debug, Clone, Default)]
pub struct Diagrams {
    /// Request/data flow chart.
    pub flow: String,
    /// Package dependency chart.
    pub packages: String,
    /// Class diagram of the key classes.
    pub classes: String,
    /// Component dependency chart.
    pub components: String,
    /// Type hierarchy diagram.
    pub inheritance: String,
}

/// A project together with the derived data its page needs.
#[derive(Debug, Clone)]
pub struct Ctx<'a> {
    /// The analysed project.
    pub project: &'a Project,
    /// Domain concepts, best first (a prefix of at most [`CONCEPT_CAP`] entries).
    pub concepts: Vec<&'a ClassInfo>,
    /// Mermaid sources of the project.
    pub diagrams: Diagrams,
}

impl<'a> Ctx<'a> {
    /// Compute concepts and diagrams with the real generators.
    #[must_use]
    pub fn compute(project: &'a Project) -> Self {
        Ctx {
            project,
            concepts: concepts(project, CONCEPT_CAP),
            diagrams: Diagrams {
                flow: mermaid::mermaid_flow(project),
                packages: mermaid::mermaid_packages(project),
                classes: mermaid::mermaid_classes(project),
                components: mermaid::mermaid_components(project),
                inheritance: mermaid::mermaid_inheritance(project),
            },
        }
    }

    /// The first `n` concepts (`concepts(p, n)` in the reference).
    #[must_use]
    pub fn top(&self, n: usize) -> &[&'a ClassInfo] {
        self.concepts.get(..n).unwrap_or(&self.concepts)
    }
}

// ------------------------------------------------------------------ helpers

/// Wrap a non-empty diagram body in a fenced block (empty string for an empty body).
#[must_use]
pub fn fence(kind: &str, body: &str) -> String {
    if body.is_empty() {
        String::new()
    } else {
        format!("```{kind}\n{body}\n```\n")
    }
}

/// Integer with thousands separators (`f"{n:,}"`).
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Float the way Python's `str(float)` prints the values we meet (`1.0`, `0.33`).
fn py_float(x: f64) -> String {
    if x.is_finite() && x.fract() == 0.0 {
        format!("{x:.1}")
    } else {
        x.to_string()
    }
}

/// Items wrapped in backticks and joined with `, `.
fn ticks<I>(items: I) -> String
where
    I: IntoIterator,
    I::Item: Display,
{
    items
        .into_iter()
        .map(|i| format!("`{i}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Items joined with `, `.
fn commas<I>(items: I) -> String
where
    I: IntoIterator,
    I::Item: Display,
{
    items
        .into_iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Text, or `-` when it is empty.
fn or_dash(s: &str) -> &str {
    if s.is_empty() { "-" } else { s }
}

/// `name × n` style pairs: `` `k` ×v `` joined with `, `.
fn counted<'a>(items: impl IntoIterator<Item = (&'a String, usize)>) -> String {
    items
        .into_iter()
        .map(|(k, v)| format!("`{k}` ×{v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Description shown for a project: catalog/description, else README summary, else empty.
fn description(p: &Project) -> &str {
    match p.meta.description.as_deref() {
        Some(d) if !d.is_empty() => d,
        _ => &p.meta.readme_summary,
    }
}

/// Markdown table: header, separator, at most `limit` rows and a trailing blank line. `|` in cells becomes `/`
/// and newlines become spaces.
pub fn tbl<I>(head: &[&str], rows: I, limit: usize) -> Vec<String>
where
    I: IntoIterator<Item = Vec<String>>,
{
    let mut out = vec![
        format!("| {} |", head.join(" | ")),
        format!("|{}", "---|".repeat(head.len())),
    ];
    for row in rows.into_iter().take(limit) {
        let cells: Vec<String> = row
            .iter()
            .map(|c| c.replace('|', "/").replace('\n', " "))
            .collect();
        out.push(format!("| {} |", cells.join(" | ")));
    }
    out.push(String::new());
    out
}

/// Count occurrences, most common first; ties keep first-seen order (like Python's `Counter.most_common`).
fn tally<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<(&'a str, usize)> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for it in items {
        let i = *index.entry(it).or_insert_with(|| {
            counts.push((it, 0));
            counts.len() - 1
        });
        if let Some(c) = counts.get_mut(i) {
            c.1 += 1;
        }
    }
    counts.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
    counts
}

/// Build a row from displayable cells.
macro_rules! row {
    ($($cell:expr),+ $(,)?) => { vec![$($cell.to_string()),+] };
}

fn public_symbols(p: &Project) -> Vec<&crate::model::Symbol> {
    p.symbols.iter().filter(|s| s.public).collect()
}

// ------------------------------------------------------------------ project page

/// One-paragraph plain-language summary of a project.
#[must_use]
pub fn explain(c: &Ctx) -> String {
    let p = c.project;
    let kind = match p.kind.as_str() {
        "app" => "an application/service",
        "infra" => "an infrastructure repository",
        "docs" => "a documentation repository",
        "test" => "a test-automation project",
        "tooling" => "a tooling/template project",
        _ => "a project",
    };
    let mut first = format!("**{}** is {kind}", p.name);
    if let Some((lang, _)) = p.languages.first() {
        let _ = write!(first, " written mostly in {lang}");
    }
    let _ = write!(
        first,
        " ({} lines of code across {} files).",
        thousands(p.loc_total()),
        thousands(p.total_files)
    );
    let mut bits = vec![first];
    if !p.notable_deps.is_empty() {
        bits.push(format!(
            "It builds on {}.",
            commas(p.notable_deps.iter().take(8))
        ));
    }
    if !p.endpoints.is_empty() {
        bits.push(format!("It exposes {} REST operations.", p.endpoints.len()));
    }
    if !p.topics.is_empty() {
        bits.push(format!(
            "It talks to Kafka topics: {}.",
            ticks(p.topics.iter().take(5))
        ));
    }
    if !p.collections.is_empty() {
        bits.push(format!(
            "It persists to MongoDB collections: {}.",
            ticks(p.collections.iter().take(6))
        ));
    }
    if !p.modules.is_empty() {
        let mut s = format!(
            "It defines {} module(s) with {} public definitions",
            p.modules.len(),
            public_symbols(p).len()
        );
        if p.tests > 0 {
            let _ = write!(s, " and {} test cases", p.tests);
        }
        s.push('.');
        bits.push(s);
    }
    if p.org_note_count > 0 {
        bits.push(format!("It holds {} Org notes.", p.org_note_count));
    }
    let cs = c.top(6);
    if !cs.is_empty() {
        bits.push(format!(
            "Core domain concepts: {}.",
            ticks(cs.iter().map(|c| &c.name))
        ));
    }
    bits.push(
        "_(Generated heuristically from source structure, not by running the code.)_".to_string(),
    );
    bits.join(" ")
}

/// The "At a glance" table.
fn at_a_glance(p: &Project) -> Vec<String> {
    let mut out = vec![
        "## At a glance\n".to_string(),
        "| | |\n|---|---|".to_string(),
    ];
    out.push(format!("| Kind | {} |", kind_label(&p.kind)));
    out.push(format!("| Path | `{}` |", p.path));
    out.push(format!(
        "| Tooling | {} |",
        if p.tags.is_empty() {
            "-".to_string()
        } else {
            commas(&p.tags)
        }
    ));
    if let Some(artifact) = p.meta.artifact.as_deref().filter(|a| !a.is_empty()) {
        let rust = p.tags.iter().any(|t| t == "cargo");
        let node = p.tags.iter().any(|t| t == "node");
        if rust {
            out.push(format!("| Crate | `{artifact}` |"));
        } else if node {
            out.push(format!("| Package | `{artifact}` |"));
        } else {
            out.push(format!(
                "| Maven artifact | `{}:{artifact}` |",
                p.meta.group.as_deref().unwrap_or("")
            ));
        }
    }
    if !p.root_package.is_empty() {
        out.push(format!("| Base package | `{}` |", p.root_package));
    }
    out.push(format!(
        "| {} found | {} |\n",
        if p.tags.iter().any(|t| t == "rust") {
            "Types"
        } else {
            "Classes"
        },
        p.classes.len()
    ));
    out
}

/// Technology, libraries and vision blocks.
fn overview_blocks(p: &Project) -> Vec<String> {
    let mut out = Vec::new();
    if !p.notable_deps.is_empty() {
        out.push(format!("## Technology\n\n{}\n", commas(&p.notable_deps)));
    }
    if !p.meta.uses.is_empty() {
        out.push(format!("## Libraries used\n\n{}\n", ticks(&p.meta.uses)));
    }
    if let Some(v) = p.meta.vision.as_deref().filter(|v| !v.is_empty()) {
        out.push(format!("## Vision\n\n> {v}\n"));
    }
    out
}

/// Modules table (empty without modules).
fn modules_section(p: &Project) -> Vec<String> {
    if p.modules.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!(
        "## Modules\n\n{} module(s) / file(s).\n",
        p.modules.len()
    )];
    out.push("| Module | File | Public symbols | Description |\n|---|---|---:|---|".to_string());
    let mut mods: Vec<_> = p.modules.iter().collect();
    mods.sort_by(|a, b| a.name.cmp(&b.name));
    for m in mods.into_iter().take(80) {
        out.push(format!(
            "| `{}` | `{}` | {} | {} |",
            m.name,
            m.path,
            m.exports,
            or_dash(&m.doc)
        ));
    }
    out.push(String::new());
    out
}

/// Public API table (empty without public symbols).
fn public_api_section(p: &Project) -> Vec<String> {
    let mut pubs = public_symbols(p);
    if pubs.is_empty() {
        return Vec::new();
    }
    let mut head = format!("## Public API\n\n{} public definitions", pubs.len());
    if let Some(pct) = p.meta.documented_pct {
        let _ = write!(head, ", {pct}% documented");
    }
    head.push_str(".\n");
    let mut out = vec![head];
    let cmds: Vec<_> = pubs.iter().filter(|s| s.command).collect();
    if !cmds.is_empty() {
        out.push(format!(
            "**Interactive commands:** {}\n",
            ticks(cmds.iter().take(40).map(|s| &s.name))
        ));
    }
    out.push("| Name | Kind | Signature | Description | File |\n|---|---|---|---|---|".to_string());
    pubs.sort_by(|a, b| {
        (a.doc.is_empty(), &a.path, &a.name).cmp(&(b.doc.is_empty(), &b.path, &b.name))
    });
    for s in pubs.into_iter().take(120) {
        out.push(format!(
            "| `{}` | {} | `{}` | {} | `{}` |",
            s.name,
            s.kind,
            or_dash(&s.sig),
            or_dash(&s.doc.replace('|', "/")),
            s.path
        ));
    }
    out.push(String::new());
    out
}

/// Tests summary, recent releases, Org notes and TODO markers.
fn notes_sections(p: &Project) -> Vec<String> {
    let mut out = Vec::new();
    if p.tests > 0 || !p.test_files.is_empty() {
        out.push(format!(
            "## Tests\n\n{} test assertion(s)/case(s) in {} test file(s): {}\n",
            p.tests,
            p.test_files.len(),
            ticks(p.test_files.iter().take(10))
        ));
    }
    if !p.meta.releases.is_empty() {
        let items: Vec<String> = p.meta.releases.iter().map(|r| format!("- {r}")).collect();
        out.push(format!("## Recent releases\n\n{}\n", items.join("\n")));
    }
    if !p.org_notes.is_empty() {
        out.push(format!(
            "## Org notes\n\n{} org file(s); {} open TODO item(s) overall (top {} files by open items shown).\n",
            p.org_note_count,
            p.org_open,
            p.org_notes.len()
        ));
        out.push("| Note | File | Open | Done |\n|---|---|---:|---:|".to_string());
        let mut notes: Vec<_> = p.org_notes.iter().collect();
        notes.sort_by_key(|n| std::cmp::Reverse(n.open));
        for n in notes.into_iter().take(40) {
            out.push(format!(
                "| {} | `{}` | {} | {} |",
                n.title, n.path, n.open, n.done
            ));
        }
        out.push(String::new());
    }
    if !p.todos.is_empty() {
        out.push("## TODO / FIXME markers\n".to_string());
        out.extend(
            p.todos
                .iter()
                .take(25)
                .map(|t| format!("- `{}:{}` {}", t.path, t.line, t.text.replace('|', "/"))),
        );
        out.push(String::new());
    }
    out
}

/// Flow, package and class diagrams plus the domain-concept table.
fn domain_sections(c: &Ctx) -> Vec<String> {
    let d = &c.diagrams;
    let mut out = Vec::new();
    if !d.flow.is_empty() {
        out.push(format!(
            "## How a request flows\n\nLayers detected from class naming conventions.\n\n{}",
            fence("mermaid", &d.flow)
        ));
    }
    if !d.packages.is_empty() {
        out.push(format!(
            "## Package structure\n\n{}",
            fence("mermaid", &d.packages)
        ));
    }
    if !d.classes.is_empty() {
        out.push(format!(
            "## Domain model\n\n{}",
            fence("mermaid", &d.classes)
        ));
    }
    let cs = c.top(30);
    if !cs.is_empty() {
        out.push("## Domain concepts\n".to_string());
        out.push(
            "| Concept | Kind | Meaning (from KDoc) | Fields / values |\n|---|---|---|---|"
                .to_string(),
        );
        for k in cs {
            let names: Vec<&String> = if k.fields.is_empty() {
                k.values.iter().collect()
            } else {
                k.fields.iter().map(|f| &f.0).collect()
            };
            out.push(format!(
                "| `{}` | {} | {} | {} |",
                k.name,
                k.kind,
                or_dash(&k.doc),
                or_dash(&ticks(names.into_iter().take(8)))
            ));
        }
        out.push(String::new());
    }
    out
}

/// REST API, messaging and persistence lists.
fn interface_sections(p: &Project) -> Vec<String> {
    let mut out = Vec::new();
    if !p.endpoints.is_empty() {
        out.push("## REST API\n\n| Method | Path | Source |\n|---|---|---|".to_string());
        out.extend(
            p.endpoints
                .iter()
                .take(60)
                .map(|e| format!("| {} | `{}` | `{}` |", e.method, e.path, e.src)),
        );
        out.push(String::new());
    }
    if !p.topics.is_empty() {
        let items: Vec<String> = p.topics.iter().map(|t| format!("- `{t}`")).collect();
        out.push(format!("## Messaging\n\n{}\n", items.join("\n")));
    }
    if !p.collections.is_empty() {
        let items: Vec<String> = p
            .collections
            .iter()
            .map(|t| format!("- MongoDB collection `{t}`"))
            .collect();
        out.push(format!("## Persistence\n\n{}\n", items.join("\n")));
    }
    out
}

/// Relations to other projects (outgoing and incoming edges).
fn relations_section(p: &Project, edges: &[Edge]) -> Vec<String> {
    let outgoing: Vec<&Edge> = edges.iter().filter(|e| e.from == p.name).collect();
    let incoming: Vec<&Edge> = edges.iter().filter(|e| e.to == p.name).collect();
    if outgoing.is_empty() && incoming.is_empty() {
        return Vec::new();
    }
    let mut out = vec![
        "## Relations to other projects\n".to_string(),
        format!("![Relations](../assets/{}-relations.svg)\n", p.name),
    ];
    if !outgoing.is_empty() {
        out.push("**Mentions / depends on**\n".to_string());
        out.extend(outgoing.iter().map(|e| {
            let ev = e.evidence.first().map_or("", String::as_str);
            format!(
                "- [{0}]({0}.md) — {1} reference(s), e.g. `{ev}`",
                e.to, e.weight
            )
        }));
        out.push(String::new());
    }
    if !incoming.is_empty() {
        out.push("**Referenced by**\n".to_string());
        out.extend(
            incoming
                .iter()
                .map(|e| format!("- [{0}]({0}.md) — {1} reference(s)", e.from, e.weight)),
        );
        out.push(String::new());
    }
    out
}

/// The full markdown page of one project.
#[must_use]
pub fn project_md(c: &Ctx, edges: &[Edge]) -> String {
    let p = c.project;
    let desc = Some(description(p))
        .filter(|d| !d.is_empty())
        .unwrap_or("No description found.");
    let mut out = vec![
        format!("# {}\n", p.name),
        format!("> {desc}\n"),
        format!("{}\n", explain(c)),
    ];
    out.push(format!(
        "![Languages](../assets/{}-languages.svg)\n",
        p.name
    ));
    out.extend(at_a_glance(p));
    out.extend(overview_blocks(p));
    out.extend(modules_section(p));
    out.extend(public_api_section(p));
    out.extend(notes_sections(p));
    out.extend(domain_sections(c));
    out.extend(interface_sections(p));
    out.extend(deep_sections(c));
    out.extend(relations_section(p, edges));
    if !p.meta.readme_headings.is_empty() {
        let items: Vec<String> = p
            .meta
            .readme_headings
            .iter()
            .map(|h| format!("- {h}"))
            .collect();
        out.push(format!("## README outline\n\n{}\n", items.join("\n")));
    }
    out.push("[← Back to index](../index.md)\n".to_string());
    out.join("\n")
}

// ------------------------------------------------------------------ deep sections

/// Architecture styles, stereotypes, component dependencies and cycles.
fn architecture_section(c: &Ctx) -> Vec<String> {
    let arch = &c.project.architecture;
    if arch.styles.is_empty() {
        return Vec::new();
    }
    let mut out = vec!["## Architecture\n".to_string()];
    out.extend(
        arch.styles
            .iter()
            .map(|s| format!("- **{}** — {}", s.style, s.why)),
    );
    out.push(String::new());
    if !arch.stereotypes.is_empty() {
        let items: Vec<String> = most_common(&arch.stereotypes)
            .iter()
            .map(|(k, v)| format!("`@{k}` ×{v}"))
            .collect();
        out.push(format!("Framework stereotypes: {}\n", items.join(", ")));
    }
    let comps = &arch.components;
    if !c.diagrams.components.is_empty() {
        out.push(
            "### Component dependencies\n\nArrows mean *imports / uses*; numbers are import counts. Components in a dependency cycle are outlined in red.\n"
                .to_string(),
        );
        out.push(fence("mermaid", &c.diagrams.components));
        out.extend(tbl(
            &["Component", "Files", "Fan-in", "Fan-out", "Instability"],
            comps.metrics.iter().map(|m| {
                row![
                    format!("`{}`", m.component),
                    m.files,
                    m.fan_in,
                    m.fan_out,
                    py_float(m.instability)
                ]
            }),
            20,
        ));
        out.push("_Instability = fan-out / (fan-in + fan-out): 0 is maximally stable (depended upon), 1 maximally unstable._\n".to_string());
    }
    for cyc in &comps.cycles {
        let names: Vec<String> = cyc.iter().take(12).map(|n| format!("`{n}`")).collect();
        out.push(format!("⚠ **Dependency cycle:** {}\n", names.join(" ↔ ")));
    }
    out
}

/// Design patterns, type hierarchy and external supertypes.
fn patterns_section(c: &Ctx) -> Vec<String> {
    let p = c.project;
    let mut out = Vec::new();
    if !p.patterns.is_empty() {
        out.push("## Design patterns & idioms\n\nInferred from naming conventions, types and language constructs.\n".to_string());
        out.extend(tbl(
            &["Pattern", "Count", "Examples"],
            p.patterns
                .iter()
                .map(|d| row![d.pattern, d.count, ticks(&d.examples)]),
            100,
        ));
    }
    if !c.diagrams.inheritance.is_empty() {
        out.push(format!(
            "## Type hierarchy\n\n{}",
            fence("mermaid", &c.diagrams.inheritance)
        ));
    }
    let own: std::collections::HashSet<&str> = p.classes.iter().map(|k| k.name.as_str()).collect();
    let ext = tally(
        p.classes
            .iter()
            .flat_map(|k| &k.supers)
            .filter(|s| !own.contains(s.as_str()))
            .map(String::as_str),
    );
    if !ext.is_empty() {
        let items: Vec<String> = ext
            .iter()
            .take(15)
            .map(|(k, v)| format!("`{k}` ×{v}"))
            .collect();
        out.push(format!(
            "**Extends / implements external types:** {}\n",
            items.join(", ")
        ));
    }
    out
}

/// Key operations of the entry/service/rules/persistence layers.
fn operations_section(p: &Project) -> Vec<String> {
    let mut ops: Vec<&ClassInfo> = p
        .classes
        .iter()
        .filter(|k| {
            !k.methods.is_empty()
                && matches!(
                    k.layer.as_str(),
                    "entry" | "service" | "rules" | "persistence"
                )
        })
        .collect();
    if ops.is_empty() {
        return Vec::new();
    }
    ops.sort_by_key(|k| std::cmp::Reverse(k.methods.len()));
    let mut out = vec!["## Key operations\n\nPublic functions of entry points, services, rules and repositories.\n".to_string()];
    out.extend(tbl(
        &["Class", "Layer", "Operations"],
        ops.iter().map(|k| {
            let methods: Vec<String> = k
                .methods
                .iter()
                .take(6)
                .map(|(m, d)| {
                    if d.is_empty() {
                        format!("`{m}`")
                    } else {
                        format!("`{m}` — {d}")
                    }
                })
                .collect();
            row![format!("`{}`", k.name), k.layer, methods.join(", ")]
        }),
        25,
    ));
    out
}

/// Dependency summary and table.
fn dependencies_section(p: &Project) -> Vec<String> {
    if p.dependencies.is_empty() {
        return Vec::new();
    }
    let summary: Vec<String> = tally(p.dependencies.iter().map(|d| d.scope.as_str()))
        .iter()
        .map(|(k, v)| format!("{v} {k}"))
        .collect();
    let files: std::collections::BTreeSet<&str> =
        p.dependencies.iter().map(|d| d.file.as_str()).collect();
    let mut out = vec![format!(
        "## Dependencies\n\n{} ({} total, from {}).\n",
        summary.join(", "),
        p.dependencies.len(),
        commas(files.into_iter().take(6))
    )];
    let rank = |scope: &str| match scope {
        "parent" => 0,
        "compile" | "implementation" | "api" | "runtime" | "guix" | "elisp" => 1,
        _ => 2,
    };
    let mut deps: Vec<_> = p.dependencies.iter().collect();
    deps.sort_by(|a, b| (rank(&a.scope), &a.name).cmp(&(rank(&b.scope), &b.name)));
    out.extend(tbl(
        &["Dependency", "Version", "Scope", "Ecosystem"],
        deps.iter()
            .map(|d| row![format!("`{}`", d.name), or_dash(&d.version), d.scope, d.eco]),
        90,
    ));
    out
}

/// External systems, Kafka topics and referenced hosts.
fn externals_section(p: &Project) -> Vec<String> {
    if p.externals.is_empty()
        && p.hosts.is_empty()
        && p.topics_produced.is_empty()
        && p.topics_consumed.is_empty()
    {
        return Vec::new();
    }
    let mut out = vec!["## External systems & integrations\n".to_string()];
    if !p.externals.is_empty() {
        out.extend(tbl(
            &["System", "Evidence"],
            p.externals
                .iter()
                .map(|e| row![e.system, format!("`{}`", e.evidence)]),
            100,
        ));
    }
    if !p.topics_consumed.is_empty() {
        out.push(format!(
            "**Consumes Kafka topics:** {}\n",
            ticks(&p.topics_consumed)
        ));
    }
    if !p.topics_produced.is_empty() {
        out.push(format!(
            "**Produces to Kafka topics:** {}\n",
            ticks(&p.topics_produced)
        ));
    }
    if !p.hosts.is_empty() {
        out.push(format!(
            "**Hosts referenced in code/config:** {}\n",
            counted(p.hosts.iter().take(12).map(|(h, n)| (h, *n)))
        ));
    }
    out
}

/// Configuration keys.
fn config_section(p: &Project) -> Vec<String> {
    if p.config.is_empty() {
        return Vec::new();
    }
    let mut out = vec![
        "## Configuration surface\n\nEnvironment variables and properties read by the project.\n"
            .to_string(),
    ];
    out.extend(tbl(
        &["Key", "Kind", "File"],
        p.config
            .iter()
            .map(|c| row![format!("`{}`", c.key), c.kind, format!("`{}`", c.file)]),
        50,
    ));
    out
}

/// Workflows, Docker, Helm, Terraform and Kubernetes.
fn runtime_section(p: &Project) -> Vec<String> {
    let rt = &p.runtime;
    if rt.is_empty() {
        return Vec::new();
    }
    let mut out = vec!["## Delivery & runtime\n".to_string()];
    if !rt.workflows.is_empty() {
        out.extend(tbl(
            &[
                "Workflow",
                "Triggers",
                "Jobs",
                "Reusable workflows / actions",
            ],
            rt.workflows.iter().map(|w| {
                row![
                    w.name,
                    or_dash(&commas(&w.triggers)),
                    or_dash(&commas(&w.jobs)),
                    ticks(w.uses.iter().take(4))
                ]
            }),
            30,
        ));
    }
    if !rt.docker.is_empty() {
        out.extend(tbl(
            &["Dockerfile", "Base image(s)", "Ports", "Entry"],
            rt.docker.iter().map(|d| {
                let entry = if d.entry.is_empty() {
                    "-".to_string()
                } else {
                    format!("`{}`", d.entry)
                };
                row![
                    format!("`{}`", d.file),
                    ticks(&d.from),
                    or_dash(&commas(&d.expose)),
                    entry
                ]
            }),
            100,
        ));
    }
    if !rt.helm.is_empty() {
        out.extend(tbl(
            &["Helm chart", "Version", "Sub-charts"],
            rt.helm
                .iter()
                .map(|h| row![h.name, h.version, or_dash(&commas(&h.deps))]),
            100,
        ));
    }
    if !rt.terraform.is_empty() {
        out.push(format!(
            "**Terraform:** {}\n",
            counted(rt.terraform.iter().map(|(k, v)| (k, *v)))
        ));
    }
    if !rt.kubernetes.is_empty() {
        out.push(format!(
            "**Kubernetes manifests:** {}\n",
            counted(rt.kubernetes.iter().map(|(k, v)| (k, *v)))
        ));
    }
    out
}

/// Definition of a concept from its doc comment, or from a definition stated in the project's documentation.
fn concept_doc<'a>(p: &'a Project, name: &str, doc: &'a str) -> Option<&'a str> {
    if !doc.is_empty() {
        return Some(doc);
    }
    let low = name.to_lowercase();
    p.defined_terms
        .iter()
        .find(|d| {
            let term = d.term.to_lowercase();
            term == low || (term.len() > 3 && low.contains(&term))
        })
        .map(|d| d.definition.as_str())
}

/// Documentation inventory: files, headings, code and diagram blocks, tables, tasks, links and keywords.
fn documentation_section(p: &Project) -> Vec<String> {
    let d = &p.docs;
    if d.files == 0 {
        return Vec::new();
    }
    let mut out = vec!["## Documentation\n".to_string()];
    let mut bits = vec![format!(
        "{} file(s) ({} Markdown, {} Org)",
        d.files, d.markdown, d.org
    )];
    if d.headings > 0 {
        bits.push(format!("{} headings", d.headings));
    }
    if d.tables > 0 {
        bits.push(format!("{} tables", d.tables));
    }
    out.push(format!("{}.\n", bits.join(", ")));
    if !d.code_blocks.is_empty() {
        out.push(format!(
            "Code blocks: {}.\n",
            counted(d.code_blocks.iter().map(|(k, v)| (k, *v)))
        ));
    }
    if !d.diagrams.is_empty() {
        out.push(format!(
            "Diagrams: {}.\n",
            counted(d.diagrams.iter().map(|(k, v)| (k, *v)))
        ));
    }
    if d.tasks_open + d.tasks_done > 0 {
        out.push(format!(
            "Tasks written down: {} open, {} done.\n",
            d.tasks_open, d.tasks_done
        ));
    }
    if d.links_internal + d.links_external > 0 {
        out.push(format!(
            "Links: {} internal, {} external.\n",
            d.links_internal, d.links_external
        ));
    }
    if !d.keywords.is_empty() {
        out.push(format!(
            "Declared keywords: {}.\n",
            ticks(d.keywords.iter().take(20))
        ));
    }
    out
}

/// Architecture decision records and documentation vocabulary.
fn docs_sections(p: &Project) -> Vec<String> {
    let mut out = documentation_section(p);
    if !p.decisions.is_empty() {
        out.push("## Architecture decisions\n".to_string());
        out.extend(tbl(
            &["Decision", "Status", "File"],
            p.decisions
                .iter()
                .map(|d| row![d.title, or_dash(&d.status), format!("`{}`", d.file)]),
            100,
        ));
    }
    if !p.acronyms.is_empty() || !p.defined_terms.is_empty() {
        out.push("## Language used in the docs\n".to_string());
        if !p.acronyms.is_empty() {
            out.extend(tbl(
                &["Acronym", "Meaning", "Source"],
                p.acronyms.iter().map(|a| {
                    row![
                        format!("**{}**", a.abbr),
                        a.expansion,
                        format!("`{}`", a.file)
                    ]
                }),
                40,
            ));
        }
        if !p.defined_terms.is_empty() {
            out.extend(tbl(
                &["Term", "Definition", "Source"],
                p.defined_terms.iter().map(|d| {
                    row![
                        format!("**{}**", d.term),
                        d.definition,
                        format!("`{}`", d.file)
                    ]
                }),
                50,
            ));
        }
    }
    out
}

/// All "deep" analysis sections of a project page, in page order.
#[must_use]
pub fn deep_sections(c: &Ctx) -> Vec<String> {
    let p = c.project;
    let mut out = architecture_section(c);
    out.extend(patterns_section(c));
    out.extend(operations_section(p));
    out.extend(dependencies_section(p));
    out.extend(externals_section(p));
    out.extend(config_section(p));
    out.extend(runtime_section(p));
    out.extend(docs_sections(p));
    out
}

// ------------------------------------------------------------------ portfolio pages

/// Sort key shared by the index and the HTML navigation: kind, then name.
fn by_kind_name<'a>(projects: impl IntoIterator<Item = &'a Project>) -> Vec<&'a Project> {
    let mut v: Vec<&Project> = projects.into_iter().collect();
    v.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
    v
}

/// `YYYY-MM-DD HH:MM` (UTC) for a Unix timestamp.
fn timestamp(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// The home page; `stamp` is the already formatted generation time.
pub fn index_md(projects: &[Project], has_video: bool, stamp: &str) -> String {
    let total_loc: usize = projects.iter().map(Project::loc_total).sum();
    let mut out = vec![
        "# Mimir\n".to_string(),
        format!(
            "_Generated {stamp}_ — {} projects, {} lines of code.\n",
            projects.len(),
            thousands(total_loc)
        ),
        "![System map](assets/system-map.svg)\n".to_string(),
    ];
    if has_video {
        out.push("🎬 [Overview video](videos/overview.mp4) · per-project videos are linked from the table below.\n".to_string());
    }
    out.push("**Read next:** [System map](system.md) · [Domain explanation](domain.md) · [Glossary](glossary.md)\n".to_string());
    out.push("| Project | Kind | LOC | Main language | Description | Video |\n|---|---|---:|---|---|---|".to_string());
    for p in by_kind_name(projects) {
        let vid = if has_video {
            format!("[▶](videos/{}.mp4)", p.name)
        } else {
            String::new()
        };
        out.push(format!(
            "| [{0}](projects/{0}.md) | {1} | {2} | {3} | {4} | {vid} |",
            p.name,
            p.kind,
            thousands(p.loc_total()),
            p.languages.first().map_or("-", |l| l.0.as_str()),
            prefix(description(p), 110)
        ));
    }
    out.join("\n") + "\n"
}

/// Edges, heaviest first (stable).
fn by_weight(edges: &[Edge]) -> Vec<&Edge> {
    let mut v: Vec<&Edge> = edges.iter().collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.weight));
    v
}

/// System map page; `mermaid` is the rendered system diagram source.
pub fn system_md(projects: &[Project], edges: &[Edge], mermaid: &str) -> String {
    let mut out = vec![
        "# System map\n".to_string(),
        "How the projects reference each other, found by scanning READMEs, manifests, configs, workflows and infrastructure files for other project names. A reference is a hint, not a guaranteed runtime dependency.\n".to_string(),
        "![System map](assets/system-map.svg)\n".to_string(),
        "## Mermaid version\n".to_string(),
        fence("mermaid", mermaid),
        "## References\n\n| From | To | Count | Evidence |\n|---|---|---:|---|".to_string(),
    ];
    for e in by_weight(edges) {
        let ev = e.evidence.first().map_or("", String::as_str);
        out.push(format!(
            "| [{0}](projects/{0}.md) | [{1}](projects/{1}.md) | {2} | `{ev}` |",
            e.from, e.to, e.weight
        ));
    }
    out.push("\n## Projects by kind\n".to_string());
    for k in KINDS {
        let ps: Vec<&Project> = projects.iter().filter(|p| p.kind == k).collect();
        if !ps.is_empty() {
            out.push(format!("### {}\n", kind_label(k)));
            out.extend(
                ps.iter()
                    .map(|p| format!("- [{0}](projects/{0}.md)", p.name)),
            );
            out.push(String::new());
        }
    }
    out.join("\n")
}

/// Terms by score, best first (stable on the term order), at most `limit`.
fn top_terms(terms: &Terms, limit: usize) -> Vec<(&String, &crate::model::TermStat)> {
    let mut v: Vec<_> = terms.iter().collect();
    v.sort_by_key(|(_, d)| std::cmp::Reverse(d.score));
    v.truncate(limit);
    v
}

/// Domain explanation page.
#[must_use]
pub fn domain_md(ctxs: &[Ctx], terms: &Terms) -> String {
    let top = top_terms(terms, 40);
    let mut out = vec![
        "# Domain explanation\n".to_string(),
        "Derived from the type and module names across all projects (Kotlin/Java types, Rust structs and enums, Scheme records) and from what the documentation says those words mean.\n".to_string(),
    ];
    if !top.is_empty() {
        let words: Vec<String> = top
            .iter()
            .take(15)
            .map(|(t, _)| format!("**{t}**"))
            .collect();
        out.push(format!("**Dominant vocabulary:** {}.\n", words.join(", ")));
    }
    let mut defs: BTreeMap<String, (&str, &str)> = BTreeMap::new();
    for c in ctxs {
        for d in &c.project.defined_terms {
            defs.entry(d.term.to_lowercase())
                .or_insert((d.term.as_str(), d.definition.as_str()));
        }
    }
    if !defs.is_empty() {
        out.push("## What the words mean\n\nDefinitions the projects state in their own documentation.\n".to_string());
        out.extend(tbl(
            &["Term", "Definition"],
            defs.values()
                .take(40)
                .map(|(term, definition)| row![format!("**{term}**"), *definition]),
            60,
        ));
    }
    out.push(
        "## Domain vocabulary\n\n| Term | Score | Projects | Example classes |\n|---|---:|---|---|"
            .to_string(),
    );
    for (t, d) in &top {
        let pr: Vec<String> = most_common(&d.projects)
            .iter()
            .take(3)
            .map(|(n, _)| format!("[{n}](projects/{n}.md)"))
            .collect();
        out.push(format!(
            "| **{t}** | {} | {} | {} |",
            d.score,
            pr.join(", "),
            ticks(d.classes.iter().take(3))
        ));
    }
    out.push("\n## Key concepts per project\n".to_string());
    let mut sorted: Vec<&Ctx> = ctxs.iter().collect();
    sorted.sort_by(|a, b| a.project.name.cmp(&b.project.name));
    for c in sorted {
        let cs = c.top(8);
        if cs.is_empty() {
            continue;
        }
        out.push(format!("### [{0}](projects/{0}.md)\n", c.project.name));
        out.extend(cs.iter().map(|k| {
            format!(
                "- `{}` — {}",
                k.name,
                concept_doc(c.project, &k.name, &k.doc).unwrap_or("no description in code or docs")
            )
        }));
        out.push(String::new());
    }
    let mut cross: Vec<_> = terms.iter().filter(|(_, d)| d.projects.len() > 1).collect();
    cross.sort_by_key(|(_, d)| {
        (
            std::cmp::Reverse(d.projects.len()),
            std::cmp::Reverse(d.score),
        )
    });
    if !cross.is_empty() {
        out.push(
            "## Shared concepts across projects\n\n| Term | Projects |\n|---|---|".to_string(),
        );
        out.extend(
            cross
                .iter()
                .take(25)
                .map(|(t, d)| format!("| **{t}** | {} |", commas(d.projects.keys()))),
        );
    }
    out.join("\n") + "\n"
}

/// Concept graph (`has` solid, `isa` dotted) limited to the most connected nodes; empty without edges.
#[must_use]
pub fn concept_graph_mermaid(ins: &Insights, limit: usize) -> String {
    let edges = &ins.concept_edges;
    if edges.is_empty() {
        return String::new();
    }
    // Degree counter; ties keep first-seen order like Python's Counter.most_common.
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut deg: Vec<(&str, usize)> = Vec::new();
    for (a, b, _) in edges {
        for n in [a.as_str(), b.as_str()] {
            let i = *seen.entry(n).or_insert_with(|| {
                deg.push((n, 0));
                deg.len() - 1
            });
            if let Some(d) = deg.get_mut(i) {
                d.1 += 1;
            }
        }
    }
    deg.sort_by_key(|(_, d)| std::cmp::Reverse(*d));
    let keep: std::collections::HashSet<&str> = deg.iter().take(limit).map(|(n, _)| *n).collect();
    let mut lines = vec!["flowchart LR".to_string()];
    for (a, b, k) in edges {
        if keep.contains(a.as_str()) && keep.contains(b.as_str()) {
            let arrow = if k == "has" {
                "-->"
            } else {
                "-.->|extended by|"
            };
            lines.push(format!("  {}[\"{a}\"] {arrow} {}[\"{b}\"]", mid(a), mid(b)));
        }
    }
    lines.truncate(120);
    lines.join("\n")
}

/// Model-assisted explanations, clearly labelled, or nothing when the run did not ask a model.
fn llm_section(ins: &Insights) -> Vec<String> {
    let Some(knowledge) = &ins.llm else {
        return Vec::new();
    };
    if knowledge.definitions.is_empty() {
        return Vec::new();
    }
    let mut defs: Vec<&crate::model::LlmDefinition> = knowledge.definitions.iter().collect();
    defs.sort_by_key(|d| d.term.to_lowercase());
    let mut out = vec![format!(
        "\n## Model-assisted explanations\n\nOptional: `{}` explained {} term(s) from the evidence Mimir sent (class names, doc sentences, existing definitions). This is model output, not static analysis; check it against the code.\n",
        knowledge.model, knowledge.terms_asked
    )];
    out.extend(tbl(
        &["Term", "Explanation", "Kind"],
        defs.iter().map(|d| {
            let explanation = if d.aliases.is_empty() {
                d.definition.clone()
            } else {
                format!("{} (also: {})", d.definition, commas(d.aliases.iter()))
            };
            row![format!("**{}**", d.term), explanation, d.category.clone()]
        }),
        300,
    ));
    out
}

/// Extra domain sections: concept map and distinctive vocabulary.
#[must_use]
pub fn domain_extra_md(ins: &Insights) -> String {
    let mut out: Vec<String> = Vec::new();
    let cg = concept_graph_mermaid(ins, 45);
    if !cg.is_empty() {
        out.push("\n## Concept map\n\nMost connected domain types across all projects: solid arrows are *has-a* (field types), dotted arrows inheritance.\n".to_string());
        out.push(fence("mermaid", &cg));
    }
    if ins.keywords.values().any(|w| !w.is_empty()) {
        out.push("\n## Distinctive vocabulary per project\n\nTerms that are frequent in a project's documentation but rare elsewhere (tf-idf).\n".to_string());
        out.extend(tbl(
            &["Project", "Distinctive terms"],
            ins.keywords
                .iter()
                .filter(|(_, w)| !w.is_empty())
                .map(|(n, w)| row![format!("[{n}](projects/{n}.md)"), commas(w)]),
            100,
        ));
    }
    out.extend(llm_section(ins));
    out.join("\n") + "\n"
}

/// Glossary of domain concepts plus the technical term index.
#[must_use]
pub fn glossary_md(ctxs: &[Ctx], terms: &Terms) -> String {
    // name -> occurrences (project name, concept), keeping first-seen order for stable sorting
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut entries: Vec<(&str, Vec<(&str, &ClassInfo)>)> = Vec::new();
    for c in ctxs {
        for k in c.top(CONCEPT_CAP) {
            let i = *index.entry(k.name.as_str()).or_insert_with(|| {
                entries.push((k.name.as_str(), Vec::new()));
                entries.len() - 1
            });
            if let Some((_, v)) = entries.get_mut(i) {
                v.push((c.project.name.as_str(), k));
            }
        }
    }
    let upper_initial = |s: &str| {
        s.chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_default()
    };
    let mut out = vec![
        "# Domain terminology\n".to_string(),
        "Entities, models and enums found in code. Definitions come from doc comments and, when the code has none, from the projects' own documentation.\n".to_string(),
    ];
    let letters: std::collections::BTreeSet<String> =
        entries.iter().map(|(n, _)| upper_initial(n)).collect();
    let nav: Vec<String> = letters
        .iter()
        .map(|l| format!("[{l}](#{})", l.to_lowercase()))
        .collect();
    out.push(format!("{}\n", nav.join(" · ")));
    entries.sort_by_key(|(n, _)| n.to_lowercase());
    let mut cur = String::new();
    for (name, occ) in &entries {
        let letter = upper_initial(name);
        if letter != cur {
            out.push(format!("\n## {letter}\n"));
            cur = letter;
        }
        let Some(&(pn, best)) = occ
            .iter()
            .find(|(_, k)| !k.doc.is_empty())
            .or_else(|| occ.first())
        else {
            continue;
        };
        let doc = ctxs
            .iter()
            .find(|c| c.project.name == pn)
            .and_then(|c| concept_doc(c.project, &best.name, &best.doc))
            .unwrap_or("_no description in code or docs_");
        out.push(format!("**{name}** — {doc}  "));
        let fv: Vec<&String> = if best.fields.is_empty() {
            best.values.iter().collect()
        } else {
            best.fields.iter().map(|f| &f.0).collect()
        };
        if !fv.is_empty() {
            out.push(format!(
                "Fields/values: {}  ",
                ticks(fv.into_iter().take(12))
            ));
        }
        let seen: Vec<String> = occ
            .iter()
            .map(|(pn, _)| format!("[{pn}](projects/{pn}.md)"))
            .collect();
        out.push(format!("Seen in: {}\n", seen.join(", ")));
    }
    out.push("\n## Technical term index\n\n| Term | Classes |\n|---|---|".to_string());
    out.extend(
        top_terms(terms, 60)
            .iter()
            .map(|(t, d)| format!("| {t} | {} |", ticks(d.classes.iter().take(4)))),
    );
    out.join("\n") + "\n"
}

/// Acronyms and defined terms aggregated over all projects.
#[must_use]
pub fn glossary_extra_md(ins: &Insights) -> String {
    let mut out: Vec<String> = Vec::new();
    if !ins.acronyms.is_empty() {
        out.push("\n## Acronyms\n".to_string());
        out.extend(tbl(
            &["Acronym", "Meaning", "Seen in"],
            ins.acronyms.iter().map(|(k, v)| {
                let mut ps: Vec<&String> = v.projects.iter().collect();
                ps.sort();
                row![format!("**{k}**"), v.best(), commas(ps.into_iter().take(4))]
            }),
            300,
        ));
    }
    if !ins.defined.is_empty() {
        out.push("\n## Terms defined in documentation\n".to_string());
        let mut defs: Vec<_> = ins.defined.iter().collect();
        defs.sort_by_key(|(k, _)| k.to_lowercase());
        out.extend(tbl(
            &["Term", "Definition", "Seen in"],
            defs.iter().map(|(k, v)| {
                let mut ps: Vec<&String> = v.projects.iter().collect();
                ps.sort();
                row![
                    format!("**{k}**"),
                    v.definition,
                    commas(ps.into_iter().take(3))
                ]
            }),
            400,
        ));
    }
    out.extend(llm_section(ins));
    out.join("\n") + "\n"
}

/// Cross-project architecture page.
#[must_use]
pub fn architecture_md(projects: &[Project], ins: &Insights) -> String {
    let mut out = vec![
        "# Architecture & dependencies\n".to_string(),
        "Cross-project view derived from import graphs, manifests, configuration and naming conventions. Heuristic, not runtime-verified.\n".to_string(),
        "## Architecture styles\n".to_string(),
    ];
    let mut sorted: Vec<&Project> = projects.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    out.extend(tbl(
        &["Project", "Detected styles", "Components", "Cycles"],
        sorted.iter().map(|p| {
            let styles = ins
                .styles
                .get(&p.name)
                .map(|s| s.join("; "))
                .unwrap_or_default();
            row![
                format!("[{0}](projects/{0}.md)", p.name),
                or_dash(&styles),
                p.architecture.components.metrics.len(),
                p.architecture.components.cycles.len()
            ]
        }),
        200,
    ));
    out.extend(shared_deps_sections(ins));
    if !ins.externals.is_empty() {
        out.push("## External systems matrix\n".to_string());
        let mut ext: Vec<_> = ins.externals.iter().collect();
        ext.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
        out.extend(tbl(
            &["System", "Projects using it"],
            ext.iter().map(|(k, v)| {
                row![
                    k,
                    v.iter()
                        .map(|n| format!("[{n}](projects/{n}.md)"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ]
            }),
            60,
        ));
    }
    if !ins.patterns.is_empty() {
        out.push("## Design patterns across the portfolio\n".to_string());
        let mut pats: Vec<_> = ins
            .patterns
            .iter()
            .map(|(k, v)| {
                let mut by_count: Vec<_> = v.iter().collect();
                by_count.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
                (k, v.values().sum::<usize>(), by_count)
            })
            .collect();
        pats.sort_by_key(|(_, total, _)| std::cmp::Reverse(*total));
        out.extend(tbl(
            &["Pattern", "Total", "Where"],
            pats.iter().map(|(k, total, by)| {
                row![
                    k,
                    total,
                    by.iter()
                        .take(5)
                        .map(|(n, c)| format!("{n} ({c})"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ]
            }),
            40,
        ));
    }
    out.extend(context_section(ins));
    out.join("\n") + "\n"
}

/// Shared-dependency table and version-drift detail.
fn shared_deps_sections(ins: &Insights) -> Vec<String> {
    if ins.shared_deps.is_empty() {
        return Vec::new();
    }
    let mut out = vec!["## Shared dependencies\n\nLibraries used by two or more projects. **Drift** marks different versions in use.\n".to_string()];
    out.extend(tbl(
        &["Dependency", "Projects", "Versions", "Drift"],
        ins.shared_deps.iter().map(|s| {
            row![
                format!("`{}`", s.name),
                s.projects.len(),
                or_dash(&ticks(s.versions.iter().take(5))),
                if s.drift { "⚠" } else { "" }
            ]
        }),
        80,
    ));
    let drift: Vec<_> = ins
        .shared_deps
        .iter()
        .filter(|s| s.drift)
        .take(25)
        .collect();
    if !drift.is_empty() {
        out.push("### Version drift detail\n".to_string());
        for s in drift {
            let per: Vec<String> = s
                .projects
                .iter()
                .map(|(k, v)| format!("{k} → {}", v.join(", ")))
                .collect();
            out.push(format!("- `{}`: {}", s.name, per.join("; ")));
        }
        out.push(String::new());
    }
    out
}

/// Context map: projects that share domain concept names.
fn context_section(ins: &Insights) -> Vec<String> {
    if ins.context.is_empty() {
        return Vec::new();
    }
    let mut out = vec!["## Context map: projects sharing domain concepts\n\nPairs of projects that define the same entity/DTO/enum names, a hint of a shared or overlapping bounded context.\n".to_string()];
    let mut lines = vec!["flowchart LR".to_string()];
    for c in ins.context.iter().take(25) {
        lines.push(format!(
            "  {}[\"{}\"] ---|{}| {}[\"{}\"]",
            mid(&c.a),
            c.a,
            c.shared,
            mid(&c.b),
            c.b
        ));
    }
    out.push(fence("mermaid", &lines.join("\n")));
    out.extend(tbl(
        &["Project A", "Project B", "Shared concepts"],
        ins.context.iter().map(|c| row![c.a, c.b, c.shared]),
        100,
    ));
    out
}

// ------------------------------------------------------------------ search index

fn entry(
    kind: &str,
    title: impl Into<String>,
    detail: impl Into<String>,
    url: &str,
) -> [String; 4] {
    [
        kind.to_string(),
        title.into(),
        detail.into(),
        url.to_string(),
    ]
}

/// Entries `[type, title, searchable detail, url relative to the site root]` for one project.
fn project_search(c: &Ctx) -> Vec<[String; 4]> {
    let p = c.project;
    let n = &p.name;
    let u = format!("projects/{n}.html");
    let mut idx = vec![entry(
        "project",
        n.as_str(),
        format!("{} {}", description(p), p.tags.join(" ")),
        &u,
    )];
    for k in &c.concepts {
        idx.push(entry(
            "concept",
            k.name.as_str(),
            format!("{n}: {}", if k.doc.is_empty() { &k.kind } else { &k.doc }),
            &u,
        ));
    }
    for e in p.endpoints.iter().take(200) {
        idx.push(entry(
            "endpoint",
            format!("{} {}", e.method, e.path),
            n.as_str(),
            &u,
        ));
    }
    idx.extend(
        p.topics
            .iter()
            .map(|t| entry("topic", t.as_str(), n.as_str(), &u)),
    );
    idx.extend(
        p.collections
            .iter()
            .map(|t| entry("collection", t.as_str(), n.as_str(), &u)),
    );
    for d in &p.defined_terms {
        idx.push(entry(
            "term",
            d.term.as_str(),
            format!("{n}: {}", d.definition),
            &u,
        ));
    }
    for a in &p.acronyms {
        idx.push(entry(
            "acronym",
            a.abbr.as_str(),
            format!("{n}: {}", a.expansion),
            &u,
        ));
    }
    for s in p.symbols.iter().filter(|s| s.public) {
        idx.push(entry(
            "symbol",
            s.name.as_str(),
            format!("{n}: {}", if s.doc.is_empty() { &s.kind } else { &s.doc }),
            &u,
        ));
    }
    idx.extend(
        p.modules
            .iter()
            .map(|m| entry("module", m.name.as_str(), format!("{n}: {}", m.doc), &u)),
    );
    for d in p.dependencies.iter().filter(|d| d.scope != "managed") {
        idx.push(entry(
            "dependency",
            d.name.as_str(),
            format!("{n} {} ({})", d.version, d.scope),
            &u,
        ));
    }
    idx.extend(
        p.config
            .iter()
            .map(|k| entry("config", k.key.as_str(), format!("{n} ({})", k.kind), &u)),
    );
    idx.extend(
        p.externals
            .iter()
            .map(|e| entry("system", e.system.as_str(), n.as_str(), &u)),
    );
    idx.extend(p.acronyms.iter().map(|a| {
        entry(
            "acronym",
            a.abbr.as_str(),
            a.expansion.as_str(),
            "glossary.html",
        )
    }));
    idx.extend(p.defined_terms.iter().map(|d| {
        entry(
            "definition",
            d.term.as_str(),
            d.definition.as_str(),
            "glossary.html",
        )
    }));
    idx.extend(
        p.decisions
            .iter()
            .map(|d| entry("decision", d.title.as_str(), n.as_str(), &u)),
    );
    idx.extend(p.patterns.iter().map(|pt| {
        entry(
            "pattern",
            pt.pattern.as_str(),
            format!("{n}: {}", commas(pt.examples.iter().take(3))),
            &u,
        )
    }));
    idx
}

/// The whole search index: per-project entries in project order, then the domain terms.
pub fn search_index(ctxs: &[Ctx], terms: &Terms) -> Vec<[String; 4]> {
    let mut idx: Vec<[String; 4]> = ctxs.iter().flat_map(project_search).collect();
    idx.extend(
        terms
            .iter()
            .map(|(t, d)| entry("term", t.as_str(), commas(d.projects.keys()), "domain.html")),
    );
    idx
}

// ------------------------------------------------------------------ wiring

/// Pages and asset files produced for one project.
struct ProjectOutput {
    page: Page,
    files: Vec<(String, String)>,
}

fn project_output(c: &Ctx, edges: &[Edge], kinds: &BTreeMap<String, String>) -> ProjectOutput {
    let p = c.project;
    let n = &p.name;
    let mut files = vec![(
        format!("assets/{n}-languages.svg"),
        svg::svg_language_bar(p),
    )];
    let ego = svg::svg_ego(p, edges, kinds);
    if !ego.is_empty() {
        files.push((format!("assets/{n}-relations.svg"), ego));
    }
    for (kind, body) in [
        ("flow", &c.diagrams.flow),
        ("classes", &c.diagrams.classes),
        ("packages", &c.diagrams.packages),
    ] {
        if !body.is_empty() {
            files.push((format!("diagrams/{n}-{kind}.mmd"), format!("{body}\n")));
        }
    }
    ProjectOutput {
        page: Page {
            rel: format!("projects/{n}.md"),
            md: project_md(c, edges),
            title: n.clone(),
        },
        files,
    }
}

/// Generate every page, diagram source, SVG asset and search entry.
pub fn build_site(
    projects: &[Project],
    edges: &[Edge],
    terms: &Terms,
    ins: &Insights,
    has_video: bool,
) -> Site {
    let ctxs: Vec<Ctx> = projects.par_iter().map(Ctx::compute).collect();
    let kinds: BTreeMap<String, String> = projects
        .iter()
        .map(|p| (p.name.clone(), p.kind.clone()))
        .collect();
    let outputs: Vec<ProjectOutput> = ctxs
        .par_iter()
        .map(|c| project_output(c, edges, &kinds))
        .collect();

    let system_mmd = mermaid::mermaid_system(projects, edges);
    let mut files = vec![
        (
            "assets/system-map.svg".to_string(),
            svg::svg_system(projects, edges),
        ),
        ("diagrams/system.mmd".to_string(), system_mmd.clone()),
    ];
    let mut pages = Vec::with_capacity(outputs.len() + 5);
    for o in outputs {
        files.extend(o.files);
        pages.push(o.page);
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let page = |rel: &str, md: String, title: &str| Page {
        rel: rel.to_string(),
        md,
        title: title.to_string(),
    };
    pages.push(page(
        "index.md",
        index_md(projects, has_video, &timestamp(secs)),
        "Home",
    ));
    pages.push(page(
        "system.md",
        system_md(projects, edges, &system_mmd),
        "System map",
    ));
    pages.push(page(
        "domain.md",
        domain_md(&ctxs, terms) + &domain_extra_md(ins),
        "Domain",
    ));
    pages.push(page(
        "glossary.md",
        glossary_md(&ctxs, terms) + &glossary_extra_md(ins),
        "Glossary",
    ));
    pages.push(page(
        "architecture.md",
        architecture_md(projects, ins),
        "Architecture",
    ));
    let mut search = search_index(&ctxs, terms);
    if let Some(knowledge) = &ins.llm {
        for d in &knowledge.definitions {
            search.push(entry(
                "model-term",
                d.term.as_str(),
                d.definition.clone(),
                "domain.html",
            ));
            for alias in &d.aliases {
                search.push(entry(
                    "model-alias",
                    alias.as_str(),
                    format!("{}: {}", d.term, d.definition),
                    "domain.html",
                ));
            }
        }
    }
    Site {
        pages,
        files,
        search,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    fn proj(name: &str) -> Project {
        Project {
            name: name.into(),
            kind: "app".into(),
            path: format!("/w/{name}"),
            ..Default::default()
        }
    }

    fn ctx(p: &Project) -> Ctx<'_> {
        Ctx {
            project: p,
            concepts: p.classes.iter().collect(),
            diagrams: Diagrams::default(),
        }
    }

    fn class(name: &str, doc: &str) -> ClassInfo {
        ClassInfo {
            name: name.into(),
            kind: "data class".into(),
            doc: doc.into(),
            ..Default::default()
        }
    }

    #[test]
    fn thousands_separators() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn py_float_matches_python_repr() {
        assert_eq!(py_float(1.0), "1.0");
        assert_eq!(py_float(0.0), "0.0");
        assert_eq!(py_float(0.33), "0.33");
    }

    #[test]
    fn timestamp_is_civil_date() {
        assert_eq!(timestamp(0), "1970-01-01 00:00");
        assert_eq!(timestamp(1_709_210_096), "2024-02-29 12:34");
    }

    #[test]
    fn fence_wraps_only_non_empty() {
        assert_eq!(fence("mermaid", "x"), "```mermaid\nx\n```\n");
        assert_eq!(fence("mermaid", ""), "");
    }

    #[test]
    fn tbl_escapes_pipes_newlines_and_limits() {
        let rows = vec![row!["a|b", "c\nd"], row!["1", "2"], row!["3", "4"]];
        let t = tbl(&["H1", "H2"], rows, 2);
        assert_eq!(
            t,
            vec!["| H1 | H2 |", "|---|---|", "| a/b | c d |", "| 1 | 2 |", ""]
        );
    }

    #[test]
    fn explain_minimal_project() {
        let p = proj("demo");
        let s = explain(&ctx(&p));
        assert_eq!(
            s,
            "**demo** is an application/service (0 lines of code across 0 files). _(Generated heuristically from source structure, not by running the code.)_"
        );
    }

    #[test]
    fn explain_full_project() {
        let mut p = proj("demo");
        p.languages = vec![("Kotlin".into(), 12_345), ("JSON".into(), 99)];
        p.total_files = 1500;
        p.notable_deps = (1..=10).map(|i| format!("d{i}")).collect();
        p.endpoints = vec![Endpoint::default(); 3];
        p.topics = vec!["t1".into()];
        p.collections = vec!["c1".into()];
        p.modules = vec![Module::default()];
        p.symbols = vec![
            Symbol {
                public: true,
                ..Default::default()
            },
            Symbol::default(),
        ];
        p.tests = 4;
        p.org_note_count = 2;
        p.classes = vec![class("Order", "")];
        let s = explain(&ctx(&p));
        assert!(s.starts_with("**demo** is an application/service written mostly in Kotlin (12,345 lines of code across 1,500 files)."));
        assert!(s.contains("It builds on d1, d2, d3, d4, d5, d6, d7, d8."));
        assert!(!s.contains("d9"));
        assert!(s.contains("It exposes 3 REST operations."));
        assert!(s.contains("Kafka topics: `t1`."));
        assert!(s.contains("MongoDB collections: `c1`."));
        assert!(s.contains("It defines 1 module(s) with 1 public definitions and 4 test cases."));
        assert!(s.contains("It holds 2 Org notes."));
        assert!(s.contains("Core domain concepts: `Order`."));
    }

    #[test]
    fn project_md_minimal() {
        let p = proj("demo");
        let md = project_md(&ctx(&p), &[]);
        assert!(md.starts_with("# demo\n\n> No description found.\n\n**demo** is"));
        assert!(md.contains("![Languages](../assets/demo-languages.svg)\n"));
        assert!(md.contains("| Kind | Application / service |\n| Path | `/w/demo` |\n| Tooling | - |\n| Classes found | 0 |\n"));
        assert!(md.ends_with("[← Back to index](../index.md)\n"));
        assert!(!md.contains("Relations"));
    }

    #[test]
    fn at_a_glance_optional_rows() {
        let mut p = proj("demo");
        p.tags = vec!["gradle".into(), "docker".into()];
        p.meta.artifact = Some("svc".into());
        p.meta.group = Some("nl.ah".into());
        p.root_package = "nl.ah.svc".into();
        let s = at_a_glance(&p).join("\n");
        assert!(s.contains("| Tooling | gradle, docker |"));
        assert!(s.contains("| Maven artifact | `nl.ah:svc` |"));
        assert!(s.contains("| Base package | `nl.ah.svc` |"));
    }

    #[test]
    fn description_prefers_meta_description() {
        let mut p = proj("demo");
        p.meta.readme_summary = "readme".into();
        assert_eq!(description(&p), "readme");
        p.meta.description = Some(String::new());
        assert_eq!(description(&p), "readme");
        p.meta.description = Some("desc".into());
        assert_eq!(description(&p), "desc");
    }

    #[test]
    fn overview_blocks_render() {
        let mut p = proj("demo");
        assert_eq!(overview_blocks(&p), [] as [std::string::String; 0]);
        p.notable_deps = vec!["Spring".into(), "Kafka".into()];
        p.meta.uses = vec!["lib".into()];
        p.meta.vision = Some("Big".into());
        let s = overview_blocks(&p);
        assert_eq!(s[0], "## Technology\n\nSpring, Kafka\n");
        assert_eq!(s[1], "## Libraries used\n\n`lib`\n");
        assert_eq!(s[2], "## Vision\n\n> Big\n");
    }

    #[test]
    fn modules_sorted_by_name() {
        let mut p = proj("demo");
        assert_eq!(modules_section(&p), [] as [std::string::String; 0]);
        p.modules = vec![
            Module {
                name: "b".into(),
                path: "b.scm".into(),
                doc: String::new(),
                exports: 2,
            },
            Module {
                name: "a".into(),
                path: "a.scm".into(),
                doc: "Doc".into(),
                exports: 1,
            },
        ];
        let s = modules_section(&p).join("\n");
        assert!(s.contains("2 module(s) / file(s)."));
        assert!(
            s.find("| `a` | `a.scm` | 1 | Doc |").unwrap()
                < s.find("| `b` | `b.scm` | 2 | - |").unwrap()
        );
    }

    #[test]
    fn public_api_sorts_documented_first_and_escapes_pipes() {
        let mut p = proj("demo");
        assert_eq!(public_api_section(&p), [] as [std::string::String; 0]);
        let sym = |name: &str, doc: &str, path: &str, command: bool| Symbol {
            name: name.into(),
            kind: "fn".into(),
            doc: doc.into(),
            path: path.into(),
            public: true,
            command,
            ..Default::default()
        };
        p.symbols = vec![
            sym("undoc", "", "a.el", false),
            sym("doc", "x | y", "z.el", true),
            Symbol {
                name: "hidden".into(),
                ..Default::default()
            },
        ];
        p.meta.documented_pct = Some(50);
        let s = public_api_section(&p).join("\n");
        assert!(s.contains("2 public definitions, 50% documented."));
        assert!(s.contains("**Interactive commands:** `doc`"));
        assert!(s.find("`doc`").unwrap() < s.find("`undoc`").unwrap());
        assert!(s.contains("| `doc` | fn | `-` | x / y | `z.el` |"));
        assert!(!s.contains("hidden"));
    }

    #[test]
    fn notes_sections_tests_releases_org_todos() {
        let mut p = proj("demo");
        assert_eq!(notes_sections(&p), [] as [std::string::String; 0]);
        p.tests = 3;
        p.test_files = vec!["t1.el".into()];
        p.meta.releases = vec!["v1".into(), "v2".into()];
        p.org_notes = vec![
            OrgNote {
                path: "a.org".into(),
                title: "A".into(),
                open: 1,
                done: 0,
            },
            OrgNote {
                path: "b.org".into(),
                title: "B".into(),
                open: 5,
                done: 2,
            },
        ];
        p.org_note_count = 2;
        p.org_open = 6;
        p.todos = vec![Todo {
            path: "x.rs".into(),
            line: 7,
            text: "a|b".into(),
        }];
        let s = notes_sections(&p).join("\n");
        assert!(s.contains("3 test assertion(s)/case(s) in 1 test file(s): `t1.el`"));
        assert!(s.contains("## Recent releases\n\n- v1\n- v2\n"));
        assert!(s.contains(
            "2 org file(s); 6 open TODO item(s) overall (top 2 files by open items shown)."
        ));
        assert!(s.find("| B |").unwrap() < s.find("| A |").unwrap());
        assert!(s.contains("- `x.rs:7` a/b"));
    }

    #[test]
    fn todos_are_truncated_to_25() {
        let mut p = proj("demo");
        p.todos = (0..40)
            .map(|i| Todo {
                path: "f".into(),
                line: i,
                text: "t".into(),
            })
            .collect();
        let s = notes_sections(&p);
        assert_eq!(s.iter().filter(|l| l.starts_with("- `f:")).count(), 25);
    }

    #[test]
    fn domain_sections_use_given_diagrams_and_concepts() {
        let mut p = proj("demo");
        let mut k = class("Order", "");
        k.fields = vec![("id".into(), "Long".into())];
        p.classes = vec![k];
        let mut c = ctx(&p);
        c.diagrams.flow = "flowchart LR".into();
        c.diagrams.packages = "flowchart TB".into();
        c.diagrams.classes = "classDiagram".into();
        let s = domain_sections(&c).join("\n");
        assert!(s.contains("## How a request flows\n\nLayers detected from class naming conventions.\n\n```mermaid\nflowchart LR\n```\n"));
        assert!(s.contains("## Package structure\n\n```mermaid\nflowchart TB"));
        assert!(s.contains("## Domain model\n\n```mermaid\nclassDiagram"));
        assert!(s.contains("| `Order` | data class | - | `id` |"));
        assert_eq!(
            domain_sections(&ctx(&proj("x"))),
            [] as [std::string::String; 0]
        );
    }

    #[test]
    fn interface_sections_render_and_limit_endpoints() {
        let mut p = proj("demo");
        assert_eq!(interface_sections(&p), [] as [std::string::String; 0]);
        p.endpoints = (0..70)
            .map(|i| Endpoint {
                method: "GET".into(),
                path: format!("/p{i}"),
                src: "C.kt".into(),
            })
            .collect();
        p.topics = vec!["t".into()];
        p.collections = vec!["col".into()];
        let s = interface_sections(&p).join("\n");
        assert!(s.contains("| GET | `/p59` | `C.kt` |"));
        assert!(!s.contains("/p60"));
        assert!(s.contains("## Messaging\n\n- `t`\n"));
        assert!(s.contains("- MongoDB collection `col`"));
    }

    #[test]
    fn relations_in_and_out() {
        let p = proj("a");
        assert_eq!(relations_section(&p, &[]), [] as [std::string::String; 0]);
        let edges = vec![
            Edge {
                from: "a".into(),
                to: "b".into(),
                weight: 3,
                evidence: vec!["README.md".into()],
            },
            Edge {
                from: "c".into(),
                to: "a".into(),
                weight: 1,
                evidence: vec![],
            },
        ];
        let s = relations_section(&p, &edges).join("\n");
        assert!(s.contains("![Relations](../assets/a-relations.svg)"));
        assert!(s.contains("- [b](b.md) — 3 reference(s), e.g. `README.md`"));
        assert!(s.contains("**Referenced by**\n\n- [c](c.md) — 1 reference(s)"));
    }

    #[test]
    fn architecture_section_with_and_without_data() {
        let mut p = proj("demo");
        assert_eq!(
            architecture_section(&ctx(&p)),
            [] as [std::string::String; 0]
        );
        p.architecture.styles = vec![ArchStyle {
            style: "Layered".into(),
            why: "has services".into(),
        }];
        p.architecture.stereotypes =
            BTreeMap::from([("Service".to_string(), 2), ("Component".to_string(), 5)]);
        p.architecture.components.metrics = vec![ComponentMetric {
            component: "web".into(),
            fan_in: 1,
            fan_out: 1,
            instability: 0.5,
            files: 4,
        }];
        p.architecture.components.cycles = vec![vec!["a".into(), "b".into()]];
        let mut c = ctx(&p);
        c.diagrams.components = "flowchart LR".into();
        let s = architecture_section(&c).join("\n");
        assert!(s.contains("- **Layered** — has services"));
        assert!(s.contains("Framework stereotypes: `@Component` ×5, `@Service` ×2"));
        assert!(s.contains("| `web` | 4 | 1 | 1 | 0.5 |"));
        assert!(s.contains("⚠ **Dependency cycle:** `a` ↔ `b`"));
    }

    #[test]
    fn patterns_hierarchy_and_external_supertypes() {
        let mut p = proj("demo");
        let mut a = class("A", "");
        a.supers = vec!["B".into(), "Ext".into()];
        p.classes = vec![a, class("B", "")];
        p.patterns = vec![Pattern {
            pattern: "Builder".into(),
            count: 2,
            examples: vec!["X".into(), "Y".into()],
        }];
        let mut c = ctx(&p);
        c.diagrams.inheritance = "classDiagram".into();
        let s = patterns_section(&c).join("\n");
        assert!(s.contains("| Builder | 2 | `X`, `Y` |"));
        assert!(s.contains("## Type hierarchy\n\n```mermaid\nclassDiagram"));
        assert!(s.contains("**Extends / implements external types:** `Ext` ×1"));
        assert!(!s.contains("`B` ×"));
    }

    #[test]
    fn operations_sorted_by_method_count() {
        let mut p = proj("demo");
        assert_eq!(operations_section(&p), [] as [std::string::String; 0]);
        let mk = |n: &str, layer: &str, m: usize| ClassInfo {
            name: n.into(),
            layer: layer.into(),
            methods: (0..m)
                .map(|i| {
                    (
                        format!("m{i}"),
                        if i == 0 {
                            "Does it".to_string()
                        } else {
                            String::new()
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
        p.classes = vec![
            mk("Small", "service", 1),
            mk("Big", "entry", 3),
            mk("Dto", "dto", 9),
        ];
        let s = operations_section(&p).join("\n");
        assert!(s.find("`Big`").unwrap() < s.find("`Small`").unwrap());
        assert!(s.contains("`m0` — Does it, `m1`, `m2`"));
        assert!(!s.contains("Dto"));
    }

    #[test]
    fn dependencies_ordering_and_summary() {
        let mut p = proj("demo");
        assert_eq!(dependencies_section(&p), [] as [std::string::String; 0]);
        let d = |n: &str, scope: &str, ver: &str| Dependency {
            name: n.into(),
            version: ver.into(),
            scope: scope.into(),
            eco: "maven".into(),
            file: "pom.xml".into(),
        };
        p.dependencies = vec![
            d("z", "test", "1"),
            d("b", "compile", ""),
            d("a", "compile", "2"),
            d("p", "parent", "3"),
        ];
        let s = dependencies_section(&p).join("\n");
        assert!(s.contains("2 compile, 1 test, 1 parent (4 total, from pom.xml)."));
        let pos = |x: &str| s.find(&format!("| `{x}` |")).unwrap();
        assert!(pos("p") < pos("a") && pos("a") < pos("b") && pos("b") < pos("z"));
        assert!(s.contains("| `b` | - | compile | maven |"));
    }

    #[test]
    fn externals_section_parts() {
        let mut p = proj("demo");
        assert_eq!(externals_section(&p), [] as [std::string::String; 0]);
        p.externals = vec![External {
            system: "Kafka".into(),
            evidence: "a|b".into(),
        }];
        p.topics_consumed = vec!["in".into()];
        p.topics_produced = vec!["out".into()];
        p.hosts = vec![("h.example".into(), 3)];
        let s = externals_section(&p).join("\n");
        assert!(s.contains("| Kafka | `a/b` |"));
        assert!(s.contains("**Consumes Kafka topics:** `in`"));
        assert!(s.contains("**Produces to Kafka topics:** `out`"));
        assert!(s.contains("**Hosts referenced in code/config:** `h.example` ×3"));
    }

    #[test]
    fn config_section_limits_to_50() {
        let mut p = proj("demo");
        assert_eq!(config_section(&p), [] as [std::string::String; 0]);
        p.config = (0..60)
            .map(|i| ConfigKey {
                key: format!("K{i}"),
                kind: "env".into(),
                file: "f".into(),
            })
            .collect();
        let s = config_section(&p).join("\n");
        assert!(s.contains("| `K49` | env | `f` |"));
        assert!(!s.contains("K50"));
    }

    #[test]
    fn runtime_section_all_parts() {
        let mut p = proj("demo");
        assert_eq!(runtime_section(&p), [] as [std::string::String; 0]);
        p.runtime.workflows = vec![Workflow {
            name: "CI".into(),
            triggers: vec!["push".into()],
            jobs: vec![],
            uses: vec!["a/b@1".into()],
            file: String::new(),
        }];
        p.runtime.docker = vec![DockerInfo {
            file: "Dockerfile".into(),
            from: vec!["jdk".into()],
            expose: vec![],
            entry: String::new(),
        }];
        p.runtime.helm = vec![HelmInfo {
            name: "chart".into(),
            version: "1.0".into(),
            deps: vec![],
            file: String::new(),
        }];
        p.runtime.terraform = vec![("aws_s3".into(), 2)];
        p.runtime.kubernetes = vec![("Deployment".into(), 1)];
        let s = runtime_section(&p).join("\n");
        assert!(s.contains("| CI | push | - | `a/b@1` |"));
        assert!(s.contains("| `Dockerfile` | `jdk` | - | - |"));
        assert!(s.contains("| chart | 1.0 | - |"));
        assert!(s.contains("**Terraform:** `aws_s3` ×2"));
        assert!(s.contains("**Kubernetes manifests:** `Deployment` ×1"));
    }

    #[test]
    fn docs_sections_decisions_and_vocabulary() {
        let mut p = proj("demo");
        assert_eq!(docs_sections(&p), [] as [std::string::String; 0]);
        p.decisions = vec![Decision {
            file: "adr/1.md".into(),
            title: "Use X".into(),
            status: String::new(),
        }];
        p.acronyms = vec![Acronym {
            abbr: "API".into(),
            expansion: "Interface".into(),
            file: "r.md".into(),
        }];
        p.defined_terms = vec![DefinedTerm {
            term: "T".into(),
            definition: "d|e".into(),
            file: "g.md".into(),
        }];
        let s = docs_sections(&p).join("\n");
        assert!(s.contains("| Use X | - | `adr/1.md` |"));
        assert!(s.contains("| **API** | Interface | `r.md` |"));
        assert!(s.contains("| **T** | d/e | `g.md` |"));
    }

    #[test]
    fn index_lists_sorted_projects_with_video() {
        let mut a = proj("zeta");
        a.kind = "app".into();
        a.languages = vec![("Kotlin".into(), 1500)];
        a.meta.description = Some("x".repeat(200));
        let mut b = proj("alpha");
        b.kind = "infra".into();
        let md = index_md(&[b, a], true, "2024-01-01 10:00");
        assert!(md.contains("_Generated 2024-01-01 10:00_ — 2 projects, 1,500 lines of code."));
        assert!(md.contains("🎬 [Overview video]"));
        assert!(md.find("[zeta]").unwrap() < md.find("[alpha]").unwrap());
        assert!(md.contains(&format!(
            "| [zeta](projects/zeta.md) | app | 1,500 | Kotlin | {} | [▶](videos/zeta.mp4) |",
            "x".repeat(110)
        )));
        assert!(
            md.contains(
                "| [alpha](projects/alpha.md) | infra | 0 | - |  | [▶](videos/alpha.mp4) |"
            )
        );
        assert!(md.ends_with('\n'));
    }

    #[test]
    fn index_empty_without_video() {
        let md = index_md(&[], false, "S");
        assert!(md.contains("0 projects, 0 lines of code."));
        assert!(!md.contains("Overview video"));
    }

    #[test]
    fn system_page_sorts_edges_and_groups_kinds() {
        let a = proj("a");
        let mut b = proj("b");
        b.kind = "infra".into();
        let edges = vec![
            Edge {
                from: "a".into(),
                to: "b".into(),
                weight: 1,
                evidence: vec!["e1".into()],
            },
            Edge {
                from: "b".into(),
                to: "a".into(),
                weight: 9,
                evidence: vec!["e2".into()],
            },
        ];
        let md = system_md(&[a, b], &edges, "flowchart LR");
        assert!(md.contains("## Mermaid version\n\n```mermaid\nflowchart LR\n```\n"));
        assert!(md.find("`e2`").unwrap() < md.find("`e1`").unwrap());
        assert!(md.contains("### Application / service\n\n- [a](projects/a.md)\n"));
        assert!(md.contains("### Infrastructure\n\n- [b](projects/b.md)\n"));
        assert!(!md.contains("### Other"));
    }

    fn term(score: i64, projects: &[(&str, usize)], classes: &[&str]) -> TermStat {
        TermStat {
            score,
            projects: projects.iter().map(|(n, c)| (n.to_string(), *c)).collect(),
            classes: classes
                .iter()
                .map(std::string::ToString::to_string)
                .collect(),
        }
    }

    #[test]
    fn domain_page_vocabulary_and_shared() {
        let mut p = proj("demo");
        p.classes = vec![class("Order", "An order")];
        let ctxs = [ctx(&p)];
        let terms: Terms = BTreeMap::from([
            (
                "order".to_string(),
                term(10, &[("demo", 3), ("other", 1)], &["Order", "OrderLine"]),
            ),
            ("zip".to_string(), term(20, &[("demo", 1)], &["Zip"])),
        ]);
        let md = domain_md(&ctxs, &terms);
        assert!(md.contains("**Dominant vocabulary:** **zip**, **order**.\n"));
        assert!(md.find("| **zip** |").unwrap() < md.find("| **order** |").unwrap());
        assert!(md.contains("| **order** | 10 | [demo](projects/demo.md), [other](projects/other.md) | `Order`, `OrderLine` |"));
        assert!(md.contains("### [demo](projects/demo.md)\n\n- `Order` — An order\n"));
        assert!(md.contains("## Shared concepts across projects\n\n| Term | Projects |\n|---|---|\n| **order** | demo, other |"));
    }

    #[test]
    fn domain_page_empty() {
        let md = domain_md(&[], &Terms::new());
        assert!(!md.contains("Dominant vocabulary"));
        assert!(!md.contains("Shared concepts"));
        assert_eq!(domain_extra_md(&Insights::default()), "\n");
    }

    #[test]
    fn concept_graph_keeps_most_connected_and_styles_edges() {
        let ins = Insights {
            concept_edges: vec![
                ("A".into(), "B".into(), "has".into()),
                ("A".into(), "C".into(), "isa".into()),
                ("X".into(), "Y".into(), "has".into()),
            ],
            ..Default::default()
        };
        let g = concept_graph_mermaid(&ins, 3);
        // keep = A(2), B(1), C(1) → X/Y dropped
        assert_eq!(
            g,
            "flowchart LR\n  A[\"A\"] --> B[\"B\"]\n  A[\"A\"] -.->|extended by| C[\"C\"]"
        );
        assert_eq!(concept_graph_mermaid(&Insights::default(), 3), "");
    }

    #[test]
    fn domain_extra_with_keywords() {
        let ins = Insights {
            keywords: BTreeMap::from([
                ("a".to_string(), vec!["x".to_string(), "y".to_string()]),
                ("b".to_string(), vec![]),
            ]),
            ..Default::default()
        };
        let md = domain_extra_md(&ins);
        assert!(md.contains("| [a](projects/a.md) | x, y |"));
        assert!(!md.contains("[b]"));
    }

    #[test]
    fn glossary_groups_by_letter_and_prefers_documented() {
        let mut p1 = proj("p1");
        p1.classes = vec![class("apple", ""), class("Bear", "Grr")];
        let mut p2 = proj("p2");
        let mut a = class("apple", "Fruit");
        a.values = vec!["RED".into()];
        p2.classes = vec![a];
        let terms: Terms = BTreeMap::from([("t".to_string(), term(1, &[("p1", 1)], &["apple"]))]);
        let md = glossary_md(&[ctx(&p1), ctx(&p2)], &terms);
        assert!(md.contains("[A](#a) · [B](#b)\n"));
        assert!(md.contains("\n## A\n\n**apple** — Fruit  \nFields/values: `RED`  \nSeen in: [p1](projects/p1.md), [p2](projects/p2.md)\n"));
        assert!(md.contains("\n## B\n\n**Bear** — Grr  \nSeen in: [p1](projects/p1.md)\n"));
        assert!(
            md.contains(
                "## Technical term index\n\n| Term | Classes |\n|---|---|\n| t | `apple` |"
            )
        );
    }

    #[test]
    fn glossary_undocumented_placeholder() {
        let mut p = proj("p");
        p.classes = vec![class("Zed", "")];
        let md = glossary_md(&[ctx(&p)], &Terms::new());
        assert!(md.contains("**Zed** — _no description in code or docs_  "));
    }

    #[test]
    fn glossary_extra_acronyms_and_definitions() {
        let ins = Insights {
            acronyms: BTreeMap::from([(
                "API".to_string(),
                AcronymAgg {
                    expansions: BTreeMap::from([
                        ("Application Programming Interface".to_string(), 2),
                        ("Other".to_string(), 1),
                    ]),
                    projects: vec!["b".into(), "a".into()],
                },
            )]),
            defined: BTreeMap::from([
                (
                    "zeta".to_string(),
                    DefinedAgg {
                        definition: "z".into(),
                        projects: vec!["p".into()],
                    },
                ),
                (
                    "Alpha".to_string(),
                    DefinedAgg {
                        definition: "a|b".into(),
                        projects: vec!["q".into(), "p".into()],
                    },
                ),
            ]),
            ..Default::default()
        };
        let md = glossary_extra_md(&ins);
        assert!(md.contains("| **API** | Application Programming Interface | a, b |"));
        assert!(md.find("**Alpha**").unwrap() < md.find("**zeta**").unwrap());
        assert!(md.contains("| **Alpha** | a/b | p, q |"));
        assert_eq!(glossary_extra_md(&Insights::default()), "\n");
    }

    #[test]
    fn architecture_page_sections() {
        let a = proj("a");
        let ins = Insights {
            styles: BTreeMap::from([(
                "a".to_string(),
                vec!["Layered".to_string(), "Hexagonal".to_string()],
            )]),
            shared_deps: vec![SharedDep {
                name: "lib".into(),
                projects: BTreeMap::from([
                    ("a".to_string(), vec!["1".to_string()]),
                    ("b".to_string(), vec!["2".to_string()]),
                ]),
                drift: true,
                versions: vec!["1".into(), "2".into()],
            }],
            externals: BTreeMap::from([
                ("Kafka".to_string(), vec!["a".to_string()]),
                ("Mongo".to_string(), vec!["a".to_string(), "b".to_string()]),
            ]),
            patterns: BTreeMap::from([(
                "Builder".to_string(),
                BTreeMap::from([("a".to_string(), 2), ("b".to_string(), 5)]),
            )]),
            context: vec![ContextPair {
                a: "a".into(),
                b: "b".into(),
                shared: 4,
            }],
            ..Default::default()
        };
        let md = architecture_md(&[a], &ins);
        assert!(md.contains("| [a](projects/a.md) | Layered; Hexagonal | 0 | 0 |"));
        assert!(md.contains("| `lib` | 2 | `1`, `2` | ⚠ |"));
        assert!(md.contains("- `lib`: a → 1; b → 2"));
        assert!(md.find("| Mongo |").unwrap() < md.find("| Kafka |").unwrap());
        assert!(md.contains("| Builder | 7 | b (5), a (2) |"));
        assert!(md.contains("  a[\"a\"] ---|4| b[\"b\"]"));
        assert!(md.contains("| a | b | 4 |"));
    }

    #[test]
    fn architecture_page_empty() {
        let md = architecture_md(&[], &Insights::default());
        assert!(md.starts_with("# Architecture & dependencies\n"));
        assert!(!md.contains("Shared dependencies"));
        assert!(md.ends_with('\n'));
    }

    #[test]
    fn search_index_entries() {
        let mut p = proj("demo");
        p.tags = vec!["gradle".into()];
        p.meta.description = Some("A thing".into());
        p.classes = vec![class("Order", "")];
        p.endpoints = vec![Endpoint {
            method: "GET".into(),
            path: "/x".into(),
            src: String::new(),
        }];
        p.topics = vec!["t".into()];
        p.symbols = vec![
            Symbol {
                name: "f".into(),
                kind: "fn".into(),
                public: true,
                ..Default::default()
            },
            Symbol {
                name: "g".into(),
                ..Default::default()
            },
        ];
        p.dependencies = vec![
            Dependency {
                name: "lib".into(),
                version: "1".into(),
                scope: "compile".into(),
                ..Default::default()
            },
            Dependency {
                name: "bom".into(),
                scope: "managed".into(),
                ..Default::default()
            },
        ];
        p.acronyms = vec![Acronym {
            abbr: "A".into(),
            expansion: "Aa".into(),
            file: String::new(),
        }];
        p.patterns = vec![Pattern {
            pattern: "P".into(),
            count: 1,
            examples: vec!["a".into(), "b".into(), "c".into(), "d".into()],
        }];
        let terms: Terms = BTreeMap::from([("order".to_string(), term(1, &[("demo", 1)], &[]))]);
        let idx = search_index(&[ctx(&p)], &terms);
        let has = |a: [&str; 4]| idx.iter().any(|e| e.iter().zip(a).all(|(x, y)| x == y));
        assert_eq!(
            idx[0],
            ["project", "demo", "A thing gradle", "projects/demo.html"].map(String::from)
        );
        assert!(has([
            "concept",
            "Order",
            "demo: data class",
            "projects/demo.html"
        ]));
        assert!(has(["endpoint", "GET /x", "demo", "projects/demo.html"]));
        assert!(has(["topic", "t", "demo", "projects/demo.html"]));
        assert!(has(["symbol", "f", "demo: fn", "projects/demo.html"]));
        assert!(!idx.iter().any(|e| e[1] == "g" || e[1] == "bom"));
        assert!(has([
            "dependency",
            "lib",
            "demo 1 (compile)",
            "projects/demo.html"
        ]));
        assert!(has(["acronym", "A", "Aa", "glossary.html"]));
        assert!(has(["pattern", "P", "demo: a, b, c", "projects/demo.html"]));
        assert_eq!(
            idx.last().unwrap(),
            &["term", "order", "demo", "domain.html"].map(String::from)
        );
    }

    #[test]
    fn search_index_empty() {
        assert_eq!(
            search_index(&[], &Terms::new()),
            [] as [[std::string::String; 4]; 0]
        );
    }
}
