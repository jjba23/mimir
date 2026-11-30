//! Manifest- and text-driven extractors: dependencies, external systems, hosts, configuration, delivery pipeline,
//! decisions and documentation language. Port of the matching parts of `mimir/deep.py`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use regex::{Regex, RegexSet, RegexSetBuilder};
use serde::{Deserialize, Deserializer};

use crate::model::{
    Acronym, ConfigKey, Decision, DefinedTerm, Dependency, DockerInfo, External, Glossary,
    HelmInfo, Runtime, Workflow,
};
use crate::rust;
use crate::textutil::{prefix, re, squash};

/// Group 1 of every match of `rx`.
fn all<'t>(rx: &Regex, text: &'t str) -> impl Iterator<Item = &'t str> {
    rx.captures_iter(text)
        .filter_map(|c| c.get(1))
        .map(|m| m.as_str())
}

/// Group 1 of the first match of `rx`, or `default`.
fn first_or(rx: &Regex, text: &str, default: &str) -> String {
    rx.captures(text)
        .and_then(|c| c.get(1))
        .map_or(default, |m| m.as_str())
        .to_string()
}

/// The file name part of a relative path.
fn base_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Whether `rel` ends with one of `suffixes`.
fn ends_with_any(rel: &str, suffixes: &[&str]) -> bool {
    suffixes.iter().any(|s| rel.ends_with(s))
}

/// A counter that remembers first-seen order, so `most_common` breaks ties like Python's `Counter.most_common`.
#[derive(Default)]
struct Counter {
    counts: HashMap<String, (usize, usize)>,
}

impl Counter {
    fn bump(&mut self, key: &str) {
        let next = self.counts.len();
        match self.counts.get_mut(key) {
            Some(entry) => entry.0 += 1,
            None => {
                self.counts.insert(key.to_string(), (1, next));
            }
        }
    }

    /// The `n` highest counts, ties in first-seen order.
    fn most_common(self, n: usize) -> Vec<(String, usize)> {
        let mut v: Vec<(String, (usize, usize))> = self.counts.into_iter().collect();
        v.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.1.1.cmp(&b.1.1)));
        v.into_iter().take(n).map(|(k, (c, _))| (k, c)).collect()
    }
}

// ====================================================================== dependencies

fn dep(rel: &str, name: String, version: &str, scope: &str, eco: &str) -> Dependency {
    Dependency {
        name,
        version: version.to_string(),
        scope: scope.to_string(),
        eco: eco.to_string(),
        file: rel.to_string(),
    }
}

