"""Deeper static analysis: dependencies, architecture, design patterns, integrations, delivery pipeline, decisions and domain language.

Everything here is heuristic (regexes, name conventions, import graphs); nothing is executed.
"""
from __future__ import annotations

import json
import math
import re
from collections import Counter, defaultdict
from collections.abc import Callable
from pathlib import Path
from typing import cast

from .models import (
    Acronym, AcronymAgg, ArchInput, ArchStyle, ClassInfo, ComponentGraph, ComponentMetric, ConfigKey, ContextPair, Decision, DefinedAgg, DefinedTerm, Dependency,
    DockerInfo, External, Glossary, HelmInfo, Insights, JvmDetails, Pattern, Project, Runtime, SharedDep, Symbol, Workflow,
)
from .textutil import CLASS_RE, first, kdoc_before, read


def _all(pattern: str, text: str, flags: int = 0) -> list[str]:
    """Group 1 of every match of a single-group pattern (typed replacement for ``re.findall``)."""
    return [m.group(1) for m in re.finditer(pattern, text, flags)]


# ====================================================================== dependencies
def parse_deps(rel: str, t: str) -> list[Dependency]:
    out: list[Dependency] = []
    base = rel.rsplit("/", 1)[-1]

    def add(name: str, version: str = "", scope: str = "", eco: str = "") -> None:
        out.append({"name": name, "version": version, "scope": scope, "eco": eco, "file": rel})

    if base == "pom.xml":
        props: dict[str, str] = {
            pm0.group(1): pm0.group(2)
            for pm0 in re.finditer(r"<([\w.\-]+)>([^<$]+)</\1>", first(r"<properties>(.*?)</properties>", t, flags=re.S))
        }
        managed = [(m.start(), m.end()) for m in re.finditer(r"<dependencyManagement>.*?</dependencyManagement>", t, re.S)]
        pm = re.search(r"<parent>(.*?)</parent>", t, re.S)
        if pm:
            g = re.search(r"<artifactId>([^<]+)", pm.group(1))
            v = re.search(r"<version>([^<]+)", pm.group(1))
            if g:
                add(g.group(1), v.group(1) if v else "", "parent", "maven")
        for m in re.finditer(r"<dependency>(.*?)</dependency>", t, re.S):
            b = m.group(1)
            g, a = re.search(r"<groupId>([^<]+)", b), re.search(r"<artifactId>([^<]+)", b)
            if not a:
                continue
            v, s = re.search(r"<version>([^<]+)", b), re.search(r"<scope>([^<]+)", b)
            ver = v.group(1) if v else ""

            def subst(x: re.Match[str]) -> str:
                return props.get(x.group(1), x.group(0))

            ver = re.sub(r"\$\{([^}]+)\}", subst, ver)
            scope = "managed" if any(s0 <= m.start() < e0 for s0, e0 in managed) else (s.group(1) if s else "compile")
            add(f"{g.group(1) + ':' if g else ''}{a.group(1)}", ver, scope, "maven")
    elif base.startswith("build.gradle"):
        for m in re.finditer(r"\b(implementation|api|compileOnly|runtimeOnly|testImplementation|testRuntimeOnly|kapt|annotationProcessor|developmentOnly|classpath)"
                             + r"\s*\(?\s*[\"']([\w.\-]+):([\w.\-]+)(?::([^\"'$)]+))?[\"']", t):
            add(f"{m.group(2)}:{m.group(3)}", m.group(4) or "", m.group(1), "gradle")
        for m in re.finditer(r"id\s*\(?\s*[\"']([\w.\-]+)[\"']\s*\)?\s*version\s*[\"']([^\"']+)", t):
            add(m.group(1), m.group(2), "plugin", "gradle")
    elif base == "package.json":
        try:
            j: object = cast(object, json.loads(t))
            if isinstance(j, dict):
                jd = cast(dict[str, object], j)
                for key in ("dependencies", "devDependencies", "peerDependencies"):
                    section: object = jd.get(key) or {}
                    if isinstance(section, dict):
                        for k, v in cast(dict[str, object], section).items():
                            add(k, str(v), key.replace("Dependencies", "").replace("dependencies", "runtime") or "runtime", "npm")
        except ValueError:
            pass
    elif base == "requirements.txt":
        for line in t.splitlines():
            m = re.match(r"^([A-Za-z0-9_.\-]+)\s*(?:\[[^\]]*\])?\s*([=<>~!]=?[^;#\s]*)?", line.strip())
            if m and not line.startswith(("#", "-")):
                add(m.group(1), m.group(2) or "", "runtime", "pip")
    elif base == "manifest.scm":
        for blk in re.finditer(r"specifications->manifest\s*'?\(([^)]*)\)", t, re.S):
            for sm in re.finditer(r'"([^"]+)"', blk.group(1)):
                add(sm.group(1), "", "guix", "guix")
    elif base == "elpaca-lock.eld":
        for m in re.finditer(r"^\s*\(([\w.+\-]+)\s+:", t, re.M):
            add(m.group(1), "", "locked", "elisp")
    elif base == "flake.nix":
        for m in re.finditer(r"^\s*([\w\-]+)\.url\s*=\s*\"([^\"]+)\"", t, re.M):
            add(m.group(1), m.group(2), "flake-input", "nix")
    elif base == "channels.scm":
        for m in re.finditer(r"\(name\s+'([\w\-]+)\)", t):
            add(m.group(1), "", "guix-channel", "guix")
    return out


