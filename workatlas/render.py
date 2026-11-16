"""Markdown, Mermaid, SVG and HTML rendering of analysis results."""
from __future__ import annotations

import html
import math
import re
import shutil
import subprocess
from collections import Counter, defaultdict
from datetime import datetime
from pathlib import Path

PALETTE = ["#6366f1", "#f59e0b", "#10b981", "#ef4444", "#06b6d4", "#a855f7", "#84cc16", "#f97316", "#64748b", "#ec4899"]
KIND_COLOR = {"app": "#6366f1", "infra": "#f59e0b", "docs": "#10b981", "test": "#ef4444", "tooling": "#06b6d4", "other": "#64748b"}
KIND_LABEL = {"app": "Application / service", "infra": "Infrastructure", "docs": "Docs & runbooks",
              "test": "Test automation", "tooling": "Tooling & templates", "other": "Other"}
LAYER_ORDER = ["entry", "service", "rules", "mapping", "persistence"]
LAYER_LABEL = {"entry": "Entry points (controllers, handlers, listeners, schedulers)", "service": "Services",
               "rules": "Rules & validation", "mapping": "Mappers & converters",
               "persistence": "Repositories", "entity": "Entities / models", "config": "Configuration"}


def mid(s: str) -> str:
    return re.sub(r"\W", "_", s)


def esc_label(s: str) -> str:
    return s.replace('"', "'")


def loc_total(p: dict) -> int:
    return sum(v for k, v in p["languages"].items() if k not in ("JSON", "Markdown", "XML", "HTML", "CSS"))


def concepts(p: dict, limit: int = 30) -> list[dict]:
    cs = [c for c in p["classes"] if c["layer"] in ("entity", "dto") or c["values"] or (c["fields"] and "data" in c["kind"])]
    cs.sort(key=lambda c: (not c["doc"], -len(c["fields"]) - len(c["values"])))
    seen, out = set(), []
    for c in cs:
        if c["name"] not in seen:
            seen.add(c["name"])
            out.append(c)
    return out[:limit]


# ------------------------------------------------------------------ SVG
def svg_language_bar(p: dict) -> str:
    langs = [(k, v) for k, v in p["languages"].items() if v > 0][:8]
    total = sum(v for _, v in langs) or 1
    w, x, bars, legend = 760, 0.0, [], []
    for i, (k, v) in enumerate(langs):
        seg = w * v / total
        bars.append(f'<rect x="{x:.1f}" y="10" width="{seg:.1f}" height="22" fill="{PALETTE[i % 10]}"/>')
        x += seg
        legend.append(f'<g transform="translate({(i % 4) * 190},{58 + (i // 4) * 22})"><rect width="12" height="12" fill="{PALETTE[i % 10]}" rx="2"/>'
                      f'<text x="18" y="11" font-size="12" fill="#888">{html.escape(k)} {100 * v / total:.0f}% ({v:,})</text></g>')
    h = 64 + ((len(langs) + 3) // 4) * 22
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" font-family="-apple-system,Helvetica,Arial,sans-serif">'
            f'<clipPath id="c"><rect y="10" width="{w}" height="22" rx="6"/></clipPath><g clip-path="url(#c)">{"".join(bars)}</g>'
            f'{"".join(legend)}</svg>')


