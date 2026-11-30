//! Optional model-assisted domain notes.
//!
//! This is deliberately small and opt-in: when `--llm` is given and `MIMIR_LLM_URL` names an OpenAI-compatible chat
//! endpoint, the candidate domain terms Mimir already found are sent with their evidence (class names, doc-comment
//! sentences, field names, existing definitions) and the model is asked for one or two grounded sentences per term.
//! The answers are cached, labelled as model-generated on the pages, and never replace what the static analysis
//! found. Without the flag, without the URL, offline, or when the request fails, the run continues exactly as before.
//!
//! `curl` is the transport, for the same reason it is the Mermaid transport: it is already an optional external tool
//! and keeps the binary free of TLS and HTTP dependencies. The API key is passed through a temporary curl config
//! file (`--header @file`), so it never appears in the process list.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::analyze::split_camel;
use crate::model::{LlmDefinition, LlmKnowledge, Project, Terms};
use crate::textutil::{prefix, squash};

/// Environment variable naming the chat endpoint.
pub const ENV_URL: &str = "MIMIR_LLM_URL";
/// Environment variable naming the model (default `gpt-4o-mini`).
pub const ENV_MODEL: &str = "MIMIR_LLM_MODEL";
/// Environment variable holding the bearer token, when the endpoint wants one.
pub const ENV_API_KEY: &str = "MIMIR_LLM_API_KEY";
/// Environment variable with the request timeout in seconds (default 60).
pub const ENV_TIMEOUT: &str = "MIMIR_LLM_TIMEOUT";
/// Environment variable overriding the reply cache directory.
pub const ENV_CACHE_DIR: &str = "MIMIR_LLM_CACHE_DIR";

/// Candidate terms per run (and therefore the size of the prompt).
pub const MAX_CANDIDATES: usize = 40;
/// Definitions accepted from one reply.
const MAX_DEFINITIONS: usize = 60;
/// Evidence characters kept per candidate.
const MAX_EVIDENCE: usize = 420;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Everything a request needs.
#[derive(Debug, Clone)]
pub struct LlmConfig {
    /// Full chat-completions URL (`https://host/v1/chat/completions`).
    pub url: String,
    /// Model name sent in the request (`gpt-4o-mini` by default).
    pub model: String,
    /// Bearer token, when the endpoint wants one.
    pub api_key: Option<String>,
    /// Request timeout in seconds.
    pub timeout_secs: u64,
    /// Directory holding cached replies and the short-lived header file.
    pub cache_dir: PathBuf,
}

impl LlmConfig {
    /// Read the configuration from the environment; `None` when no URL is configured.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let url = std::env::var(ENV_URL)
            .ok()
            .filter(|u| !u.trim().is_empty())?;
        let model = std::env::var(ENV_MODEL)
            .ok()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| "gpt-4o-mini".to_string());
        let api_key = std::env::var(ENV_API_KEY).ok().filter(|k| !k.is_empty());
        let timeout_secs = std::env::var(ENV_TIMEOUT)
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(60);
        let cache_dir = match std::env::var_os(ENV_CACHE_DIR) {
            Some(dir) => PathBuf::from(dir),
            None => std::env::var_os(crate::html::ENV_CACHE_DIR)
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache/mimir")))?
                .join("llm"),
        };
        Some(Self {
            url,
            model,
            api_key,
            timeout_secs,
            cache_dir,
        })
    }
}

/// One term sent to the model, with the evidence the static analysis found for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Candidate {
    /// The term as it should be explained.
    pub term: String,
    /// What the static analysis knows: classes, docs, fields, projects.
    pub evidence: String,
}

/// A chat transport (the real one is [`CurlChat`]; tests use a fake).
pub trait Chat {
    /// Send `prompt` and return the assistant's reply text.
    ///
    /// # Errors
    /// When the transport fails or the endpoint returns an error.
    fn complete(&self, prompt: &str) -> Result<String>;
}

/// Chat transport over `curl`.
#[derive(Debug, Clone)]
pub struct CurlChat {
    config: LlmConfig,
}

impl CurlChat {
    /// Wrap a configuration in a transport.
    #[must_use]
    pub fn new(config: LlmConfig) -> Self {
        Self { config }
    }

    /// The JSON body of an OpenAI-compatible chat request.
    fn body(&self, prompt: &str) -> Value {
        json!({
            "model": self.config.model,
            "temperature": 0,
            "messages": [
                {"role": "system", "content": SYSTEM_PROMPT},
                {"role": "user", "content": prompt}
            ]
        })
    }
}