# ====================================================================== external systems
SYSTEMS: list[tuple[str, str]] = [
    ("MongoDB", r"mongodb|mongock|flamingock|spring\.data\.mongo"), ("Kafka", r"kafka"),
    ("Confluent Schema Registry", r"schema[._-]?registry|kafka-avro-serializer"), ("PostgreSQL", r"postgres"),
    ("Oracle DB", r"oracle|ojdbc"), ("MySQL / MariaDB", r"mysql|mariadb"), ("Redis", r"\bredis|lettuce|jedis"),
    ("Elasticsearch / OpenSearch", r"elasticsearch|opensearch"), ("RabbitMQ", r"rabbitmq|amqp"),
    ("Azure Blob / Storage", r"azure-storage|blob\.core\.windows"), ("Azure Key Vault", r"key-?vault"),
    ("Azure Service Bus", r"service-?bus"), ("Azure AD / OIDC", r"oauth2|oidc|login\.microsoftonline|azure-spring-boot-starter-active-directory"),
    ("AWS", r"amazonaws|aws-sdk|s3://"), ("Google Cloud", r"googleapis|gcloud|google-cloud"),
    ("SMTP / mail", r"spring-boot-starter-mail|\bsmtp\b"), ("gRPC", r"\bgrpc\b"), ("GraphQL", r"graphql"),
    ("Prometheus / Micrometer", r"prometheus|micrometer"), ("OpenTelemetry", r"opentelemetry"),
    ("SonarQube", r"sonar"), ("Kubernetes", r"kubernetes|kubectl|\bk8s\b"), ("Helm", r"\bhelm\b"),
    ("Terraform", r"terraform"), ("Docker / OCI registry", r"dockerfile|ghcr\.io|docker\.io|\.azurecr\.io"),
    ("GitHub", r"github\.com|github-actions"), ("Jira", r"atlassian\.net|\bjira\b"), ("Slack", r"slack\.com|slack-"),
    ("Backstage", r"backstage"), ("Guix / Nix", r"\bguix\b|\bnix\b|flake\.nix"),
    ("OpenAPI", r"openapi|swagger|springdoc"), ("Spring Cloud / Feign", r"feign|spring-cloud"),
]
NOISE_HOSTS: tuple[str, ...] = ("w3.org", "schemas.", "example.", "localhost", "apache.org", "shields.io", "maven.org", "xmlsoap", "json-schema.org",
               "springframework.org", "spring.io", "mozilla.org", "gnu.org", "opensource.org", "creativecommons", "xmlns", "jcp.org",
               "sun.com", "eclipse.org", "wikipedia.org", "githubusercontent", "gstatic", "googleapis.com/css", "fonts.", "cdn.", "yaml.org")


def external_systems(dep_names: list[str], cfg_texts: list[tuple[str, str]]) -> list[External]:
    hay = [(f"dependency {d}", d.lower()) for d in dep_names]
    out: list[External] = []
    for label, pat in SYSTEMS:
        rx = re.compile(pat, re.I)
        ev = next((src for src, h in hay if rx.search(h)), None)
        if not ev:
            ev = next((rel for rel, t in cfg_texts if rx.search(t[:60_000])), None)
        if ev:
            out.append({"system": label, "evidence": ev})
    return out