def svg_system(projects: list[dict], edges: list[dict]) -> str:
    W, H = 1200, 1000
    order = sorted(projects, key=lambda p: (p["kind"], p["name"]))
    n = len(order)
    cx, cy, r = W / 2, H / 2, min(W, H) / 2 - 150
    pos = {}
    for i, p in enumerate(order):
        a = 2 * math.pi * i / max(n, 1) - math.pi / 2
        pos[p["name"]] = (cx + r * math.cos(a), cy + r * math.sin(a), a)
    kind = {p["name"]: p["kind"] for p in projects}
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" font-family="-apple-system,Helvetica,Arial,sans-serif">',
           '<defs><marker id="a" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">'
           '<path d="M0 0L10 5L0 10z" fill="#94a3b8"/></marker></defs>',
           f'<rect width="{W}" height="{H}" fill="#0f172a" rx="16"/>']
    maxw = max((e["weight"] for e in edges), default=1)
    for e in edges:
        if e["from"] not in pos or e["to"] not in pos:
            continue
        x1, y1, _ = pos[e["from"]]
        x2, y2, _ = pos[e["to"]]
        dx, dy = x2 - x1, y2 - y1
        d = math.hypot(dx, dy) or 1
        x1, y1, x2, y2 = x1 + dx / d * 14, y1 + dy / d * 14, x2 - dx / d * 18, y2 - dy / d * 18
        op = 0.25 + 0.6 * e["weight"] / maxw
        out.append(f'<path d="M{x1:.0f} {y1:.0f} Q{cx:.0f} {cy:.0f} {x2:.0f} {y2:.0f}" fill="none" stroke="#94a3b8" stroke-opacity="{op:.2f}" '
                   f'stroke-width="{1 + 2 * e["weight"] / maxw:.1f}" marker-end="url(#a)"/>')
    for name, (x, y, a) in pos.items():
        col = KIND_COLOR[kind[name]]
        anchor = "start" if math.cos(a) >= 0 else "end"
        tx = x + (20 if anchor == "start" else -20)
        out.append(f'<circle cx="{x:.0f}" cy="{y:.0f}" r="11" fill="{col}" stroke="#fff" stroke-width="1.5"/>')
        out.append(f'<text x="{tx:.0f}" y="{y + 4:.0f}" text-anchor="{anchor}" font-size="13" fill="#e2e8f0">{html.escape(name)}</text>')
    for i, (k, c) in enumerate(KIND_COLOR.items()):
        out.append(f'<circle cx="30" cy="{30 + i * 22}" r="6" fill="{c}"/><text x="44" y="{34 + i * 22}" font-size="12" fill="#cbd5e1">{KIND_LABEL[k]}</text>')
    out.append("</svg>")
    return "\n".join(out)


# ------------------------------------------------------------------ Mermaid
def mermaid_system(projects: list[dict], edges: list[dict], max_edges: int = 90) -> str:
    lines = ["flowchart LR"]
    by_kind = defaultdict(list)
    for p in projects:
        by_kind[p["kind"]].append(p)
    for k, ps in by_kind.items():
        lines.append(f'  subgraph {k}["{KIND_LABEL[k]}"]')
        for p in ps:
            lines.append(f'    {mid(p["name"])}["{esc_label(p["name"])}"]')
        lines.append("  end")
    for e in sorted(edges, key=lambda e: -e["weight"])[:max_edges]:
        lines.append(f'  {mid(e["from"])} --> {mid(e["to"])}')
    for k, c in KIND_COLOR.items():
        if k in by_kind:
            lines.append(f"  style {k} fill:{c}22,stroke:{c}")
    return "\n".join(lines)


def mermaid_flow(p: dict) -> str:
    lc = p["layer_counts"]
    present = [l for l in LAYER_ORDER if lc.get(l)]
    if not present and not p["endpoints"] and not p["topics"]:
        return ""
    L = ["flowchart LR"]
    if p["endpoints"]:
        L.append(f'  client(["HTTP clients"]) --> api["REST API ({len(p["endpoints"])} operations)"]')
    if p["topics"]:
        L.append(f'  bus(["Kafka: {esc_label(", ".join(p["topics"][:3]))}"]) --> listen["Listeners"]')
    prev = []
    if p["endpoints"]:
        prev.append("api")
    if p["topics"]:
        prev.append("listen")
    for l in present:
        node = f'{l}["{l.capitalize()} ({lc[l]})"]'
        if l == "entry" and prev:
            L.append(f"  {node}")
            for a in prev:
                L.append(f"  {a} --> entry")
            prev = ["entry"]
            continue
        L.append(f"  {node}")
        for a in prev:
            L.append(f"  {a} --> {l}")
        prev = [l]
    if p["collections"]:
        L.append(f'  db[("MongoDB: {esc_label(", ".join(p["collections"][:4]))}")]')
        for a in prev:
            L.append(f"  {a} --> db")
    return "\n".join(L)


