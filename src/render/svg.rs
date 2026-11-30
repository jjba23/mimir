//! SVG diagrams: language bar, circular system map, per-project relations graph.
//!
//! Marker ids (`a`, `arr-ego`) and the `class`/`data-*` attributes are relied upon by the page JavaScript.

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;
use std::fmt::Write;

use super::{KINDS, html_escape, kind_color, kind_label};
use crate::model::{Edge, Project};

/// Colours used for language segments, cycled.
pub const PALETTE: [&str; 10] = [
    "#6366f1", "#f59e0b", "#10b981", "#ef4444", "#06b6d4", "#a855f7", "#84cc16", "#f97316",
    "#64748b", "#ec4899",
];

const FONT: &str = "-apple-system,Helvetica,Arial,sans-serif";

/// Format an integer with thousands separators (Python `{:,}`).
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Stacked language-share bar as an SVG document.
#[must_use]
pub fn svg_language_bar(p: &Project) -> String {
    let langs: Vec<&(String, usize)> = p.languages.iter().filter(|(_, v)| *v > 0).take(8).collect();
    let total: usize = langs.iter().map(|(_, v)| *v).sum::<usize>().max(1);
    let w = 760.0_f64;
    let mut x = 0.0_f64;
    let mut bars = String::new();
    let mut legend = String::new();
    for (i, (k, v)) in langs.iter().map(|l| (&l.0, l.1)).enumerate() {
        let col = PALETTE.get(i % 10).copied().unwrap_or("#888");
        let seg = w * v as f64 / total as f64;
        let _ = write!(
            bars,
            r#"<rect x="{x:.1}" y="10" width="{seg:.1}" height="22" fill="{col}"/>"#
        );
        x += seg;
        let _ = write!(
            legend,
            r##"<g transform="translate({},{})"><rect width="12" height="12" fill="{col}" rx="2"/><text x="18" y="11" font-size="12" fill="#888">{} {:.0}% ({})</text></g>"##,
            (i % 4) * 190,
            58 + (i / 4) * 22,
            html_escape(k),
            100.0 * v as f64 / total as f64,
            thousands(v)
        );
    }
    let h = 64 + langs.len().div_ceil(4) * 22;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="760" height="{h}" font-family="{FONT}"><clipPath id="c"><rect y="10" width="760" height="22" rx="6"/></clipPath><g clip-path="url(#c)">{bars}</g>{legend}</svg>"#
    )
}

