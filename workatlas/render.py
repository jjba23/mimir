"""Markdown, Mermaid, SVG and HTML rendering of analysis results."""
from __future__ import annotations

import html
import math
import re
import shutil
import subprocess
from collections import Counter, defaultdict
from datetime import datetime
from collections.abc import Callable, Sequence
from pathlib import Path
from re import Match

from .models import ClassInfo, Edge, Insights, Project, Terms

PALETTE: list[str] = ["#6366f1", "#f59e0b", "#10b981", "#ef4444", "#06b6d4", "#a855f7", "#84cc16", "#f97316", "#64748b", "#ec4899"]
KIND_COLOR: dict[str, str] = {"app": "#6366f1", "infra": "#f59e0b", "docs": "#10b981", "test": "#ef4444", "tooling": "#06b6d4", "other": "#64748b"}
KIND_LABEL: dict[str, str] = {"app": "Application / service", "infra": "Infrastructure", "docs": "Docs & runbooks",
              "test": "Test automation", "tooling": "Tooling & templates", "other": "Other"}
LAYER_ORDER: list[str] = ["entry", "service", "rules", "mapping", "persistence"]
LAYER_LABEL: dict[str, str] = {"entry": "Entry points (controllers, handlers, listeners, schedulers)", "service": "Services",
               "rules": "Rules & validation", "mapping": "Mappers & converters",
               "persistence": "Repositories", "entity": "Entities / models", "config": "Configuration"}


def mid(s: str) -> str:
    return re.sub(r"\W", "_", s)


def esc_label(s: str) -> str:
    return s.replace('"', "'")


def loc_total(p: Project) -> int:
    return sum(v for k, v in p["languages"].items() if k not in ("JSON", "Markdown", "XML", "HTML", "CSS", "Org", "Texinfo"))


def concepts(p: Project, limit: int = 30) -> list[ClassInfo]:
    cs = [c for c in p["classes"] if c["layer"] in ("entity", "dto") or c["values"] or (c["fields"] and "data" in c["kind"])]
    def rank(c: ClassInfo) -> tuple[bool, int]:
        return (not c["doc"], -len(c["fields"]) - len(c["values"]))

    cs.sort(key=rank)
    seen: set[str] = set()
    out: list[ClassInfo] = []
    for c in cs:
        if c["name"] not in seen:
            seen.add(c["name"])
            out.append(c)
    return out[:limit]


# ------------------------------------------------------------------ SVG
def svg_language_bar(p: Project) -> str:
    langs = [(k, v) for k, v in p["languages"].items() if v > 0][:8]
    total = sum(v for _, v in langs) or 1
    w, x = 760, 0.0
    bars: list[str] = []
    legend: list[str] = []
    for i, (k, v) in enumerate(langs):
        seg = w * v / total
        bars.append(f'<rect x="{x:.1f}" y="10" width="{seg:.1f}" height="22" fill="{PALETTE[i % 10]}"/>')
        x += seg
        legend.append(f'<g transform="translate({(i % 4) * 190},{58 + (i // 4) * 22})"><rect width="12" height="12" fill="{PALETTE[i % 10]}" rx="2"/>' +
                      f'<text x="18" y="11" font-size="12" fill="#888">{html.escape(k)} {100 * v / total:.0f}% ({v:,})</text></g>')
    h = 64 + ((len(langs) + 3) // 4) * 22
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" font-family="-apple-system,Helvetica,Arial,sans-serif">'
            f'<clipPath id="c"><rect y="10" width="{w}" height="22" rx="6"/></clipPath><g clip-path="url(#c)">{"".join(bars)}</g>'
            f'{"".join(legend)}</svg>')


def svg_system(projects: list[Project], edges: list[Edge]) -> str:
    W, H = 1200, 1000
    def by_kind_name(p: Project) -> tuple[str, str]:
        return (p["kind"], p["name"])

    order = sorted(projects, key=by_kind_name)
    n = len(order)
    cx, cy, r = W / 2, H / 2, min(W, H) / 2 - 150
    pos: dict[str, tuple[float, float, float]] = {}
    for i, p in enumerate(order):
        a = 2 * math.pi * i / max(n, 1) - math.pi / 2
        pos[p["name"]] = (cx + r * math.cos(a), cy + r * math.sin(a), a)
    kind = {p["name"]: p["kind"] for p in projects}
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" font-family="-apple-system,Helvetica,Arial,sans-serif">',
           '<defs><marker id="a" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">' +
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
        out.append(f'<path class="edge" data-from="{html.escape(e["from"])}" data-to="{html.escape(e["to"])}" data-w="{e["weight"]}" ' +
                   f'd="M{x1:.0f} {y1:.0f} Q{cx:.0f} {cy:.0f} {x2:.0f} {y2:.0f}" fill="none" stroke="#94a3b8" stroke-opacity="{op:.2f}" ' +
                   f'stroke-width="{1 + 2 * e["weight"] / maxw:.1f}" marker-end="url(#a)"/>')
    for name, (x, y, a) in pos.items():
        col = KIND_COLOR[kind[name]]
        anchor = "start" if math.cos(a) >= 0 else "end"
        tx = x + (20 if anchor == "start" else -20)
        out.append(f'<a href="projects/{html.escape(name)}.html"><g class="node" data-name="{html.escape(name)}" data-kind="{kind[name]}" style="cursor:pointer">' +
                   f'<circle cx="{x:.0f}" cy="{y:.0f}" r="11" fill="{col}" stroke="#fff" stroke-width="1.5"/>' +
                   f'<text x="{tx:.0f}" y="{y + 4:.0f}" text-anchor="{anchor}" font-size="13" fill="#e2e8f0">{html.escape(name)}</text></g></a>')
    for i, (k, c) in enumerate(KIND_COLOR.items()):
        out.append(f'<circle cx="30" cy="{30 + i * 22}" r="6" fill="{c}"/><text x="44" y="{34 + i * 22}" font-size="12" fill="#cbd5e1">{KIND_LABEL[k]}</text>')
    out.append("</svg>")
    return "\n".join(out)


def neg_weight(e: Edge) -> int:
    return -e["weight"]


