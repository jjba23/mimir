//! Heuristic extractors for Scheme (Guile), Emacs Lisp and Org documents (regex + paren matching, never evaluates code).
//! Port of `workatlas/lisp.py`.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::model::{ClassInfo, LispFile, Module, OrgMeta, Symbol};
use crate::textutil::{self, bump, prefix, re, squash};

/// Longest s-expression (in bytes) that is scanned.
const MAX_FORM: usize = 30_000;

static SCM_DEF: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r#"(?m)^\((define-public|define\*-public|define\*|define-syntax-rule|define-syntax|define-method|define-generic|"#,
        r#"define-record-type|define-class|define-inline|define-once|define-values|define)\s+\(?([^\s()"']+)"#
    ))
});
static EL_DEF: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r#"(?m)^\((defun|defmacro|cl-defun|cl-defmacro|cl-defgeneric|cl-defmethod|defsubst|define-inline|defcustom|defvar|defconst|defgroup|"#,
        r#"defface|define-minor-mode|define-derived-mode|define-globalized-minor-mode|cl-defstruct)\s+\(?([^\s()"']+)"#
    ))
});
static NAME_CHARS: LazyLock<Regex> = LazyLock::new(|| re(r#"[^\s()"';]+"#));

// ------------------------------------------------------------------ s-expression scanning

/// Largest char boundary `<= i` (clamped to the string length).
fn floor_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Slice `s[a..b]` that never panics: both ends are clamped and moved down to char boundaries.
fn sub(s: &str, a: usize, b: usize) -> &str {
    let b = floor_boundary(s, b);
    let a = floor_boundary(s, a.min(b));
    &s[a..b]
}

/// Whitespace as understood by Python's `str.isspace` for ASCII bytes.
fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | 0x1c..=0x1f)
}

/// Byte `i` of `b`, or `0` when out of range (never matches a syntax character).
fn at(b: &[u8], i: usize) -> u8 {
    b.get(i).copied().unwrap_or(0)
}

