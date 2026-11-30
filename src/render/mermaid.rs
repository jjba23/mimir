//! Mermaid diagram sources.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::sync::LazyLock;

use regex::Regex;

use super::{KINDS, concepts, esc_label, kind_color, kind_label, mid};
use crate::model::{Edge, Project};

/// Layers shown in the request flow, in order.
const LAYER_ORDER: [&str; 5] = ["entry", "service", "rules", "mapping", "persistence"];

#[allow(clippy::unwrap_used)]
static TYPE_NOISE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[?\s]").unwrap());
#[allow(clippy::unwrap_used)]
static TYPE_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Z]\w+").unwrap());

/// System map flowchart grouped by project kind (at most 90 heaviest edges).
#[must_use]
pub fn mermaid_system(projects: &[Project], edges: &[Edge]) -> String {
    const MAX_EDGES: usize = 90;
    let mut lines = String::from("flowchart LR");
    // Kinds in first-appearance order.
    let mut groups: Vec<(&str, Vec<&Project>)> = Vec::new();
    for p in projects {
        match groups.iter_mut().find(|(k, _)| *k == p.kind) {
            Some((_, v)) => v.push(p),
            None => groups.push((p.kind.as_str(), vec![p])),
        }
    }
    for (k, ps) in &groups {
        let _ = write!(lines, "\n  subgraph {k}[\"{}\"]", kind_label(k));
        for p in ps {
            let _ = write!(lines, "\n    {}[\"{}\"]", mid(&p.name), esc_label(&p.name));
        }
        lines.push_str("\n  end");
    }
    let mut sorted: Vec<&Edge> = edges.iter().collect();
    sorted.sort_by_key(|e| std::cmp::Reverse(e.weight));
    for e in sorted.into_iter().take(MAX_EDGES) {
        let _ = write!(lines, "\n  {} --> {}", mid(&e.from), mid(&e.to));
    }
    for k in KINDS {
        if groups.iter().any(|(g, _)| *g == k) {
            let c = kind_color(k);
            let _ = write!(lines, "\n  style {k} fill:{c}22,stroke:{c}");
        }
    }
    lines
}

/// `entry` → `Entry`.
fn capitalize(s: &str) -> String {
    let mut cs = s.chars();
    cs.next().map_or_else(String::new, |f| {
        f.to_uppercase()
            .chain(cs.flat_map(char::to_lowercase))
            .collect()
    })
}

/// Request-flow chart over detected layers; empty string when nothing to show.
pub fn mermaid_flow(p: &Project) -> String {
    let count = |l: &str| p.layer_counts.get(l).copied().unwrap_or(0);
    let present: Vec<&str> = LAYER_ORDER
        .iter()
        .copied()
        .filter(|l| count(l) > 0)
        .collect();
    if present.is_empty() && p.endpoints.is_empty() && p.topics.is_empty() {
        return String::new();
    }
    let mut l = String::from("flowchart LR");
    if !p.endpoints.is_empty() {
        let _ = write!(
            l,
            "\n  client([\"HTTP clients\"]) --> api[\"REST API ({} operations)\"]",
            p.endpoints.len()
        );
    }
    if !p.topics.is_empty() {
        let first: Vec<&str> = p.topics.iter().take(3).map(String::as_str).collect();
        let _ = write!(
            l,
            "\n  bus([\"Kafka: {}\"]) --> listen[\"Listeners\"]",
            esc_label(&first.join(", "))
        );
    }
    let mut prev: Vec<&str> = Vec::new();
    if !p.endpoints.is_empty() {
        prev.push("api");
    }
    if !p.topics.is_empty() {
        prev.push("listen");
    }
    for layer in present {
        let _ = write!(
            l,
            "\n  {layer}[\"{} ({})\"]",
            capitalize(layer),
            count(layer)
        );
        for a in &prev {
            let _ = write!(l, "\n  {a} --> {layer}");
        }
        prev = vec![layer];
    }
    if !p.collections.is_empty() {
        let first: Vec<&str> = p.collections.iter().take(4).map(String::as_str).collect();
        let _ = write!(l, "\n  db[(\"MongoDB: {}\")]", esc_label(&first.join(", ")));
        for a in &prev {
            let _ = write!(l, "\n  {a} --> db");
        }
    }
    l
}