def outbound_hosts(texts: list[tuple[str, str]], limit: int = 15) -> list[tuple[str, int]]:
    c: Counter[str] = Counter()
    for rel, t in texts:
        if rel.endswith((".md", ".org", ".texi", ".txt", ".json", ".xml", ".lock")):
            continue
        for hm in re.finditer(r"https?://([A-Za-z0-9][A-Za-z0-9.\-]*\.[A-Za-z]{2,})", t):
            h = hm.group(1).lower().rstrip(".")
            if not any(n in h for n in NOISE_HOSTS):
                c[h] += 1
    return c.most_common(limit)


def env_and_config(texts: list[tuple[str, str]]) -> list[ConfigKey]:
    seen: dict[str, ConfigKey] = {}

    def add(key: str, kind: str, rel: str) -> None:
        if key not in seen and len(seen) < 120:
            seen[key] = {"key": key, "kind": kind, "file": rel}
    for rel, t in texts:
        if rel.endswith((".md", ".org", ".texi", ".json", ".lock")):
            continue
        for m in re.finditer(r"(?:getenv|System\.getenv|environ(?:\.get)?|env\.get)\s*[\(\[]\s*[\"']([A-Z_][A-Z0-9_]{2,})[\"']", t):
            add(m.group(1), "env", rel)
        for m in re.finditer(r"process\.env\.([A-Z_][A-Z0-9_]{2,})", t):
            add(m.group(1), "env", rel)
        for m in re.finditer(r"\$\{([A-Z][A-Z0-9_]{2,})(?::-?[^}]*)?\}", t):
            add(m.group(1), "env", rel)
        for m in re.finditer(r"@Value\(\s*\"\$\{([\w.\-]+)", t):
            add(m.group(1), "property", rel)
        for m in re.finditer(r"@ConfigurationProperties\(\s*(?:prefix\s*=\s*)?\"([\w.\-]+)\"", t):
            add(m.group(1) + ".*", "property-prefix", rel)
    return list(seen.values())


# ====================================================================== JVM details
STEREOTYPES: list[str] = ["RestController", "Controller", "Service", "Component", "Repository", "Configuration", "Entity", "Document", "KafkaListener",
               "Scheduled", "FeignClient", "Bean", "ControllerAdvice", "EnableScheduling", "SpringBootApplication", "ConfigurationProperties"]
KT_FUN = re.compile(r"^[ \t]*((?:(?:public|private|protected|internal|override|suspend|inline|open|abstract|operator|infix)\s+)*)fun\s+(?:<[^>\n]*>\s*)?(?:[\w.<>?, ]+\.)?(\w+)\s*\(", re.M)
JAVA_METHOD = re.compile(r"^[ \t]*public\s+(?:static\s+)?(?:final\s+)?(?:synchronized\s+)?[\w<>\[\], ?.]+\s+(\w+)\s*\(", re.M)


def _supers(header: str, kotlin: bool) -> list[str]:
    header = header.split("{")[0]
    names: list[str] = []

    def caps(txt: str) -> list[str]:
        return _all(r"\b([A-Z]\w*)\b", txt)

    if kotlin:
        i = header.find("(")
        rest = header
        if i >= 0 and (":" not in header[:i]):
            depth, j = 0, i
            while j < len(header):
                depth += header[j] == "("
                depth -= header[j] == ")"
                if depth == 0:
                    break
                j += 1
            rest = header[j + 1:]
        m = re.search(r":\s*(.+)", rest, re.S)
        if m:
            txt = re.sub(r"\([^()]*\)", "", m.group(1))
            names = caps(re.sub(r"<[^<>]*>", "", txt))
    else:
        for kw in ("extends", "implements"):
            m = re.search(kw + r"\s+([\w<>.,\s?]+?)(?=\s+(?:implements|extends|permits)\b|\s*\{|$)", header, re.S)
            if m:
                names += caps(re.sub(r"<[^<>]*>", "", m.group(1)))
    return list(dict.fromkeys(names))[:6]