def mermaid_classes(p: dict) -> str:
    cs = [c for c in concepts(p, 40) if c["fields"]][:10]
    if not cs:
        return ""
    names = {c["name"] for c in cs}
    L = ["classDiagram"]
    for c in cs:
        L.append(f'  class {mid(c["name"])} {{')
        for n, t in c["fields"][:8]:
            t = re.sub(r"[?\s]", "", t).replace("<", "~").replace(">", "~").replace(",", "_")
            L.append(f"    +{t} {n}")
        L.append("  }")
    for c in cs:
        for n, t in c["fields"]:
            for ref in re.findall(r"[A-Z]\w+", t):
                if ref in names and ref != c["name"]:
                    L.append(f"  {mid(c['name'])} --> {mid(ref)} : {n}")
    return "\n".join(L)


def mermaid_packages(p: dict) -> str:
    if not p["packages"]:
        return ""
    root = p["root_package"] or "root"
    L = ["flowchart TB", f'  root["{esc_label(root)}"]']
    for k, v in list(p["packages"].items())[:20]:
        L.append(f'  root --> {mid("p_" + k)}["{esc_label(k)} ({v} files)"]')
    return "\n".join(L)


# ------------------------------------------------------------------ Markdown
def fence(kind: str, body: str) -> str:
    return f"```{kind}\n{body}\n```\n" if body else ""


def explain(p: dict) -> str:
    kinds = {"app": "an application/service", "infra": "an infrastructure repository", "docs": "a documentation repository",
             "test": "a test-automation project", "tooling": "a tooling/template project", "other": "a project"}
    main_lang = next(iter(p["languages"]), None)
    bits = [f"**{p['name']}** is {kinds[p['kind']]}"]
    if main_lang:
        bits[0] += f" written mostly in {main_lang}"
    bits[0] += f" ({loc_total(p):,} lines of code across {p['total_files']:,} files)."
    if p["notable_deps"]:
        bits.append("It builds on " + ", ".join(p["notable_deps"][:8]) + ".")
    if p["endpoints"]:
        bits.append(f"It exposes {len(p['endpoints'])} REST operations.")
    if p["topics"]:
        bits.append("It talks to Kafka topics: " + ", ".join(f"`{t}`" for t in p["topics"][:5]) + ".")
    if p["collections"]:
        bits.append("It persists to MongoDB collections: " + ", ".join(f"`{c}`" for c in p["collections"][:6]) + ".")
    cs = concepts(p, 6)
    if cs:
        bits.append("Core domain concepts: " + ", ".join(f"`{c['name']}`" for c in cs) + ".")
    bits.append("_(Generated heuristically from source structure, not by running the code.)_")
    return " ".join(bits)


def project_md(p: dict, edges: list[dict]) -> str:
    n = p["name"]
    m = p["meta"]
    out = [f"# {n}\n", f"> {m.get('description') or m.get('readme_summary') or 'No description found.'}\n", explain(p) + "\n"]
    out.append(f"![Languages](../assets/{n}-languages.svg)\n")
    out.append("## At a glance\n")
    out.append("| | |\n|---|---|")
    out.append(f"| Kind | {KIND_LABEL[p['kind']]} |")
    out.append(f"| Path | `{p['path']}` |")
    out.append(f"| Tooling | {', '.join(p['tags']) or '-'} |")
    if m.get("artifact"):
        out.append(f"| Maven artifact | `{m.get('group', '')}:{m['artifact']}` |")
    if p["root_package"]:
        out.append(f"| Base package | `{p['root_package']}` |")
    out.append(f"| Classes found | {len(p['classes'])} |\n")
    if p["notable_deps"]:
        out.append("## Technology\n\n" + ", ".join(p["notable_deps"]) + "\n")
    flow = mermaid_flow(p)
    if flow:
        out.append("## How a request flows\n\nLayers detected from class naming conventions.\n\n" + fence("mermaid", flow))
    pk = mermaid_packages(p)
    if pk:
        out.append("## Package structure\n\n" + fence("mermaid", pk))
    cd = mermaid_classes(p)
    if cd:
        out.append("## Domain model\n\n" + fence("mermaid", cd))
    cs = concepts(p)
    if cs:
        out.append("## Domain concepts\n")
        out.append("| Concept | Kind | Meaning (from KDoc) | Fields / values |\n|---|---|---|---|")
        for c in cs:
            fv = ", ".join(f"`{x}`" for x in ([f[0] for f in c["fields"]] or c["values"])[:8])
            out.append(f"| `{c['name']}` | {c['kind']} | {c['doc'] or '-'} | {fv or '-'} |")
        out.append("")
    if p["endpoints"]:
        out.append("## REST API\n\n| Method | Path | Source |\n|---|---|---|")
        for e in p["endpoints"][:60]:
            out.append(f"| {e['method']} | `{e['path']}` | `{e['src']}` |")
        out.append("")
    if p["topics"]:
        out.append("## Messaging\n\n" + "\n".join(f"- `{t}`" for t in p["topics"]) + "\n")
    if p["collections"]:
        out.append("## Persistence\n\n" + "\n".join(f"- MongoDB collection `{c}`" for c in p["collections"]) + "\n")
    outgoing = [e for e in edges if e["from"] == n]
    incoming = [e for e in edges if e["to"] == n]
    if outgoing or incoming:
        out.append("## Relations to other projects\n")
        if outgoing:
            out.append("**Mentions / depends on**\n")
            out += [f"- [{e['to']}]({e['to']}.md) — {e['weight']} reference(s), e.g. `{e['evidence'][0]}`" for e in outgoing]
            out.append("")
        if incoming:
            out.append("**Referenced by**\n")
            out += [f"- [{e['from']}]({e['from']}.md) — {e['weight']} reference(s)" for e in incoming]
            out.append("")
    if m.get("readme_headings"):
        out.append("## README outline\n\n" + "\n".join(f"- {h}" for h in m["readme_headings"]) + "\n")
    out.append("[← Back to index](../index.md)\n")
    return "\n".join(out)