/// Domain class diagram of up to 10 concepts; empty when none.
pub fn mermaid_classes(p: &Project) -> String {
    let cs: Vec<_> = concepts(p, 40)
        .into_iter()
        .filter(|c| !c.fields.is_empty())
        .take(10)
        .collect();
    if cs.is_empty() {
        return String::new();
    }
    let names: HashSet<&str> = cs.iter().map(|c| c.name.as_str()).collect();
    let mut l = String::from("classDiagram");
    for c in &cs {
        let _ = write!(l, "\n  class {} {{", mid(&c.name));
        for (n, t) in c.fields.iter().take(8) {
            let t = TYPE_NOISE
                .replace_all(t, "")
                .replace(['<', '>'], "~")
                .replace(',', "_");
            let _ = write!(l, "\n    +{t} {n}");
        }
        l.push_str("\n  }");
    }
    for c in &cs {
        for (n, t) in &c.fields {
            for m in TYPE_REF.find_iter(t) {
                let r = m.as_str();
                if names.contains(r) && r != c.name {
                    let _ = write!(l, "\n  {} --> {} : {n}", mid(&c.name), mid(r));
                }
            }
        }
    }
    l
}

/// Package structure chart; empty when no packages.
#[must_use]
pub fn mermaid_packages(p: &Project) -> String {
    if p.packages.is_empty() {
        return String::new();
    }
    let root = if p.root_package.is_empty() {
        "root"
    } else {
        &p.root_package
    };
    let mut l = format!("flowchart TB\n  root[\"{}\"]", esc_label(root));
    for (k, v) in p.packages.iter().take(20) {
        let _ = write!(
            l,
            "\n  root --> {}[\"{} ({v} files)\"]",
            mid(&format!("p_{k}")),
            esc_label(k)
        );
    }
    l
}

/// Component dependency chart (up to 45 edges, cycle members outlined); empty when no edges.
pub fn mermaid_components(p: &Project) -> String {
    const LIMIT: usize = 45;
    let comps = &p.architecture.components;
    let edges = comps.edges.get(..LIMIT).unwrap_or(&comps.edges);
    if edges.is_empty() {
        return String::new();
    }
    let cyc: HashSet<&str> = comps.cycles.iter().flatten().map(String::as_str).collect();
    let names: BTreeSet<&str> = edges
        .iter()
        .flat_map(|e| [e.from.as_str(), e.to.as_str()])
        .collect();
    let mut l = String::from("flowchart LR");
    for n in &names {
        let _ = write!(l, "\n  {}[\"{}\"]", mid(&format!("c_{n}")), esc_label(n));
    }
    for e in edges {
        let _ = write!(
            l,
            "\n  {} -->|{}| {}",
            mid(&format!("c_{}", e.from)),
            e.weight,
            mid(&format!("c_{}", e.to))
        );
    }
    for n in names.iter().filter(|n| cyc.contains(**n)) {
        let _ = write!(
            l,
            "\n  style {} stroke:#ef4444,stroke-width:2px",
            mid(&format!("c_{n}"))
        );
    }
    l
}

