//! Rust project scanning: Cargo manifests and Rust source files.
//!
//! The manifest parser is a small, section-aware TOML reader: it understands the tables a Cargo package uses
//! (`[package]`, `[workspace]`, `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`,
//! `[workspace.dependencies]`, `[target.*.dependencies]`, `[features]`, `[lib]`, `[[bin]]`) and the two value
//! shapes a dependency takes (a version string or an inline table). The source scanner is regex + brace matching:
//! declarations, doc comments, fields, variants, `impl` blocks, imports and tests are read statically and nothing
//! is executed or compiled.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::model::{ClassInfo, Dependency, Module, Symbol};
use crate::textutil::{first_sentence, prefix, re};

// ====================================================================== Cargo manifests

/// Package facts of a `Cargo.toml`.
#[derive(Debug, Clone, Default)]
pub struct CargoInfo {
    /// `package.name`.
    pub package: String,
    /// `package.version` (`workspace` when inherited).
    pub version: String,
    /// `package.edition`.
    pub edition: String,
    /// `package.rust-version` (the MSRV).
    pub rust_version: String,
    /// `package.description`, first sentence.
    pub description: String,
    /// `package.keywords`.
    pub keywords: Vec<String>,
    /// `package.categories`.
    pub categories: Vec<String>,
    /// A `[lib]` table is present.
    pub lib: bool,
    /// Names of the `[[bin]]` targets.
    pub bins: Vec<String>,
    /// Members of a `[workspace]` (empty for a plain package).
    pub members: Vec<String>,
    /// Feature names declared under `[features]`.
    pub features: Vec<String>,
    /// Dependencies with their scope (`runtime`, `dev`, `build`, `workspace`).
    pub deps: Vec<Dependency>,
}

/// Whether `rel` names a Cargo manifest.
#[must_use]
pub fn is_manifest(rel: &str) -> bool {
    rel.rsplit('/').next().is_some_and(|b| b == "Cargo.toml")
}

/// Package metadata and dependencies of a `Cargo.toml`.
#[must_use]
pub fn cargo_manifest(rel: &str, text: &str) -> CargoInfo {
    let mut info = CargoInfo::default();
    let lines: Vec<&str> = text.lines().collect();
    let mut section = String::new();
    let mut i = 0;
    while let Some(line) = lines.get(i) {
        let trimmed = line.trim();
        if let Some(name) = table_name(trimmed) {
            section = name;
            info.lib |= section == "lib";
            i += 1;
            continue;
        }
        let Some((key, raw)) = key_value(trimmed) else {
            i += 1;
            continue;
        };
        let (value, next) = value_of(&lines, i, raw);
        i = next;
        apply_entry(rel, &section, key, &value, &mut info);
    }
    dedup_deps(&mut info.deps);
    info
}

/// The name of a `[table]` or `[[array table]]` line.
fn table_name(line: &str) -> Option<String> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    let inner = inner.trim_matches(['[', ']']).trim();
    (!inner.is_empty()).then(|| inner.to_lowercase())
}

/// Split `key = value` at the first top-level `=`.
fn key_value(line: &str) -> Option<(&str, &str)> {
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let at = line.find('=')?;
    let key = line.get(..at)?.trim();
    let value = line.get(at + 1..)?.trim();
    (!key.is_empty()).then_some((key, value))
}

/// The value starting at line `i`, joining continuation lines until brackets balance.
fn value_of(lines: &[&str], i: usize, raw: &str) -> (String, usize) {
    let mut value = raw.to_string();
    let mut depth = bracket_depth(raw);
    let mut j = i + 1;
    while depth > 0 {
        let Some(line) = lines.get(j) else { break };
        value.push(' ');
        value.push_str(line.trim());
        depth += bracket_depth(line);
        j += 1;
    }
    (value, j)
}

/// Net `[`/`{`/`(` minus their closers outside strings.
fn bracket_depth(s: &str) -> i32 {
    let mut depth = 0;
    let mut in_str = false;
    let mut escaped = false;
    for c in s.chars() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '[' | '{' | '(' => depth += 1,
            ']' | '}' | ')' => depth -= 1,
            _ => {}
        }
    }
    depth
}

/// The first quoted string in `s`.
fn quoted(s: &str) -> Option<String> {
    let start = s.find('"')? + 1;
    let rest = s.get(start..)?;
    let end = rest.find('"')?;
    Some(rest.get(..end)?.to_string())
}

/// All quoted strings in an array/table value.
fn quoted_all(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(open) = rest.find('"') {
        let Some(tail) = rest.get(open + 1..) else {
            break;
        };
        let Some(close) = tail.find('"') else { break };
        if let Some(v) = tail.get(..close) {
            out.push(v.to_string());
        }
        rest = tail.get(close + 1..).unwrap_or_default();
    }
    out
}