def svg_ego(p: Project, edges: list[Edge], kinds: dict[str, str], limit: int = 12) -> str:
    """Neighbourhood graph of one project: referenced-by on the left, references on the right."""
    n = p["name"]
    outs = sorted((e for e in edges if e["from"] == n), key=neg_weight)[:limit]
    ins = sorted((e for e in edges if e["to"] == n), key=neg_weight)[:limit]
    if not outs and not ins:
        return ""
    rows = max(len(outs), len(ins), 1)
    W, H = 900, 50 + rows * 34
    cy = H / 2
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" font-family="-apple-system,Helvetica,Arial,sans-serif">',
           '<defs><marker id="arr-ego" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto">' +
           '<path d="M0 0L10 5L0 10z" fill="#94a3b8"/></marker></defs>', f'<rect width="{W}" height="{H}" fill="#0f172a" rx="14"/>',
           f'<text x="20" y="22" font-size="12" fill="#94a3b8">referenced by</text><text x="{W - 20}" y="22" font-size="12" fill="#94a3b8" text-anchor="end">mentions / depends on</text>']

    def col(items: list[Edge], x: int, side: str) -> None:
        for i, e in enumerate(items):
            other = e["from"] if side == "l" else e["to"]
            y = 50 + i * 34 + (rows - len(items)) * 17
            x1, x2 = (x + 230, 350) if side == "l" else (550, x)
            out.append(f'<path d="M{x1} {y} C{(x1 + x2) / 2} {y} {(x1 + x2) / 2} {cy} {x2} {cy}" fill="none" stroke="#94a3b8" ' +
                       f'stroke-opacity=".6" stroke-width="{1 + min(e["weight"], 8) / 3:.1f}"' + (' marker-end="url(#arr-ego)"' if side == "r" else "") + "/>")
            c = KIND_COLOR.get(kinds.get(other, "other"), "#64748b")
            out.append(f'<a href="{html.escape(other)}.html"><rect x="{x}" y="{y - 13}" width="230" height="26" rx="6" fill="{c}33" stroke="{c}"/>' +
                       f'<text x="{x + 115}" y="{y + 4}" font-size="12" fill="#e2e8f0" text-anchor="middle">{html.escape(other[:34])} ×{e["weight"]}</text></a>')
    col(ins, 20, "l")
    col(outs, W - 250, "r")
    c = KIND_COLOR[p["kind"]]
    out.append(f'<rect x="350" y="{cy - 20}" width="200" height="40" rx="10" fill="{c}" stroke="#fff"/>' +
               f'<text x="450" y="{cy + 5}" font-size="13" font-weight="700" fill="#fff" text-anchor="middle">{html.escape(n[:28])}</text>')
    out.append("</svg>")
    return "\n".join(out)


# ------------------------------------------------------------------ Mermaid
def mermaid_system(projects: list[Project], edges: list[Edge], max_edges: int = 90) -> str:
    lines = ["flowchart LR"]
    by_kind: defaultdict[str, list[Project]] = defaultdict(list)
    for p in projects:
        by_kind[p["kind"]].append(p)
    for k, ps in by_kind.items():
        lines.append(f'  subgraph {k}["{KIND_LABEL[k]}"]')
        for p in ps:
            lines.append(f'    {mid(p["name"])}["{esc_label(p["name"])}"]')
        lines.append("  end")
    for e in sorted(edges, key=neg_weight)[:max_edges]:
        lines.append(f'  {mid(e["from"])} --> {mid(e["to"])}')
    for k, c in KIND_COLOR.items():
        if k in by_kind:
            lines.append(f"  style {k} fill:{c}22,stroke:{c}")
    return "\n".join(lines)


def mermaid_flow(p: Project) -> str:
    lc = p["layer_counts"]
    present = [l for l in LAYER_ORDER if lc.get(l)]
    if not present and not p["endpoints"] and not p["topics"]:
        return ""
    L: list[str] = ["flowchart LR"]
    if p["endpoints"]:
        L.append(f'  client(["HTTP clients"]) --> api["REST API ({len(p["endpoints"])} operations)"]')
    if p["topics"]:
        L.append(f'  bus(["Kafka: {esc_label(", ".join(p["topics"][:3]))}"]) --> listen["Listeners"]')
    prev: list[str] = []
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


def mermaid_classes(p: Project) -> str:
    cs = [c for c in concepts(p, 40) if c["fields"]][:10]
    if not cs:
        return ""
    names = {c["name"] for c in cs}
    L: list[str] = ["classDiagram"]
    for c in cs:
        L.append(f'  class {mid(c["name"])} {{')
        for n, t in c["fields"][:8]:
            t = re.sub(r"[?\s]", "", t).replace("<", "~").replace(">", "~").replace(",", "_")
            L.append(f"    +{t} {n}")
        L.append("  }")
    for c in cs:
        for n, t in c["fields"]:
            refs: list[str] = re.findall(r"[A-Z]\w+", t)
            for ref in refs:
                if ref in names and ref != c["name"]:
                    L.append(f"  {mid(c['name'])} --> {mid(ref)} : {n}")
    return "\n".join(L)


def mermaid_packages(p: Project) -> str:
    if not p["packages"]:
        return ""
    root = p["root_package"] or "root"
    L: list[str] = ["flowchart TB", f'  root["{esc_label(root)}"]']
    for k, v in list(p["packages"].items())[:20]:
        L.append(f'  root --> {mid("p_" + k)}["{esc_label(k)} ({v} files)"]')
    return "\n".join(L)


# ------------------------------------------------------------------ Markdown
def fence(kind: str, body: str) -> str:
    return f"```{kind}\n{body}\n```\n" if body else ""


