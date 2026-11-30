//! End-to-end tests for the Rust, Markdown and Org scanners and for the terminology they feed.

use std::path::Path;

#[allow(clippy::unwrap_used, reason = "test helper")]
fn write(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

#[allow(clippy::unwrap_used, reason = "test helper")]
fn rust_fixture() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("atlas");
    write(
        &root,
        "Cargo.toml",
        r#"[package]
name = "atlas"
version = "0.3.0"
edition = "2024"
description = "Reads a directory of projects. Writes their atlas."
keywords = ["documentation", "atlas"]

[dependencies]
serde = { version = "1", features = ["derive"] }
anyhow = "1"

[dev-dependencies]
tempfile = "3"
"#,
    );
    write(
        &root,
        "src/lib.rs",
        r"//! The atlas domain.

pub mod repo;

use crate::repo::Repo;

/// A customer invoice.
pub struct Invoice {
    /// Stable identifier.
    pub id: String,
    pub lines: Vec<Line>,
}

/// One line of an invoice.
pub struct Line {
    pub amount: u64,
}

/// Where an invoice stands.
pub enum Status {
    Draft,
    /// Sent to the customer.
    Sent,
    Paid,
}

impl Invoice {
    /// Sum of the lines.
    pub fn total(&self) -> u64 {
        self.lines.iter().map(|l| l.amount).sum()
    }
}

pub trait Total {
    fn total(&self) -> u64;
}

/// Runs the atlas.
pub fn run(repo: Repo) -> anyhow::Result<()> {
    let _ = repo;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn totals() {
        assert_eq!(1 + 1, 2);
    }
}
",
    );
    write(
        &root,
        "src/repo.rs",
        r"//! Storage for invoices.

use crate::Invoice;

/// Keeps invoices.
pub struct Repo;

impl Repo {
    /// Opens the store.
    pub fn open() -> Self {
        Repo
    }
}

#[test]
fn repo_opens() {
    let _ = Repo::open();
}
",
    );
    write(&root, "tests/store.rs", "#[test]\nfn store_works() {}\n");
    write(
        &root,
        "README.md",
        r"# Atlas

Atlas turns usage into invoices and keeps the ledger of payments in one place.
It is the system of record for money.

```sh
mimir --no-video
```

```mermaid
flowchart LR
```

- [x] read the ledger
- [ ] send the invoice

## Glossary

| Term | Definition |
|---|---|
| Invoice | A demand for payment issued to a customer. |
",
    );
    write(
        &root,
        "docs/domain.org",
        r"#+TITLE: Domain
#+KEYWORDS: billing, payments

* Glossary

- Ledger :: The append-only record of every payment.
",
    );
    t
}

#[allow(clippy::unwrap_used, reason = "test helper")]
fn analyzed() -> mimir::model::Project {
    let t = rust_fixture();
    let project = mimir::analyze::analyze_project(&t.path().join("atlas"));
    // Keep the temp directory alive for the duration of the analysis (it is fully read by now).
    drop(t);
    project
}

#[test]
fn rust_manifest_and_sources_reach_the_model() {
    let p = analyzed();
    assert_eq!(p.kind, "app");
    assert!(p.tags.iter().any(|t| t == "rust"));
    assert!(p.tags.iter().any(|t| t == "cargo"));
    assert_eq!(
        p.meta.description.as_deref(),
        Some("Reads a directory of projects.")
    );
    assert_eq!(p.meta.artifact.as_deref(), Some("atlas"));

    let invoice = p
        .classes
        .iter()
        .find(|c| c.name == "Invoice")
        .expect("Invoice class");
    assert_eq!(invoice.kind, "struct");
    assert_eq!(invoice.doc, "A customer invoice.");
    assert_eq!(invoice.fields.len(), 2);
    let status = p
        .classes
        .iter()
        .find(|c| c.name == "Status")
        .expect("Status enum");
    assert_eq!(status.values, ["Draft", "Sent", "Paid"]);
    assert!(
        p.classes
            .iter()
            .any(|c| c.name == "Total" && c.kind == "trait")
    );

    // `impl Invoice` methods are attached to the type, not treated as free functions.
    assert!(invoice.methods.iter().any(|(n, _)| n == "total"));
    let symbols: Vec<_> = p
        .symbols
        .iter()
        .filter(|s| s.public)
        .map(|s| s.name.as_str())
        .collect();
    assert!(symbols.contains(&"run"), "public API: {symbols:?}");

    // Two unit tests inline plus one integration test target.
    assert_eq!(p.tests, 3);
    assert!(p.test_files.iter().any(|f| f == "tests/store.rs"));

    let serde = p
        .dependencies
        .iter()
        .find(|d| d.name == "serde")
        .expect("serde dependency");
    assert_eq!(serde.eco, "cargo");
    assert_eq!(serde.version, "1");
    assert_eq!(serde.scope, "runtime");
    assert!(
        p.dependencies
            .iter()
            .any(|d| d.name == "tempfile" && d.scope == "dev")
    );
    assert!(p.notable_deps.iter().any(|d| d == "Serde"));

    // `src/lib.rs` imports the `repo` module, so the component graph has that edge.
    assert_eq!(p.modules.len(), 2);
    assert!(
        p.architecture
            .components
            .edges
            .iter()
            .any(|e| e.from == "crate" && e.to == "repo"),
        "component edges: {:?}",
        p.architecture.components.edges
    );
}