def jvm_details(path: Path, files: list[Path], classes: list[ClassInfo]) -> JvmDetails:
    by_key: dict[tuple[str, str], ClassInfo] = {(c["path"], c["name"]): c for c in classes}
    imports_by_file: list[tuple[str, str, list[str]]] = []
    produced: set[str] = set()
    consumed: set[str] = set()
    stereo: Counter[str] = Counter()
    for p in files:
        if p.suffix not in (".kt", ".java"):
            continue
        rel = str(p.relative_to(path))
        if "/test/" in rel or "src/test" in rel:
            continue
        text = read(p)
        if not text:
            continue
        kotlin = p.suffix == ".kt"
        pk = re.search(r"^package\s+([\w.]+)", text, re.M)
        imports_by_file.append((rel, pk.group(1) if pk else "", _all(r"^import\s+([\w.]+)", text, re.M)))
        for a in _all(r"^[ \t]*@(\w+)", text, re.M):
            if a in STEREOTYPES:
                stereo[a] += 1
        for m in re.finditer(r"@KafkaListener\([^)]*?topics?\s*=\s*\[?\s*\"([^\"$]+)\"", text):
            consumed.add(m.group(1))
        for m in re.finditer(r"(?:kafkaTemplate|template|producer)\w*\.send\(\s*\"([^\"$]+)\"", text, re.I):
            produced.add(m.group(1))
        spans: list[tuple[int, list[tuple[str, str]]]] = []
        for cm in CLASS_RE.finditer(text):
            c = by_key.get((rel, cm.group(3)))
            if not c:
                continue
            c["supers"] = _supers(text[cm.end(): cm.end() + 500], kotlin)
            above = text[max(0, cm.start() - 400): cm.start()].splitlines()[-6:]
            c["annotations"] = sorted({a for ln in above for a in _all(r"@(\w+)", ln)})[:6]
            methods: list[tuple[str, str]] = []
            c["methods"] = methods
            spans.append((cm.start(), methods))
        if spans:
            rx = KT_FUN if kotlin else JAVA_METHOD
            for mm in rx.finditer(text):
                if kotlin and "private" in mm.group(1):
                    continue
                owner: list[tuple[str, str]] | None = None
                for pos, methods_of in spans:
                    if pos < mm.start():
                        owner = methods_of
                if owner is not None and len(owner) < 20:
                    owner.append((mm.group(2 if kotlin else 1), kdoc_before(text, mm.start())))
    return {"imports": imports_by_file, "produced": sorted(produced), "consumed": sorted(consumed), "stereotypes": dict(stereo)}


# ====================================================================== design patterns
PatternRule = Callable[[str, ClassInfo], bool]
PATTERN_RULES: list[tuple[str, PatternRule]] = [
    ("Factory", lambda n, c: n.endswith("Factory")), ("Builder", lambda n, c: n.endswith("Builder")),
    ("Strategy / Policy", lambda n, c: n.endswith(("Strategy", "Policy"))), ("Observer / Listener", lambda n, c: n.endswith(("Listener", "Observer", "Subscriber"))),
    ("Adapter / Port", lambda n, c: n.endswith(("Adapter", "Port", "Gateway", "Client"))), ("Decorator / Wrapper", lambda n, c: n.endswith(("Decorator", "Wrapper"))),
    ("Repository / DAO", lambda n, c: n.endswith(("Repository", "Dao"))), ("Singleton (object)", lambda n, c: c["kind"].split()[-1] == "object" and "companion" not in c["kind"]),
    ("Visitor", lambda n, c: n.endswith("Visitor")), ("Command", lambda n, c: n.endswith(("Command", "Cmd"))), ("Query (CQRS)", lambda n, c: n.endswith("Query")),
    ("Facade", lambda n, c: n.endswith("Facade")), ("Mapper / Converter", lambda n, c: n.endswith(("Mapper", "Converter", "Transformer"))),
    ("Specification / Rule", lambda n, c: n.endswith(("Rule", "Specification", "Validator", "Check"))), ("Domain event", lambda n, c: n.endswith("Event")),
    ("State", lambda n, c: n.endswith("State")), ("Chain / Pipeline", lambda n, c: n.endswith(("Chain", "Pipeline", "Middleware", "Filter", "Interceptor"))),
    ("Value object (data class)", lambda n, c: "data" in c["kind"] or c["kind"] == "record"),
    ("Sealed hierarchy (ADT)", lambda n, c: "sealed" in c["kind"]), ("Template method (abstract)", lambda n, c: "abstract" in c["kind"]),
    ("Enumeration", lambda n, c: "enum" in c["kind"]), ("Exception hierarchy", lambda n, c: n.endswith(("Exception", "Error")) and bool(c.get("supers"))),
]


