//! Markdown, Mermaid and SVG generation (pure functions from the model to a [`crate::model::Site`]). Port of the
//! non-HTML half of `mimir/render.py`.

pub mod mermaid;
pub mod pages;
pub mod svg;

pub use mermaid::{
    mermaid_classes, mermaid_components, mermaid_flow, mermaid_inheritance, mermaid_packages,
    mermaid_system,
};
pub use pages::build_site;
pub use svg::{svg_ego, svg_language_bar, svg_system};

use crate::model::{ClassInfo, Project};

/// Human label of a project kind (`app` → "Application / service", ...).
#[must_use]
pub fn kind_label(kind: &str) -> &'static str {
    match kind {
        "app" => "Application / service",
        "infra" => "Infrastructure",
        "docs" => "Docs & runbooks",
        "test" => "Test automation",
        "tooling" => "Tooling & templates",
        _ => "Other",
    }
}

/// Kinds in display order.
pub const KINDS: [&str; 6] = ["app", "infra", "docs", "test", "tooling", "other"];

/// Colour of a project kind in diagrams.
#[must_use]
pub fn kind_color(kind: &str) -> &'static str {
    match kind {
        "app" => "#6366f1",
        "infra" => "#f59e0b",
        "docs" => "#10b981",
        "test" => "#ef4444",
        "tooling" => "#06b6d4",
        _ => "#64748b",
    }
}

/// Domain concepts of a project (entities, DTOs, enums, Rust structs, records), documented ones first, at most
/// `limit`.
#[must_use]
pub fn concepts(p: &Project, limit: usize) -> Vec<&ClassInfo> {
    let typed = |c: &ClassInfo| {
        c.kind.contains("struct")
            || c.kind.contains("record")
            || c.kind.contains("interface")
            || c.kind.contains("data")
    };
    let mut cs: Vec<&ClassInfo> = p
        .classes
        .iter()
        .filter(|c| {
            c.layer == "entity"
                || c.layer == "dto"
                || !c.values.is_empty()
                || ((!c.fields.is_empty() || !c.methods.is_empty()) && typed(c))
        })
        .collect();
    // Stable sort: documented first, then most fields+values.
    cs.sort_by_key(|c| {
        (
            c.doc.is_empty(),
            std::cmp::Reverse(c.fields.len() + c.values.len()),
        )
    });
    let mut seen = std::collections::HashSet::new();
    cs.retain(|c| seen.insert(c.name.as_str()));
    cs.truncate(limit);
    cs
}

/// Python-compatible `html.escape` (`& < > " '`).
#[must_use]
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// Make text safe inside a Mermaid `["..."]` label (double quotes become single quotes).
#[must_use]
pub fn esc_label(s: &str) -> String {
    s.replace('"', "'")
}

/// Mermaid-safe identifier.
#[must_use]
pub fn mid(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}
