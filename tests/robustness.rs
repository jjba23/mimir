//! Robustness: no extractor may panic on hostile input (unbalanced forms, odd Unicode, binary-ish text, huge lines).
//!
//! Inputs are built from a deterministic pseudo-random mix of syntax fragments so failures are reproducible
//! (the failing seed is part of the assertion message).

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};

use work_atlas::{deep, html, lisp, textutil};

/// Tiny xorshift generator: deterministic, dependency-free.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n as u64)).unwrap_or(0)
    }
}

const FRAGMENTS: &[&str] = &[
    "(",
    ")",
    "((",
    "))",
    "[",
    "]",
    "\"",
    "\\",
    "\\\"",
    ";",
    ";; comment\n",
    "#\\(",
    "#:export ",
    "#:use-module ",
    "(define ",
    "(define-module (a b)\n",
    "(define-public (f x) \"doc\" x)",
    "(defun f (a) \"Doc.\" (interactive) a)",
    "(defvar v 1 \"doc\")",
    "(provide 'x)",
    "(require 'y)",
    "(cl-defstruct (s (:copier nil)) a (b 1))",
    "(define-record-type <r> (mk a) r? (a ra))",
    "(use-modules (ice-9 format) (srfi srfi-1))",
    "<dependency><groupId>g</groupId><artifactId>a</artifactId><version>${v}</version></dependency>",
    "<properties>",
    "</properties>",
    "<parent>",
    "{\"dependencies\": {\"a\": \"1\"}}",
    "{",
    "}",
    "implementation(\"g:a:1\")",
    "id(\"p\") version \"1\"",
    "FROM image:1\n",
    "EXPOSE 80\n",
    "on:\n  push:\n",
    "jobs:\n  build:\n",
    "uses: org/repo/.github/workflows/w.yml@v1\n",
    "kind: Deployment\n",
    "apiVersion: v1\n",
    "resource \"aws_s3_bucket\" \"b\" {}\n",
    "# Heading\n",
    "* TODO Task\n",
    "#+title: T\n",
    "#+begin_src x\n",
    "#+end_src\n",
    "- **Term**: a definition here\n",
    "Application Programming Interface (API)",
    "API (Application Programming Interface)",
    "https://host.example.com/path ",
    "${ENV_VAR}",
    "getenv(\"HOME\")",
    "@Value(\"${a.b}\")",
    "/** doc */\n@Service\nclass A",
    "é",
    "日本語",
    "😀",
    "\u{0}",
    "\r\n",
    "\t",
    "   ",
    "\n",
    "0.1.2",
    "## 1.2.3",
    "```mermaid\n",
    "```\n",
    "| a | b |\n|---|---|\n| 1 | 2 |\n",
    "[x](y.md)",
    "<svg>",
    "<!--",
    "-->",
    "&",
    "<",
    ">",
];

fn random_text(rng: &mut Rng) -> String {
    let n = 1 + rng.below(60);
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(
            FRAGMENTS
                .get(rng.below(FRAGMENTS.len()))
                .copied()
                .unwrap_or_default(),
        );
    }
    s
}

fn run_all(text: &str) {
    let texts = vec![
        (String::from("README.md"), text.to_string()),
        (String::from("adr/0001.md"), text.to_string()),
    ];
    let _ = lisp::scheme_file("a.scm", text);
    let _ = lisp::elisp_file("a.el", text);
    let _ = lisp::org_summary(text);
    let _ = lisp::release_headings(text);
    for name in [
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "package.json",
        "requirements.txt",
        "manifest.scm",
        "elpaca-lock.eld",
        "flake.nix",
        "channels.scm",
    ] {
        let _ = deep::parse_deps(name, text);
    }
    let _ = deep::external_systems(&[text.to_string()], &texts);
    let _ = deep::outbound_hosts(&texts, 15);
    let _ = deep::env_and_config(&texts);
    let _ = deep::glossary_terms(&texts);
    let _ = deep::keyword_counts(&texts, 80);
    let _ = deep::decisions(&texts);
    let wf = vec![
        (String::from(".github/workflows/ci.yml"), text.to_string()),
        (String::from("Dockerfile"), text.to_string()),
        (String::from("Chart.yaml"), text.to_string()),
        (String::from("main.tf"), text.to_string()),
        (String::from("k8s/x.yaml"), text.to_string()),
    ];
    let _ = deep::runtime_info(&wf);
    let _ = html::markdown_to_html(text);
    for pos in [0, 1, text.len() / 2, text.len(), text.len() + 5] {
        let _ = textutil::kdoc_before(text, pos);
        let _ = textutil::line_of(text, pos);
    }
    let _ = textutil::first_sentence(text);
    let _ = deep::tarjan(&std::collections::BTreeMap::<String, BTreeSet<String>>::new());
}

#[test]
fn extractors_never_panic_on_random_fragments() {
    for seed in 1..=10_000u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let text = random_text(&mut rng);
        let result = catch_unwind(AssertUnwindSafe(|| run_all(&text)));
        assert!(result.is_ok(), "panic for seed {seed} on input {text:?}");
    }
}

#[test]
fn extractors_never_panic_on_degenerate_inputs() {
    let long = "(".repeat(50_000);
    let deep_close = ")".repeat(50_000);
    let wide = "é".repeat(40_000);
    for text in [
        "",
        " ",
        "\n",
        "(",
        ")",
        "\"",
        "\\",
        "#\\",
        "(define",
        "(define-module",
        "(defun",
        "<dependency>",
        "{",
        &long,
        &deep_close,
        &wide,
    ] {
        let result = catch_unwind(AssertUnwindSafe(|| run_all(text)));
        assert!(
            result.is_ok(),
            "panic on degenerate input of {} bytes: {:?}",
            text.len(),
            text.chars().take(20).collect::<String>()
        );
    }
}

#[test]
fn multibyte_positions_do_not_panic() {
    let text = "/** é日本 */ class A é";
    for pos in 0..=text.len() + 2 {
        let _ = textutil::kdoc_before(text, pos);
        let _ = textutil::line_of(text, pos);
    }
}