/// Field of an inline table (`{ version = "1", features = [...] }`).
fn table_field(value: &str, field: &str) -> Option<String> {
    static PACKAGE: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?:^|[\s{,])(?:package)\s*=\s*"([^"]*)""#));
    static VERSION: LazyLock<Regex> =
        LazyLock::new(|| re(r#"(?:^|[\s{,])(?:version)\s*=\s*"([^"]*)""#));
    let rx = match field {
        "package" => &*PACKAGE,
        "version" => &*VERSION,
        _ => return None,
    };
    rx.captures(value)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// Whether an inline table says `workspace = true`.
fn inherits_workspace(value: &str) -> bool {
    value.contains("workspace") && value.contains("true")
}

/// Apply one `key = value` entry of `section` to `info`.
fn apply_entry(rel: &str, section: &str, key: &str, value: &str, info: &mut CargoInfo) {
    let scope = scope_of(section);
    if let Some(scope) = scope {
        let name =
            table_field(value, "package").unwrap_or_else(|| key.trim_matches('"').to_string());
        let version = if inherits_workspace(value) {
            "workspace".to_string()
        } else if value.trim_start().starts_with('{') {
            table_field(value, "version").unwrap_or_default()
        } else {
            quoted(value).unwrap_or_default()
        };
        info.deps.push(Dependency {
            name,
            version,
            scope: scope.to_string(),
            eco: "cargo".to_string(),
            file: rel.to_string(),
        });
        return;
    }
    match section {
        "package" => match key {
            "name" => info.package = quoted(value).unwrap_or_default(),
            "version" => {
                info.version = if inherits_workspace(value) {
                    "workspace".to_string()
                } else {
                    table_field(value, "version")
                        .or_else(|| quoted(value))
                        .unwrap_or_default()
                };
            }
            "edition" => info.edition = quoted(value).unwrap_or_default(),
            "rust-version" => info.rust_version = quoted(value).unwrap_or_default(),
            "description" => {
                info.description = quoted(value)
                    .map(|d| first_sentence(&d))
                    .unwrap_or_default();
            }
            "keywords" => info.keywords = quoted_all(value),
            "categories" => info.categories = quoted_all(value),
            _ => {}
        },
        "workspace" => {
            if key == "members" {
                info.members = quoted_all(value);
            }
        }
        "features" => info.features.push(key.trim_matches('"').to_string()),
        "bin" => {
            if key == "name"
                && let Some(name) = quoted(value)
            {
                info.bins.push(name);
            }
        }
        _ => {}
    }
}

/// Dependency scope of a Cargo table.
fn scope_of(section: &str) -> Option<&'static str> {
    if section.contains("workspace.dependencies") {
        Some("workspace")
    } else if section.starts_with("dev-dependencies") || section.ends_with(".dev-dependencies") {
        Some("dev")
    } else if section.starts_with("build-dependencies") || section.ends_with(".build-dependencies")
    {
        Some("build")
    } else if section == "dependencies" || section.ends_with(".dependencies") {
        Some("runtime")
    } else {
        None
    }
}

/// Keep one dependency per `(name, version, scope)` in file order.
fn dedup_deps(deps: &mut Vec<Dependency>) {
    let mut seen = BTreeSet::new();
    deps.retain(|d| seen.insert((d.name.clone(), d.version.clone(), d.scope.clone())));
}

// ====================================================================== Rust sources

/// Facts extracted from one Rust source file.
#[derive(Debug, Clone, Default)]
pub struct RustFile {
    /// Structs, enums, traits, unions and aliases, with fields, variants and methods.
    pub classes: Vec<ClassInfo>,
    /// Public free functions, consts, statics and macros.
    pub symbols: Vec<Symbol>,
    /// One module record for the file.
    pub modules: Vec<Module>,
    /// External crate -> `use` count.
    pub imports: BTreeMap<String, usize>,
    /// Normalised import paths, in source order.
    pub import_paths: Vec<String>,
    /// Top-level module this file belongs to (`crate` for the root files).
    pub own: String,
    /// `#[test]` and `#[tokio::test]` functions.
    pub tests: usize,
    /// The file is a test target, or contains a `#[cfg(test)]` module.
    pub is_test: bool,
    /// Occurrences of the `unsafe` keyword.
    pub unsafe_blocks: usize,
    /// `async fn` declarations.
    pub async_fns: usize,
    /// `macro_rules!` declarations.
    pub macros: usize,
    /// Type names that look like errors.
    pub error_types: Vec<String>,
    /// Derive name -> occurrences.
    pub derives: BTreeMap<String, usize>,
}

static TYPE_DECL: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?m)^[ \t]*(?:pub(?:\s*\([^)]*\))?\s+)?(struct|enum|trait|union|type)\s+([A-Z]\w*)")
});
static IMPL_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*impl\b([^\{\n;]*)"));
static FN_DECL: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r#"(?m)^[ \t]*(pub(?:\s*\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?fn\s+([a-z_]\w*)"#,
    )
});
static CONST_DECL: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?m)^[ \t]*(pub(?:\s*\([^)]*\))?\s+)?(const|static)\s+([A-Z_][A-Z0-9_]*)")
});
static MACRO_DECL: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*macro_rules!\s*(\w+)"));
static USE_DECL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^[ \t]*(?:pub(?:\s*\([^)]*\))?\s+)?use\s+([^;]+);"));
static DERIVE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*#\[derive\(([^)]*)\)\]"));
static TEST_ATTR: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^[ \t]*#\[(?:tokio::)?test\b"));
static ASYNC_FN: LazyLock<Regex> = LazyLock::new(|| re(r"\basync\s+fn\b"));
static UNSAFE: LazyLock<Regex> = LazyLock::new(|| re(r"\bunsafe\b"));