/// Circular system map as an SVG document (nodes carry `data-*` attributes used by the HTML filters).
#[must_use]
pub fn svg_system(projects: &[Project], edges: &[Edge]) -> String {
    const W: f64 = 1200.0;
    const H: f64 = 1000.0;
    let mut order: Vec<&Project> = projects.iter().collect();
    order.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
    let n = order.len().max(1) as f64;
    let (cx, cy, r) = (W / 2.0, H / 2.0, W.min(H) / 2.0 - 150.0);

    // (name, kind, x, y, angle) in display order; duplicate names overwrite in place like a dict.
    let mut nodes: Vec<(&str, &str, f64, f64, f64)> = Vec::with_capacity(order.len());
    let mut index: HashMap<&str, usize> = HashMap::with_capacity(order.len());
    for (i, p) in order.iter().enumerate() {
        let a = 2.0 * PI * i as f64 / n - PI / 2.0;
        let node = (
            p.name.as_str(),
            p.kind.as_str(),
            cx + r * a.cos(),
            cy + r * a.sin(),
            a,
        );
        if let Some(&j) = index.get(p.name.as_str()) {
            if let Some(slot) = nodes.get_mut(j) {
                *slot = node;
            }
        } else {
            index.insert(p.name.as_str(), nodes.len());
            nodes.push(node);
        }
    }

    let mut out = String::with_capacity(512 + nodes.len() * 380 + edges.len() * 300);
    let _ = writeln!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 1000" width="1200" height="1000" font-family="{FONT}">"#
    );
    out.push_str(
        "<defs><marker id=\"a\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto-start-reverse\"><path d=\"M0 0L10 5L0 10z\" fill=\"#94a3b8\"/></marker></defs>\n",
    );
    out.push_str("<rect width=\"1200\" height=\"1000\" fill=\"#0f172a\" rx=\"16\"/>\n");

    let maxw = edges.iter().map(|e| e.weight).max().unwrap_or(1) as f64;
    for e in edges {
        let (Some(&i), Some(&j)) = (index.get(e.from.as_str()), index.get(e.to.as_str())) else {
            continue;
        };
        let (Some(a), Some(b)) = (nodes.get(i), nodes.get(j)) else {
            continue;
        };
        let (x1, y1) = (a.2, a.3);
        let (x2, y2) = (b.2, b.3);
        let (dx, dy) = (x2 - x1, y2 - y1);
        let d = match dx.hypot(dy) {
            0.0 => 1.0,
            d => d,
        };
        let (x1, y1, x2, y2) = (
            x1 + dx / d * 14.0,
            y1 + dy / d * 14.0,
            x2 - dx / d * 18.0,
            y2 - dy / d * 18.0,
        );
        let wt = e.weight as f64;
        let _ = writeln!(
            out,
            r##"<path class="edge" data-from="{}" data-to="{}" data-w="{}" d="M{x1:.0} {y1:.0} Q{cx:.0} {cy:.0} {x2:.0} {y2:.0}" fill="none" stroke="#94a3b8" stroke-opacity="{:.2}" stroke-width="{:.1}" marker-end="url(#a)"/>"##,
            html_escape(&e.from),
            html_escape(&e.to),
            e.weight,
            0.25 + 0.6 * wt / maxw,
            1.0 + 2.0 * wt / maxw
        );
    }
    for &(name, kind, x, y, a) in &nodes {
        let start = a.cos() >= 0.0;
        let (anchor, tx) = if start {
            ("start", x + 20.0)
        } else {
            ("end", x - 20.0)
        };
        let nm = html_escape(name);
        let _ = writeln!(
            out,
            r##"<a href="projects/{nm}.html"><g class="node" data-name="{nm}" data-kind="{kind}" style="cursor:pointer"><circle cx="{x:.0}" cy="{y:.0}" r="11" fill="{}" stroke="#fff" stroke-width="1.5"/><text x="{tx:.0}" y="{:.0}" text-anchor="{anchor}" font-size="13" fill="#e2e8f0">{nm}</text></g></a>"##,
            kind_color(kind),
            y + 4.0
        );
    }
    for (i, k) in KINDS.iter().enumerate() {
        let _ = writeln!(
            out,
            r##"<circle cx="30" cy="{}" r="6" fill="{}"/><text x="44" y="{}" font-size="12" fill="#cbd5e1">{}</text>"##,
            30 + i * 22,
            kind_color(k),
            34 + i * 22,
            kind_label(k)
        );
    }
    out.push_str("</svg>");
    out
}

