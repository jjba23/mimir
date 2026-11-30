//! End-to-end tests over small fixture projects. These need the complete pipeline (analysis, rendering, insights).
//! All runs pass `--offline` so they never touch the network or the user's cache.

use std::ffi::OsString;
use std::path::Path;

#[allow(clippy::unwrap_used, reason = "test helper")]
fn write(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, content).unwrap();
}

#[allow(clippy::unwrap_used, reason = "test helper")]
fn fixture() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    write(
        &src,
        "orders/README.md",
        "# Orders\n\nHandles customer orders. Talks to payments.\n",
    );
    write(
        &src,
        "orders/src/main/kotlin/com/acme/Order.kt",
        "package com.acme\n\n/** A customer order. */\ndata class Order(val id: String, val total: Int)\n",
    );
    write(
        &src,
        "payments/README.md",
        "# Payments\n\nCharges cards for orders.\n",
    );
    write(
        &src,
        "payments/src/main/kotlin/com/acme/Charge.kt",
        "package com.acme\n\ndata class Charge(val id: String)\n",
    );
    write(&src, ".hidden/ignored.txt", "x");
    t
}

#[allow(clippy::unwrap_used, reason = "test helper")]
fn run(args: &[&str]) -> u8 {
    work_atlas::cli::run(
        std::iter::once("work-atlas")
            .chain(std::iter::once("--offline"))
            .chain(args.iter().copied())
            .map(OsString::from),
    )
    .unwrap()
}

#[test]
fn full_run_writes_site_and_json() {
    let t = fixture();
    let (src, out, json) = (
        t.path().join("src"),
        t.path().join("out"),
        t.path().join("projects.json"),
    );
    let code = run(&[
        "--source",
        src.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--no-video",
        "-j",
        "2",
        "--dump-json",
        json.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    for f in [
        "index.html",
        "index.md",
        "system.html",
        "domain.html",
        "glossary.html",
        "architecture.html",
        "projects/orders.html",
        "projects/payments.html",
        "search-index.js",
        ".work-atlas",
    ] {
        assert!(out.join(f).exists(), "missing {f}");
    }
    assert!(!out.join("projects/.hidden.html").exists());
    let projects: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json).unwrap()).unwrap();
    assert_eq!(projects.as_array().unwrap().len(), 2);
}

#[test]
fn second_run_wipes_stale_pages() {
    let t = fixture();
    let (src, out) = (t.path().join("src"), t.path().join("out"));
    let args = [
        "--source",
        src.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--no-video",
    ];
    assert_eq!(run(&args), 0);
    std::fs::write(out.join("stale.html"), "x").unwrap();
    assert_eq!(run(&args), 0);
    assert!(!out.join("stale.html").exists());
}

#[test]
fn only_filter_limits_projects() {
    let t = fixture();
    let (src, out) = (t.path().join("src"), t.path().join("out"));
    let code = run(&[
        "--source",
        src.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--no-video",
        "--only",
        "orders",
    ]);
    assert_eq!(code, 0);
    assert!(out.join("projects/orders.html").exists());
    assert!(!out.join("projects/payments.html").exists());
}

#[test]
fn refuses_to_wipe_foreign_output_dir() {
    let t = fixture();
    let (src, out) = (t.path().join("src"), t.path().join("precious"));
    write(&out, "keep.txt", "x");
    let r = work_atlas::cli::run(
        [
            "work-atlas",
            "--source",
            src.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-video",
        ]
        .map(OsString::from),
    );
    assert!(r.is_err());
    assert!(out.join("keep.txt").exists());
}

#[test]
fn media_slides_for_fixture_project() {
    let t = fixture();
    let p = work_atlas::analyze::analyze_linked(
        &t.path().join("src/orders"),
        &["orders".to_string(), "payments".to_string()],
    );
    let slides = work_atlas::media::project_slides(&p);
    assert!((2..=4).contains(&slides.len()));
    assert!(slides[0].0.contains("<h1>orders</h1>"));
    let doc = work_atlas::media::slide_html(&slides[0].0);
    assert!(doc.contains("<h1>orders</h1>"));
}