/// Scan one Rust source file.
#[must_use]
pub fn rust_file(rel: &str, text: &str) -> RustFile {
    let mut out = RustFile {
        own: top_module(rel),
        is_test: rel.starts_with("tests/") || rel.contains("/tests/"),
        tests: TEST_ATTR.find_iter(text).count(),
        async_fns: ASYNC_FN.find_iter(text).count(),
        macros: MACRO_DECL.find_iter(text).count(),
        ..RustFile::default()
    };
    out.unsafe_blocks = UNSAFE.find_iter(text).count();
    for m in DERIVE.captures_iter(text) {
        if let Some(list) = m.get(1) {
            for name in list.as_str().split(',') {
                let name = name.trim();
                if !name.is_empty() {
                    *out.derives.entry(name.to_string()).or_insert(0) += 1;
                }
            }
        }
    }
    let bodies = collect_types(rel, text, &mut out);
    let impls = collect_impls(text, &mut out.classes);
    collect_imports(text, &mut out.import_paths, &mut out.imports);
    collect_symbols(text, &bodies, &impls, &mut out.symbols);
    out.error_types = out
        .classes
        .iter()
        .filter(|c| c.name.ends_with("Error") || c.name.ends_with("Exception"))
        .map(|c| c.name.clone())
        .collect();
    out.modules = rust_modules(rel, text, out.symbols.len());
    out
}

/// Top-level module name of a source path (`src/a/b.rs` -> `a`, `src/lib.rs` -> `crate`).
fn top_module(rel: &str) -> String {
    let path = rel.strip_prefix("src/").unwrap_or(rel);
    let stem = path.strip_suffix(".rs").unwrap_or(path);
    if matches!(stem, "lib" | "main" | "mod") || stem.ends_with("/mod") || stem.is_empty() {
        return stem
            .rsplit_once('/')
            .map_or_else(|| "crate".to_string(), |(dir, _)| top_segment(dir));
    }
    top_segment(stem)
}

/// First path segment, made into a module name.
fn top_segment(path: &str) -> String {
    path.split('/').next().unwrap_or(path).to_string()
}

/// The `//!` module documentation at the top of a file.
fn module_doc(text: &str) -> String {
    let mut lines = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("//!") {
            lines.push(rest.trim());
        } else if !(lines.is_empty() && (t.is_empty() || t.starts_with("#!["))) {
            break;
        }
    }
    first_sentence(&lines.join(" "))
}

/// One module record per source file.
fn rust_modules(rel: &str, text: &str, exports: usize) -> Vec<Module> {
    vec![Module {
        name: top_module(rel),
        path: rel.to_string(),
        doc: module_doc(text),
        exports,
    }]
}

/// Doc comment directly above the declaration at `pos` (`///` and `//!`, attributes and blank lines skipped).
fn doc_before(text: &str, pos: usize) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for line in text.get(..pos).unwrap_or_default().lines().rev() {
        let t = line.trim();
        if t.starts_with("#[") || t.starts_with("#![") {
            continue;
        }
        if let Some(rest) = t.strip_prefix("///").or_else(|| t.strip_prefix("//!")) {
            parts.push(rest.trim());
            continue;
        }
        break;
    }
    parts.reverse();
    first_sentence(&parts.join(" "))
}

/// Index just past the `}` matching the `{` at `open`; `text.len()` when unbalanced.
fn code_end(text: &str, open: usize) -> usize {
    let b = text.as_bytes();
    let mut i = open;
    let mut depth = 0i32;
    while i < b.len() {
        match b.get(i) {
            Some(b'"') => {
                i = string_end(b, i);
                continue;
            }
            Some(b'r' | b'b') => {
                if let Some(end) = raw_string_end(b, i) {
                    i = end;
                    continue;
                }
            }
            Some(b'\'') => {
                i = char_end(text, i);
                continue;
            }
            Some(b'/') if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b.get(i) != Some(&b'\n') {
                    i += 1;
                }
                continue;
            }
            Some(b'/') if b.get(i + 1) == Some(&b'*') => {
                i = block_comment_end(b, i);
                continue;
            }
            Some(&c) => {
                if c == b'{' {
                    depth += 1;
                } else if c == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
            }
            None => break,
        }
        i += 1;
    }
    text.len()
}