impl Chat for CurlChat {
    fn complete(&self, prompt: &str) -> Result<String> {
        let body = self.body(prompt).to_string();
        let mut command = Command::new("curl");
        command
            .arg("--silent")
            .arg("--show-error")
            .arg("--fail")
            .arg("--max-time")
            .arg(self.config.timeout_secs.to_string())
            .arg("--header")
            .arg("Content-Type: application/json")
            .arg("--data-binary")
            .arg("@-");
        let header_file = match self.config.api_key.as_deref() {
            Some(key) => Some(write_header_file(&self.config.cache_dir, key)?),
            None => None,
        };
        if let Some(path) = &header_file {
            command.arg("--header").arg(format!("@{}", path.display()));
        }
        command.arg(&self.config.url);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .context("running curl (is curl installed?)")?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(body.as_bytes())
                .context("writing the request body to curl")?;
        }
        let output = child.wait_with_output().context("waiting for curl")?;
        if let Some(path) = &header_file {
            let _ = std::fs::remove_file(path);
        }
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            let err = prefix(&squash(&err), 300);
            bail!("the LLM endpoint failed ({}): {err}", output.status);
        }
        reply_content(&String::from_utf8_lossy(&output.stdout))
    }
}

/// Write the bearer token to a private curl header file and return its path.
fn write_header_file(dir: &Path, key: &str) -> Result<PathBuf> {
    if key.contains(['\n', '\r']) {
        bail!("MIMIR_LLM_API_KEY contains a newline");
    }
    std::fs::create_dir_all(dir).context("creating the LLM cache directory")?;
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("headers-{}-{n}.curl", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .context("creating the curl header file")?;
    writeln!(file, "Authorization: Bearer {key}").context("writing the curl header")?;
    Ok(path)
}

/// The assistant text of an OpenAI-compatible response.
fn reply_content(body: &str) -> Result<String> {
    let value: Value = serde_json::from_str(body).context("the LLM reply is not JSON")?;
    let choice = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first());
    let content = choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .or_else(|| choice.and_then(|c| c.get("text")).and_then(Value::as_str))
        .context("the LLM reply has no message content")?;
    Ok(content.to_string())
}

/// Ask the model about `candidates`, using and filling the reply cache.
///
/// # Errors
/// When the transport fails or the reply cannot be parsed.
pub fn run(config: &LlmConfig, chat: &dyn Chat, candidates: &[Candidate]) -> Result<LlmKnowledge> {
    let candidates: Vec<Candidate> = candidates
        .iter()
        .filter(|c| !c.term.trim().is_empty())
        .take(MAX_CANDIDATES)
        .cloned()
        .collect();
    if candidates.is_empty() {
        bail!("no domain terms to ask about");
    }
    let prompt = build_prompt(&candidates);
    let cache = config
        .cache_dir
        .join(format!("{}.json", cache_key(&prompt)));
    let reply = match std::fs::read_to_string(&cache) {
        Ok(hit) if !hit.trim().is_empty() => hit,
        _ => {
            let reply = chat.complete(&prompt)?;
            if let Err(e) = cache_reply(&config.cache_dir, &cache, &reply) {
                eprintln!("llm: could not cache the reply: {e}");
            }
            reply
        }
    };
    let definitions = parse_reply(&reply, &candidates);
    if definitions.is_empty() {
        bail!("the LLM reply contained no usable definitions");
    }
    Ok(LlmKnowledge {
        model: config.model.clone(),
        terms_asked: candidates.len(),
        definitions,
    })
}

/// Store a reply, creating the cache directory first.
fn cache_reply(dir: &Path, path: &Path, reply: &str) -> Result<()> {
    std::fs::create_dir_all(dir).context("creating the LLM cache directory")?;
    std::fs::write(path, reply).context("writing the LLM reply cache")?;
    Ok(())
}