def index_md(projects, edges, terms, has_video) -> str:
    total_loc = sum(loc_total(p) for p in projects)
    out = ["# Work Atlas\n", f"_Generated {datetime.now():%Y-%m-%d %H:%M}_ — {len(projects)} projects, {total_loc:,} lines of code.\n",
           "![System map](assets/system-map.svg)\n"]
    if has_video:
        out.append("🎬 [Overview video](videos/overview.mp4) · per-project videos are linked from the table below.\n")
    out.append("**Read next:** [System map](system.md) · [Domain explanation](domain.md) · [Glossary](glossary.md)\n")
    out.append("| Project | Kind | LOC | Main language | Description | Video |\n|---|---|---:|---|---|---|")
    for p in sorted(projects, key=lambda p: (p["kind"], p["name"])):
        desc = (p["meta"].get("description") or p["meta"].get("readme_summary") or "")[:110]
        vid = f"[▶](videos/{p['name']}.mp4)" if has_video else ""
        out.append(f"| [{p['name']}](projects/{p['name']}.md) | {p['kind']} | {loc_total(p):,} | {next(iter(p['languages']), '-')} | {desc} | {vid} |")
    return "\n".join(out) + "\n"


def system_md(projects, edges) -> str:
    out = ["# System map\n", "How the projects reference each other, found by scanning READMEs, manifests, configs, workflows and "
           "infrastructure files for other project names. A reference is a hint, not a guaranteed runtime dependency.\n",
           "![System map](assets/system-map.svg)\n", "## Mermaid version\n", fence("mermaid", mermaid_system(projects, edges))]
    out.append("## References\n\n| From | To | Count | Evidence |\n|---|---|---:|---|")
    for e in sorted(edges, key=lambda e: -e["weight"]):
        out.append(f"| [{e['from']}](projects/{e['from']}.md) | [{e['to']}](projects/{e['to']}.md) | {e['weight']} | `{e['evidence'][0]}` |")
    out.append("\n## Projects by kind\n")
    for k in KIND_LABEL:
        ps = [p for p in projects if p["kind"] == k]
        if ps:
            out.append(f"### {KIND_LABEL[k]}\n")
            out += [f"- [{p['name']}](projects/{p['name']}.md)" for p in ps]
            out.append("")
    return "\n".join(out)