/// End of a string literal starting at `i` (raw strings included).
fn string_end(b: &[u8], i: usize) -> usize {
    if let Some(end) = raw_string_end(b, i) {
        return end;
    }
    let mut j = i + 1;
    while j < b.len() {
        match b.get(j) {
            Some(b'\\') => j += 2,
            Some(b'"') => return j + 1,
            _ => j += 1,
        }
    }
    b.len()
}

/// End of a raw/byte-raw string starting at `i`, when there is one.
fn raw_string_end(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    if b.get(j) == Some(&b'b') {
        j += 1;
    }
    if b.get(j) != Some(&b'r') {
        return None;
    }
    j += 1;
    let mut hashes = 0;
    while b.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    if b.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    let mut close = Vec::with_capacity(hashes + 1);
    close.push(b'"');
    close.extend(std::iter::repeat_n(b'#', hashes));
    let mut k = j;
    while k + close.len() <= b.len() {
        if b.get(k..k + close.len()) == Some(close.as_slice()) {
            return Some(k + close.len());
        }
        k += 1;
    }
    Some(b.len())
}

/// End of a char literal or lifetime starting at `i` (lifetimes are returned unchanged).
fn char_end(text: &str, i: usize) -> usize {
    let b = text.as_bytes();
    if b.get(i + 1) == Some(&b'\\') {
        let mut j = i + 2;
        while j < b.len() && b.get(j) != Some(&b'\'') {
            j += 1;
        }
        return j.saturating_add(1).min(b.len());
    }
    // `'x'`, or a multi-byte char inside quotes: a closing quote within 8 bytes and no whitespace.
    let window = text.get(i + 1..).unwrap_or_default();
    if let Some(close) = window.find('\'')
        && close <= 6
        && !window
            .get(..close)
            .is_some_and(|w| w.chars().any(char::is_whitespace))
    {
        return i + 1 + close + 1;
    }
    i + 1
}

/// End of a (nestable) block comment starting at `i`.
fn block_comment_end(b: &[u8], i: usize) -> usize {
    let mut depth = 0i32;
    let mut j = i;
    while j < b.len() {
        if b.get(j) == Some(&b'/') && b.get(j + 1) == Some(&b'*') {
            depth += 1;
            j += 2;
        } else if b.get(j) == Some(&b'*') && b.get(j + 1) == Some(&b'/') {
            depth -= 1;
            j += 2;
            if depth <= 0 {
                return j;
            }
        } else {
            j += 1;
        }
    }
    b.len()
}

/// Split a body on top-level commas (nested braces, brackets, parens and strings respected).
fn split_top(body: &str, sep: char) -> Vec<&str> {
    let b = body.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b.get(i) {
            Some(b'"') => {
                i = string_end(b, i);
                continue;
            }
            Some(&c) if c == b'{' || c == b'[' || c == b'(' || c == b'<' => depth += 1,
            Some(&c) if c == b'}' || c == b']' || c == b')' || c == b'>' => depth -= 1,
            Some(&c) if c == sep as u8 && depth <= 0 => {
                if let Some(part) = body.get(start..i) {
                    out.push(part);
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if let Some(part) = body.get(start..) {
        out.push(part);
    }
    out
}

/// Remove leading attributes and visibility from one field/variant line.
fn strip_attrs(s: &str) -> &str {
    let mut rest = s.trim();
    while rest.starts_with("#[") {
        let Some(close) = rest.find(']') else { break };
        rest = rest.get(close + 1..).unwrap_or_default().trim();
    }
    rest
}

/// Types, traits, aliases and unions declared in `text`; returns the byte ranges of their bodies.
fn collect_types(rel: &str, text: &str, out: &mut RustFile) -> Vec<(usize, usize)> {
    let mut bodies = Vec::new();
    for m in TYPE_DECL.captures_iter(text) {
        let (Some(kw), Some(name)) = (m.get(1), m.get(2)) else {
            continue;
        };
        let name = name.as_str();
        let decl_start = m.get(0).map_or(0, |x| x.start());
        let after = m.get(0).map_or(0, |x| x.end());
        let kind = match kw.as_str() {
            "type" => "type alias",
            other => other,
        };
        let mut entry = ClassInfo {
            name: name.to_string(),
            kind: kind.to_string(),
            path: rel.to_string(),
            doc: doc_before(text, decl_start),
            layer: crate::analyze::layer_of(name, &format!("/{rel}")),
            ..ClassInfo::default()
        };
        let tail = text.get(after..).unwrap_or_default();
        let open = tail.find(['{', '(']);
        if let Some(offset) = open {
            let abs = after + offset;
            match tail.get(offset..).and_then(|s| s.chars().next()) {
                Some('{') => {
                    let end = code_end(text, abs);
                    bodies.push((abs, end));
                    let body = text.get(abs + 1..end.saturating_sub(1)).unwrap_or_default();
                    if kind == "enum" {
                        entry.values = enum_variants(body);
                    } else if kind == "struct" || kind == "union" {
                        entry.fields = named_fields(body);
                    } else if kind == "trait" {
                        entry.supers = supertraits(text, after, abs);
                        entry.methods = methods_in(body);
                    }
                }
                Some('(') => {
                    if kind == "struct" {
                        entry.fields = tuple_fields(text, abs);
                    }
                    bodies.push((abs, paren_end(text, abs)));
                }
                _ => {}
            }
        }
        out.classes.push(entry);
    }
    bodies
}

/// Strip a leading `pub`/`pub(crate)` visibility from a field or declaration.
fn strip_pub(s: &str) -> &str {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix("pub ") {
        return rest.trim();
    }
    if t.starts_with("pub(") {
        return t
            .find(')')
            .and_then(|i| t.get(i + 1..))
            .map_or(t, str::trim);
    }
    t
}

/// Field `(name, type)` pairs of a braced struct/union body.
fn named_fields(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let body: String = body
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.starts_with("///") && !t.starts_with("//!") && !t.starts_with("//")
        })
        .collect::<Vec<_>>()
        .join("\n");
    for part in split_top(&body, ',') {
        let line = strip_pub(strip_attrs(part));
        let Some((name, ty)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let ty = ty.trim().trim_end_matches(',').trim();
        if name.is_empty()
            || !name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        {
            continue;
        }
        out.push((name.to_string(), prefix(ty, 60)));
        if out.len() >= 40 {
            break;
        }
    }
    out
}

/// Variant names of an enum body.
fn enum_variants(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let body: String = body
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.starts_with("///") && !t.starts_with("//!") && !t.starts_with("//")
        })
        .collect::<Vec<_>>()
        .join("\n");
    for part in split_top(&body, ',') {
        let line = strip_attrs(part);
        let line = line.trim();
        let name: String = line
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            out.push(name);
        }
        if out.len() >= 40 {
            break;
        }
    }
    out
}