def design_patterns(classes: list[ClassInfo], symbols: list[Symbol], hooks: int) -> list[Pattern]:
    found: dict[str, list[str]] = defaultdict(list)
    for c in classes:
        for label, fn in PATTERN_RULES:
            try:
                if fn(c["name"], c):
                    found[label].append(c["name"])
            except KeyError:
                pass
    macros = [s["name"] for s in symbols if s["kind"] in ("syntax", "syntax-rule", "macro")]
    if macros:
        found["Macro / embedded DSL"] = macros
    gens = [s["name"] for s in symbols if s["kind"] in ("generic", "method", "defgeneric", "defmethod")]
    if gens:
        found["Generic functions (multiple dispatch)"] = gens
    if hooks:
        found["Hooks / advice (observer)"] = [f"{hooks} hook registrations"]
    return [{"pattern": k, "count": len(v), "examples": v[:6]} for k, v in sorted(found.items(), key=lambda kv: -len(kv[1]))]


# ====================================================================== architecture
def tarjan(graph: dict[str, set[str]]) -> list[list[str]]:
    idx: dict[str, int] = {}
    low: dict[str, int] = {}
    on: set[str] = set()
    st: list[str] = []
    out: list[list[str]] = []
    counter: list[int] = [0]

    def strong(v: str) -> None:
        idx[v] = low[v] = counter[0]
        counter[0] += 1
        st.append(v)
        on.add(v)
        for w in graph.get(v, ()):
            if w not in idx:
                strong(w)
                low[v] = min(low[v], low[w])
            elif w in on:
                low[v] = min(low[v], idx[w])
        if low[v] == idx[v]:
            comp: list[str] = []
            while True:
                w = st.pop()
                on.discard(w)
                comp.append(w)
                if w == v:
                    break
            if len(comp) > 1:
                out.append(sorted(comp))
    import sys
    old = sys.getrecursionlimit()
    sys.setrecursionlimit(max(old, 5000))
    try:
        for v in list(graph):
            if v not in idx:
                strong(v)
    finally:
        sys.setrecursionlimit(old)
    return out


def component_graph(root_pkg: str, imports_by_file: list[tuple[str, str, list[str]]], module_edges: list[tuple[str, str]]) -> ComponentGraph:
    edges: Counter[tuple[str, str]] = Counter()
    nodes: Counter[str] = Counter()
    if imports_by_file and root_pkg:
        def comp(pkg: str) -> str | None:
            if pkg == root_pkg:
                return "(root)"
            if pkg.startswith(root_pkg + "."):
                return pkg[len(root_pkg) + 1:].split(".")[0]
            return None
        for _rel, pkg, imps in imports_by_file:
            a = comp(pkg)
            if a is None:
                continue
            nodes[a] += 1
            for i in imps:
                b = comp(i.rsplit(".", 1)[0]) if "." in i else None
                if b and b != a:
                    edges[(a, b)] += 1
    for a, b in module_edges:
        if a != b:
            nodes[a] += 0
            nodes[b] += 0
            edges[(a, b)] += 1
    graph: dict[str, set[str]] = defaultdict(set)
    for (a, b) in edges:
        graph[a].add(b)
    fan_in: Counter[str] = Counter()
    fan_out: Counter[str] = Counter()
    for (a, b), n in edges.items():
        fan_out[a] += 1
        fan_in[b] += 1
    metrics: list[ComponentMetric] = []
    for n in set(nodes) | set(fan_in) | set(fan_out):
        ca, ce = fan_in[n], fan_out[n]
        metrics.append({"component": n, "fan_in": ca, "fan_out": ce, "instability": round(ce / (ca + ce), 2) if ca + ce else 0.0, "files": nodes.get(n, 0)})
    metrics.sort(key=lambda m: (-(m["fan_in"] + m["fan_out"]), m["component"]))
    return {"edges": [{"from": a, "to": b, "weight": n} for (a, b), n in edges.most_common(150)], "metrics": metrics[:60],
            "cycles": tarjan(graph)[:10]}


