//! Data model shared by the analysis and rendering stages.
//!
//! Everything the analyzer produces is plain data (`Clone + Debug + Serialize`), so results can be moved across
//! threads freely and dumped as JSON for debugging. Counters whose order matters (most common first) are stored as
//! sorted `Vec`s; everything else uses `BTreeMap`/`BTreeSet` so output is deterministic.

#![allow(missing_docs)] // plain data records: field names are self-describing

use std::collections::BTreeMap;

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ClassInfo {
    pub name: String,
    /// Modifiers plus keyword, e.g. `data class`, `sealed interface`, `enum class`, `record`, `struct`.
    pub kind: String,
    pub path: String,
    pub doc: String,
    /// `entry`, `service`, `rules`, `mapping`, `persistence`, `config`, `entity`, `dto` or `other`.
    pub layer: String,
    /// `(name, type)` pairs.
    pub fields: Vec<(String, String)>,
    pub values: Vec<String>,
    pub supers: Vec<String>,
    pub annotations: Vec<String>,
    /// `(name, first sentence of KDoc)` pairs.
    pub methods: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Endpoint {
    pub method: String,
    pub path: String,
    pub src: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub sig: String,
    pub doc: String,
    pub path: String,
    pub public: bool,
    /// Emacs Lisp interactive command.
    pub command: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Module {
    pub name: String,
    pub path: String,
    pub doc: String,
    pub exports: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Dependency {
    pub name: String,
    pub version: String,
    pub scope: String,
    /// Ecosystem: `maven`, `gradle`, `npm`, `pip`, `cargo`, `guix`, `elisp`, `nix`.
    pub eco: String,
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct External {
    pub system: String,
    pub evidence: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ConfigKey {
    pub key: String,
    /// `env`, `property` or `property-prefix`.
    pub kind: String,
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ComponentEdge {
    pub from: String,
    pub to: String,
    pub weight: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ComponentMetric {
    pub component: String,
    pub fan_in: usize,
    pub fan_out: usize,
    pub instability: f64,
    pub files: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ComponentGraph {
    pub edges: Vec<ComponentEdge>,
    pub metrics: Vec<ComponentMetric>,
    pub cycles: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ArchStyle {
    pub style: String,
    pub why: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Architecture {
    pub styles: Vec<ArchStyle>,
    pub components: ComponentGraph,
    /// Framework annotation name -> occurrences.
    pub stereotypes: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Pattern {
    pub pattern: String,
    pub count: usize,
    pub examples: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Workflow {
    pub file: String,
    pub name: String,
    pub triggers: Vec<String>,
    pub jobs: Vec<String>,
    pub uses: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DockerInfo {
    pub file: String,
    /// Base images (`FROM ...`).
    pub from: Vec<String>,
    pub expose: Vec<String>,
    pub entry: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HelmInfo {
    pub file: String,
    pub name: String,
    pub version: String,
    pub deps: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Runtime {
    pub workflows: Vec<Workflow>,
    pub docker: Vec<DockerInfo>,
    pub helm: Vec<HelmInfo>,
    /// Terraform resource type (or `module:<name>`) -> count, most common first.
    pub terraform: Vec<(String, usize)>,
    /// Kubernetes kind -> count, most common first.
    pub kubernetes: Vec<(String, usize)>,
}

impl Runtime {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.workflows.is_empty()
            && self.docker.is_empty()
            && self.helm.is_empty()
            && self.terraform.is_empty()
            && self.kubernetes.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Decision {
    pub file: String,
    pub title: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Acronym {
    pub abbr: String,
    pub expansion: String,
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DefinedTerm {
    pub term: String,
    pub definition: String,
    pub file: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Glossary {
    pub acronyms: Vec<Acronym>,
    pub defined: Vec<DefinedTerm>,
}

/// Facts aggregated from the documentation files of one project (Markdown, Org, Texinfo).
#[derive(Debug, Clone, Default, Serialize)]
pub struct DocsSummary {
    /// Documentation files parsed (README included).
    pub files: usize,
    pub markdown: usize,
    pub org: usize,
    /// Headings seen across all documentation files.
    pub headings: usize,
    /// Fenced/source-block language -> blocks.
    pub code_blocks: BTreeMap<String, usize>,
    /// Diagram language (`mermaid`, `plantuml`, `graphviz`, ...) -> blocks.
    pub diagrams: BTreeMap<String, usize>,
    pub tables: usize,
    /// Unchecked checkboxes (`- [ ]`) and open TODO states.
    pub tasks_open: usize,
    /// Checked checkboxes (`- [x]`) and done TODO states.
    pub tasks_done: usize,
    pub links_internal: usize,
    pub links_external: usize,
    /// Front-matter / `#+KEYWORDS` values, first file wins.
    pub front_matter: BTreeMap<String, String>,
    /// Declared keywords and tags, sorted and unique.
    pub keywords: Vec<String>,
}

/// One term explained by a language model.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LlmDefinition {
    pub term: String,
    pub definition: String,
    pub aliases: Vec<String>,
    /// `concept`, `process`, `role`, `system`, `metric` or `other`.
    pub category: String,
}

/// Model-assisted domain notes; `None` when the run did not ask a model.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LlmKnowledge {
    pub model: String,
    /// Number of candidate terms the model was asked about.
    pub terms_asked: usize,
    pub definitions: Vec<LlmDefinition>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct OrgNote {
    pub path: String,
    pub title: String,
    pub open: usize,
    pub done: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Todo {
    pub path: String,
    pub line: usize,
    pub text: String,
}

/// Facts extracted from one Org document.
#[derive(Debug, Clone, Default, Serialize)]
pub struct OrgMeta {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub author: Option<String>,
    pub summary: String,
    pub headings: Vec<String>,
    pub todo_open: usize,
    pub todo_done: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Meta {
    pub description: Option<String>,
    pub readme_title: String,
    pub readme_summary: String,
    pub readme_headings: Vec<String>,
    /// Raw `catalog-info.yaml` text (used to derive a description).
    pub catalog: Option<String>,
    pub artifact: Option<String>,
    pub group: Option<String>,
    pub api_titles: Vec<String>,
    pub releases: Vec<String>,
    pub vision: Option<String>,
    pub uses: Vec<String>,
    pub documented_pct: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Project {
    pub name: String,
    pub path: String,
    /// `app`, `infra`, `docs`, `test`, `tooling` or `other`.
    pub kind: String,
    pub tags: Vec<String>,
    /// Language -> lines of code, most lines first.
    pub languages: Vec<(String, usize)>,
    pub language_files: BTreeMap<String, usize>,
    pub total_files: usize,
    pub meta: Meta,
    pub root_package: String,
    /// Sub-package -> file count, most files first.
    pub packages: Vec<(String, usize)>,
    pub classes: Vec<ClassInfo>,
    pub layer_counts: BTreeMap<String, usize>,
    pub endpoints: Vec<Endpoint>,
    pub topics: Vec<String>,
    pub collections: Vec<String>,
    pub notable_deps: Vec<String>,
    pub dirs: Vec<String>,
    pub manifests: Vec<String>,
    pub modules: Vec<Module>,
    pub symbols: Vec<Symbol>,
    pub tests: usize,
    pub test_files: Vec<String>,
    pub org_notes: Vec<OrgNote>,
    pub org_note_count: usize,
    pub org_open: usize,
    pub todos: Vec<Todo>,
    pub dependencies: Vec<Dependency>,
    pub externals: Vec<External>,
    /// Referenced host -> count, most common first.
    pub hosts: Vec<(String, usize)>,
    pub config: Vec<ConfigKey>,
    pub architecture: Architecture,
    pub patterns: Vec<Pattern>,
    pub runtime: Runtime,
    pub decisions: Vec<Decision>,
    pub acronyms: Vec<Acronym>,
    pub defined_terms: Vec<DefinedTerm>,
    /// Aggregated Markdown/Org documentation facts.
    pub docs: DocsSummary,
    /// Documentation keyword -> frequency (top 80).
    pub keywords: BTreeMap<String, usize>,
    pub topics_produced: Vec<String>,
    pub topics_consumed: Vec<String>,
    /// Transient: text files kept between analysis and linking, never serialized.
    #[serde(skip)]
    pub texts: Vec<(String, String)>,
    /// Transient: outgoing project references resolved by the linker.
    #[serde(skip)]
    pub edges: Vec<Edge>,
}

impl Project {
    /// Lines of code excluding data/markup languages.
    #[must_use]
    pub fn loc_total(&self) -> usize {
        const NOT_CODE: [&str; 7] = ["JSON", "Markdown", "XML", "HTML", "CSS", "Org", "Texinfo"];
        self.languages
            .iter()
            .filter(|(k, _)| !NOT_CODE.contains(&k.as_str()))
            .map(|(_, v)| v)
            .sum()
    }
}

/// A reference from one project to another, found by scanning text files for the other project's name.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub weight: usize,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TermStat {
    pub score: i64,
    /// Project -> number of classes using the term.
    pub projects: BTreeMap<String, usize>,
    pub classes: Vec<String>,
}

/// Domain term -> statistics.
pub type Terms = BTreeMap<String, TermStat>;

#[derive(Debug, Clone, Default, Serialize)]
pub struct SharedDep {
    pub name: String,
    /// Project -> versions in use (`-` when unknown).
    pub projects: BTreeMap<String, Vec<String>>,
    pub drift: bool,
    pub versions: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ContextPair {
    pub a: String,
    pub b: String,
    pub shared: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AcronymAgg {
    /// Expansion -> occurrences.
    pub expansions: BTreeMap<String, usize>,
    pub projects: Vec<String>,
}

impl AcronymAgg {
    /// The most frequently seen expansion (ties broken alphabetically).
    #[must_use]
    pub fn best(&self) -> &str {
        self.expansions
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map_or("", |(k, _)| k.as_str())
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct DefinedAgg {
    pub definition: String,
    pub projects: Vec<String>,
}

/// Cross-project insights.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Insights {
    pub shared_deps: Vec<SharedDep>,
    /// External system -> projects using it.
    pub externals: BTreeMap<String, Vec<String>>,
    /// Pattern -> project -> count.
    pub patterns: BTreeMap<String, BTreeMap<String, usize>>,
    /// Project -> detected architecture styles.
    pub styles: BTreeMap<String, Vec<String>>,
    pub context: Vec<ContextPair>,
    /// Project -> distinctive (tf-idf) terms.
    pub keywords: BTreeMap<String, Vec<String>>,
    pub acronyms: BTreeMap<String, AcronymAgg>,
    pub defined: BTreeMap<String, DefinedAgg>,
    /// `(from, to, kind)` where kind is `has` or `isa`.
    pub concept_edges: Vec<(String, String, String)>,
    /// Optional model-assisted domain notes (`--llm`).
    pub llm: Option<LlmKnowledge>,
}

/// Per-file result of the Scheme / Emacs Lisp extractors.
#[derive(Debug, Clone, Default)]
pub struct LispFile {
    pub modules: Vec<Module>,
    pub symbols: Vec<Symbol>,
    pub records: Vec<ClassInfo>,
    /// Imported module (first two segments) -> count.
    pub imports: BTreeMap<String, usize>,
    /// Full imported module names, in source order.
    pub import_names: Vec<String>,
    pub tests: usize,
    /// Module names defined by the file.
    pub own: Vec<String>,
    pub hooks: usize,
}

/// Result of scanning JVM sources for imports, supertypes, methods and messaging.
#[derive(Debug, Clone, Default)]
pub struct JvmDetails {
    /// `(relative path, package, imports)` per main-source file.
    pub imports: Vec<(String, String, Vec<String>)>,
    pub produced: Vec<String>,
    pub consumed: Vec<String>,
    pub stereotypes: BTreeMap<String, usize>,
}

/// The subset of project facts that architecture detection needs (it runs before the `Project` is assembled).
#[derive(Debug, Clone)]
pub struct ArchInput<'a> {
    pub layer_counts: &'a BTreeMap<String, usize>,
    pub topics: &'a [String],
    pub topics_consumed: &'a [String],
    pub topics_produced: &'a [String],
    pub endpoints: &'a [Endpoint],
    pub classes: &'a [ClassInfo],
    pub tags: &'a [String],
    pub kind: &'a str,
    pub modules: &'a [Module],
}

/// Output of the markdown/diagram generation stage: pure data, written to disk by the `html` stage.
#[derive(Debug, Clone, Default)]
pub struct Site {
    /// Markdown pages.
    pub pages: Vec<Page>,
    /// Extra files (SVG images, Mermaid sources) as `(relative path, content)`.
    pub files: Vec<(String, String)>,
    /// Search index entries `[type, title, detail, url]`.
    pub search: Vec<[String; 4]>,
}

#[derive(Debug, Clone, Default)]
pub struct Page {
    /// Relative markdown path, e.g. `projects/foo.md`; the HTML page is written next to it.
    pub rel: String,
    pub md: String,
    pub title: String,
}