/// Neighbourhood graph of one project (referenced-by left, references right); empty string when it has no relations.
/// `kinds` maps project name → kind for node colours.
#[must_use]
pub fn svg_ego(p: &Project, edges: &[Edge], kinds: &BTreeMap<String, String>) -> String {
    const LIMIT: usize = 12;
    const W: usize = 900;
    let top = |pick: &dyn Fn(&Edge) -> bool| -> Vec<&Edge> {
        let mut v: Vec<&Edge> = edges.iter().filter(|e| pick(e)).collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.weight));
        v.truncate(LIMIT);
        v
    };
    let outs = top(&|e| e.from == p.name);
    let ins = top(&|e| e.to == p.name);
    if outs.is_empty() && ins.is_empty() {
        return String::new();
    }
    let rows = outs.len().max(ins.len()).max(1);
    let h = 50 + rows * 34;
    // Python computes these as floats, so integral values print with ".0" (`{:?}`).
    let cy = h as f64 / 2.0;

    let mut out = String::with_capacity(1024 + (outs.len() + ins.len()) * 520);
    let _ = writeln!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {h}" width="{W}" height="{h}" font-family="{FONT}">"#
    );
    out.push_str("<defs><marker id=\"arr-ego\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto\"><path d=\"M0 0L10 5L0 10z\" fill=\"#94a3b8\"/></marker></defs>\n");
    let _ = writeln!(
        out,
        r##"<rect width="{W}" height="{h}" fill="#0f172a" rx="14"/>"##
    );
    let _ = writeln!(
        out,
        r##"<text x="20" y="22" font-size="12" fill="#94a3b8">referenced by</text><text x="{}" y="22" font-size="12" fill="#94a3b8" text-anchor="end">mentions / depends on</text>"##,
        W - 20
    );

    let mut column = |items: &[&Edge], x: usize, left: bool| {
        for (i, e) in items.iter().enumerate() {
            let other = if left { &e.from } else { &e.to };
            let y = 50 + i * 34 + (rows - items.len()) * 17;
            let (x1, x2) = if left { (x + 230, 350) } else { (550, x) };
            let mid = (x1 + x2) as f64 / 2.0;
            let marker = if left {
                ""
            } else {
                r#" marker-end="url(#arr-ego)""#
            };
            let _ = writeln!(
                out,
                r##"<path d="M{x1} {y} C{mid:?} {y} {mid:?} {cy:?} {x2} {cy:?}" fill="none" stroke="#94a3b8" stroke-opacity=".6" stroke-width="{:.1}"{marker}/>"##,
                1.0 + e.weight.min(8) as f64 / 3.0
            );
            let c = kind_color(kinds.get(other.as_str()).map_or("other", String::as_str));
            let short: String = other.chars().take(34).collect();
            let _ = writeln!(
                out,
                r##"<a href="{}.html"><rect x="{x}" y="{}" width="230" height="26" rx="6" fill="{c}33" stroke="{c}"/><text x="{}" y="{}" font-size="12" fill="#e2e8f0" text-anchor="middle">{} ×{}</text></a>"##,
                html_escape(other),
                y - 13,
                x + 115,
                y + 4,
                html_escape(&short),
                e.weight
            );
        }
    };
    column(&ins, 20, true);
    column(&outs, W - 250, false);

    let name: String = p.name.chars().take(28).collect();
    let _ = writeln!(
        out,
        r##"<rect x="350" y="{:?}" width="200" height="40" rx="10" fill="{}" stroke="#fff"/><text x="450" y="{:?}" font-size="13" font-weight="700" fill="#fff" text-anchor="middle">{}</text>"##,
        cy - 20.0,
        kind_color(&p.kind),
        cy + 5.0,
        html_escape(&name)
    );
    out.push_str("</svg>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn rounding_half_even_matches_python() {
        assert_eq!(format!("{:.0}", 0.5), "0");
        assert_eq!(format!("{:.0}", 1.5), "2");
        assert_eq!(format!("{:.0}", 2.5), "2");
        assert_eq!(format!("{:.1}", 0.25), "0.2");
        assert_eq!(format!("{:.2}", 0.125), "0.12");
    }

    #[test]
    fn thousands_separator() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn language_bar_empty() {
        let s = svg_language_bar(&proj("a", "app"));
        assert!(s.contains(r#"height="64""#));
        assert!(s.ends_with("</g></svg>") || s.ends_with("</svg>"));
    }

    #[test]
    fn language_bar_single_and_percentages() {
        let mut p = proj("a", "app");
        p.languages = vec![("Rust".into(), 1234)];
        let s = svg_language_bar(&p);
        assert!(s.contains(r##"width="760.0" height="22" fill="#6366f1""##));
        assert!(s.contains("Rust 100% (1,234)"));
        assert!(s.contains(r#"height="86""#));
    }

    #[test]
    fn language_bar_limits_to_eight_and_skips_zero() {
        let mut p = proj("a", "app");
        p.languages = (0..12)
            .map(|i| (format!("L{i}"), if i == 1 { 0 } else { 10 }))
            .collect();
        let s = svg_language_bar(&p);
        assert!(!s.contains("L1 "));
        assert!(s.contains("L8 "));
        assert!(!s.contains("L9 "));
        assert_eq!(s.matches("<rect x=").count(), 8);
    }

    #[test]
    fn language_bar_escapes_names() {
        let mut p = proj("a", "app");
        p.languages = vec![("C<&>'\"".into(), 5)];
        assert!(svg_language_bar(&p).contains("C&lt;&amp;&gt;&#x27;&quot;"));
    }

    #[test]
    fn system_empty() {
        let s = svg_system(&[], &[]);
        assert!(s.starts_with("<svg"));
        assert!(s.ends_with("</svg>"));
        assert!(!s.contains("class=\"node\""));
        assert!(s.contains("Application / service"));
    }

    #[test]
    fn system_single_node() {
        let s = svg_system(&[proj("solo", "app")], &[]);
        assert!(s.contains(
            r#"<a href="projects/solo.html"><g class="node" data-name="solo" data-kind="app""#
        ));
        // angle -pi/2: top of circle, cos >= 0 → start anchor
        assert!(s.contains(r#"cx="600" cy="150""#));
        assert!(s.contains(r#"text-anchor="start""#));
    }

    #[test]
    fn system_edges_attributes_and_skips_unknown() {
        let ps = [proj("a", "app"), proj("b", "infra")];
        let es = [edge("a", "b", 4), edge("a", "zzz", 9)];
        let s = svg_system(&ps, &es);
        assert_eq!(s.matches("class=\"edge\"").count(), 1);
        assert!(s.contains(r#"data-from="a" data-to="b" data-w="4""#));
        // maxw counts skipped edges too (9): 0.25 + 0.6*4/9
        assert!(s.contains(r#"stroke-opacity="0.52""#));
        assert!(s.contains(r#"marker-end="url(#a)""#));
        assert!(s.contains(r#"<marker id="a""#));
    }

    #[test]
    fn system_escapes_names() {
        let s = svg_system(&[proj("a\"<&>'", "docs")], &[]);
        assert!(s.contains("a&quot;&lt;&amp;&gt;&#x27;"));
        assert!(!s.contains("a\"<"));
    }

    #[test]
    fn system_deterministic_and_sorted_by_kind_then_name() {
        let ps = [proj("z", "app"), proj("m", "app"), proj("b", "docs")];
        let a = svg_system(&ps, &[]);
        let b = svg_system(&ps, &[]);
        assert_eq!(a, b);
        assert!(a.find("data-name=\"m\"") < a.find("data-name=\"z\""));
        assert!(a.find("data-name=\"z\"") < a.find("data-name=\"b\""));
    }

    #[test]
    fn system_unknown_kind_uses_other_colour() {
        let s = svg_system(&[proj("a", "weird")], &[]);
        assert!(s.contains(r##"fill="#64748b" stroke="#fff""##));
    }

    #[test]
    fn ego_empty_when_no_relations() {
        let p = proj("a", "app");
        assert_eq!(svg_ego(&p, &[edge("x", "y", 1)], &BTreeMap::new()), "");
    }

    #[test]
    fn ego_basic_layout_and_float_formatting() {
        let p = proj("a", "app");
        let s = svg_ego(
            &p,
            &[edge("a", "b", 3), edge("c", "a", 1)],
            &BTreeMap::new(),
        );
        assert!(s.contains(r#"viewBox="0 0 900 84""#));
        assert!(s.contains("C300.0 50 300.0 42.0 350 42.0"));
        assert!(s.contains(r#"<rect x="350" y="22.0""#));
        assert!(s.contains(r#"y="47.0""#));
        assert!(s.contains("b ×3"));
        assert!(s.contains(r#"marker-end="url(#arr-ego)""#));
        assert_eq!(s.matches("marker-end").count(), 1);
    }

    #[test]
    fn ego_limits_to_twelve_heaviest() {
        let p = proj("a", "app");
        let es: Vec<Edge> = (0..20)
            .map(|i| edge("a", &format!("n{i}"), i + 1))
            .collect();
        let s = svg_ego(&p, &es, &BTreeMap::new());
        assert_eq!(s.matches(".html\"><rect").count(), 12);
        assert!(s.contains("n19 ×20"));
        assert!(!s.contains("n7 ×"));
    }

    #[test]
    fn ego_truncates_long_names_and_escapes() {
        let long = "<".repeat(40);
        let p = proj(&"é".repeat(40), "app");
        let s = svg_ego(&p, &[edge(&p.name, &long, 2)], &BTreeMap::new());
        assert!(s.contains(&format!("{} ×2", "&lt;".repeat(34))));
        assert!(s.contains(&"é".repeat(28)));
        assert!(!s.contains(&"é".repeat(29)));
    }

    #[test]
    fn ego_colours_from_kinds_and_stroke_cap() {
        let p = proj("a", "tooling");
        let mut kinds = BTreeMap::new();
        kinds.insert("b".to_string(), "infra".to_string());
        let s = svg_ego(&p, &[edge("a", "b", 100)], &kinds);
        assert!(s.contains(r##"fill="#f59e0b33" stroke="#f59e0b""##));
        assert!(s.contains(r#"stroke-width="3.7""#));
        assert!(s.contains(r##"fill="#06b6d4" stroke="#fff""##));
    }
}