def architecture_styles(p: ArchInput, dirs_all: set[str]) -> list[ArchStyle]:
    st: list[ArchStyle] = []
    lc = p["layer_counts"]
    hexa = dirs_all & {"port", "ports", "adapter", "adapters", "domain", "application", "infrastructure", "infra", "core", "usecase", "usecases"}
    if len(hexa) >= 3:
        st.append({"style": "Hexagonal / clean architecture", "why": "packages " + ", ".join(sorted(hexa))})
    if lc.get("entry") and (lc.get("service") or lc.get("persistence")):
        st.append({"style": "Layered (entry → service → persistence)", "why": ", ".join(f"{k}={v}" for k, v in lc.items() if k in ("entry", "service", "rules", "mapping", "persistence"))})
    if p["topics"] or p.get("topics_consumed") or p.get("topics_produced"):
        st.append({"style": "Event-driven (Kafka)", "why": f"{len(p['topics'])} topic(s)"})
    names = {c["name"] for c in p["classes"]}
    if sum(n.endswith("Command") for n in names) >= 2 and sum(n.endswith("Query") for n in names) >= 1:
        st.append({"style": "CQRS", "why": "Command and Query types"})
    if p["endpoints"]:
        st.append({"style": "REST API service", "why": f"{len(p['endpoints'])} operations"})
    if any(c["name"].endswith(("Scheduler", "Job")) for c in p["classes"]):
        st.append({"style": "Scheduled / batch processing", "why": "Scheduler/Job classes"})
    if len(p.get("modules", [])) >= 8:
        st.append({"style": f"Modular ({len(p['modules'])} modules)", "why": "many Scheme/Emacs Lisp modules"})
    if "maak" in p["tags"]:
        st.append({"style": "Task-runner driven (Maak)", "why": "maak.scm"})
    if "emacs" in p["tags"]:
        st.append({"style": "Emacs package / configuration", "why": "Emacs Lisp sources"})
    if p["kind"] == "infra":
        st.append({"style": "Infrastructure as code", "why": ", ".join(t for t in p["tags"] if t in ("terraform", "helm", "bicep", "docker"))})
    if p["kind"] == "tooling":
        st.append({"style": "Tooling / template", "why": "template, plugin or workflow project"})
    if p["kind"] == "docs":
        st.append({"style": "Documentation / knowledge base", "why": "docs-heavy content"})
    if not st and p["classes"]:
        st.append({"style": "Library / unstructured code base", "why": "no entry points or conventional layers detected"})
    return st


# ====================================================================== delivery / runtime
def runtime_info(texts: list[tuple[str, str]]) -> Runtime:
    wf: list[Workflow] = []
    docker: list[DockerInfo] = []
    helm: list[HelmInfo] = []
    tf: Counter[str] = Counter()
    k8s: Counter[str] = Counter()
    for rel, t in texts:
        base = rel.rsplit("/", 1)[-1]
        if ".github/workflows/" in rel and rel.endswith((".yml", ".yaml")):
            on = re.search(r"^on:\s*(.*?)(?=^\S)", t + "\nx", re.M | re.S)
            trig = sorted(set(_all(r"\b(push|pull_request|workflow_dispatch|schedule|workflow_call|release|pull_request_target)\b", on.group(1) if on else "")))
            jobs = _all(r"^  ([\w\-]+):\s*$", first(r"^jobs:\s*\n(.*)", t, "", re.M | re.S), re.M)
            wf.append({"file": rel, "name": first(r"^name:\s*(.+)$", t, base, re.M).strip("\"'"),
                       "triggers": trig, "jobs": jobs[:12], "uses": sorted(u for u in set(_all(r"uses:\s*([^\s@]+)", t)) if "/" in u)[:10]})
        elif base == "Dockerfile" or base.startswith("Dockerfile."):
            docker.append({"file": rel, "from": _all(r"^FROM\s+(\S+)", t, re.M), "expose": _all(r"^EXPOSE\s+(.+)$", t, re.M),
                           "entry": first(r"^(?:ENTRYPOINT|CMD)\s+(.+)$", t, "", re.M)[:100]})
        elif base == "Chart.yaml":
            helm.append({"file": rel, "name": first(r"^name:\s*(\S+)", t, "", re.M), "version": first(r"^version:\s*(\S+)", t, "", re.M),
                         "deps": _all(r"^\s*-\s*name:\s*(\S+)", t, re.M)[:8]})
        elif base.endswith(".tf"):
            for m in re.finditer(r'^resource\s+"([\w]+)"', t, re.M):
                tf[m.group(1)] += 1
            for m in re.finditer(r'^module\s+"([\w\-]+)"', t, re.M):
                tf["module:" + m.group(1)] += 1
        elif rel.endswith((".yml", ".yaml")) and re.search(r"^apiVersion:", t, re.M):
            for m in re.finditer(r"^kind:\s*(\w+)", t, re.M):
                k8s[m.group(1)] += 1
    rt: Runtime = {}
    if wf:
        rt["workflows"] = wf
    if docker:
        rt["docker"] = docker
    if helm:
        rt["helm"] = helm
    if tf:
        rt["terraform"] = dict(tf.most_common(25))
    if k8s:
        rt["kubernetes"] = dict(k8s.most_common(15))
    return rt


