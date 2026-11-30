"""Static analysis of project directories. Pure stdlib, heuristic, never executes project code."""
from __future__ import annotations

import os
import re
from collections import Counter, defaultdict
from pathlib import Path

from . import deep as D
from .lisp import elisp_file, org_summary, release_headings, scheme_file
SKIP_DIRS = {
    ".git", "node_modules", "target", "build", "dist", "out", ".idea", ".gradle", ".terraform",
    "apm_modules", "__pycache__", ".venv", "venv", ".mvn", ".next", "vendor", ".cache",
}
CODE_EXT = {
    ".kt": "Kotlin", ".java": "Java", ".py": "Python", ".js": "JavaScript", ".ts": "TypeScript",
    ".tsx": "TypeScript", ".jsx": "JavaScript", ".go": "Go", ".tf": "Terraform", ".sh": "Shell",
    ".scala": "Scala", ".cs": "C#", ".rb": "Ruby", ".rs": "Rust", ".sql": "SQL",
    ".yml": "YAML", ".yaml": "YAML", ".json": "JSON", ".md": "Markdown", ".MD": "Markdown",
    ".html": "HTML", ".css": "CSS", ".avsc": "Avro", ".xml": "XML", ".bicep": "Bicep",
    ".groovy": "Groovy", ".clj": "Clojure", ".el": "Emacs Lisp", ".scm": "Scheme", ".lisp": "Common Lisp",
    ".org": "Org", ".texi": "Texinfo", ".nix": "Nix",
}
LANG_NOT_CODE = {"YAML", "JSON", "Markdown", "XML", "HTML", "CSS", "Org", "Texinfo"}
TEXT_EXT = {".yml", ".yaml", ".md", ".MD", ".xml", ".properties", ".tf", ".gradle", ".kts", ".json", ".toml", ".txt",
            ".org", ".scm", ".el", ".nix", ".texi"}
MAX_FILE = 300_000
MAX_TEXT_FILES = 2500

STOP_TERMS = {
    "service", "handler", "controller", "repository", "config", "configuration", "mapper", "impl", "test", "tests",
    "it", "util", "utility", "utils", "factory", "builder", "exception", "error", "request", "response", "dto",
    "entity", "model", "listener", "converter", "filter", "interceptor", "application", "abstract", "base",
    "default", "properties", "provider", "manager", "helper", "rule", "validator", "validation", "result",
    "type", "types", "info", "data", "list", "map", "set", "get", "to", "of", "and", "for", "by", "with",
    "the", "is", "in", "on", "from", "new", "update", "create", "delete", "read", "kt", "java", "spec",
    "mock", "fake", "stub", "client", "api", "kafka", "mongo", "spring", "string", "object", "id", "ids",
    "deserializer", "serializer", "scheduler", "job", "event", "events", "message", "messages", "processor",
}

NOTABLE_DEPS = {
    "spring-boot-starter-web": "Spring MVC", "spring-boot-starter-webflux": "Spring WebFlux",
    "spring-boot-starter-data-mongodb": "Spring Data MongoDB", "spring-kafka": "Spring Kafka",
    "kafka-clients": "Kafka client", "kafka-avro-serializer": "Confluent Avro", "avro": "Apache Avro",
    "flamingock": "Flamingock", "mongock": "Mongock", "springdoc": "OpenAPI (springdoc)",
    "openapi-generator": "OpenAPI Generator", "spring-boot-starter-security": "Spring Security",
    "spring-boot-starter-actuator": "Actuator", "micrometer": "Micrometer metrics",
    "spring-boot-starter-validation": "Bean Validation", "testcontainers": "Testcontainers",
    "kotlin-stdlib": "Kotlin", "jackson": "Jackson", "azure": "Azure SDK", "opentelemetry": "OpenTelemetry",
    "detekt": "Detekt", "ktlint": "ktlint", "sonar": "SonarQube", "dependency-check": "OWASP Dependency-Check",
    "mockk": "MockK", "junit": "JUnit", "cucumber": "Cucumber", "rest-assured": "REST Assured",
    "playwright": "Playwright", "selenium": "Selenium", "react": "React", "vue": "Vue", "angular": "Angular",
    "redis": "Redis", "postgres": "PostgreSQL", "oracle": "Oracle", "resilience4j": "Resilience4j",
}

