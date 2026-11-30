"""Small shared text and filesystem helpers (kept separate so analysis modules do not import each other)."""
from __future__ import annotations

import os
import re
from collections.abc import Iterator
from pathlib import Path

SKIP_DIRS: frozenset[str] = frozenset({
    ".git", "node_modules", "target", "build", "dist", "out", ".idea", ".gradle", ".terraform",
    "apm_modules", "__pycache__", ".venv", "venv", ".mvn", ".next", "vendor", ".cache",
})
MAX_FILE = 300_000
CLASS_RE: re.Pattern[str] = re.compile(
    (r"^[ \t]*((?:(?:public|private|protected|internal|open|abstract|sealed|data|enum|final|static|annotation|value)\s+)*)"
     + r"(class|interface|object|record|enum)\s+([A-Z]\w*)"), re.M)


def read(p: Path, limit: int = MAX_FILE) -> str:
    """Return the file's text, or "" when it is too large or unreadable."""
    try:
        if p.stat().st_size > limit:
            return ""
        return p.read_text(errors="ignore")
    except OSError:
        return ""


def walk(root: Path) -> Iterator[Path]:
    """Yield every file below root, skipping build output, VCS and dependency directories."""
    for dp, dns, fns in os.walk(root):
        dns[:] = [d for d in dns if d not in SKIP_DIRS]
        for f in fns:
            yield Path(dp) / f


def first(pattern: str, text: str, default: str = "", flags: int = 0, group: int = 1) -> str:
    """First regex group of the first match, or ``default`` when there is no match."""
    m = re.search(pattern, text, flags)
    return (m.group(group) if m else default) or default


def kdoc_before(text: str, pos: int) -> str:
    """First sentence of the KDoc/Javadoc comment directly above the declaration at ``pos`` (annotations are skipped)."""
    head = text[:pos].rstrip()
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
    sentence = re.split(r"\n\s*\n|(?<=[.!?])\s", body, maxsplit=1)[0]
    return " ".join(sentence.split())