def decisions(texts: list[tuple[str, str]]) -> list[Decision]:
    out: list[Decision] = []
    for rel, t in texts:
        if re.search(r"(^|/)(adr|adrs|decisions?)/", rel, re.I) and rel.endswith((".md", ".org")):
            title = first(r"^(?:#|\*)\s+(.+)$", t, rel, re.M).strip()
            st = re.search(r"(?im)^\W*status\W*[:\n ]+\W*(\w+)", t)
            out.append({"file": rel, "title": title[:120], "status": st.group(1) if st else ""})
    return sorted(out, key=_decision_file)[:40]


def _decision_file(d: Decision) -> str:
    return d["file"]


# ====================================================================== domain language
def _initials_ok(abbr: str, expansion: str) -> bool:
    words = [w for w in re.split(r"[\s\-/]+", expansion) if w]
    ini = "".join(w[0].upper() for w in words)
    a = abbr.upper()
    return len(a) >= 2 and (a == ini or (len(a) <= len(ini) + 1 and sum(ch in ini for ch in a) >= len(a) - 1 and a[0] == ini[0]))


def glossary_terms(texts: list[tuple[str, str]]) -> Glossary:
    acr: dict[str, tuple[str, str]] = {}
    defs: dict[str, tuple[str, str]] = {}
    for rel, t in texts:
        if not rel.endswith((".md", ".org", ".texi", ".txt")):
            continue
        body = re.sub(r"```.*?```|#\+begin_src.*?#\+end_src", "", t, flags=re.S | re.I)
        for m in re.finditer(r"\b([A-Z][A-Za-z]+(?:[ \-][A-Za-z]+){1,5})\s+\(([A-Z][A-Z0-9]{1,7})s?\)", body):
            if _initials_ok(m.group(2), m.group(1)):
                _ = acr.setdefault(m.group(2), (m.group(1), rel))
        for m in re.finditer(r"\b([A-Z][A-Z0-9]{1,7})\s+\(([A-Za-z][\w \-/]{4,60})\)", body):
            if _initials_ok(m.group(1), m.group(2)):
                _ = acr.setdefault(m.group(1), (m.group(2), rel))
        for m in re.finditer(r"(?m)^\s*[-*+]\s+\*\*([^*\n]{2,40})\*\*\s*(?:[:—–]|-{1,2})\s*(.{10,240})$", body):
            _ = defs.setdefault(m.group(1).strip(), (m.group(2).strip(), rel))
        for m in re.finditer(r"(?m)^\s*[-+]\s+([^:\n\[\]]{2,40}?)\s+::\s+(.{10,240})$", body):
            _ = defs.setdefault(m.group(1).strip("/~=* "), (m.group(2).strip(), rel))
        if re.search(r"(?i)glossary|terminology|vocabulary|concepts", rel):
            for m in re.finditer(r"(?m)^\|\s*\**([^|*\n]{2,40})\**\s*\|\s*([^|\n]{10,240})\|", body):
                if not set(m.group(1)) <= set("-: "):
                    _ = defs.setdefault(m.group(1).strip(), (m.group(2).strip(), rel))
    acronyms: list[Acronym] = [{"abbr": k, "expansion": e, "file": f} for k, (e, f) in sorted(acr.items())]
    defined: list[DefinedTerm] = [{"term": k, "definition": d, "file": f} for k, (d, f) in sorted(defs.items())]
    return {"acronyms": acronyms[:60], "defined": defined[:80]}


STOP = set("""the and for with that this from are was were will have has had not but you your can all any one use used using when what which their there they them
its into than then also more most some such only other about over under after before each may must should would could shall does did done been being
how why who whom here where while within without between through during these those very just like our out per via etc see new set get run make made
file files project projects code code the true false nil default example examples section note notes following below above first second via add added""".split())


def keyword_counts(texts: list[tuple[str, str]], limit: int = 80) -> dict[str, int]:
    c: Counter[str] = Counter()
    for rel, t in texts:
        if not rel.endswith((".md", ".org", ".texi", ".txt")):
            continue
        body = re.sub(r"```.*?```|#\+begin_src.*?#\+end_src|https?://\S+|\[\[[^\]]*\]\]", " ", t, flags=re.S | re.I)
        for wm in re.finditer(r"[A-Za-z][a-z]{3,}", body):
            w = wm.group(0).lower()
            if w not in STOP:
                c[w] += 1
    return dict(c.most_common(limit))