/// Structured dependencies of one manifest file (`pom.xml`, `build.gradle[.kts]`, `Cargo.toml`, `package.json`,
/// `requirements.txt`, `manifest.scm`, `elpaca-lock.eld`, `flake.nix`, `channels.scm`); other files yield nothing.
pub fn parse_deps(rel: &str, text: &str) -> Vec<Dependency> {
    let base = base_name(rel);
    match base {
        "pom.xml" => maven_deps(rel, text),
        "Cargo.toml" => rust::cargo_manifest(rel, text).deps,
        "package.json" => npm_deps(rel, text),
        "requirements.txt" => pip_deps(rel, text),
        "manifest.scm" => guix_manifest_deps(rel, text),
        "elpaca-lock.eld" => {
            static RX: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*\(([\w.+\-]+)\s+:"));
            all(&RX, text)
                .map(|n| dep(rel, n.to_string(), "", "locked", "elisp"))
                .collect()
        }
        "flake.nix" => {
            static RX: LazyLock<Regex> =
                LazyLock::new(|| re(r#"(?m)^\s*([\w\-]+)\.url\s*=\s*"([^"]+)""#));
            RX.captures_iter(text)
                .map(|m| dep(rel, m[1].to_string(), &m[2], "flake-input", "nix"))
                .collect()
        }
        "channels.scm" => {
            static RX: LazyLock<Regex> = LazyLock::new(|| re(r"\(name\s+'([\w\-]+)\)"));
            all(&RX, text)
                .map(|n| dep(rel, n.to_string(), "", "guix-channel", "guix"))
                .collect()
        }
        b if b.starts_with("build.gradle") => gradle_deps(rel, text),
        _ => Vec::new(),
    }
}

/// `<properties>` of a POM as a name → value map.
fn pom_properties(text: &str) -> HashMap<&str, &str> {
    static PROPS: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<properties>(.*?)</properties>"));
    static PROP: LazyLock<Regex> = LazyLock::new(|| re(r"<([\w.\-]+)>([^<$]+)</([\w.\-]+)>"));
    let Some(block) = PROPS.captures(text).and_then(|c| c.get(1)) else {
        return HashMap::new();
    };
    PROP.captures_iter(block.as_str())
        .filter(|c| c[1] == c[3])
        .filter_map(|c| Some((c.get(1)?.as_str(), c.get(2)?.as_str())))
        .collect()
}

fn maven_deps(rel: &str, t: &str) -> Vec<Dependency> {
    static MANAGED: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?s)<dependencyManagement>.*?</dependencyManagement>"));
    static PARENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<parent>(.*?)</parent>"));
    static DEP: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<dependency>(.*?)</dependency>"));
    static GROUP: LazyLock<Regex> = LazyLock::new(|| re(r"<groupId>([^<]+)"));
    static ARTIFACT: LazyLock<Regex> = LazyLock::new(|| re(r"<artifactId>([^<]+)"));
    static VERSION: LazyLock<Regex> = LazyLock::new(|| re(r"<version>([^<]+)"));
    static SCOPE: LazyLock<Regex> = LazyLock::new(|| re(r"<scope>([^<]+)"));
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| re(r"\$\{([^}]+)\}"));
    let mut out = Vec::new();
    let props = pom_properties(t);
    let managed: Vec<(usize, usize)> = MANAGED.find_iter(t).map(|m| (m.start(), m.end())).collect();
    if let Some(parent) = PARENT.captures(t).and_then(|c| c.get(1)) {
        let p = parent.as_str();
        if let Some(artifact) = ARTIFACT.captures(p) {
            out.push(dep(
                rel,
                artifact[1].to_string(),
                &first_or(&VERSION, p, ""),
                "parent",
                "maven",
            ));
        }
    }
    for m in DEP.captures_iter(t) {
        let (Some(whole), Some(body)) = (m.get(0), m.get(1)) else {
            continue;
        };
        let b = body.as_str();
        let Some(artifact) = ARTIFACT.captures(b) else {
            continue;
        };
        let version = PLACEHOLDER
            .replace_all(&first_or(&VERSION, b, ""), |c: &regex::Captures| {
                props
                    .get(&c[1])
                    .map_or_else(|| c[0].to_string(), |v| (*v).to_string())
            })
            .into_owned();
        let scope = if managed
            .iter()
            .any(|&(s, e)| s <= whole.start() && whole.start() < e)
        {
            "managed".to_string()
        } else {
            SCOPE
                .captures(b)
                .map_or_else(|| "compile".to_string(), |s| s[1].to_string())
        };
        let name = match GROUP.captures(b) {
            Some(g) => format!("{}:{}", &g[1], &artifact[1]),
            None => artifact[1].to_string(),
        };
        out.push(dep(rel, name, &version, &scope, "maven"));
    }
    out
}

fn gradle_deps(rel: &str, t: &str) -> Vec<Dependency> {
    static DEP: LazyLock<Regex> = LazyLock::new(|| {
        re(concat!(
            r"\b(implementation|api|compileOnly|runtimeOnly|testImplementation|testRuntimeOnly|kapt|annotationProcessor|developmentOnly|classpath)",
            r#"\s*\(?\s*["']([\w.\-]+):([\w.\-]+)(?::([^"'$)]+))?["']"#
        ))
    });
    static PLUGIN: LazyLock<Regex> =
        LazyLock::new(|| re(r#"id\s*\(?\s*["']([\w.\-]+)["']\s*\)?\s*version\s*["']([^"']+)"#));
    let mut out: Vec<Dependency> = DEP
        .captures_iter(t)
        .map(|m| {
            dep(
                rel,
                format!("{}:{}", &m[2], &m[3]),
                m.get(4).map_or("", |v| v.as_str()),
                &m[1],
                "gradle",
            )
        })
        .collect();
    out.extend(
        PLUGIN
            .captures_iter(t)
            .map(|m| dep(rel, m[1].to_string(), &m[2], "plugin", "gradle")),
    );
    out
}

/// A JSON object section whose entries keep file order; anything that is not an object reads as empty.
#[derive(Default)]
struct Section(Vec<(String, String)>);

impl<'de> Deserialize<'de> for Section {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Section;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Section, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, serde_json::Value>()? {
                    let v = match v {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    };
                    out.push((k, v));
                }
                Ok(Section(out))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Section, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(Section::default())
            }
            fn visit_bool<E>(self, _: bool) -> Result<Section, E> {
                Ok(Section::default())
            }
            fn visit_i64<E>(self, _: i64) -> Result<Section, E> {
                Ok(Section::default())
            }
            fn visit_u64<E>(self, _: u64) -> Result<Section, E> {
                Ok(Section::default())
            }
            fn visit_f64<E>(self, _: f64) -> Result<Section, E> {
                Ok(Section::default())
            }
            fn visit_str<E>(self, _: &str) -> Result<Section, E> {
                Ok(Section::default())
            }
            fn visit_unit<E>(self) -> Result<Section, E> {
                Ok(Section::default())
            }
            fn visit_none<E>(self) -> Result<Section, E> {
                Ok(Section::default())
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PackageJson {
    dependencies: Section,
    #[serde(rename = "devDependencies")]
    dev: Section,
    #[serde(rename = "peerDependencies")]
    peer: Section,
}

fn npm_deps(rel: &str, t: &str) -> Vec<Dependency> {
    let Ok(pkg) = serde_json::from_str::<PackageJson>(t) else {
        return Vec::new();
    };
    [
        ("runtime", pkg.dependencies),
        ("dev", pkg.dev),
        ("peer", pkg.peer),
    ]
    .into_iter()
    .flat_map(|(scope, section)| section.0.into_iter().map(move |(k, v)| (scope, k, v)))
    .map(|(scope, k, v)| dep(rel, k, &v, scope, "npm"))
    .collect()
}

fn pip_deps(rel: &str, t: &str) -> Vec<Dependency> {
    static RX: LazyLock<Regex> =
        LazyLock::new(|| re(r"^([A-Za-z0-9_.\-]+)\s*(?:\[[^\]]*\])?\s*([=<>~!]=?[^;#\s]*)?"));
    t.lines()
        .filter(|l| !l.starts_with(['#', '-']))
        .filter_map(|l| RX.captures(l.trim()))
        .map(|m| {
            dep(
                rel,
                m[1].to_string(),
                m.get(2).map_or("", |v| v.as_str()),
                "runtime",
                "pip",
            )
        })
        .collect()
}

fn guix_manifest_deps(rel: &str, t: &str) -> Vec<Dependency> {
    static BLOCK: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?s)specifications->manifest\s*'?\(([^)]*)\)"));
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| re(r#""([^"]+)""#));
    BLOCK
        .captures_iter(t)
        .filter_map(|b| b.get(1))
        .flat_map(|b| all(&QUOTED, b.as_str()))
        .map(|n| dep(rel, n.to_string(), "", "guix", "guix"))
        .collect()
}

// ====================================================================== external systems

/// External system label → case-insensitive evidence pattern.
const SYSTEMS: [(&str, &str); 32] = [
    ("MongoDB", r"mongodb|mongock|flamingock|spring\.data\.mongo"),
    ("Kafka", r"kafka"),
    (
        "Confluent Schema Registry",
        r"schema[._-]?registry|kafka-avro-serializer",
    ),
    ("PostgreSQL", r"postgres"),
    ("Oracle DB", r"oracle|ojdbc"),
    ("MySQL / MariaDB", r"mysql|mariadb"),
    ("Redis", r"\bredis|lettuce|jedis"),
    ("Elasticsearch / OpenSearch", r"elasticsearch|opensearch"),
    ("RabbitMQ", r"rabbitmq|amqp"),
    ("Azure Blob / Storage", r"azure-storage|blob\.core\.windows"),
    ("Azure Key Vault", r"key-?vault"),
    ("Azure Service Bus", r"service-?bus"),
    (
        "Azure AD / OIDC",
        r"oauth2|oidc|login\.microsoftonline|azure-spring-boot-starter-active-directory",
    ),
    ("AWS", r"amazonaws|aws-sdk|s3://"),
    ("Google Cloud", r"googleapis|gcloud|google-cloud"),
    ("SMTP / mail", r"spring-boot-starter-mail|\bsmtp\b"),
    ("gRPC", r"\bgrpc\b"),
    ("GraphQL", r"graphql"),
    ("Prometheus / Micrometer", r"prometheus|micrometer"),
    ("OpenTelemetry", r"opentelemetry"),
    ("SonarQube", r"sonar"),
    ("Kubernetes", r"kubernetes|kubectl|\bk8s\b"),
    ("Helm", r"\bhelm\b"),
    ("Terraform", r"terraform"),
    (
        "Docker / OCI registry",
        r"dockerfile|ghcr\.io|docker\.io|\.azurecr\.io",
    ),
    ("GitHub", r"github\.com|github-actions"),
    ("Jira", r"atlassian\.net|\bjira\b"),
    ("Slack", r"slack\.com|slack-"),
    ("Backstage", r"backstage"),
    ("Guix / Nix", r"\bguix\b|\bnix\b|flake\.nix"),
    ("OpenAPI", r"openapi|swagger|springdoc"),
    ("Spring Cloud / Feign", r"feign|spring-cloud"),
];

/// Hosts containing one of these fragments are boilerplate (schemas, licences, CDNs) and ignored.
const NOISE_HOSTS: [&str; 26] = [
    "w3.org",
    "schemas.",
    "example.",
    "localhost",
    "apache.org",
    "shields.io",
    "maven.org",
    "xmlsoap",
    "json-schema.org",
    "springframework.org",
    "spring.io",
    "mozilla.org",
    "gnu.org",
    "opensource.org",
    "creativecommons",
    "xmlns",
    "jcp.org",
    "sun.com",
    "eclipse.org",
    "wikipedia.org",
    "githubusercontent",
    "gstatic",
    "googleapis.com/css",
    "fonts.",
    "cdn.",
    "yaml.org",
];

/// All [`SYSTEMS`] patterns compiled once as a case-insensitive set (index = position in `SYSTEMS`).
static SYSTEM_SET: LazyLock<RegexSet> = LazyLock::new(build_system_set);

/// Compile the static [`SYSTEMS`] patterns; they are constants, so failure is a programming error.
#[allow(clippy::expect_used)] // static patterns only; never depends on input
fn build_system_set() -> RegexSet {
    RegexSetBuilder::new(SYSTEMS.iter().map(|(_, p)| *p))
        .case_insensitive(true)
        .build()
        .expect("invalid system patterns")
}

/// The first 60 000 characters of `t`.
fn head_chars(t: &str, n: usize) -> &str {
    t.char_indices()
        .nth(n)
        .map_or(t, |(i, _)| t.get(..i).unwrap_or(t))
}

/// External systems (databases, brokers, cloud, tooling) evidenced by dependency names or configuration text.
pub fn external_systems(dep_names: &[String], cfg_texts: &[(String, String)]) -> Vec<External> {
    let mut evidence: Vec<Option<String>> = vec![None; SYSTEMS.len()];
    for d in dep_names {
        for i in &SYSTEM_SET.matches(&d.to_lowercase()) {
            if let Some(e) = evidence.get_mut(i) {
                e.get_or_insert_with(|| format!("dependency {d}"));
            }
        }
    }
    for (rel, t) in cfg_texts {
        if evidence.iter().all(Option::is_some) {
            break;
        }
        for i in &SYSTEM_SET.matches(head_chars(t, 60_000)) {
            if let Some(e) = evidence.get_mut(i) {
                e.get_or_insert_with(|| rel.clone());
            }
        }
    }
    SYSTEMS
        .iter()
        .zip(evidence)
        .filter_map(|((label, _), ev)| {
            ev.map(|evidence| External {
                system: (*label).to_string(),
                evidence,
            })
        })
        .collect()
}

/// Hosts referenced in code/config (noise hosts filtered), most common first, at most `limit`.
#[must_use]
pub fn outbound_hosts(texts: &[(String, String)], limit: usize) -> Vec<(String, usize)> {
    static HOST: LazyLock<Regex> =
        LazyLock::new(|| re(r"https?://([A-Za-z0-9][A-Za-z0-9.\-]*\.[A-Za-z]{2,})"));
    let mut counter = Counter::default();
    for (rel, t) in texts {
        if ends_with_any(
            rel,
            &[".md", ".org", ".texi", ".txt", ".json", ".xml", ".lock"],
        ) {
            continue;
        }
        for h in all(&HOST, t) {
            let host = h.to_ascii_lowercase();
            let host = host.trim_end_matches('.');
            if !NOISE_HOSTS.iter().any(|n| host.contains(n)) {
                counter.bump(host);
            }
        }
    }
    counter.most_common(limit)
}

// ====================================================================== configuration

/// Upper bound of reported configuration keys.
const MAX_CONFIG_KEYS: usize = 120;

/// Environment variables and configuration properties read by the project.
pub fn env_and_config(texts: &[(String, String)]) -> Vec<ConfigKey> {
    static RULES: LazyLock<[(Regex, &str, &str); 5]> = LazyLock::new(|| {
        [
            (
                re(
                    r#"(?:getenv|System\.getenv|environ(?:\.get)?|env\.get)\s*[(\[]\s*["']([A-Z_][A-Z0-9_]{2,})["']"#,
                ),
                "env",
                "",
            ),
            (re(r"process\.env\.([A-Z_][A-Z0-9_]{2,})"), "env", ""),
            (re(r"\$\{([A-Z][A-Z0-9_]{2,})(?::-?[^}]*)?\}"), "env", ""),
            (re(r#"@Value\(\s*"\$\{([\w.\-]+)"#), "property", ""),
            (
                re(r#"@ConfigurationProperties\(\s*(?:prefix\s*=\s*)?"([\w.\-]+)""#),
                "property-prefix",
                ".*",
            ),
        ]
    });
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out: Vec<ConfigKey> = Vec::new();
    for (rel, t) in texts {
        if ends_with_any(rel, &[".md", ".org", ".texi", ".json", ".lock"]) {
            continue;
        }
        for (rx, kind, suffix) in RULES.iter() {
            for key in all(rx, t) {
                if out.len() >= MAX_CONFIG_KEYS {
                    return out;
                }
                let key = format!("{key}{suffix}");
                if seen.insert(key.clone()) {
                    out.push(ConfigKey {
                        key,
                        kind: (*kind).to_string(),
                        file: rel.clone(),
                    });
                }
            }
        }
    }
    out
}

// ====================================================================== delivery / runtime

/// The part of a workflow file that follows its top-level `on:` key, up to the next top-level key.
/// Terraform file check; deliberately case-sensitive to keep output identical.
#[allow(clippy::case_sensitive_file_extension_comparisons)]
fn ends_with_tf(base: &str) -> bool {
    base.ends_with(".tf")
}

fn workflow_on_block(t: &str) -> &str {
    static ON: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^on:"));
    let Some(m) = ON.find(t) else { return "" };
    let Some(rest) = t.get(m.end()..) else {
        return "";
    };
    let start = m.end() + (rest.len() - rest.trim_start().len());
    let Some(tail) = t.get(start..) else {
        return "";
    };
    // Lazily extend to the next line that starts with a non-space character (a sentinel line ends the file).
    let mut prev = t.get(..start).and_then(|h| h.chars().next_back());
    let mut end = t.len();
    for (i, c) in tail.char_indices() {
        if prev == Some('\n') && !c.is_whitespace() {
            end = start + i;
            break;
        }
        prev = Some(c);
    }
    t.get(start..end).unwrap_or("")
}

fn workflow(rel: &str, base: &str, t: &str) -> Workflow {
    static TRIGGER: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"\b(push|pull_request|workflow_dispatch|schedule|workflow_call|release|pull_request_target)\b",
        )
    });
    static JOBS: LazyLock<Regex> = LazyLock::new(|| re(r"(?ms)^jobs:\s*\n(.*)"));
    static JOB: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^  ([\w\-]+):\s*$"));
    static NAME: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^name:\s*(.+)$"));
    static USES: LazyLock<Regex> = LazyLock::new(|| re(r"uses:\s*([^\s@]+)"));
    let triggers: BTreeSet<&str> = all(&TRIGGER, workflow_on_block(t)).collect();
    let jobs_text = JOBS
        .captures(t)
        .and_then(|c| c.get(1))
        .map_or("", |m| m.as_str());
    let uses: BTreeSet<&str> = all(&USES, t).filter(|u| u.contains('/')).collect();
    Workflow {
        file: rel.to_string(),
        name: first_or(&NAME, t, base)
            .trim_matches(['"', '\''])
            .to_string(),
        triggers: triggers.into_iter().map(String::from).collect(),
        jobs: all(&JOB, jobs_text).take(12).map(String::from).collect(),
        uses: uses.into_iter().take(10).map(String::from).collect(),
    }
}

fn dockerfile(rel: &str, t: &str) -> DockerInfo {
    static FROM: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^FROM\s+(\S+)"));
    static EXPOSE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^EXPOSE\s+(.+)$"));
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^(?:ENTRYPOINT|CMD)\s+(.+)$"));
    DockerInfo {
        file: rel.to_string(),
        from: all(&FROM, t).map(String::from).collect(),
        expose: all(&EXPOSE, t).map(String::from).collect(),
        entry: prefix(&first_or(&ENTRY, t, ""), 100),
    }
}

fn helm_chart(rel: &str, t: &str) -> HelmInfo {
    static NAME: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^name:\s*(\S+)"));
    static VERSION: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^version:\s*(\S+)"));
    static DEPS: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^\s*-\s*name:\s*(\S+)"));
    HelmInfo {
        file: rel.to_string(),
        name: first_or(&NAME, t, ""),
        version: first_or(&VERSION, t, ""),
        deps: all(&DEPS, t).take(8).map(String::from).collect(),
    }
}

/// CI workflows, Dockerfiles, Helm charts, Terraform resources and Kubernetes kinds.
pub fn runtime_info(texts: &[(String, String)]) -> Runtime {
    static RESOURCE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)^resource\s+"(\w+)""#));
    static MODULE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?m)^module\s+"([\w\-]+)""#));
    static API_VERSION: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^apiVersion:"));
    static KIND: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^kind:\s*(\w+)"));
    let mut rt = Runtime::default();
    let (mut tf, mut k8s) = (Counter::default(), Counter::default());
    for (rel, t) in texts {
        let base = base_name(rel);
        let is_yaml = ends_with_any(rel, &[".yml", ".yaml"]);
        if rel.contains(".github/workflows/") && is_yaml {
            rt.workflows.push(workflow(rel, base, t));
        } else if base == "Dockerfile" || base.starts_with("Dockerfile.") {
            rt.docker.push(dockerfile(rel, t));
        } else if base == "Chart.yaml" {
            rt.helm.push(helm_chart(rel, t));
        } else if ends_with_tf(base) {
            all(&RESOURCE, t).for_each(|r| tf.bump(r));
            all(&MODULE, t).for_each(|m| tf.bump(&format!("module:{m}")));
        } else if is_yaml && API_VERSION.is_match(t) {
            all(&KIND, t).for_each(|k| k8s.bump(k));
        }
    }
    rt.terraform = tf.most_common(25);
    rt.kubernetes = k8s.most_common(15);
    rt
}

// ====================================================================== decisions

/// Architecture decision records found under `adr/`, `adrs/` or `decision(s)/` directories.
#[must_use]
pub fn decisions(texts: &[(String, String)]) -> Vec<Decision> {
    static DIR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^|/)(adr|adrs|decisions?)/"));
    static TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^(?:#|\*)\s+(.+)$"));
    static STATUS: LazyLock<Regex> = LazyLock::new(|| re(r"(?im)^\W*status\W*[:\n ]+\W*(\w+)"));
    let mut out: Vec<Decision> = texts
        .iter()
        .filter(|(rel, _)| ends_with_any(rel, &[".md", ".org"]) && DIR.is_match(rel))
        .map(|(rel, t)| Decision {
            file: rel.clone(),
            title: prefix(first_or(&TITLE, t, rel).trim(), 120),
            status: first_or(&STATUS, t, ""),
        })
        .collect();
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out.truncate(40);
    out
}

// ====================================================================== domain language

/// Whether `abbr` plausibly abbreviates `expansion` (initial letters, allowing one miss).
fn initials_ok(abbr: &str, expansion: &str) -> bool {
    let words = expansion
        .split(|c: char| c.is_whitespace() || c == '-' || c == '/')
        .filter(|w| !w.is_empty());
    let ini: String = words
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    let a = abbr.to_uppercase();
    let alen = a.chars().count();
    if alen < 2 {
        return false;
    }
    if a == ini {
        return true;
    }
    let hits = a.chars().filter(|&ch| ini.contains(ch)).count();
    alen <= ini.chars().count() + 1 && hits + 1 >= alen && a.chars().next() == ini.chars().next()
}

/// Documentation files that feed the glossary and keyword extraction.
fn is_doc(rel: &str) -> bool {
    ends_with_any(rel, &[".md", ".markdown", ".org", ".texi", ".txt"])
}

/// Words that name a document section rather than a domain concept.
static GENERIC_TERMS: LazyLock<BTreeSet<&'static str>> = LazyLock::new(|| {
    "the a an it this that these those we you they i note notes example examples usage install installation license licence summary overview introduction requirements features contents readme todo changelog news contributing development testing configuration options commands references links see also background motivation goals non-goals design architecture api roadmap acknowledgements credits copyright status why what how chapter section appendix table figure index analysis changes limits performance releasing projects project"
        .split_whitespace()
        .collect()
});