/// Stable cache key (FNV-1a 64) of the exact prompt sent.
fn cache_key(prompt: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in prompt.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The system message: what the model is and is not allowed to do.
pub const SYSTEM_PROMPT: &str = "You explain the domain vocabulary of a software portfolio. \
Use only the evidence given; do not invent proper nouns, products or facts. \
Reply with JSON only, no prose and no code fences, in the shape \
{\"definitions\":[{\"term\":\"...\",\"definition\":\"one or two sentences\",\"aliases\":[\"...\"],\"category\":\"concept|process|role|system|metric|other\"}]}. \
Skip a term when the evidence is too thin. Definitions must be in the same language as the evidence.";

/// Build the user prompt from the candidates.
#[must_use]
pub fn build_prompt(candidates: &[Candidate]) -> String {
    let mut out = String::with_capacity(candidates.len() * 200);
    out.push_str("Explain these candidate domain terms from a code portfolio.\n\n");
    for (i, c) in candidates.iter().enumerate() {
        let _ = writeln!(out, "{}. {}", i + 1, prefix(&c.term, 80));
        if !c.evidence.is_empty() {
            let _ = writeln!(
                out,
                "   Evidence: {}",
                prefix(&squash(&c.evidence), MAX_EVIDENCE)
            );
        }
    }
    out.push_str("\nAnswer with JSON only, one entry per term you can ground in the evidence.");
    out
}

/// Parse the model's reply into definitions that match a candidate term.
#[must_use]
pub fn parse_reply(reply: &str, candidates: &[Candidate]) -> Vec<LlmDefinition> {
    let known: BTreeMap<String, &str> = candidates
        .iter()
        .map(|c| (c.term.to_lowercase(), c.term.as_str()))
        .collect();
    let Some(value) = json_body(reply) else {
        return Vec::new();
    };
    let entries: Vec<(Option<&str>, &Value)> = match &value {
        Value::Array(items) => items.iter().map(|v| (None, v)).collect(),
        Value::Object(map) => match map.get("definitions").and_then(Value::as_array) {
            Some(items) => items.iter().map(|v| (None, v)).collect(),
            None => map
                .iter()
                .filter(|(_, v)| v.is_string())
                .map(|(k, v)| (Some(k.as_str()), v))
                .collect(),
        },
        _ => Vec::new(),
    };
    let mut out: Vec<LlmDefinition> = Vec::new();
    for (key, entry) in entries {
        let (term, definition, aliases, category) = match entry {
            Value::Object(o) => (
                o.get("term").and_then(Value::as_str).or(key),
                o.get("definition")
                    .and_then(Value::as_str)
                    .or(if key.is_some() { entry.as_str() } else { None }),
                o.get("aliases"),
                o.get("category").and_then(Value::as_str),
            ),
            Value::String(s) => (key, Some(s.as_str()), None, None),
            _ => (key, None, None, None),
        };
        let Some(term) = term.map(str::trim).filter(|t| !t.is_empty()) else {
            continue;
        };
        let Some(canonical) = known.get(&term.to_lowercase()) else {
            continue;
        };
        let Some(definition) = definition
            .map(str::trim)
            .filter(|d| d.chars().count() >= 10)
        else {
            continue;
        };
        let aliases: Vec<String> = match aliases {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|a| !a.is_empty() && a.len() <= 40)
                .take(6)
                .map(str::to_string)
                .collect(),
            Some(Value::String(s)) => s
                .split(',')
                .map(str::trim)
                .filter(|a| !a.is_empty() && a.len() <= 40)
                .take(6)
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        let category = category
            .map(str::to_lowercase)
            .filter(|c| {
                matches!(
                    c.as_str(),
                    "concept" | "process" | "role" | "system" | "metric" | "other"
                )
            })
            .unwrap_or_else(|| "other".to_string());
        if out
            .iter()
            .any(|d| d.term.to_lowercase() == canonical.to_lowercase())
        {
            continue;
        }
        out.push(LlmDefinition {
            term: (*canonical).to_string(),
            definition: prefix(&squash(definition), 400),
            aliases,
            category,
        });
        if out.len() >= MAX_DEFINITIONS {
            break;
        }
    }
    out
}

/// The JSON value in a reply, tolerating code fences and surrounding prose.
fn json_body(reply: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(reply.trim()) {
        return Some(v);
    }
    let stripped = reply
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if let Ok(v) = serde_json::from_str::<Value>(stripped) {
        return Some(v);
    }
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    serde_json::from_str(reply.get(start..=end)?).ok()
}

/// Candidate terms with the evidence the static analysis already gathered.
#[must_use]
pub fn suggest_terms(projects: &[Project], terms: &Terms) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut insert = |term: &str, evidence: &str, out: &mut Vec<Candidate>| {
        let key = term.trim().to_lowercase();
        if key.len() < 2 || key.len() > 60 {
            return;
        }
        if let Some(&i) = index.get(&key) {
            if let Some(existing) = out.get_mut(i)
                && existing.evidence.len() < MAX_EVIDENCE
                && !existing.evidence.contains(evidence)
            {
                existing.evidence.push_str("; ");
                existing.evidence.push_str(evidence);
            }
        } else {
            index.insert(key, out.len());
            out.push(Candidate {
                term: term.trim().to_string(),
                evidence: prefix(evidence, MAX_EVIDENCE),
            });
        }
    };
    // Documentation definitions and acronyms first: they are the strongest evidence.
    for p in projects {
        for d in &p.defined_terms {
            insert(
                &d.term,
                &format!("{} defines it in {} as: {}", p.name, d.file, d.definition),
                &mut out,
            );
        }
        for a in &p.acronyms {
            insert(
                &a.abbr,
                &format!("{} expands it in {} as: {}", p.name, a.file, a.expansion),
                &mut out,
            );
        }
    }
    // Then the terms the class-name analysis ranks highest.
    let mut ranked: Vec<(&String, &crate::model::TermStat)> = terms.iter().collect();
    ranked.sort_by_key(|(_, d)| std::cmp::Reverse(d.score));
    for (term, stat) in ranked {
        let mut bits: Vec<String> = Vec::new();
        for name in stat.projects.keys().take(3) {
            let Some(p) = projects.iter().find(|p| &p.name == name) else {
                continue;
            };
            let low = term.to_lowercase();
            for c in p
                .classes
                .iter()
                .filter(|c| split_camel(&c.name).iter().any(|t| t.to_lowercase() == low))
            {
                let mut bit = format!("{name} has {} {}", c.kind, c.name);
                if !c.doc.is_empty() {
                    let _ = write!(bit, " (\"{}\")", prefix(&c.doc, 140));
                }
                if let Some(field) = c.fields.first() {
                    let _ = write!(bit, " with field {}", field.0);
                }
                bits.push(bit);
                if bits.len() >= 4 {
                    break;
                }
            }
            if bits.len() >= 4 {
                break;
            }
        }
        if bits.is_empty() {
            bits.push(format!(
                "appears in {}",
                stat.projects.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        insert(term, &bits.join("; "), &mut out);
        if out.len() >= MAX_CANDIDATES * 2 {
            break;
        }
    }
    out.truncate(MAX_CANDIDATES);
    out
}

/// Ask the configured model for definitions, or return `None` when the run did not ask.
///
/// Every failure is reported on stderr and swallowed: model notes are an extra, never a reason for a run to fail.
#[must_use]
pub fn enrich(
    projects: &[Project],
    terms: &Terms,
    enabled: bool,
    offline: bool,
) -> Option<LlmKnowledge> {
    if !enabled {
        return None;
    }
    if offline {
        eprintln!("llm: offline mode, not asking a model");
        return None;
    }
    let Some(config) = LlmConfig::from_env() else {
        eprintln!("llm: {ENV_URL} is not set, skipping model notes");
        return None;
    };
    let candidates = suggest_terms(projects, terms);
    if candidates.is_empty() {
        eprintln!("llm: no candidate terms to ask about");
        return None;
    }
    let chat = CurlChat::new(config.clone());
    match run(&config, &chat, &candidates) {
        Ok(knowledge) => {
            println!(
                "  ({} model definitions for {} terms)",
                knowledge.definitions.len(),
                knowledge.terms_asked
            );
            Some(knowledge)
        }
        Err(e) => {
            eprintln!("llm: {e:#}; continuing without model notes");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Acronym, ClassInfo, DefinedAgg, Project, TermStat};
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct FakeChat {
        reply: String,
        calls: AtomicUsize,
    }

    impl FakeChat {
        fn new(reply: &str) -> Self {
            Self {
                reply: reply.to_string(),
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl Chat for FakeChat {
        fn complete(&self, _prompt: &str) -> Result<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.reply.clone())
        }
    }

    fn config(cache: &Path) -> LlmConfig {
        LlmConfig {
            url: "http://127.0.0.1:9/chat".to_string(),
            model: "test-model".to_string(),
            api_key: None,
            timeout_secs: 5,
            cache_dir: cache.join("llm"),
        }
    }

    fn candidates() -> Vec<Candidate> {
        vec![
            Candidate {
                term: "Invoice".to_string(),
                evidence: "billing has data class Invoice with field id".to_string(),
            },
            Candidate {
                term: "Ledger".to_string(),
                evidence: "payments has object Ledger".to_string(),
            },
        ]
    }

    #[test]
    fn prompt_lists_every_candidate_with_evidence() {
        let p = build_prompt(&candidates());
        assert!(p.contains("1. Invoice"));
        assert!(p.contains("Evidence: billing has data class Invoice"));
        assert!(p.contains("2. Ledger"));
        assert!(p.contains("JSON only"));
    }

    #[test]
    fn parse_accepts_fenced_json_and_rejects_unknown_terms() {
        let reply = r#"Here you go:
```json
{"definitions":[
 {"term":"invoice","definition":"A demand for payment issued to a customer.","aliases":["bill"],"category":"concept"},
 {"term":"Nonsense","definition":"Not in the candidate list at all.","category":"other"},
 {"term":"Ledger","definition":"short","category":"other"}
]}
```"#;
        let defs = parse_reply(reply, &candidates());
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].term, "Invoice");
        assert_eq!(defs[0].aliases, ["bill"]);
        assert_eq!(defs[0].category, "concept");
    }

    #[test]
    fn parse_accepts_a_top_level_array_and_object_map() {
        let array = r#"[{"term":"Invoice","definition":"A demand for payment."}]"#;
        assert_eq!(parse_reply(array, &candidates()).len(), 1);
        let map = r#"{"Invoice":"A demand for payment."}"#;
        assert_eq!(parse_reply(map, &candidates()).len(), 1);
        assert!(parse_reply("not json", &candidates()).is_empty());
    }

    #[test]
    fn run_parses_reply_and_caches_it() {
        let t = tempfile::tempdir().unwrap();
        let cfg = config(t.path());
        let chat = FakeChat::new(
            r#"{"definitions":[{"term":"Invoice","definition":"A demand for payment issued to a customer.","category":"concept"}]}"#,
        );
        let k = run(&cfg, &chat, &candidates()).unwrap();
        assert_eq!(k.model, "test-model");
        assert_eq!(k.terms_asked, 2);
        assert_eq!(k.definitions.len(), 1);
        assert_eq!(chat.calls.load(Ordering::SeqCst), 1);
        // A second run with the same prompt is served from the cache.
        let again = run(&cfg, &chat, &candidates()).unwrap();
        assert_eq!(again.definitions.len(), 1);
        assert_eq!(chat.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn run_reports_a_reply_without_usable_definitions() {
        let t = tempfile::tempdir().unwrap();
        let cfg = config(t.path());
        let chat = FakeChat::new("{\"definitions\":[]}");
        assert!(run(&cfg, &chat, &candidates()).is_err());
    }

    #[test]
    fn suggest_terms_merges_docs_and_class_evidence() {
        let mut p = Project {
            name: "billing".to_string(),
            ..Project::default()
        };
        p.defined_terms.push(crate::model::DefinedTerm {
            term: "Invoice".to_string(),
            definition: "A demand for payment.".to_string(),
            file: "docs/domain.md".to_string(),
        });
        p.acronyms.push(Acronym {
            abbr: "MDM".to_string(),
            expansion: "Master Data Management".to_string(),
            file: "README.md".to_string(),
        });
        p.classes.push(ClassInfo {
            name: "InvoiceLine".to_string(),
            kind: "data class".to_string(),
            doc: "One line of an invoice.".to_string(),
            fields: vec![("amount".to_string(), "Money".to_string())],
            ..ClassInfo::default()
        });
        let mut terms = Terms::new();
        terms.insert(
            "Invoice".to_string(),
            TermStat {
                score: 2,
                projects: [("billing".to_string(), 1)].into_iter().collect(),
                classes: vec!["InvoiceLine".to_string()],
            },
        );
        let cs = suggest_terms(&[p], &terms);
        let invoice = cs.iter().find(|c| c.term == "Invoice").unwrap();
        assert!(invoice.evidence.contains("docs/domain.md"));
        assert!(invoice.evidence.contains("InvoiceLine"));
        assert!(cs.iter().any(|c| c.term == "MDM"));
    }

    #[test]
    fn cache_key_is_stable_and_prompt_specific() {
        assert_eq!(cache_key("a"), cache_key("a"));
        assert_ne!(cache_key("a"), cache_key("b"));
    }

    #[test]
    fn reply_content_reads_openai_and_legacy_shapes() {
        let openai = r#"{"choices":[{"message":{"content":"hello"}}]}"#;
        assert_eq!(reply_content(openai).unwrap(), "hello");
        let legacy = r#"{"choices":[{"text":"hello"}]}"#;
        assert_eq!(reply_content(legacy).unwrap(), "hello");
        assert!(reply_content("{}").is_err());
    }

    #[test]
    fn header_file_is_private_and_removed_on_the_normal_path() {
        let t = tempfile::tempdir().unwrap();
        let path = write_header_file(t.path(), "secret").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("Authorization: Bearer secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn definitions_are_labeled_by_category_and_capped() {
        let reply = format!(
            r#"{{"definitions":[{{"term":"Invoice","definition":"{}","category":"nonsense"}}]}}"#,
            "x".repeat(500)
        );
        let defs = parse_reply(&reply, &candidates());
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].category, "other");
        assert!(defs[0].definition.chars().count() <= 400);
    }

    #[test]
    fn unused_helper_keeps_a_documented_aggregate_import() {
        // The DefinedAgg import keeps the test module honest about the model types it exercises.
        let _ = DefinedAgg::default();
    }
}