/// Type hierarchy class diagram (up to ~40 edges); empty when no inheritance.
#[must_use]
pub fn mermaid_inheritance(p: &Project) -> String {
    const LIMIT: usize = 40;
    const PER_PARENT: usize = 6;
    let names: HashSet<&str> = p.classes.iter().map(|c| c.name.as_str()).collect();
    // Parents in first-seen order with their children.
    let mut parents: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut idx: HashMap<&str, usize> = HashMap::new();
    for c in &p.classes {
        for s in &c.supers {
            if names.contains(s.as_str()) && *s != c.name {
                let i = *idx.entry(s.as_str()).or_insert_with(|| {
                    parents.push((s.as_str(), Vec::new()));
                    parents.len() - 1
                });
                if let Some((_, kids)) = parents.get_mut(i) {
                    kids.push(c.name.as_str());
                }
            }
        }
    }
    if parents.is_empty() {
        return String::new();
    }
    parents.sort_by_key(|(_, kids)| std::cmp::Reverse(kids.len()));
    let mut l = String::from("classDiagram");
    let mut n = 0;
    for (parent, kids) in &parents {
        for k in kids.iter().take(PER_PARENT) {
            let _ = write!(l, "\n  {} <|-- {}", mid(parent), mid(k));
            n += 1;
        }
        if kids.len() > PER_PARENT {
            let _ = write!(
                l,
                "\n  {} : +{} more implementations",
                mid(parent),
                kids.len() - PER_PARENT
            );
        }
        if n >= LIMIT {
            break;
        }
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ClassInfo, ComponentEdge, Endpoint};

    fn proj(name: &str, kind: &str) -> Project {
        Project {
            name: name.into(),
            kind: kind.into(),
            ..Default::default()
        }
    }

    fn edge(from: &str, to: &str, weight: usize) -> Edge {
        Edge {
            from: from.into(),
            to: to.into(),
            weight,
            evidence: vec![],
        }
    }

    fn class(name: &str, supers: &[&str]) -> ClassInfo {
        ClassInfo {
            name: name.into(),
            supers: supers
                .iter()
                .map(std::string::ToString::to_string)
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn system_empty() {
        assert_eq!(mermaid_system(&[], &[]), "flowchart LR");
    }

    #[test]
    fn system_groups_edges_and_styles() {
        let ps = [proj("a-b", "infra"), proj("c", "app"), proj("d", "infra")];
        let s = mermaid_system(&ps, &[edge("a-b", "c", 1), edge("c", "d", 5)]);
        let expected = "flowchart LR\n  subgraph infra[\"Infrastructure\"]\n    a_b[\"a-b\"]\n    d[\"d\"]\n  end\n  subgraph app[\"Application / service\"]\n    c[\"c\"]\n  end\n  c --> d\n  a_b --> c\n  style app fill:#6366f122,stroke:#6366f1\n  style infra fill:#f59e0b22,stroke:#f59e0b";
        assert_eq!(s, expected);
    }

    #[test]
    fn system_limits_to_90_edges() {
        let ps = [proj("a", "app")];
        let es: Vec<Edge> = (0..120).map(|i| edge("a", "b", i)).collect();
        assert_eq!(mermaid_system(&ps, &es).matches("-->").count(), 90);
    }

    #[test]
    fn system_escapes_quotes() {
        let s = mermaid_system(&[proj("a\"b", "app")], &[]);
        assert!(s.contains("a_b[\"a'b\"]"));
    }

    #[test]
    fn flow_empty() {
        assert_eq!(mermaid_flow(&proj("a", "app")), "");
    }

    #[test]
    fn flow_full() {
        let mut p = proj("a", "app");
        p.endpoints = vec![Endpoint::default(), Endpoint::default()];
        p.topics = ["t1", "t2", "t3", "t4"].map(String::from).to_vec();
        p.collections = vec!["c\"1".into()];
        p.layer_counts.insert("entry".into(), 2);
        p.layer_counts.insert("persistence".into(), 1);
        p.layer_counts.insert("config".into(), 9);
        let expected = "flowchart LR\n  client([\"HTTP clients\"]) --> api[\"REST API (2 operations)\"]\n  bus([\"Kafka: t1, t2, t3\"]) --> listen[\"Listeners\"]\n  entry[\"Entry (2)\"]\n  api --> entry\n  listen --> entry\n  persistence[\"Persistence (1)\"]\n  entry --> persistence\n  db[(\"MongoDB: c'1\")]\n  persistence --> db";
        assert_eq!(mermaid_flow(&p), expected);
    }

    #[test]
    fn flow_only_topics() {
        let mut p = proj("a", "app");
        p.topics = vec!["t".into()];
        assert_eq!(
            mermaid_flow(&p),
            "flowchart LR\n  bus([\"Kafka: t\"]) --> listen[\"Listeners\"]"
        );
    }

    #[test]
    fn classes_empty_without_fields() {
        let mut p = proj("a", "app");
        p.classes = vec![ClassInfo {
            name: "X".into(),
            layer: "entity".into(),
            ..Default::default()
        }];
        assert_eq!(mermaid_classes(&p), "");
    }

    #[test]
    fn classes_fields_and_relations() {
        let mut p = proj("a", "app");
        p.classes = vec![
            ClassInfo {
                name: "Order".into(),
                layer: "entity".into(),
                fields: vec![
                    ("items".into(), "List<Item?>".into()),
                    ("me".into(), "Order".into()),
                ],
                ..Default::default()
            },
            ClassInfo {
                name: "Item".into(),
                layer: "dto".into(),
                fields: vec![("m".into(), "Map<String, Int>".into())],
                ..Default::default()
            },
        ];
        let expected = "classDiagram\n  class Order {\n    +List~Item~ items\n    +Order me\n  }\n  class Item {\n    +Map~String_Int~ m\n  }\n  Order --> Item : items";
        assert_eq!(mermaid_classes(&p), expected);
    }

    #[test]
    fn classes_limited_to_ten_and_eight_fields() {
        let mut p = proj("a", "app");
        p.classes = (0..15)
            .map(|i| ClassInfo {
                name: format!("C{i}"),
                layer: "dto".into(),
                fields: (0..12).map(|j| (format!("f{j}"), "Int".into())).collect(),
                ..Default::default()
            })
            .collect();
        let s = mermaid_classes(&p);
        assert_eq!(s.matches("  class ").count(), 10);
        assert_eq!(s.matches("+Int").count(), 80);
    }

    #[test]
    fn packages() {
        let mut p = proj("a", "app");
        assert_eq!(mermaid_packages(&p), "");
        p.packages = vec![("x.y".into(), 3)];
        assert_eq!(
            mermaid_packages(&p),
            "flowchart TB\n  root[\"root\"]\n  root --> p_x_y[\"x.y (3 files)\"]"
        );
        p.root_package = "com.\"a\"".into();
        p.packages = (0..30).map(|i| (format!("p{i}"), i)).collect();
        let s = mermaid_packages(&p);
        assert!(s.contains("root[\"com.'a'\"]"));
        assert_eq!(s.matches("root -->").count(), 20);
    }

    #[test]
    fn components_empty_and_cycles() {
        let mut p = proj("a", "app");
        assert_eq!(mermaid_components(&p), "");
        let ce = |f: &str, t: &str, w| ComponentEdge {
            from: f.into(),
            to: t.into(),
            weight: w,
        };
        p.architecture.components.edges = vec![ce("b", "a", 2), ce("a", "b", 1), ce("c", "a", 7)];
        p.architecture.components.cycles = vec![vec!["a".into(), "b".into()]];
        let expected = "flowchart LR\n  c_a[\"a\"]\n  c_b[\"b\"]\n  c_c[\"c\"]\n  c_b -->|2| c_a\n  c_a -->|1| c_b\n  c_c -->|7| c_a\n  style c_a stroke:#ef4444,stroke-width:2px\n  style c_b stroke:#ef4444,stroke-width:2px";
        assert_eq!(mermaid_components(&p), expected);
    }

    #[test]
    fn components_limit_45() {
        let mut p = proj("a", "app");
        p.architecture.components.edges = (0..60)
            .map(|i| ComponentEdge {
                from: format!("a{i}"),
                to: "z".into(),
                weight: 1,
            })
            .collect();
        assert_eq!(mermaid_components(&p).matches("-->").count(), 45);
    }

    #[test]
    fn inheritance_empty() {
        let mut p = proj("a", "app");
        p.classes = vec![class("A", &["Unknown", "A"])];
        assert_eq!(mermaid_inheritance(&p), "");
    }

    #[test]
    fn inheritance_collapses_and_orders_by_kids() {
        let mut p = proj("a", "app");
        p.classes = vec![class("I", &[]), class("J", &[]), class("K", &["J"])];
        for i in 0..8 {
            p.classes.push(class(&format!("Impl{i}"), &["I"]));
        }
        let s = mermaid_inheritance(&p);
        assert!(s.starts_with("classDiagram\n  I <|-- Impl0"));
        assert!(s.contains("  I <|-- Impl5\n  I : +2 more implementations\n  J <|-- K"));
        assert!(!s.contains("Impl6 "));
    }

    #[test]
    fn inheritance_stops_after_40() {
        let mut p = proj("a", "app");
        for i in 0..10 {
            p.classes.push(class(&format!("P{i}"), &[]));
        }
        for i in 0..10 {
            for j in 0..6 {
                p.classes
                    .push(class(&format!("K{i}_{j}"), &[&format!("P{i}")]));
            }
        }
        // groups of 6 → stops after the 7th group (42 >= 40)
        assert_eq!(mermaid_inheritance(&p).matches("<|--").count(), 42);
    }

    #[test]
    fn capitalize_works() {
        assert_eq!(capitalize("entry"), "Entry");
        assert_eq!(capitalize(""), "");
    }

    #[test]
    fn deterministic() {
        let ps = [proj("a", "app"), proj("b", "docs")];
        let es = [edge("a", "b", 2)];
        assert_eq!(mermaid_system(&ps, &es), mermaid_system(&ps, &es));
    }
}