def domain_md(projects, terms) -> str:
    top = sorted(terms.items(), key=lambda kv: -kv[1]["score"])[:40]
    out = ["# Domain explanation\n",
           "Derived from class, entity and enum names across all projects. The most frequent business words hint at what "
           "the systems are about.\n"]
    if top:
        out.append("**Dominant vocabulary:** " + ", ".join(f"**{t}**" for t, _ in top[:15]) + ".\n")
    out.append("## Domain vocabulary\n\n| Term | Score | Projects | Example classes |\n|---|---:|---|---|")
    for t, d in top:
        pr = ", ".join(f"[{n}](projects/{n}.md)" for n, _ in d["projects"].most_common(3))
        out.append(f"| **{t}** | {d['score']} | {pr} | {', '.join('`' + c + '`' for c in d['classes'][:3])} |")
    out.append("\n## Key concepts per project\n")
    for p in sorted(projects, key=lambda p: p["name"]):
        cs = concepts(p, 8)
        if cs:
            out.append(f"### [{p['name']}](projects/{p['name']}.md)\n")
            for c in cs:
                out.append(f"- `{c['name']}` — {c['doc'] or 'no description in code'}")
            out.append("")
    cross = [(t, d) for t, d in terms.items() if len(d["projects"]) > 1]
    cross.sort(key=lambda kv: (-len(kv[1]["projects"]), -kv[1]["score"]))
    if cross:
        out.append("## Shared concepts across projects\n\n| Term | Projects |\n|---|---|")
        for t, d in cross[:25]:
            out.append(f"| **{t}** | {', '.join(d['projects'])} |")
    return "\n".join(out) + "\n"


def glossary_md(projects, terms) -> str:
    entries: dict[str, list] = defaultdict(list)
    for p in projects:
        for c in concepts(p, 200):
            entries[c["name"]].append((p["name"], c))
    out = ["# Domain terminology\n", "Entities, models and enums found in code. Definitions come from KDoc comments when present.\n"]
    letters = sorted({k[0].upper() for k in entries})
    out.append(" · ".join(f"[{l}](#{l.lower()})" for l in letters) + "\n")
    cur = ""
    for name in sorted(entries, key=str.lower):
        if name[0].upper() != cur:
            cur = name[0].upper()
            out.append(f"\n## {cur}\n")
        occ = entries[name]
        c = next((c for _, c in occ if c["doc"]), occ[0][1])
        out.append(f"**{name}** — {c['doc'] or '_no description in code_'}  ")
        fv = [f[0] for f in c["fields"]] or c["values"]
        if fv:
            out.append(f"Fields/values: {', '.join('`' + x + '`' for x in fv[:12])}  ")
        out.append("Seen in: " + ", ".join(f"[{pn}](projects/{pn}.md)" for pn, _ in occ) + "\n")
    out.append("\n## Technical term index\n\n| Term | Classes |\n|---|---|")
    for t, d in sorted(terms.items(), key=lambda kv: -kv[1]["score"])[:60]:
        out.append(f"| {t} | {', '.join('`' + c + '`' for c in d['classes'][:4])} |")
    return "\n".join(out) + "\n"


# ------------------------------------------------------------------ HTML
CSS = """
:root{--bg:#fff;--fg:#1e293b;--muted:#64748b;--card:#f8fafc;--border:#e2e8f0;--accent:#6366f1;--code:#f1f5f9}
@media(prefers-color-scheme:dark){:root{--bg:#0b1120;--fg:#e2e8f0;--muted:#94a3b8;--card:#111a2e;--border:#1e293b;--accent:#818cf8;--code:#1e293b}}
*{box-sizing:border-box}body{margin:0;font:16px/1.65 -apple-system,BlinkMacSystemFont,"Segoe UI",Helvetica,Arial,sans-serif;background:var(--bg);color:var(--fg);display:flex}
nav{width:280px;min-width:280px;height:100vh;position:sticky;top:0;overflow:auto;padding:24px 18px;background:var(--card);border-right:1px solid var(--border);font-size:14px}
nav h2{font-size:12px;text-transform:uppercase;letter-spacing:.08em;color:var(--muted);margin:22px 0 8px}
nav a{display:block;padding:4px 10px;border-radius:6px;color:var(--fg);text-decoration:none}nav a:hover,nav a.on{background:var(--accent);color:#fff}
nav .brand{font-weight:700;font-size:18px;color:var(--accent);padding:0 10px}
main{flex:1;max-width:1000px;padding:40px 48px 80px;min-width:0}
h1{font-size:2.1rem;margin-top:0;background:linear-gradient(90deg,var(--accent),#ec4899);-webkit-background-clip:text;background-clip:text;color:transparent}
h2{margin-top:2.2em;padding-bottom:.3em;border-bottom:1px solid var(--border)}
blockquote{margin:1em 0;padding:.6em 1.1em;border-left:4px solid var(--accent);background:var(--card);border-radius:0 8px 8px 0;color:var(--muted)}
table{border-collapse:collapse;width:100%;display:block;overflow-x:auto;font-size:14px}th,td{padding:8px 12px;border:1px solid var(--border);text-align:left;vertical-align:top}
th{background:var(--card)}tr:nth-child(even) td{background:var(--card)}
code{background:var(--code);padding:.1em .4em;border-radius:4px;font-size:.88em}pre{background:var(--code);padding:14px;border-radius:10px;overflow:auto}pre code{background:none;padding:0}
pre.mermaid{background:var(--card);border:1px solid var(--border);text-align:center}
img{max-width:100%;border-radius:12px}a{color:var(--accent)}
@media(max-width:800px){body{display:block}nav{position:static;width:auto;height:auto}main{padding:20px}}
"""
SHELL = """<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} · Work Atlas</title><style>{css}</style></head><body>
<nav>{nav}</nav><main>{body}</main>
<script type="module">
import mermaid from "https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs";
const dark=matchMedia("(prefers-color-scheme: dark)").matches;
mermaid.initialize({{startOnLoad:true,theme:dark?"dark":"default",securityLevel:"loose"}});
</script></body></html>"""