/// Index just past the s-expression that begins at `text[start]` (`(` or `[`); skips strings, `;` comments and `#\x`
/// character literals. Returns the scan limit when the form is unbalanced.
#[must_use]
pub fn form_end(text: &str, start: usize, limit: usize) -> usize {
    let b = text.as_bytes();
    let n = b.len().min(start.saturating_add(limit));
    let (mut depth, mut i) = (0i32, start);
    while i < n {
        let c = at(b, i);
        if c == b'\\' {
            i += 2;
            continue;
        }
        if c == b'#' && b.get(i + 1) == Some(&b'\\') {
            i += 3;
            continue;
        }
        match c {
            b'"' => {
                i += 1;
                while i < n && at(b, i) != b'"' {
                    i += if at(b, i) == b'\\' { 2 } else { 1 };
                }
            }
            b';' => {
                while i < n && at(b, i) != b'\n' {
                    i += 1;
                }
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    floor_boundary(text, n)
}

/// The whole form starting at byte `start`.
fn form_at(text: &str, start: usize) -> &str {
    sub(text, start, form_end(text, start, MAX_FORM))
}

/// Depth-1 items of a form: atoms, strings and nested s-expressions (as text).
#[must_use]
pub fn toplevel(form: &str) -> Vec<&str> {
    let b = form.as_bytes();
    let n = b.len().saturating_sub(1);
    let mut items = Vec::new();
    let mut i = 1;
    while i < n {
        let c = at(b, i);
        if is_space(c) {
            i += 1;
        } else if c == b';' {
            while i < n && at(b, i) != b'\n' {
                i += 1;
            }
        } else if c == b'(' || c == b'[' {
            let e = form_end(form, i, MAX_FORM);
            items.push(sub(form, i, e));
            i = e;
        } else if c == b'"' {
            let mut j = i + 1;
            while j < n && at(b, j) != b'"' {
                j += if at(b, j) == b'\\' { 2 } else { 1 };
            }
            items.push(sub(form, i, j + 1));
            i = j + 1;
        } else if matches!(c, b'\'' | b'`' | b',' | b'#')
            && matches!(b.get(i + 1), Some(b'(' | b'['))
        {
            let e = form_end(form, i + 1, MAX_FORM);
            items.push(sub(form, i, e));
            i = e;
        } else {
            let mut j = i;
            while j < n && !is_space(at(b, j)) && at(b, j) != b'(' && at(b, j) != b')' {
                j += 1;
            }
            items.push(sub(form, i, j));
            i = j.max(i + 1);
        }
    }
    items
}

/// Content of a Lisp string literal with `\x` escapes resolved (other text is returned unchanged).
fn unquote(s: &str) -> String {
    if !(s.starts_with('"') && s.ends_with('"')) {
        return s.to_string();
    }
    let inner = s.get(1..s.len().saturating_sub(1)).unwrap_or("");
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('\\', Some(&next)) if next != '\n' => {
                out.push(next);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

/// First sentence, at most 240 characters.
fn first_sentence(s: &str) -> String {
    prefix(&textutil::first_sentence(s), 240)
}

/// Whether a comment line is boilerplate (licence header, separators, section names).
fn is_comment_noise(s: &str) -> bool {
    if ["SPDX", "Copyright", "This file", "This program"]
        .iter()
        .any(|p| s.starts_with(p))
    {
        return true;
    }
    if !s.is_empty() && s.chars().all(|c| matches!(c, '-' | '=' | '~' | '*')) {
        return true;
    }
    let word = s.strip_suffix(':').unwrap_or(s);
    matches!(word, "Code" | "Commentary" | "Header" | "Test" | "Tests")
}

/// First sentence of the contiguous `;` comment lines directly above byte offset `pos`.
fn comment_before(text: &str, pos: usize) -> String {
    let head = text[..floor_boundary(text, pos)].trim_end_matches('\n');
    let mut out: Vec<&str> = Vec::new();
    for line in head.rsplit('\n') {
        let s = line.trim();
        if !s.starts_with(';') {
            break;
        }
        let s = s.trim_start_matches(';').trim();
        if is_comment_noise(s) {
            continue;
        }
        out.push(match s.strip_prefix("Commentary:") {
            Some(rest) => rest.trim_start(),
            None => s,
        });
    }
    out.reverse();
    first_sentence(&out.join(" "))
}

// ------------------------------------------------------------------ Scheme

/// Export names declared by `#:export` / `#:re-export` sections of one `define-module` form.
fn module_exports(form: &str, out: &mut BTreeSet<String>) {
    static SECTION: LazyLock<Regex> = LazyLock::new(|| re(r"#:(?:export|re-export)\s*\("));
    let b = form.as_bytes();
    let mut at = 0;
    while let Some(m) = SECTION.find_at(form, at) {
        let open = m.end() - 1;
        let Some(close) = export_close(form, open) else {
            at = m.end();
            continue;
        };
        let list = form[open..=close].trim_matches(['(', ')']);
        out.extend(NAME_CHARS.find_iter(list).map(|n| n.as_str().to_string()));
        at = close + 1;
        if at >= b.len() {
            break;
        }
    }
}

/// Position of the `)` closing an export list that starts at `open`: the shortest `(...)` without `#` that is
/// followed by another `#:` keyword or by the final `)` of the form.
fn export_close(form: &str, open: usize) -> Option<usize> {
    let b = form.as_bytes();
    for q in open + 1..b.len() {
        match at(b, q) {
            b'#' => return None,
            b')' => {
                let rest = form.get(q + 1..).unwrap_or("").trim_start();
                if rest.starts_with("#:") || rest == ")" || rest == ")\n" {
                    return Some(q);
                }
            }
            _ => {}
        }
    }
    None
}

/// Record an imported module name (key: first two segments).
fn add_import(res: &mut LispFile, name: &str) {
    let key = name
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ");
    bump(&mut res.imports, &key, 1);
    res.import_names.push(name.to_string());
}

/// `define-module` forms: module list, exports, `#:use-module` imports.
fn scheme_modules(rel: &str, text: &str, res: &mut LispFile, exports: &mut BTreeSet<String>) {
    static MODULE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\(define-module\s+"));
    static USE: LazyLock<Regex> = LazyLock::new(|| re(r"#:use-module\s+\(?\s*(\([^()]+\))"));
    for mm in MODULE.find_iter(text) {
        let form = form_at(text, mm.start());
        let items = toplevel(form);
        let name = items
            .get(1)
            .map_or(rel, |s| s.trim_matches(['(', ')']))
            .to_string();
        res.own.push(name.clone());
        module_exports(form, exports);
        for u in USE.captures_iter(form) {
            add_import(res, &squash(u[1].trim_matches(['(', ')'])));
        }
        res.modules.push(Module {
            name,
            path: rel.to_string(),
            doc: comment_before(text, mm.start()),
            exports: 0,
        });
    }
}

/// Plain `(use-modules (a b) (c d))` forms.
fn scheme_use_modules(text: &str, res: &mut LispFile) {
    static USE_MODULES: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\(use-modules\s"));
    static ITEM: LazyLock<Regex> = LazyLock::new(|| re(r"\(([\w\-/ .!?*<>=]+)\)"));
    for um in USE_MODULES.find_iter(text) {
        let form = form_at(text, um.start());
        for u in ITEM.captures_iter(form.get(12..).unwrap_or("")) {
            add_import(res, &squash(&u[1]));
        }
    }
}

/// Fields of a `define-record-type` form (`items[4..]` are the field specs).
fn record_fields(items: &[&str]) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    for spec in items.iter().skip(4).filter(|s| s.starts_with('(')) {
        let parts = toplevel(spec);
        if let Some(first) = parts.first() {
            fields.push((
                first.to_string(),
                parts.iter().skip(1).copied().collect::<Vec<_>>().join(" "),
            ));
        }
    }
    fields.truncate(14);
    fields
}

/// Extract modules, definitions, records, imports and tests from one Scheme file.
pub fn scheme_file(rel: &str, text: &str) -> LispFile {
    static TESTS: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?m)^\s*\((?:test-assert|test-equal|test-eqv|test-eq|test-approximate|test-error|test-group|test-begin)\b",
        )
    });
    let mut res = LispFile::default();
    let mut exports = BTreeSet::new();
    scheme_modules(rel, text, &mut res, &mut exports);
    scheme_use_modules(text, &mut res);
    for m in SCM_DEF.captures_iter(text) {
        let (Some(whole), Some(kw), Some(name)) = (m.get(0), m.get(1), m.get(2)) else {
            continue;
        };
        let (kw, name) = (kw.as_str(), name.as_str());
        let form = form_at(text, whole.start());
        let items = toplevel(form);
        if kw == "define-record-type" {
            res.records.push(ClassInfo {
                name: name.trim_matches(['<', '>']).to_string(),
                kind: "record".into(),
                path: rel.to_string(),
                doc: comment_before(text, whole.start()),
                layer: "entity".into(),
                fields: record_fields(&items),
                ..ClassInfo::default()
            });
            continue;
        }
        let mut doc = String::new();
        if let (true, Some(sig), Some(d)) = (items.len() > 3, items.get(1), items.get(2))
            && sig.starts_with('(')
            && d.starts_with('"')
        {
            doc = first_sentence(&unquote(d));
        }
        if doc.is_empty() {
            doc = comment_before(text, whole.start());
        }
        let sig = items
            .get(1)
            .filter(|s| s.starts_with('('))
            .copied()
            .unwrap_or(name);
        res.symbols.push(Symbol {
            name: name.to_string(),
            kind: kw.replace("-public", "").replace("define", "def"),
            sig: prefix(&squash(sig), 100),
            doc,
            path: rel.to_string(),
            public: kw.ends_with("-public") || exports.contains(name),
            command: false,
        });
    }
    for module in &mut res.modules {
        module.exports = exports.len();
    }
    res.tests = TESTS.find_iter(text).count();
    res
}

// ------------------------------------------------------------------ Emacs Lisp

/// Documentation string of an Emacs Lisp definition form (`items` as returned by [`toplevel`]).
fn elisp_doc(kw: &str, items: &[&str]) -> String {
    let strs: Vec<String> = items
        .iter()
        .skip(2)
        .filter(|i| i.starts_with('"'))
        .map(|i| unquote(i))
        .collect();
    let function_like = ["defun", "defmacro", "cl-def", "defsubst", "define-"]
        .iter()
        .any(|p| kw.starts_with(p));
    let chosen = if function_like {
        strs.first().filter(|_| items.len() > 3)
    } else if strs.len() > 1 || (!strs.is_empty() && items.len() > 3) {
        strs.last()
    } else {
        None
    };
    chosen.cloned().unwrap_or_default()
}

/// Slot names of a `cl-defstruct` form.
fn struct_fields(items: &[&str]) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = items
        .iter()
        .skip(2)
        .filter(|i| !i.starts_with(['"', ':', '(']) || (i.starts_with('(') && !i.starts_with("(:")))
        .map(|i| {
            let name = if i.starts_with('(') {
                toplevel(i).first().copied().unwrap_or("")
            } else {
                i
            };
            (name.to_string(), String::new())
        })
        .collect();
    fields.truncate(14);
    fields
}

/// Extract modules, definitions, structs, requires, hooks and tests from one Emacs Lisp file.
pub fn elisp_file(rel: &str, text: &str) -> LispFile {
    static HEADER: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)\A\s*;;;\s*(\S+\.el)\s*---\s*(.*?)(?:\s+-\*-.*)?$"));
    static PROVIDE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\(provide\s+'([^\s)]+)"));
    static REQUIRE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^\s*\((?:require|use-package)\s+'?([\w\-+/.]+)"));
    static HOOKS: LazyLock<Regex> = LazyLock::new(|| re(r"\((?:add-hook|advice-add)\b"));
    static INTERACTIVE: LazyLock<Regex> = LazyLock::new(|| re(r"\(interactive\b"));
    static TESTS: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\(ert-deftest\b"));
    let mut res = LispFile::default();
    let feats: Vec<&str> = PROVIDE
        .captures_iter(text)
        .filter_map(|c| c.get(1))
        .map(|m| m.as_str())
        .collect();
    let base = rel.rsplit('/').next().unwrap_or(rel);
    res.own = if feats.is_empty() {
        let keep = base.chars().count().saturating_sub(3);
        vec![base.chars().take(keep).collect()]
    } else {
        feats.iter().map(std::string::ToString::to_string).collect()
    };
    let doc = HEADER
        .captures(text)
        .and_then(|c| c.get(2))
        .map_or("", |m| m.as_str().trim());
    res.modules.push(Module {
        name: feats.first().copied().unwrap_or(base).to_string(),
        path: rel.to_string(),
        doc: doc.to_string(),
        exports: 0,
    });
    for r in REQUIRE.captures_iter(text) {
        bump(&mut res.imports, &r[1], 1);
        res.import_names.push(r[1].to_string());
    }
    res.hooks = HOOKS.find_iter(text).count();
    for m in EL_DEF.captures_iter(text) {
        let (Some(whole), kw, name) = (m.get(0), &m[1], &m[2]) else {
            continue;
        };
        let form = form_at(text, whole.start());
        let items = toplevel(form);
        let doc = elisp_doc(kw, &items);
        if kw == "cl-defstruct" {
            res.records.push(ClassInfo {
                name: name.to_string(),
                kind: "struct".into(),
                path: rel.to_string(),
                doc: first_sentence(&doc),
                layer: "entity".into(),
                fields: struct_fields(&items),
                ..ClassInfo::default()
            });
            continue;
        }
        let mut doc = first_sentence(&doc);
        if doc.is_empty() {
            doc = comment_before(text, whole.start());
        }
        let has_sig = ["defun", "defmacro", "cl-def", "defsubst"]
            .iter()
            .any(|p| kw.starts_with(p));
        let sig = items
            .get(2)
            .filter(|s| has_sig && s.starts_with('('))
            .copied()
            .unwrap_or("");
        let interactive = INTERACTIVE.is_match(form)
            || ["define-minor", "define-derived", "define-globalized"]
                .iter()
                .any(|p| kw.starts_with(p));
        res.symbols.push(Symbol {
            name: name.to_string(),
            kind: kw.replace("cl-", ""),
            sig: prefix(&squash(sig), 100),
            doc,
            path: rel.to_string(),
            public: !name.contains("--"),
            command: interactive,
        });
    }
    let public = res.symbols.iter().filter(|s| s.public).count();
    if let Some(module) = res.modules.first_mut() {
        module.exports = public;
    }
    res.tests = TESTS.find_iter(text).count();
    res
}

// ------------------------------------------------------------------ Org

/// First match of `#+<key>:` (case-insensitive), trimmed.
fn org_keyword(text: &str, key: &str) -> Option<String> {
    static KEYWORDS: LazyLock<[(&str, Regex); 3]> = LazyLock::new(|| {
        ["title", "subtitle", "author"].map(|k| (k, re(&format!(r"(?mi)^#\+{k}:\s*(.+)$"))))
    });
    let (_, rx) = KEYWORDS.iter().find(|(k, _)| *k == key)?;
    rx.captures(text).map(|c| c[1].trim().to_string())
}

/// The Org emphasis regex (constant pattern, so a failure is a programming error).
#[allow(clippy::expect_used)] // static pattern only
fn emphasis_re() -> fancy_regex::Regex {
    fancy_regex::Regex::new(r"([/~=*_+])(\S[^/~=*_+]*?\S|\S)\1").expect("invalid emphasis regex")
}

/// Strip Org inline markup (links and emphasis) from one paragraph.
fn strip_org_markup(para: &str) -> String {
    static LINK_DESC: LazyLock<Regex> = LazyLock::new(|| re(r"\[\[[^\]]*\]\[([^\]]+)\]\]"));
    static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[\[([^\]]+)\]\]"));
    static EMPHASIS: LazyLock<fancy_regex::Regex> = LazyLock::new(emphasis_re);
    let p = LINK_DESC.replace_all(para, "$1");
    let p = LINK.replace_all(&p, "$1");
    EMPHASIS.replace_all(&p, "$2").into_owned()
}

/// The first prose paragraph of an Org document (comments and source blocks removed).
fn first_paragraph(text: &str) -> String {
    static COMMENTS: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^#\+.*$|^#.*$"));
    static BLOCKS: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)#\+begin_\w+.*?#\+end_\w+"));
    static PARA_SPLIT: LazyLock<Regex> = LazyLock::new(|| re(r"\n\s*\n"));
    let body = COMMENTS.replace_all(text, "");
    let body = BLOCKS.replace_all(&body, "");
    PARA_SPLIT
        .split(&body)
        .map(squash)
        .find(|b| {
            b.chars().count() > 40 && !["[[", "*", "|", ":", "-"].iter().any(|p| b.starts_with(p))
        })
        .unwrap_or_default()
}

/// Title, summary, headings and TODO counts of an Org document.
pub fn org_summary(text: &str) -> OrgMeta {
    static HEADING: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?m)^\*{1,2}\s+(?:(?:TODO|DONE|NEXT|WAIT)\s+)?(.+?)(?:\s+:[\w:@]+:)?$")
    });
    static OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\*+\s+(?:TODO|NEXT|WAIT)\b"));
    static DONE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\*+\s+DONE\b"));
    OrgMeta {
        title: org_keyword(text, "title"),
        subtitle: org_keyword(text, "subtitle"),
        author: org_keyword(text, "author"),
        summary: prefix(&strip_org_markup(&first_paragraph(text)), 400),
        headings: HEADING
            .captures_iter(text)
            .map(|h| h[1].trim().to_string())
            .take(25)
            .collect(),
        todo_open: OPEN.find_iter(text).count(),
        todo_done: DONE.find_iter(text).count(),
    }
}