#[test]
fn markdown_and_org_documentation_reach_the_model() {
    let p = analyzed();
    assert_eq!(p.docs.files, 2);
    assert_eq!(p.docs.markdown, 1);
    assert_eq!(p.docs.org, 1);
    assert_eq!(p.docs.code_blocks.get("sh"), Some(&1));
    assert_eq!(p.docs.code_blocks.get("mermaid"), Some(&1));
    assert_eq!(p.docs.diagrams.get("mermaid"), Some(&1));
    assert_eq!((p.docs.tasks_open, p.docs.tasks_done), (1, 1));
    assert_eq!(p.docs.keywords, ["billing", "payments"]);
    assert!(p.docs.headings >= 3);

    let terms: Vec<_> = p.defined_terms.iter().map(|d| d.term.as_str()).collect();
    assert!(terms.contains(&"Invoice"), "terms: {terms:?}");
    assert!(terms.contains(&"Ledger"), "terms: {terms:?}");
    let invoice = p
        .defined_terms
        .iter()
        .find(|d| d.term == "Invoice")
        .unwrap();
    assert!(invoice.definition.contains("demand for payment"));
}

#[test]
fn pages_explain_terminology_from_code_and_docs() {
    let p = analyzed();
    let terms = mimir::analyze::term_stats(std::slice::from_ref(&p));
    let ins = mimir::deep::insights(std::slice::from_ref(&p));
    let site = mimir::render::build_site(&[p], &[], &terms, &ins, false);
    let domain = site
        .pages
        .iter()
        .find(|page| page.rel == "domain.md")
        .expect("domain page");
    assert!(domain.md.contains("What the words mean"));
    assert!(domain.md.contains("A demand for payment"));

    let glossary = site
        .pages
        .iter()
        .find(|page| page.rel == "glossary.md")
        .expect("glossary page");
    assert!(glossary.md.contains("A demand for payment"));
    assert!(glossary.md.contains("The append-only record"));

    let project = site
        .pages
        .iter()
        .find(|page| page.rel == "projects/atlas.md")
        .expect("project page");
    assert!(project.md.contains("## Documentation"));
    assert!(project.md.contains("Code blocks:"));
    assert!(project.md.contains("Declared keywords:"));
    assert!(project.md.contains("Language used in the docs"));
}

#[test]
fn model_notes_are_labelled_and_searchable() {
    let p = analyzed();
    let terms = mimir::analyze::term_stats(std::slice::from_ref(&p));
    let mut ins = mimir::deep::insights(std::slice::from_ref(&p));
    ins.llm = Some(mimir::model::LlmKnowledge {
        model: "test-model".to_string(),
        terms_asked: 2,
        definitions: vec![mimir::model::LlmDefinition {
            term: "Invoice".to_string(),
            definition: "A demand for payment issued to a customer.".to_string(),
            aliases: vec!["bill".to_string()],
            category: "concept".to_string(),
        }],
    });
    let site = mimir::render::build_site(&[p], &[], &terms, &ins, false);
    let domain = site
        .pages
        .iter()
        .find(|page| page.rel == "domain.md")
        .expect("domain page");
    assert!(domain.md.contains("Model-assisted explanations"));
    assert!(domain.md.contains("test-model"));
    assert!(domain.md.contains("(also: bill)"));
    assert!(
        site.search
            .iter()
            .any(|e| e[0] == "model-term" && e[1] == "Invoice")
    );
    assert!(
        site.search
            .iter()
            .any(|e| e[0] == "model-alias" && e[1] == "bill")
    );
}