def explain(p: Project) -> str:
    kinds: dict[str, str] = {"app": "an application/service", "infra": "an infrastructure repository", "docs": "a documentation repository",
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
    pub = [s for s in p.get("symbols", []) if s["public"]]
    if p.get("modules"):
        bits.append(f"It defines {len(p['modules'])} module(s) with {len(pub)} public definitions"
                    + (f" and {p['tests']} test cases" if p.get("tests") else "") + ".")
    if p.get("org_note_count"):
        bits.append(f"It holds {p['org_note_count']} Org notes.")
    cs = concepts(p, 6)
    if cs:
        bits.append("Core domain concepts: " + ", ".join(f"`{c['name']}`" for c in cs) + ".")
    bits.append("_(Generated heuristically from source structure, not by running the code.)_")
    return " ".join(bits)


def project_md(p: Project, edges: list[Edge]) -> str:
    n = p["name"]
    m = p["meta"]
    out = [f"# {n}\n", f"> {m.get('description') or m.get('readme_summary') or 'No description found.'}\n", explain(p) + "\n"]
    out.append(f"![Languages](../assets/{n}-languages.svg)\n")
    out.append("## At a glance\n")
    out.append("| | |\n|---|---|")
    out.append(f"| Kind | {KIND_LABEL[p['kind']]} |")
    out.append(f"| Path | `{p['path']}` |")
    out.append(f"| Tooling | {', '.join(p['tags']) or '-'} |")
    artifact = m.get("artifact")
    if artifact:
        out.append(f"| Maven artifact | `{m.get('group', '')}:{artifact}` |")
    if p["root_package"]:
        out.append(f"| Base package | `{p['root_package']}` |")
    out.append(f"| Classes found | {len(p['classes'])} |\n")
    if p["notable_deps"]:
        out.append("## Technology\n\n" + ", ".join(p["notable_deps"]) + "\n")
    uses = m.get("uses")
    if uses:
        out.append("## Libraries used\n\n" + ", ".join(f"`{u}`" for u in uses) + "\n")
    vision = m.get("vision")
    if vision:
        out.append("## Vision\n\n> " + vision + "\n")
    if p.get("modules"):
        out.append(f"## Modules\n\n{len(p['modules'])} module(s) / file(s).\n")
        out.append("| Module | File | Public symbols | Description |\n|---|---|---:|---|")
        for mo in sorted(p["modules"], key=lambda x: x["name"])[:80]:
            out.append(f"| `{mo['name']}` | `{mo['path']}` | {mo['exports']} | {mo['doc'] or '-'} |")
        out.append("")
    pub = [s for s in p.get("symbols", []) if s["public"]]
    if pub:
        pct = m.get("documented_pct")
        out.append(f"## Public API\n\n{len(pub)} public definitions" + (f", {pct}% documented" if pct is not None else "") + ".\n")
        cmds = [s for s in pub if s.get("command")]
        if cmds:
            out.append("**Interactive commands:** " + ", ".join(f"`{s['name']}`" for s in cmds[:40]) + "\n")
        out.append("| Name | Kind | Signature | Description | File |\n|---|---|---|---|---|")
        for s in sorted(pub, key=lambda s: (not s["doc"], s["path"], s["name"]))[:120]:
            out.append(f"| `{s['name']}` | {s['kind']} | `{s['sig'] or '-'}` | {s['doc'].replace('|', '/') or '-'} | `{s['path']}` |")
        out.append("")
    if p.get("tests") or p.get("test_files"):
        out.append(f"## Tests\n\n{p['tests']} test assertion(s)/case(s) in {len(p['test_files'])} test file(s): "
                   + ", ".join(f"`{f}`" for f in p["test_files"][:10]) + "\n")
    releases = m.get("releases")
    if releases:
        out.append("## Recent releases\n\n" + "\n".join(f"- {r}" for r in releases) + "\n")
    if p.get("org_notes"):
        out.append(f"## Org notes\n\n{p['org_note_count']} org file(s); {p['org_open']} open TODO item(s) overall" +
                   f" (top {len(p['org_notes'])} files by open items shown).\n")
        out.append("| Note | File | Open | Done |\n|---|---|---:|---:|")
        for n in sorted(p["org_notes"], key=lambda n: -n["open"])[:40]:
            out.append(f"| {n['title']} | `{n['path']}` | {n['open']} | {n['done']} |")
        out.append("")
    if p.get("todos"):
        out.append("## TODO / FIXME markers\n")
        out += [f"- `{t['path']}:{t['line']}` {t['text'].replace('|', '/')}" for t in p["todos"][:25]]
        out.append("")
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
    out += deep_sections(p)
    outgoing = [e for e in edges if e["from"] == n]
    incoming = [e for e in edges if e["to"] == n]
    if outgoing or incoming:
        out.append("## Relations to other projects\n")
        out.append(f"![Relations](../assets/{n}-relations.svg)\n")
        if outgoing:
            out.append("**Mentions / depends on**\n")
            out += [f"- [{e['to']}]({e['to']}.md) — {e['weight']} reference(s), e.g. `{e['evidence'][0]}`" for e in outgoing]
            out.append("")
        if incoming:
            out.append("**Referenced by**\n")
            out += [f"- [{e['from']}]({e['from']}.md) — {e['weight']} reference(s)" for e in incoming]
            out.append("")
    headings = m.get("readme_headings")
    if headings:
        out.append("## README outline\n\n" + "\n".join(f"- {h}" for h in headings) + "\n")
    out.append("[← Back to index](../index.md)\n")
    return "\n".join(out)


def index_md(projects: list[Project], _edges: list[Edge], _terms: Terms, has_video: bool) -> str:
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


def system_md(projects: list[Project], edges: list[Edge]) -> str:
    out = ["# System map\n", "How the projects reference each other, found by scanning READMEs, manifests, configs, workflows and " +
           "infrastructure files for other project names. A reference is a hint, not a guaranteed runtime dependency.\n",
           "![System map](assets/system-map.svg)\n", "## Mermaid version\n", fence("mermaid", mermaid_system(projects, edges))]
    out.append("## References\n\n| From | To | Count | Evidence |\n|---|---|---:|---|")
    for e in sorted(edges, key=neg_weight):
        out.append(f"| [{e['from']}](projects/{e['from']}.md) | [{e['to']}](projects/{e['to']}.md) | {e['weight']} | `{e['evidence'][0]}` |")
    out.append("\n## Projects by kind\n")
    for k in KIND_LABEL:
        ps = [p for p in projects if p["kind"] == k]
        if ps:
            out.append(f"### {KIND_LABEL[k]}\n")
            out += [f"- [{p['name']}](projects/{p['name']}.md)" for p in ps]
            out.append("")
    return "\n".join(out)


def domain_md(projects: list[Project], terms: Terms) -> str:
    top = sorted(terms.items(), key=lambda kv: -kv[1]["score"])[:40]
    out = ["# Domain explanation\n",
           "Derived from class, entity and enum names across all projects. The most frequent business words hint at what " +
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


def glossary_md(projects: list[Project], terms: Terms) -> str:
    entries: defaultdict[str, list[tuple[str, ClassInfo]]] = defaultdict(list)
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


# ------------------------------------------------------------------ Deep sections
def _tbl(head: list[str], rows: Sequence[Sequence[object]], limit: int = 100) -> list[str]:
    out = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    for r in rows[:limit]:
        out.append("| " + " | ".join(str(c).replace("|", "/").replace("\n", " ") for c in r) + " |")
    out.append("")
    return out


def mermaid_components(p: Project, limit: int = 45) -> str:
    comps = p.get("architecture", {}).get("components", {})
    edges = comps.get("edges", [])[:limit]
    if not edges:
        return ""
    cyc = {n for c in comps.get("cycles", []) for n in c}
    L = ["flowchart LR"]
    names = sorted({e["from"] for e in edges} | {e["to"] for e in edges})
    for n in names:
        L.append(f'  {mid("c_" + n)}["{esc_label(n)}"]')
    for e in edges:
        L.append(f'  {mid("c_" + e["from"])} -->|{e["weight"]}| {mid("c_" + e["to"])}')
    for n in names:
        if n in cyc:
            L.append(f'  style {mid("c_" + n)} stroke:#ef4444,stroke-width:2px')
    return "\n".join(L)


def mermaid_inheritance(p: Project, limit: int = 40) -> str:
    names = {c["name"] for c in p["classes"]}
    pairs = [(s, c["name"]) for c in p["classes"] for s in c.get("supers", []) if s in names and s != c["name"]]
    if not pairs:
        return ""
    # collapse many implementations of the same interface
    by_parent: dict[str, list[str]] = defaultdict(list)
    for s, ch in pairs:
        by_parent[s].append(ch)
    L = ["classDiagram"]
    n = 0
    for parent, kids in sorted(by_parent.items(), key=lambda kv: -len(kv[1])):
        for k in kids[:6]:
            L.append(f"  {mid(parent)} <|-- {mid(k)}")
            n += 1
        if len(kids) > 6:
            L.append(f'  {mid(parent)} : +{len(kids) - 6} more implementations')
        if n >= limit:
            break
    return "\n".join(L)


def deep_sections(p: Project) -> list[str]:
    out: list[str] = []
    arch = p.get("architecture", {})
    if arch.get("styles"):
        out.append("## Architecture\n")
        out += [f"- **{s['style']}** — {s['why']}" for s in arch["styles"]]
        out.append("")
        st = arch.get("stereotypes") or {}
        if st:
            out.append("Framework stereotypes: " + ", ".join(f"`@{k}` ×{v}" for k, v in sorted(st.items(), key=lambda kv: -kv[1])) + "\n")
        comps = arch.get("components", {})
        cm = mermaid_components(p)
        if cm:
            out.append("### Component dependencies\n\nArrows mean *imports / uses*; numbers are import counts. Components in a dependency cycle are outlined in red.\n")
            out.append(fence("mermaid", cm))
            out += _tbl(["Component", "Files", "Fan-in", "Fan-out", "Instability"],
                        [[f"`{m['component']}`", m["files"], m["fan_in"], m["fan_out"], m["instability"]] for m in comps.get("metrics", [])], 20)
            out.append("_Instability = fan-out / (fan-in + fan-out): 0 is maximally stable (depended upon), 1 maximally unstable._\n")
        for cyc in comps.get("cycles", []):
            out.append(f"⚠ **Dependency cycle:** {' ↔ '.join(f'`{c}`' for c in cyc[:12])}\n")
    pats = p.get("patterns", [])
    if pats:
        out.append("## Design patterns & idioms\n\nInferred from naming conventions, types and language constructs.\n")
        out += _tbl(["Pattern", "Count", "Examples"], [[d["pattern"], d["count"], ", ".join(f"`{e}`" for e in d["examples"])] for d in pats])
    inh = mermaid_inheritance(p)
    if inh:
        out.append("## Type hierarchy\n\n" + fence("mermaid", inh))
    ext_supers = Counter(s for c in p["classes"] for s in c.get("supers", []) if s not in {x["name"] for x in p["classes"]})
    if ext_supers:
        out.append("**Extends / implements external types:** " + ", ".join(f"`{k}` ×{v}" for k, v in ext_supers.most_common(15)) + "\n")
    ops = [c for c in p["classes"] if c.get("methods") and c["layer"] in ("entry", "service", "rules", "persistence")]
    if ops:
        out.append("## Key operations\n\nPublic functions of entry points, services, rules and repositories.\n")
        rows = [[f"`{c['name']}`", c["layer"], ", ".join(f"`{m}`" + (f" — {d}" if d else "") for m, d in c.get("methods", [])[:6])] for c in
                sorted(ops, key=lambda c: -len(c.get("methods", [])))]
        out += _tbl(["Class", "Layer", "Operations"], rows, 25)
    deps = p.get("dependencies", [])
    if deps:
        c = Counter(d["scope"] for d in deps)
        out.append("## Dependencies\n\n" + ", ".join(f"{v} {k}" for k, v in c.most_common()) + f" ({len(deps)} total, from {', '.join(sorted({d['file'] for d in deps})[:6])}).\n")
        order = {"parent": 0, "compile": 1, "implementation": 1, "api": 1, "runtime": 1, "guix": 1, "elisp": 1}
        out += _tbl(["Dependency", "Version", "Scope", "Ecosystem"],
                    [[f"`{d['name']}`", d["version"] or "-", d["scope"], d["eco"]] for d in sorted(deps, key=lambda d: (order.get(d["scope"], 2), d["name"]))], 90)
    ext = p.get("externals", [])
    hosts = p.get("hosts", [])
    prod, cons = p.get("topics_produced", []), p.get("topics_consumed", [])
    if ext or hosts or prod or cons:
        out.append("## External systems & integrations\n")
        if ext:
            out += _tbl(["System", "Evidence"], [[e["system"], f"`{e['evidence']}`"] for e in ext])
        if cons:
            out.append("**Consumes Kafka topics:** " + ", ".join(f"`{t}`" for t in cons) + "\n")
        if prod:
            out.append("**Produces to Kafka topics:** " + ", ".join(f"`{t}`" for t in prod) + "\n")
        if hosts:
            out.append("**Hosts referenced in code/config:** " + ", ".join(f"`{h}` ×{n}" for h, n in hosts[:12]) + "\n")
    cfg = p.get("config", [])
    if cfg:
        out.append("## Configuration surface\n\nEnvironment variables and properties read by the project.\n")
        out += _tbl(["Key", "Kind", "File"], [[f"`{c['key']}`", c["kind"], f"`{c['file']}`"] for c in cfg], 50)
    rt = p.get("runtime", {})
    if rt:
        out.append("## Delivery & runtime\n")
        workflows = rt.get("workflows")
        if workflows:
            out += _tbl(["Workflow", "Triggers", "Jobs", "Reusable workflows / actions"],
                        [[w["name"], ", ".join(w["triggers"]) or "-", ", ".join(w["jobs"]) or "-", ", ".join(f"`{u}`" for u in w["uses"][:4])] for w in workflows], 30)
        docker = rt.get("docker")
        if docker:
            out += _tbl(["Dockerfile", "Base image(s)", "Ports", "Entry"], [[f"`{d['file']}`", ", ".join(f"`{f}`" for f in d["from"]), ", ".join(d["expose"]) or "-", f"`{d['entry']}`" if d["entry"] else "-"] for d in docker])
        helm = rt.get("helm")
        if helm:
            out += _tbl(["Helm chart", "Version", "Sub-charts"], [[h["name"], h["version"], ", ".join(h["deps"]) or "-"] for h in helm])
        terraform = rt.get("terraform")
        if terraform:
            out.append("**Terraform:** " + ", ".join(f"`{k}` ×{v}" for k, v in terraform.items()) + "\n")
        kubernetes = rt.get("kubernetes")
        if kubernetes:
            out.append("**Kubernetes manifests:** " + ", ".join(f"`{k}` ×{v}" for k, v in kubernetes.items()) + "\n")
    if p.get("decisions"):
        out.append("## Architecture decisions\n")
        out += _tbl(["Decision", "Status", "File"], [[d["title"], d["status"] or "-", f"`{d['file']}`"] for d in p["decisions"]])
    if p.get("acronyms") or p.get("defined_terms"):
        out.append("## Language used in the docs\n")
        if p.get("acronyms"):
            out += _tbl(["Acronym", "Meaning", "Source"], [[f"**{a['abbr']}**", a["expansion"], f"`{a['file']}`"] for a in p["acronyms"]], 40)
        if p.get("defined_terms"):
            out += _tbl(["Term", "Definition", "Source"], [[f"**{d['term']}**", d["definition"], f"`{d['file']}`"] for d in p["defined_terms"]], 50)
    return out


def architecture_md(projects: list[Project], ins: Insights) -> str:
    out = ["# Architecture & dependencies\n", "Cross-project view derived from import graphs, manifests, configuration and naming conventions. Heuristic, not runtime-verified.\n"]
    out.append("## Architecture styles\n")
    out += _tbl(["Project", "Detected styles", "Components", "Cycles"],
                [[f"[{p['name']}](projects/{p['name']}.md)", "; ".join(ins["styles"].get(p["name"], [])) or "-",
                  len(p.get("architecture", {}).get("components", {}).get("metrics", [])), len(p.get("architecture", {}).get("components", {}).get("cycles", []))]
                 for p in sorted(projects, key=lambda p: p["name"])], 200)
    sh = ins["shared_deps"]
    if sh:
        out.append("## Shared dependencies\n\nLibraries used by two or more projects. **Drift** marks different versions in use.\n")
        out += _tbl(["Dependency", "Projects", "Versions", "Drift"],
                    [[f"`{s['name']}`", len(s["projects"]), ", ".join(f"`{v}`" for v in s["versions"][:5]) or "-", "⚠" if s["drift"] else ""] for s in sh], 80)
        drift = [s for s in sh if s["drift"]][:25]
        if drift:
            out.append("### Version drift detail\n")
            for s in drift:
                out.append(f"- `{s['name']}`: " + "; ".join(f"{k} → {', '.join(v)}" for k, v in sorted(s["projects"].items())))
            out.append("")
    if ins["externals"]:
        out.append("## External systems matrix\n")
        out += _tbl(["System", "Projects using it"], [[k, ", ".join(f"[{n}](projects/{n}.md)" for n in v)] for k, v in sorted(ins["externals"].items(), key=lambda kv: -len(kv[1]))], 60)
    if ins["patterns"]:
        out.append("## Design patterns across the portfolio\n")
        out += _tbl(["Pattern", "Total", "Where"], [[k, sum(v.values()), ", ".join(f"{n} ({c})" for n, c in sorted(v.items(), key=lambda kv: -kv[1])[:5])]
                                                    for k, v in sorted(ins["patterns"].items(), key=lambda kv: -sum(kv[1].values()))], 40)
    if ins["context"]:
        out.append("## Context map: projects sharing domain concepts\n\nPairs of projects that define the same entity/DTO/enum names, a hint of a shared or overlapping bounded context.\n")
        L = ["flowchart LR"]
        for c in ins["context"][:25]:
            L.append(f'  {mid(c["a"])}["{c["a"]}"] ---|{c["shared"]}| {mid(c["b"])}["{c["b"]}"]')
        out.append(fence("mermaid", "\n".join(L)))
        out += _tbl(["Project A", "Project B", "Shared concepts"], [[c["a"], c["b"], c["shared"]] for c in ins["context"]])
    return "\n".join(out) + "\n"


def concept_graph_mermaid(ins: Insights, limit: int = 45) -> str:
    edges = ins["concept_edges"]
    if not edges:
        return ""
    deg: Counter[str] = Counter()
    for a, b, _ in edges:
        deg[a] += 1
        deg[b] += 1
    keep = {n for n, _ in deg.most_common(limit)}
    L = ["flowchart LR"]
    for a, b, k in edges:
        if a in keep and b in keep:
            if k == "has":
                L.append(f'  {mid(a)}["{a}"] --> {mid(b)}["{b}"]')
            else:
                L.append(f'  {mid(a)}["{a}"] -.->|extended by| {mid(b)}["{b}"]')
    return "\n".join(L[:120])


def domain_extra_md(_projects: list[Project], ins: Insights) -> str:
    out: list[str] = []
    cg = concept_graph_mermaid(ins)
    if cg:
        out.append("\n## Concept map\n\nMost connected domain types across all projects: solid arrows are *has-a* (field types), dotted arrows inheritance.\n")
        out.append(fence("mermaid", cg))
    kw = ins["keywords"]
    if any(kw.values()):
        out.append("\n## Distinctive vocabulary per project\n\nTerms that are frequent in a project's documentation but rare elsewhere (tf-idf).\n")
        out += _tbl(["Project", "Distinctive terms"], [[f"[{n}](projects/{n}.md)", ", ".join(w)] for n, w in sorted(kw.items()) if w], 100)
    return "\n".join(out) + "\n"


def glossary_extra_md(ins: Insights) -> str:
    out: list[str] = []
    if ins["acronyms"]:
        out.append("\n## Acronyms\n")
        out += _tbl(["Acronym", "Meaning", "Seen in"], [[f"**{k}**", v["expansions"].most_common(1)[0][0], ", ".join(sorted(v["projects"])[:4])] for k, v in sorted(ins["acronyms"].items())], 300)
    if ins["defined"]:
        out.append("\n## Terms defined in documentation\n")
        out += _tbl(["Term", "Definition", "Seen in"], [[f"**{k}**", v["definition"], ", ".join(sorted(v["projects"])[:3])] for k, v in sorted(ins["defined"].items(), key=lambda kv: kv[0].lower())], 400)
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
#navq{width:100%;margin:12px 0 0;padding:7px 10px;border:1px solid var(--border);border-radius:6px;background:var(--bg);color:var(--fg);font:inherit}
.tblq{width:100%;max-width:360px;margin:8px 0;padding:6px 10px;border:1px solid var(--border);border-radius:6px;background:var(--bg);color:var(--fg);font:inherit}
th.sortable{cursor:pointer;user-select:none}th.sortable:hover{color:var(--accent)}
#toc{border:1px solid var(--border);background:var(--card);border-radius:10px;padding:10px 18px;margin:0 0 1.5em;font-size:14px}
#toc b{color:var(--muted);font-size:12px;text-transform:uppercase;letter-spacing:.08em}
#toc a{display:inline-block;margin:2px 14px 2px 0;text-decoration:none}
pre.mermaid:not([data-processed]){min-height:2em;color:var(--muted);text-align:left;white-space:pre-wrap;font-size:12px}
@media(max-width:800px){body{display:block}nav{position:static;width:auto;height:auto}main{padding:20px}}
#sres a{padding:3px 10px;border-bottom:1px solid var(--border)}#sres small{color:var(--muted);font-size:11px}#sres a:hover small{color:#fff}
#relctl{margin:8px 0;font-size:14px;display:flex;gap:14px;flex-wrap:wrap;align-items:center}#relctl input[type=text],#focusq{padding:4px 8px;border:1px solid var(--border);border-radius:6px;background:var(--bg);color:var(--fg)}
main svg{max-width:100%;height:auto}
"""
JS = """
(function(){
const q=document.getElementById("navq");
if(q){const res=document.getElementById("sres"),R=window.ATLAS_ROOT||"";
 const esc=s=>String(s).replace(/[&<>]/g,c=>({"&":"&amp;","<":"&lt;",">":"&gt;"}[c]));
 q.addEventListener("input",()=>{const v=q.value.trim().toLowerCase();
  document.querySelectorAll("nav a").forEach(a=>{if(!a.closest("#sres"))a.style.display=!v||a.textContent.toLowerCase().includes(v)?"":"none"});
  if(!v){res.innerHTML="";return;}
  const terms=v.split(/\\s+/),hits=[];
  for(const e of window.ATLAS_INDEX||[]){const t=e[1].toLowerCase(),h=(e[1]+" "+e[2]).toLowerCase();
   if(!terms.every(x=>h.includes(x)))continue;
   hits.push([t===v?0:t.startsWith(v)?1:t.includes(v)?2:3,e]);}
  hits.sort((a,b)=>a[0]-b[0]);
  res.innerHTML=hits.slice(0,30).map(([,e])=>`<a href="${R}${e[3]}"><small>${e[0]}</small> ${esc(e[1])}<br><small>${esc(e[2].slice(0,70))}</small></a>`).join("")||"<small>No results</small>";});
 q.addEventListener("keydown",e=>{if(e.key==="Enter"){const f=res.querySelector("a");if(f)location.href=f.href;}if(e.key==="Escape"){q.value="";q.dispatchEvent(new Event("input"));q.blur();}});
 addEventListener("keydown",e=>{if(e.key==="/"&&!/INPUT|TEXTAREA/.test(document.activeElement.tagName)){e.preventDefault();q.focus();}});}
const sm=document.querySelector("svg .node")?.closest("svg");
if(sm){const nodes=[...sm.querySelectorAll(".node")],edges=[...sm.querySelectorAll(".edge")];
 const kinds=[...new Set(nodes.map(n=>n.dataset.kind))],maxw=Math.max(...edges.map(e=>+e.dataset.w),1);
 const bar=document.createElement("div");bar.id="relctl";
 bar.innerHTML=kinds.map(k=>`<label><input type="checkbox" data-k="${k}" checked> ${k}</label>`).join(" ")+
  ` <label>min refs <input type="range" id="minw" min="1" max="${maxw}" value="1"><span id="minwv">1</span></label> <input id="focusq" placeholder="focus project…">`;
 sm.before(bar);
 const apply=()=>{const on=new Set([...bar.querySelectorAll("[data-k]")].filter(c=>c.checked).map(c=>c.dataset.k));
  const mw=+bar.querySelector("#minw").value,fq=bar.querySelector("#focusq").value.toLowerCase();
  bar.querySelector("#minwv").textContent=mw;
  const kind={},vis=new Set();nodes.forEach(n=>kind[n.dataset.name]=n.dataset.kind);
  edges.forEach(e=>{const ok=on.has(kind[e.dataset.from])&&on.has(kind[e.dataset.to])&&+e.dataset.w>=mw&&(!fq||e.dataset.from.toLowerCase().includes(fq)||e.dataset.to.toLowerCase().includes(fq));
   e.style.display=ok?"":"none";if(ok){vis.add(e.dataset.from);vis.add(e.dataset.to);}});
  nodes.forEach(n=>{n.style.display=on.has(n.dataset.kind)&&(!fq||vis.has(n.dataset.name)||n.dataset.name.toLowerCase().includes(fq))?"":"none"});};
 bar.addEventListener("input",apply);
 nodes.forEach(n=>{n.addEventListener("mouseenter",()=>{const me=n.dataset.name,rel=new Set([me]);
  edges.forEach(e=>{const hit=e.dataset.from===me||e.dataset.to===me;if(hit){rel.add(e.dataset.from);rel.add(e.dataset.to);}e.style.opacity=hit?1:.04;});
  nodes.forEach(m=>m.style.opacity=rel.has(m.dataset.name)?1:.25);});
  n.addEventListener("mouseleave",()=>{edges.forEach(e=>e.style.opacity="");nodes.forEach(m=>m.style.opacity="");});});}
const on=document.querySelector("nav a.on");if(on)on.scrollIntoView({block:"center"});
const hs=[...document.querySelectorAll("main h2[id]")];
if(hs.length>=3){const t=document.createElement("div");t.id="toc";
 t.innerHTML="<b>On this page</b><br>"+hs.map(h=>`<a href="#${h.id}">${h.textContent}</a>`).join("");
 const h1=document.querySelector("main h1");(h1?h1.nextElementSibling:document.querySelector("main")).before(t);}
document.querySelectorAll("main table").forEach(tb=>{
 const rows=[...tb.tBodies[0]?.rows||[]];
 if(rows.length>=8){const i=document.createElement("input");i.className="tblq";i.placeholder="Filter table…";
  i.addEventListener("input",()=>{const v=i.value.toLowerCase();rows.forEach(r=>r.style.display=r.textContent.toLowerCase().includes(v)?"":"none");});
  tb.before(i);}
 tb.querySelectorAll("th").forEach((th,c)=>{th.classList.add("sortable");let asc=true;
  th.addEventListener("click",()=>{const key=r=>{const s=r.cells[c]?.textContent.trim().replace(/,/g,"")||"";return isNaN(s)||s===""?s.toLowerCase():parseFloat(s)};
   rows.sort((a,b)=>{const x=key(a),y=key(b);return (x>y?1:x<y?-1:0)*(asc?1:-1)});asc=!asc;rows.forEach(r=>tb.tBodies[0].appendChild(r));});});
});
})();
"""
SHELL = """<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} · Work Atlas</title><style>{css}</style></head><body>
<nav>{nav}</nav><main>{body}</main>
<script>var ATLAS_ROOT="{prefix}";</script><script src="{prefix}search-index.js"></script>
<script>{js}</script>
{mermaid}</body></html>"""

MERMAID_LOCAL = """<script src="{prefix}assets/mermaid.min.js"></script>
<script>mermaid.initialize({{startOnLoad:true,theme:matchMedia("(prefers-color-scheme: dark)").matches?"dark":"default",securityLevel:"loose"}});</script>"""
MERMAID_CDN = """<script type="module">
import mermaid from "https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs";
const dark=matchMedia("(prefers-color-scheme: dark)").matches;
mermaid.initialize({{startOnLoad:true,theme:dark?"dark":"default",securityLevel:"loose"}});
</script>"""
MERMAID_URL = "https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.min.js"


def ensure_mermaid(out: Path) -> bool:
    """Make assets/mermaid.min.js available (cached in ~/.cache/workatlas); False if it cannot be obtained."""
    dest = out / "assets" / "mermaid.min.js"
    cache = Path.home() / ".cache" / "workatlas" / "mermaid.min.js"
    try:
        if not cache.exists() or cache.stat().st_size < 100_000:
            import urllib.request
            cache.parent.mkdir(parents=True, exist_ok=True)
            with urllib.request.urlopen(MERMAID_URL, timeout=30) as r:  # pyright: ignore[reportAny]
                data: bytes = r.read()  # pyright: ignore[reportAny]
                _ = cache.write_bytes(data)
        _ = shutil.copyfile(cache, dest)
        return True
    except Exception as ex:  # offline: fall back to CDN
        print(f"  (could not fetch mermaid for offline use: {ex}; using CDN)")
        return False


def inline_svgs(h: str, out: Path) -> str:
    """Inline relation/system-map SVGs so their nodes are clickable and filterable."""
    def sub(m: Match[str]) -> str:
        f = out / "assets" / f"{m.group(1)}.svg"
        return f.read_text() if f.exists() else m.group(0)
    return re.sub(r'<img src="(?:\.\./)?assets/((?:system-map|[^"/]+-relations))\.svg"[^>]*>', sub, h)


def href_sub(m: Match[str]) -> str:
    return f'href="{m.group(1)}.html{m.group(2) or ""}"'


def md_to_html_fragment(md: str) -> str:
    r = subprocess.run(["pandoc", "-f", "gfm", "-t", "html5", "--no-highlight"], input=md, capture_output=True, text=True, check=True)
    h = r.stdout
    h = re.sub(r'<pre class="mermaid"><code>(.*?)</code></pre>', r'<pre class="mermaid">\1</pre>', h, flags=re.S)
    h = re.sub(r'href="([^":#]+)\.md(#[^"]*)?"', href_sub, h)
    return h


def nav_html(projects: list[Project], prefix: str, current: str) -> str:
    def a(href: str, label: str) -> str:
        cls = ' class="on"' if href == current else ""
        return f'<a{cls} href="{prefix}{href}">{html.escape(label)}</a>'
    parts = ['<div class="brand">🗺 Work Atlas</div>', '<input id="navq" type="search" placeholder="Search everything (press /)">', '<div id="sres"></div>', "<h2>Overview</h2>", a("index.html", "Home"), a("system.html", "System map"),
             a("architecture.html", "Architecture"), a("domain.html", "Domain"), a("glossary.html", "Glossary")]
    for k in KIND_LABEL:
        ps = [p for p in projects if p["kind"] == k]
        if ps:
            parts.append(f"<h2>{KIND_LABEL[k]}</h2>")
            parts += [a(f"projects/{p['name']}.html", p["name"]) for p in ps]
    return "".join(parts)


def write_page(out: Path, rel: str, md: str, title: str, projects: list[Project], local_mermaid: bool = False) -> None:
    md_path = out / rel
    md_path.parent.mkdir(parents=True, exist_ok=True)
    _ = md_path.write_text(md)
    prefix = "../" * rel.count("/")
    mer = (MERMAID_LOCAL if local_mermaid else MERMAID_CDN).format(prefix=prefix)
    body = inline_svgs(md_to_html_fragment(md), out)
    page = SHELL.format(title=html.escape(title), css=CSS, js=JS, prefix=prefix, mermaid=mer,
                        nav=nav_html(projects, prefix, rel[:-3] + ".html"), body=body)
    _ = md_path.with_suffix(".html").write_text(page)


def search_index(projects: list[Project], terms: Terms) -> list[list[str]]:
    """Entries: [type, title, searchable detail, url relative to site root]."""
    idx: list[list[str]] = []
    for p in projects:
        n, u = p["name"], f"projects/{p['name']}.html"
        idx.append(["project", n, (p["meta"].get("description") or p["meta"].get("readme_summary") or "") + " " + " ".join(p["tags"]), u])
        for c in concepts(p, 200):
            idx.append(["concept", c["name"], f"{n}: {c['doc'] or c['kind']}", u])
        for e in p["endpoints"][:200]:
            idx.append(["endpoint", f"{e['method']} {e['path']}", n, u])
        for t in p["topics"]:
            idx.append(["topic", t, n, u])
        for c in p["collections"]:
            idx.append(["collection", c, n, u])
        for s in p.get("symbols", []):
            if s["public"]:
                idx.append(["symbol", s["name"], f"{n}: {s['doc'] or s['kind']}", u])
        for mo in p.get("modules", []):
            idx.append(["module", mo["name"], f"{n}: {mo['doc']}", u])
        for d in p.get("dependencies", []):
            if d["scope"] != "managed":
                idx.append(["dependency", d["name"], f"{n} {d['version']} ({d['scope']})", u])
        for c in p.get("config", []):
            idx.append(["config", c["key"], f"{n} ({c['kind']})", u])
        for e in p.get("externals", []):
            idx.append(["system", e["system"], n, u])
        for a in p.get("acronyms", []):
            idx.append(["acronym", a["abbr"], a["expansion"], "glossary.html"])
        for d in p.get("defined_terms", []):
            idx.append(["definition", d["term"], d["definition"], "glossary.html"])
        for d in p.get("decisions", []):
            idx.append(["decision", d["title"], n, u])
        for pt in p.get("patterns", []):
            idx.append(["pattern", pt["pattern"], f"{n}: " + ", ".join(pt["examples"][:3]), u])
    for t, d in terms.items():
        idx.append(["term", t, ", ".join(d["projects"]), "domain.html"])
    return idx


def render_all(projects: list[Project], edges: list[Edge], terms: Terms, out: Path, has_video: bool, ins: Insights | None = None, jobs: int = 4) -> None:
    import json
    pages: list[tuple[str, str, str]] = []
    from .deep import insights
    ins_: Insights = ins or insights(projects)
    (out / "assets").mkdir(parents=True, exist_ok=True)
    (out / "diagrams").mkdir(exist_ok=True)
    local = ensure_mermaid(out)
    _ = (out / "search-index.js").write_text("window.ATLAS_INDEX=" + json.dumps(search_index(projects, terms), ensure_ascii=False) + ";")
    kinds = {p["name"]: p["kind"] for p in projects}
    _ = (out / "assets" / "system-map.svg").write_text(svg_system(projects, edges))
    _ = (out / "diagrams" / "system.mmd").write_text(mermaid_system(projects, edges))
    for p in projects:
        _ = (out / "assets" / f"{p['name']}-languages.svg").write_text(svg_language_bar(p))
        ego = svg_ego(p, edges, kinds)
        if ego:
            _ = (out / "assets" / f"{p['name']}-relations.svg").write_text(ego)
        fns: list[tuple[str, Callable[[Project], str]]] = [("flow", mermaid_flow), ("classes", mermaid_classes), ("packages", mermaid_packages)]
        for kind, fn in fns:
            body = fn(p)
            if body:
                _ = (out / "diagrams" / f"{p['name']}-{kind}.mmd").write_text(body + "\n")
        pages.append((f"projects/{p['name']}.md", project_md(p, edges), p["name"]))
    pages.append(("index.md", index_md(projects, edges, terms, has_video), "Home"))
    pages.append(("system.md", system_md(projects, edges), "System map"))
    pages.append(("domain.md", domain_md(projects, terms) + domain_extra_md(projects, ins_), "Domain"))
    pages.append(("glossary.md", glossary_md(projects, terms) + glossary_extra_md(ins_), "Glossary"))
    pages.append(("architecture.md", architecture_md(projects, ins_), "Architecture"))
    # pandoc runs as a subprocess per page, so threads give a real speed-up; the system map SVG must exist first (inlined into pages)
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor(max_workers=max(1, jobs)) as ex:
        def write(a: tuple[str, str, str]) -> None:
            write_page(out, a[0], a[1], a[2], projects, local)

        _ = list(ex.map(write, pages))
