"""Slide-based explainer videos: HTML slides -> headless Chrome screenshots -> ffmpeg."""
from __future__ import annotations

import html
import shutil
import subprocess
import tempfile
from collections.abc import Sequence
from pathlib import Path

from .models import Edge, Project, Terms
from .render import KIND_LABEL, concepts, loc_total, svg_language_bar, svg_system

CHROME_CANDIDATES = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
]
SLIDE = """<!doctype html><meta charset=utf-8><style>
html,body{{margin:0;width:1280px;height:720px;overflow:hidden;font-family:-apple-system,Helvetica,Arial,sans-serif;color:#e2e8f0;
background:radial-gradient(circle at 20% 10%,#312e81,#0b1120 60%)}}
.s{{padding:56px 72px;box-sizing:border-box;height:720px}}h1{{font-size:56px;margin:0 0 8px;background:linear-gradient(90deg,#818cf8,#f472b6);
-webkit-background-clip:text;color:transparent}}h2{{font-size:38px;margin:0 0 24px;color:#a5b4fc}}p,li{{font-size:26px;line-height:1.45;color:#cbd5e1}}
.k{{display:inline-block;margin:6px 10px 6px 0;padding:8px 18px;border-radius:999px;background:#1e293b;border:1px solid #334155;font-size:22px}}
.big{{font-size:84px;font-weight:700;color:#fff}}.row{{display:flex;gap:56px}}.foot{{position:absolute;bottom:24px;right:40px;color:#64748b;font-size:18px}}
svg{{max-width:100%;max-height:560px}}</style><body><div class=s>{body}</div><div class=foot>Work Atlas</div></body>"""


def find_chrome() -> str | None:
    return next((c for c in CHROME_CANDIDATES if Path(c).exists()), None) or shutil.which("google-chrome") or shutil.which("chromium")


def available() -> bool:
    return bool(find_chrome() and shutil.which("ffmpeg"))


def shot(chrome: str, html_text: str, png: Path, tmp: Path) -> None:
    f = tmp / (png.stem + ".html")
    _ = f.write_text(html_text)
    _ = subprocess.run([chrome, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--window-size=1280,720", f"--user-data-dir={tmp / 'profile'}",
                    f"--screenshot={png}", f.as_uri()], capture_output=True, timeout=60)


def make_video(slides: list[tuple[str, float]], out: Path, chrome: str) -> bool:
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        lines: list[str] = []
        png: Path | None = None
        for i, (body, dur) in enumerate(slides):
            png = tmp / f"s{i:02d}.png"
            shot(chrome, SLIDE.format(body=body), png, tmp)
            if not png.exists():
                return False
            lines.append(f"file '{png}'\nduration {dur}")
        if png is None:
            return False
        lines.append(f"file '{png}'")
        _ = (tmp / "list.txt").write_text("\n".join(lines))
        out.parent.mkdir(parents=True, exist_ok=True)
        r = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i", str(tmp / "list.txt"),
                            "-vf", "fps=25,format=yuv420p", "-c:v", "libx264", str(out)], capture_output=True)
        return r.returncode == 0


def project_slides(p: Project) -> list[tuple[str, float]]:
    e = html.escape
    desc = e((p["meta"].get("description") or p["meta"].get("readme_summary") or "")[:260])
    s1 = (f"<h1>{e(p['name'])}</h1><h2>{KIND_LABEL[p['kind']]}</h2><p>{desc}</p>"
          f"<div class=row><div><div class=big>{loc_total(p):,}</div><p>lines of code</p></div>"
          f"<div><div class=big>{len(p['classes'])}</div><p>classes</p></div>"
          f"<div><div class=big>{len(p['endpoints'])}</div><p>API operations</p></div></div>")
    tech = "".join(f"<span class=k>{e(t)}</span>" for t in (p["notable_deps"] + p["tags"])[:14])
    s2 = f"<h2>Technology</h2>{tech}<div style='margin-top:40px'>{svg_language_bar(p).replace('#888', '#cbd5e1')}</div>"
    cs = concepts(p, 8)
    items = "".join(f"<li><b>{e(c['name'])}</b> — {e(c['doc'][:90]) or '…'}</li>" for c in cs)
    s3 = f"<h2>Domain concepts</h2><ul>{items}</ul>" if cs else None
    extra = ""
    if p["topics"]:
        extra += "<p>Kafka: " + e(", ".join(p["topics"][:4])) + "</p>"
    if p["collections"]:
        extra += "<p>MongoDB: " + e(", ".join(p["collections"][:4])) + "</p>"
    slides: list[tuple[str, float]] = [(s1, 5.0), (s2, 5.0)]
    if s3:
        slides.append((s3, 7.0))
    if extra:
        slides.append((f"<h2>Data & messaging</h2>{extra}", 4.0))
    return slides


def overview_slides(projects: list[Project], edges: list[Edge], terms: Terms) -> list[tuple[str, float]]:
    top = sorted(terms.items(), key=lambda kv: -kv[1]["score"])[:14]
    chips = "".join(f"<span class=k>{html.escape(t)}</span>" for t, _ in top)
    kinds = "".join(f"<li>{KIND_LABEL[k]}: {sum(1 for p in projects if p['kind'] == k)}</li>"
                    for k in KIND_LABEL if any(p["kind"] == k for p in projects))
    return [
        (f"<h1>Work Atlas</h1><h2>{len(projects)} projects · {sum(loc_total(p) for p in projects):,} lines of code</h2><ul>{kinds}</ul>", 5.0),
        (f"<h2>System map</h2>{svg_system(projects, edges)}", 7.0),
        (f"<h2>The domain in words</h2>{chips}", 6.0),
    ]


def render_videos(projects: list[Project], edges: list[Edge], terms: Terms, out: Path, jobs: int = 4) -> int:
    chrome = find_chrome()
    if chrome is None or not available():
        return 0
    from concurrent.futures import ThreadPoolExecutor
    tasks: list[tuple[Sequence[tuple[str, float]], Path]] = [(overview_slides(projects, edges, terms), out / "videos" / "overview.mp4")]
    tasks += [(project_slides(p), out / "videos" / f"{p['name']}.mp4") for p in projects]
    # each task is a series of Chrome/ffmpeg subprocesses, so threads parallelise well; Chrome is heavy, so cap the pool
    with ThreadPoolExecutor(max_workers=max(1, min(jobs, 4))) as ex:
        def run(t: tuple[Sequence[tuple[str, float]], Path]) -> bool:
            return make_video(list(t[0]), t[1], chrome)

        return sum(ex.map(run, tasks))