LAYER_SUFFIX = [
    ("entry", ("Controller", "Handler", "Resource", "Endpoint", "Listener", "Consumer", "Scheduler", "Job")),
    ("service", ("Service", "Facade", "UseCase", "Processor")),
    ("rules", ("Rule", "Validator", "Policy", "Check")),
    ("mapping", ("Mapper", "Converter", "Transformer")),
    ("persistence", ("Repository", "Dao", "Store")),
    ("config", ("Config", "Configuration", "Properties")),
]
CLASS_RE = re.compile(
    r"^[ \t]*((?:(?:public|private|protected|internal|open|abstract|sealed|data|enum|final|static|annotation|value)\s+)*)"
    r"(class|interface|object|record|enum)\s+([A-Z]\w*)", re.M)


def split_camel(name: str) -> list[str]:
    name = name.replace("GraphQL", "Graphql")
    return [p.lower() for p in re.findall(r"[A-Z]+(?![a-z])|[A-Z]?[a-z]+|\d+", name) if len(p) > 1]


def read(p: Path, limit: int = MAX_FILE) -> str:
    try:
        if p.stat().st_size > limit:
            return ""
        return p.read_text(errors="ignore")
    except OSError:
        return ""


def walk(root: Path):
    for dp, dns, fns in os.walk(root):
        dns[:] = [d for d in dns if d not in SKIP_DIRS]
        for f in fns:
            yield Path(dp) / f


def kdoc_before(text: str, pos: int) -> str:
    head = text[:pos].rstrip()
    # skip annotation lines directly above the declaration
    while True:
        m = re.search(r"\n[ \t]*@[\w.]+(\([^\n]*\))?[ \t]*$", head)
        if not m:
            break
        head = head[: m.start()].rstrip()
    if not head.endswith("*/"):
        return ""
    start = head.rfind("/**")
    if start < 0:
        return ""
    body = re.sub(r"^\s*\*+ ?", "", head[start + 3:-2], flags=re.M).strip()
    body = re.sub(r"\[([^\]]+)\]", r"\1", body)
    first = re.split(r"\n\s*\n|(?<=[.!?])\s", body, maxsplit=1)[0]
    return " ".join(first.split())


def ctor_fields(text: str, end: int) -> list[tuple[str, str]]:
    i = text.find("(", end)
    if i < 0 or not re.fullmatch(r"\s*(<[^>(]*>)?\s*(@\w+\s*)*(constructor)?\s*", text[end:i]):
        return []
    depth, j = 0, i
    while j < len(text):
        if text[j] == "(":
            depth += 1
        elif text[j] == ")":
            depth -= 1
            if depth == 0:
                break
        j += 1
    body = text[i + 1: j]
    return [(m.group(1), m.group(2).strip()) for m in
            re.finditer(r"(?:val|var)\s+(\w+)\s*:\s*([\w.<>?, ]+?)(?:\s*=|,|\n|$)", body)][:14]


def enum_values(text: str, end: int) -> list[str]:
    i = text.find("{", end)
    if i < 0 or i - end > 120:
        return []
    chunk = text[i + 1: i + 1500]
    cut = re.search(r";|\n\s*(?:fun|val|companion)\b|\}", chunk)
    chunk = chunk[: cut.start()] if cut else chunk
    return re.findall(r"\b([A-Z][A-Z0-9_]{2,})\b", re.sub(r"//.*|/\*.*?\*/", "", chunk, flags=re.S))[:25]


