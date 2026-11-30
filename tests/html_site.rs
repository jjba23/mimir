//! Integration tests for the HTML half: markdown → page shell → files on disk (no analysis stage needed).

use work_atlas::html::{markdown_to_html, nav_html, write_site_opts};
use work_atlas::model::{Page, Project, Site};

/// Hermetic `write_site`: offline mode (no download; same effect as `WORK_ATLAS_OFFLINE=1`).
fn write_site(
    out: &std::path::Path,
    site: &Site,
    projects: &[Project],
    jobs: usize,
) -> anyhow::Result<()> {
    write_site_opts(out, site, projects, jobs, true)
}

fn project(name: &str, kind: &str) -> Project {
    Project {
        name: name.into(),
        kind: kind.into(),
        ..Project::default()
    }
}

#[test]
fn full_page_has_toc_anchors_mermaid_and_nav() {
    let dir = tempfile::tempdir().unwrap();
    let md = "# Title\n\n## One\n\n## Two\n\n## Three\n\n```mermaid\ngraph LR\n  A-->B\n```\n\n[other](projects/p.md#x)\n";
    let site = Site {
        pages: vec![Page {
            rel: "index.md".into(),
            md: md.into(),
            title: "Home & more".into(),
        }],
        ..Site::default()
    };
    write_site(dir.path(), &site, &[project("p", "app")], 4).unwrap();
    let html = std::fs::read_to_string(dir.path().join("index.html")).unwrap();
    assert!(html.contains("<title>Home &amp; more · Work Atlas</title>"));
    for id in ["one", "two", "three"] {
        assert!(html.contains(&format!("<h2 id=\"{id}\">")), "{id}");
    }
    assert!(html.contains("<pre class=\"mermaid\">graph LR\n  A--&gt;B\n</pre>"));
    assert!(html.contains("href=\"projects/p.html#x\""));
    assert!(html.contains("<script src=\"search-index.js\">"));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("index.md")).unwrap(),
        md
    );
    assert!(dir.path().join("search-index.js").exists());
}

#[test]
fn many_pages_in_parallel_each_marks_its_own_nav_link() {
    let dir = tempfile::tempdir().unwrap();
    let projects: Vec<Project> = (0..40)
        .map(|i| project(&format!("proj{i:02}"), "app"))
        .collect();
    let pages = projects
        .iter()
        .map(|p| Page {
            rel: format!("projects/{}.md", p.name),
            md: format!("# {}\n", p.name),
            title: p.name.clone(),
        })
        .collect();
    write_site(
        dir.path(),
        &Site {
            pages,
            ..Site::default()
        },
        &projects,
        8,
    )
    .unwrap();
    for p in &projects {
        let html =
            std::fs::read_to_string(dir.path().join(format!("projects/{}.html", p.name))).unwrap();
        assert_eq!(html.matches("class=\"on\"").count(), 1, "{}", p.name);
        assert!(html.contains(&format!(
            "<a class=\"on\" href=\"../projects/{}.html\">",
            p.name
        )));
    }
}

#[test]
fn search_index_keeps_unicode_and_is_valid_json() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site {
        search: vec![[
            "term".into(),
            "Käse \"quoted\"".into(),
            "日本語\\n".into(),
            "domain.html".into(),
        ]],
        ..Site::default()
    };
    write_site(dir.path(), &site, &[], 1).unwrap();
    let js = std::fs::read_to_string(dir.path().join("search-index.js")).unwrap();
    assert!(js.contains("Käse") && js.contains("日本語"));
    let json = js
        .strip_prefix("window.ATLAS_INDEX=")
        .unwrap()
        .strip_suffix(';')
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(v[0][1], "Käse \"quoted\"");
}

#[test]
fn nav_lists_kinds_in_order() {
    let ps = [
        project("t", "test"),
        project("a", "app"),
        project("o", "weird"),
    ];
    let nav = nav_html(&ps, "", "");
    assert!(nav.find("Application / service").unwrap() < nav.find("Test automation").unwrap());
    assert!(
        !nav.contains(">o<"),
        "unknown kinds are not listed (same as the Python version)"
    );
}

#[test]
fn raw_svg_block_survives_conversion() {
    let h = markdown_to_html(
        "<svg><g class=\"node\" data-name=\"a\"><a href=\"projects/a.html\"><text>a</text></a></g></svg>\n",
    );
    assert!(h.contains(
        "<g class=\"node\" data-name=\"a\"><a href=\"projects/a.html\"><text>a</text></a></g>"
    ));
}