/// Strip markup from a term.
fn clean_term(raw: &str) -> String {
    static MARKUP: LazyLock<Regex> = LazyLock::new(|| re(r"[*_`~=]"));
    let t = MARKUP.replace_all(raw, "");
    squash(&t)
        .trim_matches([':', '-', ' ', '.', ',', ';'])
        .to_string()
}

/// Strip markup and trailing punctuation from a definition, capped at 320 characters.
fn clean_definition(raw: &str) -> String {
    static IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r"!\[([^\]]*)\]\([^)]*\)"));
    static MD_LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[([^\]]*)\]\([^)]*\)"));
    static ORG_LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[\[[^\]]*\]\[([^\]]+)\]\]"));
    static PLAIN_LINK: LazyLock<Regex> = LazyLock::new(|| re(r"\[\[([^\]]+)\]\]"));
    static HTML: LazyLock<Regex> = LazyLock::new(|| re(r"</?[A-Za-z][^>]*>"));
    static MARKUP: LazyLock<Regex> = LazyLock::new(|| re(r"[*_`~]"));
    let s = IMAGE.replace_all(raw, "$1");
    let s = MD_LINK.replace_all(&s, "$1");
    let s = ORG_LINK.replace_all(&s, "$1");
    let s = PLAIN_LINK.replace_all(&s, "$1");
    let s = HTML.replace_all(&s, " ");
    let s = MARKUP.replace_all(&s, " ");
    prefix(squash(&s).trim_matches([' ', ':', '-', ',', ';', '.']), 320)
}