/// Up to six release headings (those containing a version number) from a changelog.
pub fn release_headings(text: &str) -> Vec<String> {
    static HEADING: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^(?:#{1,3}|\*{1,3})\s+(.*\d+\.\d+.*)$"));
    HEADING
        .captures_iter(text)
        .map(|m| m[1].trim().to_string())
        .take(6)
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn scanners_survive_truncated_input() {
        for s in ["(", "(\"", "(\\", "(#\\", "(a ;c", "(\"abc\\", "é(é"] {
            let _ = form_end(s, 0, 100);
            let _ = toplevel(s);
        }
        assert_eq!(form_end("(a) b", 0, 100), 3);
    }
    use super::*;

    #[test]
    fn form_end_handles_strings_comments_and_chars() {
        let t = r#"(a "x)" ; )
 #\) b) tail"#;
        assert_eq!(&t[..form_end(t, 0, MAX_FORM)], "(a \"x)\" ; )\n #\\) b)");
        assert_eq!(form_end("(a [b c])", 0, MAX_FORM), 9);
    }

    #[test]
    fn form_end_unbalanced_returns_limit() {
        assert_eq!(form_end("(a (b", 0, MAX_FORM), 5);
        assert_eq!(form_end("(a (b)", 0, 3), 3);
        // never splits a multibyte char
        assert_eq!(form_end("(é é", 0, 2), 1);
    }

    #[test]
    fn toplevel_splits_items() {
        assert_eq!(
            toplevel(
                r#"(define (f x) "doc" 'sym '(1 2) [a b] ;c
 z)"#
            ),
            vec!["define", "(f x)", "\"doc\"", "'sym", "'(1 2)", "[a b]", "z"]
        );
        assert_eq!(toplevel("()"), [] as [&str; 0]);
        assert_eq!(toplevel("("), [] as [&str; 0]);
        assert_eq!(toplevel(""), [] as [&str; 0]);
    }

    #[test]
    fn unquote_resolves_escapes() {
        assert_eq!(unquote(r#""a\"b\\c""#), "a\"b\\c");
        assert_eq!(unquote("plain"), "plain");
        assert_eq!(unquote("\""), "");
    }

    #[test]
    fn comment_before_skips_noise() {
        let t = ";;; Commentary:\n;; Copyright me\n;; Does the thing. More.\n;; second line\n(define x 1)";
        assert_eq!(
            comment_before(t, t.find("(define").unwrap()),
            "Does the thing."
        );
        assert_eq!(comment_before("(a)\n(b)", 4), "");
        let sep = ";; ------\n;; Hello there\n(x)";
        assert_eq!(comment_before(sep, sep.find("(x)").unwrap()), "Hello there");
    }

    const SCM: &str = r#";; The main module. It does things.
(define-module (my app core)
  #:use-module (ice-9 match)
  #:use-module ((srfi srfi-1) #:select (fold))
  #:export (run helper)
  #:re-export (match))

(use-modules (ice-9 format) (srfi srfi-9))

(define-public (run x)
  "Run the thing. Really."
  (helper x))

;; Helps out.
(define (helper y) y)

(define* (opt a #:optional b) a)
(define-syntax-rule (twice e) (begin e e))
(define-record-type <point>
  (make-point x y)
  point?
  (x point-x)
  (y point-y set-point-y!))
(define limit 3)

(test-begin "t")
(test-equal 1 1)
"#;

    #[test]
    fn scheme_modules_imports_and_exports() {
        let r = scheme_file("a/core.scm", SCM);
        assert_eq!(r.own, vec!["my app core"]);
        assert_eq!(r.modules.len(), 1);
        assert_eq!(r.modules[0].doc, "The main module.");
        assert_eq!(r.modules[0].exports, 3);
        assert_eq!(r.imports.get("ice-9 match"), Some(&1));
        assert_eq!(r.imports.get("srfi srfi-1"), Some(&1));
        assert_eq!(r.imports.get("ice-9 format"), Some(&1));
        assert_eq!(
            r.import_names,
            vec!["ice-9 match", "srfi srfi-1", "ice-9 format", "srfi srfi-9"]
        );
        assert_eq!(r.tests, 2);
    }

    #[test]
    fn scheme_symbols_and_records() {
        let r = scheme_file("a/core.scm", SCM);
        let by = |n: &str| {
            r.symbols
                .iter()
                .find(|s| s.name == n)
                .unwrap_or_else(|| panic!("{n}"))
        };
        assert!(by("run").public && by("run").doc == "Run the thing.");
        assert_eq!(by("run").sig, "(run x)");
        assert_eq!(by("run").kind, "def");
        assert!(by("helper").public && by("helper").doc == "Helps out.");
        assert!(!by("opt").public);
        assert_eq!(by("opt").kind, "def*");
        assert_eq!(by("twice").kind, "def-syntax-rule");
        assert_eq!(by("limit").sig, "limit");
        assert_eq!(r.records.len(), 1);
        assert_eq!(r.records[0].name, "point");
        assert_eq!(
            r.records[0].fields[0],
            ("x".to_string(), "point-x".to_string())
        );
        assert_eq!(r.records[0].fields[1].1, "point-y set-point-y!");
    }

    #[test]
    fn scheme_without_module_and_unbalanced() {
        let r = scheme_file("x.scm", "(define (broken x\n  (foo");
        assert!(r.modules.is_empty());
        assert_eq!(r.symbols.len(), 1);
        let r = scheme_file("x.scm", "(define-module\t");
        assert_eq!(r.own, vec!["x.scm"]);
        assert_eq!(scheme_file("x.scm", "").symbols.len(), 0);
    }

    const EL: &str = r#";;; foo.el --- Foo helpers  -*- lexical-binding: t -*-

(require 'cl-lib)
  (use-package magit :ensure t)
(defun foo-run (x)
  "Run foo on X. Then more."
  (interactive)
  x)
(defun foo--hidden () nil)
(defcustom foo-level 3 "Level of foo." :type 'integer)
(defvar foo-var nil)
(cl-defstruct foo-rec a (b 1) :named (:constructor x) "doc")
(define-minor-mode foo-mode "Toggle foo.")
(add-hook 'foo-hook #'foo-run)
(ert-deftest foo-test () t)
(provide 'foo)
"#;

    #[test]
    fn elisp_module_symbols_and_records() {
        let r = elisp_file("lisp/foo.el", EL);
        assert_eq!(r.modules[0].name, "foo");
        assert_eq!(r.modules[0].doc, "Foo helpers");
        assert_eq!(r.own, vec!["foo"]);
        assert_eq!(r.hooks, 1);
        assert_eq!(r.tests, 1);
        assert_eq!(r.import_names, vec!["cl-lib", "magit"]);
        let by = |n: &str| {
            r.symbols
                .iter()
                .find(|s| s.name == n)
                .unwrap_or_else(|| panic!("{n}"))
        };
        assert!(by("foo-run").command && by("foo-run").public);
        assert_eq!(by("foo-run").doc, "Run foo on X.");
        assert_eq!(by("foo-run").sig, "(x)");
        assert!(!by("foo--hidden").public);
        assert_eq!(by("foo-level").doc, "Level of foo.");
        assert_eq!(by("foo-var").doc, "");
        assert!(by("foo-mode").command);
        assert_eq!(by("foo-mode").kind, "define-minor-mode");
        assert_eq!(r.modules[0].exports, 4);
        assert_eq!(r.records.len(), 1);
        let names: Vec<_> = r.records[0].fields.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
    }

    #[test]
    fn elisp_without_provide_or_header() {
        let r = elisp_file("init.el", "(setq x 1)");
        assert_eq!(r.own, vec!["init"]);
        assert_eq!(r.modules[0].name, "init.el");
        assert_eq!(r.modules[0].doc, "");
        assert_eq!(elisp_file("a.el", "").symbols.len(), 0);
    }

    #[test]
    fn org_summary_extracts_metadata() {
        let t = "#+title: My Notes\n#+AUTHOR: Me\n\n* TODO First :tag:\nA fairly long paragraph with a [[http://x][link]] and *bold* text here.\n\n** DONE Second\n* NEXT Third\n";
        let m = org_summary(t);
        assert_eq!(m.title.as_deref(), Some("My Notes"));
        assert_eq!(m.author.as_deref(), Some("Me"));
        assert_eq!(m.subtitle, None);
        assert_eq!(m.headings, vec!["First", "Second", "Third"]);
        assert_eq!((m.todo_open, m.todo_done), (2, 1));
    }

    #[test]
    fn org_summary_paragraph_and_markup() {
        // (Like the Python original, `#+begin_` lines are removed first, so block bodies are not skipped.)
        let t = "#+title: T\n\nThis has a [[http://x][link]] and *bold* and /italic/ words in a long enough paragraph.\n";
        assert_eq!(
            org_summary(t).summary,
            "This has a link and bold and italic words in a long enough paragraph."
        );
        assert_eq!(org_summary("").summary, "");
        assert_eq!(org_summary("short\n").summary, "");
    }

    #[test]
    fn release_headings_filters_versions_and_caps() {
        let t = "# Changelog\n## 1.2.3 - today\n## Unreleased\n* v2.0\n".to_string()
            + &"## 9.9\n".repeat(10);
        let h = release_headings(&t);
        assert_eq!(h.len(), 6);
        assert_eq!(&h[..2], ["1.2.3 - today", "v2.0"]);
        assert_eq!(release_headings("nothing"), [] as [std::string::String; 0]);
    }
}