def layer_of(name: str, path: str) -> str:
    for layer, sfx in LAYER_SUFFIX:
        if name.endswith(sfx):
            return layer
    low = path.lower()
    for key, layer in (("/entity/", "entity"), ("/model/", "entity"), ("/domain/", "entity"), ("/dto/", "dto")):
        if key in low:
            return layer
    return "other"


def detect_kind(name: str, tags: set[str], languages: dict | None = None) -> str:
    low = name.lower()
    langs = languages or {}
    org = (languages or {}).get("Org", 0)
    if org and not tags & {"guile", "emacs", "kotlin", "java", "node", "python"} and org >= sum(langs.values()) / 2:
        return "docs"
    if tags & {"guile", "emacs"} and not ("infrastructure" in low or "terraform" in tags):
        return "app"
    if "infrastructure" in low or "provision" in low or "terraform" in tags or "helm-only" in tags:
        return "infra"
    if "runbook" in low or "mirror" in low or "docs" in low:
        return "docs"
    if "test-automation" in low or low.endswith("-test") or "playwright" in tags:
        return "test"
    if "maven-plugin" in low or "template" in low or "workflows" in low:
        return "tooling"
    if tags & {"kotlin", "java", "node", "python"}:
        return "app"
    return "other"


def analyze_project(path: Path) -> dict:
    name = path.name
    lang_loc: Counter = Counter()
    lang_files: Counter = Counter()
    files = list(walk(path))
    tags: set[str] = set()
    texts: list[tuple[str, str]] = []
    classes: list[dict] = []
    endpoints: list[dict] = []
    topics: set[str] = set()
    collections: set[str] = set()
    deps: set[str] = set()
    manifests: list[str] = []
    meta: dict = {}
    pkg_dirs: Counter = Counter()
    base_pkg_root: Path | None = None

    for p in files:
        rel = str(p.relative_to(path))
        lang = CODE_EXT.get(p.suffix)
        if lang:
            lang_files[lang] += 1
            if lang not in LANG_NOT_CODE or p.suffix in (".yml", ".yaml", ".org"):
                try:
                    if p.stat().st_size < 1_500_000:
                        with p.open(errors="ignore") as fh:
                            lang_loc[lang] += sum(1 for _ in fh)
                except OSError:
                    pass
        base = p.name
        if base == "pom.xml":
            tags.add("maven"); manifests.append(rel)
        elif base in ("build.gradle", "build.gradle.kts"):
            tags.add("gradle"); manifests.append(rel)
        elif base == "package.json":
            tags.add("node"); manifests.append(rel)
        elif base in ("pyproject.toml", "requirements.txt", "setup.py"):
            tags.add("python"); manifests.append(rel)
        elif base == "Dockerfile":
            tags.add("docker"); manifests.append(rel)
        elif base == "Chart.yaml":
            tags.add("helm"); manifests.append(rel)
        elif base == "mkdocs.yml":
            tags.add("techdocs")
        elif base == "catalog-info.yaml":
            meta["catalog"] = read(p)
        elif p.suffix == ".tf":
            tags.add("terraform")
        elif p.suffix == ".bicep":
            tags.add("bicep")
        if ".github/workflows" in rel:
            tags.add("github-actions")
        if p.suffix == ".kt":
            tags.add("kotlin")
        elif p.suffix == ".java":
            tags.add("java")
        elif p.suffix == ".el":
            tags.add("emacs")
        elif p.suffix == ".scm":
            tags.add("guile")
        elif p.suffix == ".nix":
            tags.add("nix")
        if base in ("guix.scm", "manifest.scm", "channels.scm"):
            tags.add("guix")
        if base == "maak.scm":
            tags.add("maak")
        if "playwright" in base.lower():
            tags.add("playwright")
        if p.suffix in TEXT_EXT or base in ("Dockerfile",):
            if len(texts) < MAX_TEXT_FILES:
                t = read(p)
                if t:
                    texts.append((rel, t))

    # ---- docs / manifests ----
    readme_name = next((r for r, _ in texts if r.lower() in ("readme.md", "readme.markdown", "readme.org")), None)
    readme = next((t for r, t in texts if r == readme_name), "")
    if readme_name and readme_name.lower().endswith(".org"):
        om = org_summary(readme)
        meta["readme_title"] = om.get("title", name)
        meta["readme_summary"] = om.get("summary", "")
        meta["readme_headings"] = om.get("headings", [])
        if om.get("subtitle"):
            meta["description"] = om["subtitle"]
    else:
        meta["readme_title"] = (re.search(r"^#\s+(.+)$", readme, re.M) or [None, name])[1].strip()
        para = ""
        for block in re.split(r"\n\s*\n", re.sub(r"^#.*$", "", readme, flags=re.M)):
            b = " ".join(block.split())
            if len(b) > 40 and not b.startswith(("[![", "|", "```", "<")):
                para = b[:400]
                break
        meta["readme_summary"] = para
        meta["readme_headings"] = re.findall(r"^#{2,3}\s+(.+)$", readme, re.M)[:25]
    for r, t in texts:
        if re.match(r"(?i)(changelog|news|release[-_]?notes)\.(md|org|txt)$", r):
            meta["releases"] = release_headings(t)
            break
    for r, t in texts:
        if re.match(r"(?i)(vision|agents)\.(md|org)$", r) and r.lower().startswith("vision"):
            meta["vision"] = " ".join(re.sub(r"^[#*].*$|^#\+.*$", "", t, flags=re.M).split())[:400]

    for rel, t in texts:
        if rel.endswith("pom.xml") and rel.count("/") <= 1:
            for m in re.finditer(r"<artifactId>([^<]+)</artifactId>", t):
                deps.add(m.group(1))
            if "artifact" not in meta:
                head = re.sub(r"<parent>.*?</parent>", "", t, flags=re.S)
                a = re.search(r"<artifactId>([^<]+)</artifactId>", head)
                g = re.search(r"<groupId>([^<]+)</groupId>", head)
                d = re.search(r"<description>([^<]+)</description>", head)
                meta["artifact"] = a.group(1) if a else ""
                meta["group"] = g.group(1) if g else ""
                if d:
                    meta["description"] = d.group(1).strip()
        elif rel.endswith(("build.gradle", "build.gradle.kts")):
            deps.update(re.findall(r"""["']([\w.\-]+:[\w.\-]+)(?::[^"']*)?["']""", t))
        elif rel.endswith("package.json"):
            for m in re.finditer(r'"([@\w/.\-]+)"\s*:\s*"[~^]?[\d*]', t):
                deps.add(m.group(1))
            if "description" not in meta:
                d = re.search(r'"description"\s*:\s*"([^"]+)"', t)
                if d:
                    meta["description"] = d.group(1)
    if not meta.get("description") and meta.get("catalog"):
        d = re.search(r"description:\s*(.+)", meta["catalog"])
        if d:
            meta["description"] = d.group(1).strip().strip("\"'")

    notable = sorted({label for dep in deps for key, label in NOTABLE_DEPS.items() if key in dep.lower()})

    # ---- source analysis ----
    for p in files:
        if p.suffix not in (".kt", ".java"):
            continue
        rel = str(p.relative_to(path))
        text = read(p)
        if not text:
            continue
        is_test = "/test/" in rel or "src/test" in rel
        m = re.search(r"src/(?:main|test)/(?:kotlin|java)/(.+)/[^/]+$", rel)
        if m and not is_test:
            pkg_dirs[m.group(1)] += 1
        for cm in CLASS_RE.finditer(text):
            mods, kw, cname = cm.group(1).split(), cm.group(2), cm.group(3)
            kind = " ".join(mods + [kw]) if mods else kw
            if is_test:
                continue
            kdoc = kdoc_before(text, cm.start())
            entry = {
                "name": cname, "kind": kind, "path": rel, "doc": kdoc,
                "layer": layer_of(cname, "/" + rel), "fields": [], "values": [],
            }
            if "enum" in kind:
                entry["values"] = enum_values(text, cm.end())
            elif "data" in kind or "/entity/" in rel or "/model/" in rel or "/domain/" in rel:
                entry["fields"] = ctor_fields(text, cm.end())
            classes.append(entry)
        for mm in re.finditer(r"@(Get|Post|Put|Patch|Delete|Request)Mapping\(?\s*(?:value\s*=\s*|path\s*=\s*)?\[?\s*\"([^\"]*)\"", text):
            endpoints.append({"method": mm.group(1).upper().replace("REQUEST", "ANY"), "path": mm.group(2), "src": rel})
        for mm in re.finditer(r"topics?\s*=\s*\[?\s*\"([^\"$]+)\"", text):
            topics.add(mm.group(1))
        for mm in re.finditer(r"@Document\(\s*(?:collection\s*=\s*|value\s*=\s*)?\"([^\"]+)\"", text):
            collections.add(mm.group(1))

    # ---- Lisp family (Scheme / Emacs Lisp), Org notes, TODOs ----
    modules: list[dict] = []
    symbols: list[dict] = []
    imports: Counter = Counter()
    own: set[str] = set()
    tests = 0
    test_files: list[str] = []
    hooks = 0
    module_edges: list[tuple[str, str]] = []
    file_imports: list[tuple[str, list[str]]] = []
    for rel, t in texts:
        res = scheme_file(rel, t) if rel.endswith(".scm") else elisp_file(rel, t) if rel.endswith(".el") else None
        if not res:
            continue
        is_test = bool(re.search(r"(^|/)(tests?|spec)(/|$)|-tests?\.(scm|el)$|^test-", rel))
        if is_test:
            test_files.append(rel)
            tests += res["tests"]
        if res["tests"] and not is_test:
            tests += res["tests"]
        if is_test:
            continue
        modules += res["modules"]
        symbols += res["symbols"]
        classes += res["records"]
        imports.update(res["imports"])
        own.update(res["own"])
        hooks += res["hooks"]
        if res["own"]:
            file_imports.append((res["own"][0], res["import_names"]))
    for node, imps in file_imports:
        for imp in set(imps):
            if imp in own and imp != node:
                module_edges.append((node, imp))
    own_roots = {o.split()[0] for o in own}
    uses = [(k, n) for k, n in imports.most_common() if k.split()[0] not in own_roots and k not in own][:15]
    if uses:
        meta["uses"] = [k for k, _ in uses]
    if "guile" in tags or "emacs" in tags:
        public = [s for s in symbols if s["public"]]
        meta["documented_pct"] = round(100 * sum(1 for s in public if s["doc"]) / len(public)) if public else None
    org_notes = []
    for rel, t in texts:
        if rel.endswith(".org") and rel.lower() != "readme.org":
            om = org_summary(t)
            org_notes.append({"path": rel, "title": om.get("title") or (om["headings"][0] if om["headings"] else rel),
                              "open": om["todo_open"], "done": om["todo_done"]})
    org_notes.sort(key=lambda n: (-n["open"], n["path"]))
    org_open = sum(n["open"] for n in org_notes)
    todos = []
    for rel, t in texts:
        if rel.endswith((".md", ".org", ".json", ".yml", ".yaml", ".xml", ".txt")) or len(todos) >= 40:
            continue
        for mm in re.finditer(r"(?:TODO|FIXME|HACK|XXX)\b[:()\w]*[ \t]+(\S.{4,110})", t):
            todos.append({"path": rel, "line": t.count("\n", 0, mm.start()) + 1, "text": mm.group(0).strip()})
            if len(todos) >= 40:
                break

    # openapi files
    for rel, t in texts:
        if rel.endswith((".yml", ".yaml")) and re.search(r"^openapi:\s*['\"]?3", t[:400], re.M):
            cur = None
            for line in t.splitlines():
                pm = re.match(r"^  (/[^\s:]*):\s*$", line)
                if pm:
                    cur = pm.group(1)
                    continue
                mm = re.match(r"^    (get|post|put|patch|delete):\s*$", line)
                if mm and cur:
                    endpoints.append({"method": mm.group(1).upper(), "path": cur, "src": rel})
            title = re.search(r"^\s*title:\s*(.+)$", t, re.M)
            if title:
                meta.setdefault("api_titles", []).append(title.group(1).strip().strip("\"'"))
        for mm in re.finditer(r"^\s*topics?:\s*([\w.\-]+)\s*$", t, re.M):
            if rel.endswith((".yml", ".yaml", ".properties")) and ("." in mm.group(1) or "-" in mm.group(1)):
                topics.add(mm.group(1))

    # layers
    root_pkg = ""
    if pkg_dirs:
        total_files = sum(pkg_dirs.values())
        parts_all = [(k.split("/"), n) for k, n in pkg_dirs.items()]
        top_parts = max(parts_all, key=lambda kn: kn[1])[0]
        common = top_parts
        while common:
            covered = sum(n for ps, n in parts_all if ps[: len(common)] == common)
            if covered >= 0.6 * total_files:
                break
            common = common[:-1]
        # descend while a single child holds nearly everything (com -> ahold -> ...)
        while True:
            kids = Counter()
            for ps, n in parts_all:
                if ps[: len(common)] == common and len(ps) > len(common):
                    kids[ps[len(common)]] += n
            if len(kids) == 1:
                common = common + [next(iter(kids))]
            else:
                break
        root_pkg = ".".join(common)
        sub = Counter()
        for k, n in pkg_dirs.items():
            ps = k.split("/")
            if ps[: len(common)] == common:
                rest = ps[len(common):]
                sub[rest[0] if rest else "(root)"] += n
            else:
                sub["(other) " + ps[0]] += n
    else:
        sub = Counter()

    layer_counts = Counter(c["layer"] for c in classes)
    seen = set()
    uniq_ep = []
    for e in endpoints:
        k = (e["method"], e["path"])
        if k not in seen:
            seen.add(k)
            uniq_ep.append(e)

    dirs = sorted(d.name for d in path.iterdir() if d.is_dir() and d.name not in SKIP_DIRS and not d.name.startswith("."))
    if "terraform" not in tags and "helm" in tags and not tags & {"kotlin", "java", "node", "python"}:
        tags.add("helm-only")

    # ---- deep analysis: dependencies, architecture, patterns, integrations, delivery, language ----
    jd = D.jvm_details(path, files, classes) if tags & {"kotlin", "java"} else {"imports": [], "produced": [], "consumed": [], "stereotypes": {}}
    dependencies = []
    for rel, t in texts:
        if rel.rsplit("/", 1)[-1] in ("pom.xml", "package.json", "requirements.txt", "manifest.scm", "elpaca-lock.eld", "flake.nix", "channels.scm") \
                or rel.rsplit("/", 1)[-1].startswith("build.gradle"):
            dependencies += D.parse_deps(rel, t)
    seen_dep, uniq_deps = set(), []
    for d in dependencies:
        k = (d["name"], d["version"], d["scope"])
        if k not in seen_dep:
            seen_dep.add(k)
            uniq_deps.append(d)
    cfg_texts = [(r, t) for r, t in texts if (r.endswith((".yml", ".yaml", ".properties", ".toml", ".tf", ".gradle", ".kts", ".xml")) or "Dockerfile" in r)
                 and not r.endswith(("catalog-info.yaml", "mkdocs.yml")) and "catalog" not in r and "suppress" not in r and not r.startswith((".agents", ".claude", ".github/ISSUE", "docs/"))]
    externals = D.external_systems([d["name"] for d in uniq_deps], cfg_texts)
    all_dirs = {part.lower() for k in pkg_dirs for part in k.split("/")} | {d.lower() for d in dirs}
    p_info = {"layer_counts": dict(layer_counts), "topics": sorted(topics), "endpoints": uniq_ep, "classes": classes, "tags": sorted(tags),
              "kind": detect_kind(name, tags, dict(lang_files)), "modules": modules}
    comps = D.component_graph(root_pkg, jd["imports"], module_edges)
    architecture = {"styles": D.architecture_styles(p_info, all_dirs), "components": comps, "stereotypes": jd["stereotypes"]}
    patterns = D.design_patterns(classes, symbols, hooks)
    glossary = D.glossary_terms(texts)

    return {
        "name": name, "path": str(path), "kind": detect_kind(name, tags, dict(lang_files)), "tags": sorted(tags),
        "languages": dict(lang_loc.most_common()), "language_files": dict(lang_files),
        "total_files": len(files), "meta": meta, "root_package": root_pkg,
        "packages": dict(sub.most_common()), "classes": classes, "layer_counts": dict(layer_counts),
        "endpoints": uniq_ep, "topics": sorted(topics), "collections": sorted(collections),
        "notable_deps": notable, "dirs": dirs, "manifests": manifests,
        "modules": modules, "symbols": symbols[:800], "tests": tests, "test_files": test_files[:30],
        "dependencies": uniq_deps[:400], "externals": externals, "hosts": D.outbound_hosts(texts), "config": D.env_and_config(texts),
        "architecture": architecture, "patterns": patterns, "runtime": D.runtime_info(texts), "decisions": D.decisions(texts),
        "acronyms": glossary["acronyms"], "defined_terms": glossary["defined"], "keywords": D.keyword_counts(texts),
        "topics_produced": jd["produced"], "topics_consumed": jd["consumed"],
        "org_notes": org_notes[:60], "org_note_count": len(org_notes), "org_open": org_open, "todos": todos,
        "_texts": texts,
    }