/// Whether `term` looks like domain vocabulary rather than a heading or a sentence.
fn plausible_term(term: &str) -> bool {
    let count = term.chars().count();
    if !(2..=50).contains(&count) || !term.chars().any(char::is_alphabetic) {
        return false;
    }
    let low = term.to_lowercase();
    if GENERIC_TERMS.contains(low.as_str()) || low.contains("://") || low.contains('|') {
        return false;
    }
    if low.split_whitespace().count() > 5 || term.ends_with(['.', '!', '?']) {
        return false;
    }
    if low.split_whitespace().next().is_some_and(|w| {
        matches!(
            w,
            "a" | "an" | "the" | "it" | "this" | "that" | "we" | "you"
        )
    }) {
        return false;
    }
    true
}

/// Acronyms and defined terms from Markdown/Org/Texinfo documentation.
///
/// The patterns cover the conventions people actually use: an expansion followed by its abbreviation (or the
/// reverse), a bold or backticked term with a dash or colon, Markdown definition lists, Org description lists,
/// "X is/means/refers to Y" sentences, glossary tables, and a heading followed by its explanation.
pub fn glossary_terms(texts: &[(String, String)]) -> Glossary {
    static FENCE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?is)```.*?```|~~~.*?~~~|#\+begin_src.*?#\+end_src"));
    static LONG_FORM: LazyLock<Regex> = LazyLock::new(|| {
        re(r"\b([A-Z][A-Za-z]+(?:[ \-][A-Za-z]+){1,5})\s+\(([A-Z][A-Z0-9]{1,7})s?\)")
    });
    static ABBR_FIRST: LazyLock<Regex> =
        LazyLock::new(|| re(r"\b([A-Z][A-Z0-9]{1,7})\s+\(([A-Za-z][\w \-/]{4,60})\)"));
    static BOLD: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?m)^\s*[-*+]\s+\*\*([^*\n]{2,40})\*\*\s*(?:[:—–]|-{1,2})\s*(.{10,240})$")
    });
    static TICK: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^\s*[-*+]\s+`([^`\n]{2,40})`\s*(?:[:—–]|-{1,2})\s*(.{10,240})$"));
    static DESCRIPTION: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^\s*[-+]\s+([^:\n\[\]]{2,40}?)\s+::\s+(.{10,240})$"));
    static DASH: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^\s*[-*+]\s+([A-Z][\w \-]{1,40})\s+[—–]\s+(.{10,240})$"));
    static HEADING_DEF: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?m)^(?:#{2,4}|\*{2,4})\s+([A-Za-z][\w \-]{1,40})\s*\n+([A-Z].{20,240})$")
    });
    static IS_DEF: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"\b([A-Z][A-Za-z0-9]+(?:[ \-][A-Z][A-Za-z0-9]+){0,4})\s+(?:is|are|means|refers to|stands for|denotes)\s+(?:a|an|the)?\s*([^.\n]{10,200})",
        )
    });
    static TABLE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?m)^\|\s*\**([^|*\n]{2,40})\**\s*\|\s*([^|\n]{10,240})\|"));
    static ABBR_ROW: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?m)^\s*[-*+]\s+\*{0,2}([A-Z][A-Z0-9]{1,7})\*{0,2}\s*(?::|—|–|-{1,2})\s*([A-Za-z][\w /\-]{4,60})$",
        )
    });
    static GLOSSARY_FILE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)glossary|terminology|vocabulary|concepts"));
    let mut acr: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut defs: BTreeMap<String, (String, String, String)> = BTreeMap::new();
    let add_acr =
        |abbr: &str, expansion: &str, rel: &str, acr: &mut BTreeMap<String, (String, String)>| {
            let abbr = clean_term(abbr).to_uppercase();
            let expansion = clean_definition(expansion);
            if abbr.chars().count() < 2
                || expansion.chars().count() < 4
                || !initials_ok(&abbr, &expansion)
            {
                return;
            }
            acr.entry(abbr)
                .or_insert_with(|| (expansion, rel.to_string()));
        };
    for (rel, t) in texts.iter().filter(|(rel, _)| is_doc(rel)) {
        let body = FENCE.replace_all(t, "");
        for m in LONG_FORM
            .captures_iter(&body)
            .filter(|m| initials_ok(&m[2], &m[1]))
        {
            add_acr(&m[2], &m[1], rel, &mut acr);
        }
        for m in ABBR_FIRST
            .captures_iter(&body)
            .filter(|m| initials_ok(&m[1], &m[2]))
        {
            add_acr(&m[1], &m[2], rel, &mut acr);
        }
        let mut add_def = |term: &str, definition: &str| {
            let term = clean_term(term);
            let definition = clean_definition(definition);
            if !plausible_term(&term)
                || definition.chars().count() < 10
                || !crate::textutil::looks_like_explanation(&definition)
            {
                return;
            }
            let key = term.to_lowercase();
            let glossary = GLOSSARY_FILE.is_match(rel);
            let replace = match defs.get(&key) {
                None => true,
                Some((_, old, old_file)) => {
                    let old_glossary = GLOSSARY_FILE.is_match(old_file);
                    (glossary && !old_glossary)
                        || (glossary == old_glossary
                            && definition.chars().count() > old.chars().count() + 10)
                }
            };
            if replace {
                defs.insert(key, (term, definition, rel.clone()));
            }
        };
        for m in BOLD.captures_iter(&body) {
            if let (Some(term), Some(definition)) = (m.get(1), m.get(2)) {
                add_def(term.as_str(), definition.as_str());
            }
        }
        for m in TICK.captures_iter(&body) {
            if let (Some(term), Some(definition)) = (m.get(1), m.get(2)) {
                add_def(term.as_str(), definition.as_str());
            }
        }
        for m in DESCRIPTION.captures_iter(&body) {
            if let (Some(term), Some(definition)) = (m.get(1), m.get(2)) {
                add_def(term.as_str(), definition.as_str());
            }
        }
        for m in DASH.captures_iter(&body) {
            if let (Some(term), Some(definition)) = (m.get(1), m.get(2)) {
                add_def(term.as_str(), definition.as_str());
            }
        }
        for m in HEADING_DEF.captures_iter(&body) {
            if let (Some(term), Some(definition)) = (m.get(1), m.get(2)) {
                add_def(term.as_str(), definition.as_str());
            }
        }
        for m in IS_DEF.captures_iter(&body) {
            if let (Some(term), Some(definition)) = (m.get(1), m.get(2)) {
                add_def(term.as_str(), definition.as_str());
            }
        }
        if GLOSSARY_FILE.is_match(rel) {
            for m in TABLE
                .captures_iter(&body)
                .filter(|m| !m[1].chars().all(|c| matches!(c, '-' | ':' | ' ')))
            {
                if let (Some(term), Some(definition)) = (m.get(1), m.get(2)) {
                    add_def(term.as_str(), definition.as_str());
                }
            }
            for m in ABBR_ROW.captures_iter(&body) {
                if let (Some(abbr), Some(expansion)) = (m.get(1), m.get(2)) {
                    add_acr(abbr.as_str(), expansion.as_str(), rel, &mut acr);
                }
            }
        }
    }
    Glossary {
        acronyms: acr
            .into_iter()
            .take(60)
            .map(|(abbr, (expansion, file))| Acronym {
                abbr,
                expansion,
                file,
            })
            .collect(),
        defined: defs
            .into_values()
            .take(80)
            .map(|(term, definition, file)| DefinedTerm {
                term,
                definition,
                file,
            })
            .collect(),
    }
}

/// Words that carry no domain meaning.
static STOP: LazyLock<BTreeSet<&'static str>> = LazyLock::new(|| {
    "the and for with that this from are was were will have has had not but you your can all any one use used using when what which their there they them
its into than then also more most some such only other about over under after before each may must should would could shall does did done been being
how why who whom here where while within without between through during these those very just like our out per via etc see new set get run make made
file files project projects code code the true false nil default example examples section note notes following below above first second via add added
term terms definition definitions glossary meaning means called known"
        .split_whitespace()
        .collect()
});

/// Most frequent documentation words (stop words removed), at most `limit`.
pub fn keyword_counts(texts: &[(String, String)], limit: usize) -> BTreeMap<String, usize> {
    static FRONT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)\A\s*---.*?\n---"));
    static STRIP: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?is:```.*?```|~~~.*?~~~)|(?is:#\+begin_\w+.*?#\+end_\w+)|https?://\S+|!\[[^\]]*\]\([^)]*\)|\[\[[^\]]*\]\[[^\]]*\]\]|\[\[[^\]]*\]\]|\[[^\]]*\]\([^)]*\)|<[^>]+>|(?m:^[ \t]*#\+.*$)|(?ms:^[ \t]*:PROPERTIES:.*?:END:)|(?m:^[ \t]*:[\w-]+:.*$)|(?m:^[ \t]*[-+][ \t]+\[[ xX-]\][ \t]*)|(?m:^[ \t]*[*#]+[ \t]+)",
        )
    });
    static MARKUP: LazyLock<Regex> = LazyLock::new(|| re(r"[*_`~=]"));
    static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z][A-Za-z-]{2,}"));
    let mut counter = Counter::default();
    let mut word = String::new();
    for (_, t) in texts.iter().filter(|(rel, _)| is_doc(rel)) {
        let body = FRONT.replace(t, " ");
        let body = STRIP.replace_all(&body, " ");
        let body = MARKUP.replace_all(&body, " ");
        for w in WORD.find_iter(&body) {
            word.clear();
            word.push_str(w.as_str());
            word.make_ascii_lowercase();
            if !STOP.contains(word.as_str()) {
                counter.bump(&word);
            }
        }
    }
    counter.most_common(limit).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(rel: &str, text: &str) -> (String, String) {
        (rel.to_string(), text.to_string())
    }

    fn names(d: &[Dependency]) -> Vec<String> {
        d.iter()
            .map(|d| format!("{}@{}[{}]", d.name, d.version, d.scope))
            .collect()
    }

    #[test]
    fn maven_with_properties_parent_and_managed() {
        let pom = r"<project><parent><groupId>o</groupId><artifactId>boot-parent</artifactId><version>3.1</version></parent>
<properties><kotlin.version>1.9</kotlin.version></properties>
<dependencyManagement><dependencies><dependency><groupId>g</groupId><artifactId>bom</artifactId><version>1</version></dependency></dependencies></dependencyManagement>
<dependencies>
<dependency><groupId>org.jetbrains</groupId><artifactId>kotlin</artifactId><version>${kotlin.version}</version></dependency>
<dependency><artifactId>nogroup</artifactId><version>${unknown}</version><scope>test</scope></dependency>
<dependency><groupId>x</groupId></dependency>
</dependencies></project>";
        let d = parse_deps("a/pom.xml", pom);
        assert_eq!(
            names(&d),
            vec![
                "boot-parent@3.1[parent]",
                "g:bom@1[managed]",
                "org.jetbrains:kotlin@1.9[compile]",
                "nogroup@${unknown}[test]"
            ]
        );
        assert!(d.iter().all(|x| x.eco == "maven" && x.file == "a/pom.xml"));
        assert!(parse_deps("pom.xml", "<broken").is_empty());
    }

    #[test]
    fn gradle_dependencies_and_plugins() {
        let g = "plugins { id(\"org.springframework.boot\") version \"3.1.0\" }\ndependencies {\n implementation(\"org.a:b:1.2\")\n testImplementation 'x.y:z'\n}";
        let d = parse_deps("build.gradle.kts", g);
        assert_eq!(
            names(&d),
            vec![
                "org.a:b@1.2[implementation]",
                "x.y:z@[testImplementation]",
                "org.springframework.boot@3.1.0[plugin]"
            ]
        );
        assert_eq!(d[0].eco, "gradle");
    }

    #[test]
    fn package_json_keeps_file_order_and_survives_garbage() {
        let j = r#"{"name":"x","devDependencies":{"zeta":"1","alpha":"^2"},"dependencies":{"b":"1"},"peerDependencies":[1]}"#;
        assert_eq!(
            names(&parse_deps("web/package.json", j)),
            vec!["b@1[runtime]", "zeta@1[dev]", "alpha@^2[dev]"]
        );
        assert!(parse_deps("package.json", "{not json").is_empty());
        assert!(parse_deps("package.json", "[1,2]").is_empty());
        assert!(parse_deps("package.json", r#"{"dependencies":null}"#).is_empty());
        assert!(parse_deps("package.json", "").is_empty());
    }

    #[test]
    fn requirements_txt() {
        let r = "# c\n-r other.txt\nrequests==2.0\nflask[async]>=1.0 ; python_version\nnumpy\n  pandas ~=1.2  # x\n\n";
        assert_eq!(
            names(&parse_deps("requirements.txt", r)),
            vec![
                "requests@==2.0[runtime]",
                "flask@>=1.0[runtime]",
                "numpy@[runtime]",
                "pandas@~=1.2[runtime]"
            ]
        );
    }

    #[test]
    fn scheme_nix_and_elisp_manifests() {
        let m = "(specifications->manifest '(\"git\" \"emacs\"))";
        assert_eq!(
            names(&parse_deps("manifest.scm", m)),
            vec!["git@[guix]", "emacs@[guix]"]
        );
        assert!(parse_deps("manifest.scm", "(specifications->manifest '(\"git\"").is_empty());
        assert_eq!(
            names(&parse_deps(
                "channels.scm",
                "(channel (name 'guix) (name 'nonguix))"
            )),
            vec!["guix@[guix-channel]", "nonguix@[guix-channel]"]
        );
        assert_eq!(
            names(&parse_deps(
                "elpaca-lock.eld",
                "(\n (magit :rev 1)\n (evil :x 2))"
            )),
            vec!["magit@[locked]", "evil@[locked]"]
        );
        let f = "  nixpkgs.url = \"github:NixOS/nixpkgs\";\n  home.url = \"x\";";
        assert_eq!(
            names(&parse_deps("flake.nix", f)),
            vec![
                "nixpkgs@github:NixOS/nixpkgs[flake-input]",
                "home@x[flake-input]"
            ]
        );
        assert!(parse_deps("README.md", "anything").is_empty());
    }

    #[test]
    fn externals_from_dependencies_then_config() {
        let deps = vec![
            "org.apache.kafka:kafka-clients".to_string(),
            "Redis".to_string(),
        ];
        let cfg = vec![
            t("a.yml", "url: jdbc:postgresql://h"),
            t("b.yml", "kafka again"),
        ];
        let e = external_systems(&deps, &cfg);
        let got: Vec<_> = e
            .iter()
            .map(|x| (x.system.as_str(), x.evidence.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Kafka", "dependency org.apache.kafka:kafka-clients"),
                ("PostgreSQL", "a.yml"),
                ("Redis", "dependency Redis")
            ]
        );
        assert!(external_systems(&[], &[]).is_empty());
        assert_eq!(
            external_systems(&[], &[t("x", "uses a K8S cluster")])[0].system,
            "Kubernetes"
        );
    }

    #[test]
    fn externals_ignore_text_beyond_60k_chars() {
        let text = format!("{}kafka", "é".repeat(60_000));
        assert!(external_systems(&[], &[t("x.yml", &text)]).is_empty());
    }

    #[test]
    fn hosts_filter_noise_and_order_by_count_then_first_seen() {
        let texts = vec![
            t(
                "a.kt",
                "https://api.b.com/x http://API.a.com https://api.b.com. http://www.w3.org/x https://localhost/y https://a.example.org",
            ),
            t("README.md", "https://skipped.com https://skipped.com"),
            t("b.kt", "https://zed.io/ https://api.a.com"),
        ];
        assert_eq!(
            outbound_hosts(&texts, 15),
            vec![
                ("api.b.com".to_string(), 2),
                ("api.a.com".to_string(), 2),
                ("zed.io".to_string(), 1)
            ]
        );
        assert_eq!(outbound_hosts(&texts, 1).len(), 1);
        assert_eq!(
            outbound_hosts(&[], 5),
            [] as [(std::string::String, usize); 0]
        );
    }

    #[test]
    fn config_keys_by_kind_and_dedup() {
        let src = r#"System.getenv("DB_URL"); os.environ.get('API_KEY'); process.env.NODE_PORT; ${TOKEN:-x} ${lower}
@Value("${app.name:x}") @ConfigurationProperties(prefix = "app.cfg") @ConfigurationProperties("other") getenv("DB_URL") getenv("ab")"#;
        let c = env_and_config(&[t("A.kt", src), t("doc.md", "getenv(\"IGNORED\")")]);
        let got: Vec<_> = c
            .iter()
            .map(|k| (k.key.as_str(), k.kind.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("DB_URL", "env"),
                ("API_KEY", "env"),
                ("NODE_PORT", "env"),
                ("TOKEN", "env"),
                ("app.name", "property"),
                ("app.cfg.*", "property-prefix"),
                ("other.*", "property-prefix")
            ]
        );
        assert_eq!(c[0].file, "A.kt");
    }

    #[test]
    fn config_keys_capped_at_120() {
        let src: String = (0..200)
            .map(|i| format!("${{KEY_{i:03}}} "))
            .collect::<Vec<_>>()
            .concat();
        let c = env_and_config(&[t("a.sh", &src)]);
        assert_eq!(c.len(), 120);
        assert_eq!(c[119].key, "KEY_119");
    }

    #[test]
    fn runtime_workflow_docker_helm_tf_k8s() {
        let wf = "name: \"CI\"\non:\n  push:\n    branches: [main]\n  pull_request_target:\njobs:\n  build:\n    runs-on: x\n    steps:\n      - uses: actions/checkout@v4\n      - uses: org/repo/.github/workflows/w.yml@main\n      - uses: ./local\n  deploy:\n    needs: build\n";
        let texts = vec![
            t(".github/workflows/ci.yml", wf),
            t(
                "Dockerfile",
                "FROM a:1\nFROM b\nEXPOSE 80 443\nENTRYPOINT [\"x\"]",
            ),
            t("svc/Dockerfile.dev", "FROM c"),
            t(
                "chart/Chart.yaml",
                "name: mychart\nversion: 0.1.0\ndependencies:\n  - name: pg\n  - name: redis",
            ),
            t(
                "main.tf",
                "resource \"aws_s3\" \"a\" {}\nresource \"aws_s3\" \"b\" {}\nmodule \"net\" {}",
            ),
            t(
                "k.yaml",
                "apiVersion: v1\nkind: Deployment\n---\nkind: Service\n---\nkind: Deployment",
            ),
            t("other.yaml", "kind: Ignored"),
        ];
        let rt = runtime_info(&texts);
        assert_eq!(rt.workflows.len(), 1);
        let w = &rt.workflows[0];
        assert_eq!(w.name, "CI");
        assert_eq!(w.triggers, vec!["pull_request_target", "push"]);
        assert_eq!(w.jobs, vec!["build", "deploy"]);
        assert_eq!(
            w.uses,
            vec![
                "./local",
                "actions/checkout",
                "org/repo/.github/workflows/w.yml"
            ]
        );
        assert_eq!(rt.docker.len(), 2);
        assert_eq!(rt.docker[0].from, vec!["a:1", "b"]);
        assert_eq!(rt.docker[0].expose, vec!["80 443"]);
        assert_eq!(rt.docker[0].entry, "[\"x\"]");
        assert_eq!(rt.helm[0].name, "mychart");
        assert_eq!(rt.helm[0].version, "0.1.0");
        assert_eq!(rt.helm[0].deps, vec!["pg", "redis"]);
        assert_eq!(
            rt.terraform,
            vec![("aws_s3".to_string(), 2), ("module:net".to_string(), 1)]
        );
        assert_eq!(
            rt.kubernetes,
            vec![("Deployment".to_string(), 2), ("Service".to_string(), 1)]
        );
        assert!(runtime_info(&[]).is_empty());
    }

    #[test]
    fn workflow_without_on_or_jobs_is_tolerated() {
        let rt = runtime_info(&[t(".github/workflows/x.yaml", "steps: []")]);
        let w = &rt.workflows[0];
        assert_eq!(w.name, "x.yaml");
        assert!(w.triggers.is_empty() && w.jobs.is_empty() && w.uses.is_empty());
        let rt = runtime_info(&[t(
            ".github/workflows/y.yml",
            "on: [push, workflow_dispatch]\nname: Y",
        )]);
        assert_eq!(rt.workflows[0].triggers, vec!["push", "workflow_dispatch"]);
    }

    #[test]
    fn decisions_sorted_and_filtered() {
        let texts = vec![
            t("docs/adr/0002-b.md", "# Use B\n\nStatus: Accepted\n"),
            t("docs/adr/0001-a.md", "# Use A\n\n## Status\n\nProposed\n"),
            t("Decisions/x.org", "no title here"),
            t("docs/adr/img.png", "x"),
            t("src/adrenaline/x.md", "# nope"),
        ];
        let d = decisions(&texts);
        let got: Vec<_> = d
            .iter()
            .map(|d| (d.file.as_str(), d.title.as_str(), d.status.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Decisions/x.org", "Decisions/x.org", ""),
                ("docs/adr/0001-a.md", "Use A", "Proposed"),
                ("docs/adr/0002-b.md", "Use B", "Accepted")
            ]
        );
    }

    #[test]
    fn decision_title_truncated() {
        let d = decisions(&[t("adr/a.md", &format!("# {}", "x".repeat(300)))]);
        assert_eq!(d[0].title.chars().count(), 120);
    }

    #[test]
    fn initials_rules() {
        assert!(initials_ok("API", "Application Programming Interface"));
        assert!(initials_ok("CTMS", "Contract Management System"));
        assert!(initials_ok("rest", "Representational State-Transfer"));
        assert!(!initials_ok("X", "Xylophone"));
        assert!(!initials_ok("ABC", ""));
        assert!(!initials_ok("QZ", "Some Words Here"));
    }

    #[test]
    fn glossary_acronyms_definitions_and_tables() {
        let md = "the Application Programming Interface (API) is key. SLA (Service Level Agreement) matters.\n\
- **Order**: a purchase request made by customer\n- Term :: some long enough definition here\n```\nFoo Bar Baz (FBB) hidden\n```\n";
        let table = "| Term | Meaning |\n|---|---|\n| **Basket** | collection of items to buy |\n";
        let g = glossary_terms(&[
            t("README.md", md),
            t("docs/glossary.md", table),
            t("x.rs", "Foo Bar Baz (FBB)"),
        ]);
        let acr: Vec<_> = g
            .acronyms
            .iter()
            .map(|a| (a.abbr.as_str(), a.expansion.as_str()))
            .collect();
        assert_eq!(
            acr,
            vec![
                ("API", "Application Programming Interface"),
                ("SLA", "Service Level Agreement")
            ]
        );
        let defs: Vec<_> = g
            .defined
            .iter()
            .map(|d| (d.term.as_str(), d.definition.as_str()))
            .collect();
        assert_eq!(
            defs,
            vec![
                ("Basket", "collection of items to buy"),
                ("Order", "a purchase request made by customer"),
                ("Term", "some long enough definition here"),
            ]
        );
        assert_eq!(g.defined[0].file, "docs/glossary.md");
        assert!(glossary_terms(&[]).acronyms.is_empty());
    }

    #[test]
    fn keywords_strip_code_links_and_stop_words() {
        let md = "Billing service handles billing. The service https://billing.example.com and [[link]]\n```\nsecret secret\n```\nBilling Invoices";
        let k = keyword_counts(&[t("a.md", md), t("b.rs", "ignored ignored")], 80);
        assert_eq!(k.get("billing"), Some(&3));
        assert_eq!(k.get("service"), Some(&2));
        assert_eq!(k.get("invoices"), Some(&1));
        assert!(!k.contains_key("secret") && !k.contains_key("ignored"));
        assert_eq!(keyword_counts(&[t("a.md", md)], 1).len(), 1);
        assert!(keyword_counts(&[], 5).is_empty());
    }
}