/// Tuple-struct fields as `("0", "Type")`, ... .
fn tuple_fields(text: &str, open: usize) -> Vec<(String, String)> {
    let end = paren_end(text, open);
    let body = text
        .get(open + 1..end.saturating_sub(1))
        .unwrap_or_default();
    split_top(body, ',')
        .into_iter()
        .map(strip_pub)
        .filter(|t| !t.is_empty())
        .take(20)
        .enumerate()
        .map(|(i, t)| (i.to_string(), prefix(t, 60)))
        .collect()
}

/// Index just past the `)` matching the `(` at `open`.
fn paren_end(text: &str, open: usize) -> usize {
    let b = text.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    while i < b.len() {
        match b.get(i) {
            Some(b'"') => {
                i = string_end(b, i);
                continue;
            }
            Some(&c) => {
                if c == b'(' || c == b'[' {
                    depth += 1;
                } else if c == b')' || c == b']' {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
            }
            None => break,
        }
        i += 1;
    }
    text.len()
}

/// Super-traits listed between `trait Name` and its body (after `:`), last segment of each bound.
fn supertraits(text: &str, after_name: usize, body: usize) -> Vec<String> {
    let header = text.get(after_name..body).unwrap_or_default();
    let Some((_, bounds)) = header.split_once(':') else {
        return Vec::new();
    };
    let bounds = bounds.split("where").next().unwrap_or(bounds);
    split_top(bounds, '+')
        .into_iter()
        .filter_map(|b| {
            let segment = b.rsplit("::").next().unwrap_or(b).trim();
            let name: String = segment
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .take(12)
        .collect()
}

/// `(name, doc)` pairs of the `fn`s in a trait body.
fn methods_in(body: &str) -> Vec<(String, String)> {
    FN_DECL
        .captures_iter(body)
        .filter_map(|m| {
            let name = m.get(2)?.as_str().to_string();
            Some((name, doc_before(body, m.get(0).map_or(0, |x| x.start()))))
        })
        .take(40)
        .collect()
}

/// An `impl` block: its byte range (used to keep its methods out of the free-function symbols).
struct ImplBlock {
    start: usize,
    end: usize,
}

/// Parse the `impl` blocks of `text`, adding trait names to the extended type's `supers` and methods to its
/// `methods`.
fn collect_impls(text: &str, classes: &mut [ClassInfo]) -> Vec<ImplBlock> {
    let mut blocks = Vec::new();
    for m in IMPL_HEAD.captures_iter(text) {
        let Some(head) = m.get(1) else { continue };
        let header = head.as_str();
        let after_header = head.end();
        let Some(open) = text
            .get(after_header..)
            .and_then(|s| s.find('{'))
            .map(|o| after_header + o)
        else {
            continue;
        };
        let end = code_end(text, open);
        let (type_name, trait_name) = impl_target(header);
        if type_name.is_empty() {
            continue;
        }
        let body = text
            .get(open + 1..end.saturating_sub(1))
            .unwrap_or_default();
        if let Some(class) = classes.iter_mut().find(|c| c.name == type_name) {
            if !trait_name.is_empty() && !class.supers.contains(&trait_name) {
                class.supers.push(trait_name.clone());
            }
            for (name, doc) in methods_in(body) {
                if !class.methods.iter().any(|(n, _)| *n == name) && class.methods.len() < 40 {
                    class.methods.push((name, doc));
                }
            }
        }
        blocks.push(ImplBlock {
            start: m.get(0).map_or(0, |x| x.start()),
            end,
        });
    }
    blocks
}

/// The extended type and implemented trait of an `impl` header (last path segment of each).
fn impl_target(header: &str) -> (String, String) {
    let header = header.trim();
    let (trait_part, type_part) = match header.split_once(" for ") {
        Some((t, ty)) => (Some(t), ty),
        None => (None, header),
    };
    let type_name = last_type_name(type_part);
    let trait_name = trait_part.map_or_else(String::new, last_type_name);
    (type_name, trait_name)
}

/// Last capitalised path segment of `s` (generics and `where` clauses removed).
fn last_type_name(s: &str) -> String {
    let s = s.split("where").next().unwrap_or(s);
    let mut best = String::new();
    for segment in s.split("::") {
        if let Some(name) = first_upper_ident(segment) {
            best = name;
        }
    }
    best
}

/// First capitalised identifier after any leading generics, references and lifetimes.
fn first_upper_ident(s: &str) -> Option<String> {
    let mut rest = s.trim_start_matches(['&', ' ', '\'', '>']);
    while rest.starts_with('<') {
        let mut depth = 0i32;
        let mut cut = None;
        for (i, c) in rest.char_indices() {
            match c {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        cut = Some(i + c.len_utf8());
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = rest.get(cut?..).unwrap_or_default();
        rest = rest.trim_start_matches(['&', ' ', '\'', '>']);
    }
    let start = rest.find(|c: char| c.is_ascii_uppercase())?;
    let name: String = rest
        .get(start..)?
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

/// `use` paths and external crates of a file.
fn collect_imports(text: &str, paths: &mut Vec<String>, external: &mut BTreeMap<String, usize>) {
    for m in USE_DECL.captures_iter(text) {
        let Some(raw) = m.get(1) else { continue };
        let mut crates = BTreeSet::new();
        for path in expand_use(raw.as_str()) {
            let first = path.split("::").next().unwrap_or("");
            if first.is_empty() {
                continue;
            }
            if !matches!(first, "std" | "core" | "alloc" | "crate" | "self" | "super") {
                crates.insert(first.to_string());
            }
            paths.push(path);
        }
        for krate in crates {
            *external.entry(krate).or_insert(0) += 1;
        }
    }
}

/// Expand a `use` tree into plain paths (`a::{b, c}` -> `a::b`, `a::c`).
fn expand_use(raw: &str) -> Vec<String> {
    let clean = raw.trim().trim_end_matches(';').trim();
    let Some(open) = clean.find('{') else {
        return vec![clean.trim_end_matches("::*").to_string()];
    };
    let Some(close) = clean.rfind('}') else {
        return vec![clean.to_string()];
    };
    let prefix = clean.get(..open).unwrap_or_default().trim_end_matches("::");
    let body = clean.get(open + 1..close).unwrap_or_default();
    split_top(body, ',')
        .into_iter()
        .flat_map(|item| {
            let item = item.trim();
            if item.is_empty() {
                Vec::new()
            } else if prefix.is_empty() {
                vec![item.to_string()]
            } else {
                vec![format!("{prefix}::{item}")]
            }
        })
        .collect()
}

/// Public functions, consts, statics and macros not inside an `impl` block or a type body.
fn collect_symbols(
    text: &str,
    type_bodies: &[(usize, usize)],
    impls: &[ImplBlock],
    out: &mut Vec<Symbol>,
) {
    let inside = |pos: usize| {
        impls.iter().any(|b| pos >= b.start && pos < b.end)
            || type_bodies.iter().any(|(s, e)| pos >= *s && pos < *e)
    };
    let mut add = |name: &str, kind: &str, sig: &str, doc: String, public: bool, pos: usize| {
        if inside(pos) || out.iter().any(|s| s.name == name && s.kind == kind) {
            return;
        }
        if !public && kind != "macro" {
            return;
        }
        out.push(Symbol {
            name: name.to_string(),
            kind: kind.to_string(),
            sig: sig.to_string(),
            doc,
            path: String::new(),
            public,
            command: false,
        });
    };
    for m in FN_DECL.captures_iter(text) {
        let Some(name) = m.get(2) else { continue };
        let start = m.get(0).map_or(0, |x| x.start());
        let line = text
            .get(start..)
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or("");
        add(
            name.as_str(),
            "fn",
            &prefix(line.trim(), 100),
            doc_before(text, start),
            m.get(1).is_some(),
            start,
        );
    }
    for m in CONST_DECL.captures_iter(text) {
        let (Some(kind), Some(name)) = (m.get(2), m.get(3)) else {
            continue;
        };
        let start = m.get(0).map_or(0, |x| x.start());
        let line = text
            .get(start..)
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or("");
        add(
            name.as_str(),
            kind.as_str(),
            &prefix(line.trim(), 100),
            doc_before(text, start),
            m.get(1).is_some(),
            start,
        );
    }
    for m in MACRO_DECL.captures_iter(text) {
        let Some(name) = m.get(1) else { continue };
        let start = m.get(0).map_or(0, |x| x.start());
        add(
            name.as_str(),
            "macro",
            &format!("macro_rules! {}", name.as_str()),
            doc_before(text, start),
            text.get(..start).is_some_and(|head| {
                head.lines()
                    .rev()
                    .take(3)
                    .any(|l| l.trim() == "#[macro_export]")
            }),
            start,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_package_workspace_and_dependency_scopes() {
        let manifest = r#"
[package]
name = "atlas"
version = { workspace = true }
edition = "2024"
rust-version = "1.92"
description = "Reads projects. Writes an atlas."
keywords = ["docs", "atlas"]
categories = ["command-line-utilities"]
publish = false

[workspace]
members = ["crates/core", "crates/cli"]

[workspace.dependencies]
serde = { version = "1.0", features = ["derive"] }

[dependencies]
anyhow = "1"
clap = { version = "4.5", features = ["derive"] }
local = { path = "../local" }

[dev-dependencies]
tempfile = "3"

[build-dependencies]
cc = "1"

[target.'cfg(unix)'.dependencies]
libc = "0.2"

[features]
default = ["fast"]
fast = []
"#;
        let info = cargo_manifest("Cargo.toml", manifest);
        assert_eq!(info.package, "atlas");
        assert_eq!(info.version, "workspace");
        assert_eq!(info.edition, "2024");
        assert_eq!(info.rust_version, "1.92");
        assert_eq!(info.description, "Reads projects.");
        assert_eq!(info.keywords, ["docs", "atlas"]);
        assert_eq!(info.members, ["crates/core", "crates/cli"]);
        assert_eq!(info.features, ["default", "fast"]);
        let got: Vec<_> = info
            .deps
            .iter()
            .map(|d| (d.name.as_str(), d.version.as_str(), d.scope.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("serde", "1.0", "workspace"),
                ("anyhow", "1", "runtime"),
                ("clap", "4.5", "runtime"),
                ("local", "", "runtime"),
                ("tempfile", "3", "dev"),
                ("cc", "1", "build"),
                ("libc", "0.2", "runtime"),
            ]
        );
        assert!(info.deps.iter().all(|d| d.eco == "cargo"));
    }

    #[test]
    fn cargo_manifest_survives_garbage_and_keeps_order() {
        assert!(
            cargo_manifest("Cargo.toml", "[package\nname = x")
                .deps
                .is_empty()
        );
        let info = cargo_manifest(
            "crates/a/Cargo.toml",
            "[dependencies]\nz = \"1\"\na = \"2\"\nz = \"1\"\n",
        );
        let names: Vec<_> = info.deps.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["z", "a"]);
        assert_eq!(info.deps[0].file, "crates/a/Cargo.toml");
    }

    #[test]
    fn cargo_manifest_reads_lib_and_bin_targets() {
        let info = cargo_manifest(
            "Cargo.toml",
            "[lib]\nname = \"atlas\"\n\n[[bin]]\nname = \"atlas-cli\"\n\n[[bin]]\nname = \"atlas\"\n",
        );
        assert!(info.lib);
        assert_eq!(info.bins, ["atlas-cli", "atlas"]);
    }

    #[test]
    fn rust_types_fields_variants_and_docs() {
        let src = r"
//! The billing domain.

/// A customer invoice.
pub struct Invoice {
    /// Stable identifier.
    pub id: String,
    amount_cents: u64,
    pub lines: Vec<Line>,
}

/// Where an invoice stands.
pub enum Status {
    Draft,
    /// Sent to the customer.
    Sent,
    Paid { at: String },
}

/// Money moving in one direction.
pub type Amount = u64;

pub trait Total {
    /// Sum of the lines.
    fn total(&self) -> u64;
}
";
        let f = rust_file("src/domain/invoice.rs", src);
        assert_eq!(f.own, "domain");
        assert_eq!(f.modules[0].doc, "The billing domain.");
        let names: Vec<_> = f.classes.iter().map(|c| c.name.as_str()).collect();
        assert!(
            names.contains(&"Invoice") && names.contains(&"Status") && names.contains(&"Amount")
        );
        let invoice = f.classes.iter().find(|c| c.name == "Invoice").unwrap();
        assert_eq!(invoice.kind, "struct");
        assert_eq!(invoice.doc, "A customer invoice.");
        assert_eq!(invoice.fields.len(), 3);
        assert_eq!(invoice.fields[0], ("id".to_string(), "String".to_string()));
        let status = f.classes.iter().find(|c| c.name == "Status").unwrap();
        assert_eq!(status.values, ["Draft", "Sent", "Paid"]);
        let total = f.classes.iter().find(|c| c.name == "Total").unwrap();
        assert_eq!(total.kind, "trait");
        assert_eq!(total.methods[0].0, "total");
        assert_eq!(total.methods[0].1, "Sum of the lines.");
    }

    #[test]
    fn rust_impls_attach_traits_and_methods() {
        let src = r#"
pub struct Repo;

impl Repo {
    /// Opens the store.
    pub fn open() -> Self { Repo }
}

impl std::fmt::Display for Repo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "repo")
    }
}
"#;
        let f = rust_file("src/repo.rs", src);
        let repo = f.classes.iter().find(|c| c.name == "Repo").unwrap();
        assert_eq!(repo.supers, ["Display"]);
        let methods: Vec<_> = repo.methods.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(methods, ["open", "fmt"]);
        assert!(f.symbols.is_empty(), "impl methods are not free functions");
    }

    #[test]
    fn rust_public_symbols_tests_and_imports() {
        let src = r"
use std::fmt;
use serde::{Deserialize, Serialize};
use crate::domain::Invoice;

/// Runs the thing.
pub async fn run(job: Job) -> Result<()> {
    Ok(())
}

pub const MAX: usize = 3;
const PRIVATE: usize = 1;
macro_rules! helper { () => {} }

#[cfg(test)]
mod tests {
    #[test]
    fn works() { assert!(true); }
    #[tokio::test]
    async fn works_async() {}
}
";
        let f = rust_file("src/lib.rs", src);
        assert_eq!(f.own, "crate");
        assert_eq!(f.imports.get("serde"), Some(&1));
        assert!(!f.imports.contains_key("std"));
        assert!(f.import_paths.iter().any(|p| p == "crate::domain::Invoice"));
        assert_eq!(f.tests, 2);
        let names: Vec<_> = f.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"run") && names.contains(&"MAX") && names.contains(&"helper"));
        assert!(!names.contains(&"PRIVATE"));
        let run = f.symbols.iter().find(|s| s.name == "run").unwrap();
        assert!(run.public);
        assert_eq!(run.doc, "Runs the thing.");
        assert_eq!(run.kind, "fn");
        assert_eq!(f.async_fns, 2);
    }

    #[test]
    fn rust_derives_errors_and_unsafe() {
        let src = r"
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thing { a: u8 }

pub enum ParseError { Bad }

pub fn poke(p: *const u8) {
    unsafe { let _ = *p; }
}
";
        let f = rust_file("src/thing.rs", src);
        assert_eq!(f.derives.get("Debug"), Some(&1));
        assert_eq!(f.derives.get("Serialize"), Some(&1));
        assert_eq!(f.error_types, ["ParseError"]);
        assert_eq!(f.unsafe_blocks, 1);
    }

    #[test]
    fn rust_generic_impl_and_trait_supertraits() {
        let src = r"
pub trait Port: Send + Sync {
    fn call(&self);
}

pub struct Adapter;

impl<T> Adapter
where
    T: Send,
{
    pub fn new() -> Self {
        Adapter
    }
}
";
        let f = rust_file("src/adapter.rs", src);
        let port = f.classes.iter().find(|c| c.name == "Port").unwrap();
        assert_eq!(port.kind, "trait");
        assert_eq!(port.supers, ["Send", "Sync"]);
        let adapter = f.classes.iter().find(|c| c.name == "Adapter").unwrap();
        assert!(adapter.methods.iter().any(|(n, _)| n == "new"));
    }

    #[test]
    fn rust_scanner_survives_degenerate_input() {
        for src in ["", "pub struct", "impl", "impl {"] {
            let f = rust_file("src/x.rs", src);
            assert!(f.classes.len() < 20);
        }
        let f = rust_file("src/x.rs", &token_heavy());
        assert!(f.classes.len() < 20);
    }

    fn token_heavy() -> String {
        r##"
    pub struct S { s: String }
    fn f() { let s = r#"{"a": {"b": 1}}"#; let c = '}'; /* } */ }
    "##
        .to_string()
    }

    #[test]
    fn rust_scanner_ignores_braces_in_strings_and_comments() {
        let src = r#"
pub struct S { pub a: u8 }
fn f() { let _s = "}"; let _c = '}'; // }
}
"#;
        let f = rust_file("src/s.rs", src);
        assert_eq!(f.classes.len(), 1);
        assert_eq!(f.classes[0].fields.len(), 1);
    }
}
