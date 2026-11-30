"""CLI: python3 -m workatlas [--source ~/Work] [--out ~/Documents/work-atlas] [--no-video] [--only NAME ...]"""
from __future__ import annotations

import argparse
import shutil
import sys
from pathlib import Path

from . import media
from .analyze import analyze_project, link_projects, term_stats
from .render import render_all


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="workatlas", description="Analyze projects and generate docs, diagrams, glossary and videos.")
    ap.add_argument("--source", default=["~/Work"], type=Path, nargs="+", help="one or more directories whose subdirectories are projects")
    ap.add_argument("--out", default="~/Documents/work-atlas", type=Path)
    ap.add_argument("--no-video", action="store_true", help="skip video generation (much faster)")
    ap.add_argument("--only", nargs="*", help="analyze only these project directory names")
    a = ap.parse_args(argv)
    out = a.out.expanduser()
    srcs = [s.expanduser() for s in a.source]
    if not shutil.which("pandoc"):
        print("pandoc is required for HTML output (brew install pandoc)", file=sys.stderr)
        return 1
    dirs = sorted((d for s in srcs for d in s.iterdir() if d.is_dir() and not d.name.startswith(".")), key=lambda d: d.name)
    if a.only:
        dirs = [d for d in dirs if d.name in a.only]
    projects = []
    for d in dirs:
        print(f"analyzing {d.name} ...", flush=True)
        projects.append(analyze_project(d))
    edges = link_projects(projects)
    for p in projects:
        p.pop("_texts", None)
    terms = term_stats(projects)
    out.mkdir(parents=True, exist_ok=True)
    nvid = 0
    if not a.no_video:
        print("rendering videos ...", flush=True)
        nvid = media.render_videos(projects, edges, terms, out)
        if not nvid:
            print("  (Chrome/ffmpeg unavailable or failed; skipped)")
    render_all(projects, edges, terms, out, has_video=nvid > 0)
    print(f"done: {len(projects)} projects, {len(edges)} relations, {nvid} videos -> {out}/index.html")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