def md_to_html_fragment(md: str) -> str:
    r = subprocess.run(["pandoc", "-f", "gfm", "-t", "html5", "--no-highlight"], input=md, capture_output=True, text=True, check=True)
    h = r.stdout
    h = re.sub(r'<pre class="mermaid"><code>(.*?)</code></pre>', r'<pre class="mermaid">\1</pre>', h, flags=re.S)
    h = re.sub(r'href="([^":#]+)\.md(#[^"]*)?"', lambda m: f'href="{m.group(1)}.html{m.group(2) or ""}"', h)
    return h


def nav_html(projects, prefix: str, current: str) -> str:
    def a(href, label):
        cls = ' class="on"' if href == current else ""
        return f'<a{cls} href="{prefix}{href}">{html.escape(label)}</a>'
    parts = ['<div class="brand">🗺 Work Atlas</div>', "<h2>Overview</h2>", a("index.html", "Home"), a("system.html", "System map"),
             a("domain.html", "Domain"), a("glossary.html", "Glossary")]
    for k in KIND_LABEL:
        ps = [p for p in projects if p["kind"] == k]
        if ps:
            parts.append(f"<h2>{KIND_LABEL[k]}</h2>")
            parts += [a(f"projects/{p['name']}.html", p["name"]) for p in ps]
    return "".join(parts)


def write_page(out: Path, rel: str, md: str, title: str, projects) -> None:
    md_path = out / rel
    md_path.parent.mkdir(parents=True, exist_ok=True)
    md_path.write_text(md)
    prefix = "../" * rel.count("/")
    page = SHELL.format(title=html.escape(title), css=CSS, nav=nav_html(projects, prefix, rel[:-3] + ".html"), body=md_to_html_fragment(md))
    md_path.with_suffix(".html").write_text(page)


def render_all(projects, edges, terms, out: Path, has_video: bool) -> None:
    (out / "assets").mkdir(parents=True, exist_ok=True)
    (out / "diagrams").mkdir(exist_ok=True)
    (out / "assets" / "system-map.svg").write_text(svg_system(projects, edges))
    (out / "diagrams" / "system.mmd").write_text(mermaid_system(projects, edges))
    for p in projects:
        (out / "assets" / f"{p['name']}-languages.svg").write_text(svg_language_bar(p))
        for kind, fn in (("flow", mermaid_flow), ("classes", mermaid_classes), ("packages", mermaid_packages)):
            body = fn(p)
            if body:
                (out / "diagrams" / f"{p['name']}-{kind}.mmd").write_text(body + "\n")
        write_page(out, f"projects/{p['name']}.md", project_md(p, edges), p["name"], projects)
    write_page(out, "index.md", index_md(projects, edges, terms, has_video), "Home", projects)
    write_page(out, "system.md", system_md(projects, edges), "System map", projects)
    write_page(out, "domain.md", domain_md(projects, terms), "Domain", projects)
    write_page(out, "glossary.md", glossary_md(projects, terms), "Glossary", projects)