def link_one(p: dict, names: list[str]) -> list[dict]:
    """Outgoing project references of p: one combined regex pass per file instead of one per (file, project) pair."""
    others = sorted((n for n in names if n != p["name"]), key=len, reverse=True)
    if not others:
        return []
    rx = re.compile(r"(?<![\w-])(" + "|".join(re.escape(n) for n in others) + r")(?![\w-])")
    hits: dict[str, Counter] = defaultdict(Counter)
    for rel, t in p["_texts"]:
        for m in rx.finditer(t):
            hits[m.group(1)][rel] += 1
    edges = []
    for other, c in hits.items():
        edges.append({"from": p["name"], "to": other, "weight": sum(c.values()), "evidence": [r for r, _ in c.most_common(3)]})
    return sorted(edges, key=lambda e: e["to"])


def analyze_linked(path: Path, names: list[str]) -> dict:
    """Worker entry point: analyze one project and resolve its outgoing references, dropping the bulky texts."""
    p = analyze_project(path)
    p["_edges"] = link_one(p, names)
    p.pop("_texts", None)
    return p


def link_projects(projects: list[dict]) -> list[dict]:
    names = [p["name"] for p in projects]
    edges = []
    for p in projects:
        edges += p["_edges"] if "_edges" in p else link_one(p, names)
    return edges


def term_stats(projects: list[dict]) -> dict:
    """Domain terms: counts of camelCase tokens in class names (weighted by entity-ness) + entity concepts."""
    terms: dict[str, dict] = {}
    for p in projects:
        for c in p["classes"]:
            weight = 3 if c["layer"] in ("entity", "dto") or c["fields"] or c["values"] else 1
            for tok in split_camel(c["name"]):
                if tok in STOP_TERMS or tok.isdigit():
                    continue
                t = terms.setdefault(tok, {"score": 0, "projects": Counter(), "classes": []})
                t["score"] += weight
                t["projects"][p["name"]] += 1
                if len(t["classes"]) < 6 and c["name"] not in t["classes"]:
                    t["classes"].append(c["name"])
    return terms