# ====================================================================== cross-project insights
def insights(projects: list[Project]) -> Insights:
    n = max(len(projects), 1)
    # shared dependencies and version drift
    dep_map: defaultdict[str, defaultdict[str, set[str]]] = defaultdict(lambda: defaultdict(set))
    for p in projects:
        for d in p.get("dependencies", []):
            if d["scope"] in ("managed",):
                continue
            dep_map[d["name"]][p["name"]].add(d["version"] or "-")
    shared: list[SharedDep] = []
    for name, pv in dep_map.items():
        if len(pv) >= 2:
            versions = {v for vs in pv.values() for v in vs if v != "-"}
            shared.append({"name": name, "projects": {k: sorted(v) for k, v in pv.items()}, "drift": len(versions) > 1, "versions": sorted(versions)})
    shared.sort(key=lambda s: (-len(s["projects"]), s["name"]))
    # integrations matrix
    ext: dict[str, list[str]] = defaultdict(list)
    for p in projects:
        for e in p.get("externals", []):
            ext[e["system"]].append(p["name"])
    # patterns
    pat: defaultdict[str, Counter[str]] = defaultdict(Counter)
    for p in projects:
        for d in p.get("patterns", []):
            pat[d["pattern"]][p["name"]] = d["count"]
    # style table
    styles = {p["name"]: [s["style"] for s in p["architecture"]["styles"]] for p in projects}
    # concept sharing (context map)
    cmap: Counter[tuple[str, str]] = Counter()
    owners: defaultdict[str, set[str]] = defaultdict(set)
    for p in projects:
        for c in p["classes"]:
            if c["layer"] in ("entity", "dto") or c["fields"] or c["values"]:
                owners[c["name"]].add(p["name"])
    for name, ps in owners.items():
        ps_sorted = sorted(ps)
        for i in range(len(ps_sorted)):
            for j in range(i + 1, len(ps_sorted)):
                cmap[(ps_sorted[i], ps_sorted[j])] += 1
    context: list[ContextPair] = [{"a": a, "b": b, "shared": k} for (a, b), k in cmap.most_common(40) if k >= 2]
    # tf-idf keywords per project
    df: Counter[str] = Counter()
    for p in projects:
        df.update(p.get("keywords", {}).keys())
    kw: dict[str, list[str]] = {}
    for p in projects:
        sc = {w: c * math.log((n + 1) / (df[w] + 0.5)) for w, c in p.get("keywords", {}).items()}
        kw[p["name"]] = [w for w, _ in sorted(sc.items(), key=lambda kv: -kv[1])[:12]]
    # acronyms and defined terms merged
    acr: dict[str, AcronymAgg] = {}
    defs: dict[str, DefinedAgg] = {}
    for p in projects:
        for a in p.get("acronyms", []):
            e = acr.setdefault(a["abbr"], {"expansions": Counter(), "projects": set()})
            e["expansions"][a["expansion"]] += 1
            e["projects"].add(p["name"])
        for d in p.get("defined_terms", []):
            e = defs.setdefault(d["term"], {"definition": d["definition"], "projects": set()})
            e["projects"].add(p["name"])
    # concept graph (inheritance + field references) over entity-like classes across projects
    nodes: dict[str, ClassInfo] = {}
    edges: set[tuple[str, str, str]] = set()
    for p in projects:
        names = {c["name"] for c in p["classes"]}
        for c in p["classes"]:
            if c["layer"] in ("entity", "dto") or c["fields"] or c["values"] or "sealed" in c["kind"]:
                nodes[c["name"]] = c
                for _, t in c["fields"]:
                    for ref in _all(r"([A-Z]\w+)", t):
                        if ref in names and ref != c["name"]:
                            edges.add((c["name"], ref, "has"))
            for s in c.get("supers", []):
                if s in names and s != c["name"]:
                    edges.add((s, c["name"], "isa"))
    ins: Insights = {"shared_deps": shared, "externals": dict(ext), "patterns": {k: dict(v) for k, v in pat.items()}, "styles": styles,
            "context": context, "keywords": kw, "acronyms": acr, "defined": defs, "concept_edges": sorted(edges)}
    return ins
