"""Heuristic extractors for Scheme (Guile), Emacs Lisp and Org documents. Regex + paren matching, never evaluates code."""
from __future__ import annotations

import re
from collections import Counter

from .models import LispFile, OrgMeta

MAX_FORM = 30_000
SCM_DEF = re.compile(
    r"^\((define-public|define\*-public|define\*|define-syntax-rule|define-syntax|define-method|define-generic|"
    + r"define-record-type|define-class|define-inline|define-once|define-values|define)\s+\(?([^\s()\"']+)", re.M)
EL_DEF = re.compile(
    r"^\((defun|defmacro|cl-defun|cl-defmacro|cl-defgeneric|cl-defmethod|defsubst|define-inline|defcustom|defvar|defconst|defgroup|"
    + r"defface|define-minor-mode|define-derived-mode|define-globalized-minor-mode|cl-defstruct)\s+\(?([^\s()\"']+)", re.M)
NAME_CHARS = r"[^\s()\"';]+"


def form_end(text: str, start: int, limit: int = MAX_FORM) -> int:
    """Index just past the s-expression that begins at text[start] == '(' (skips strings, ; comments, #\\x chars)."""
    depth, i, n = 0, start, min(len(text), start + limit)
    while i < n:
        c = text[i]
        if c == "\\" or (c == "#" and text[i + 1: i + 2] == "\\"):
            i += 2 if c == "\\" else 3
            continue
        if c == '"':
            i += 1
            while i < n and text[i] != '"':
                i += 2 if text[i] == "\\" else 1
        elif c == ";":
            while i < n and text[i] != "\n":
                i += 1
        elif c == "(" or c == "[":
            depth += 1
        elif c == ")" or c == "]":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return n


def toplevel(form: str) -> list[str]:
    """Depth-1 items of a form: atoms, strings and nested s-expressions (as text)."""
    items: list[str] = []
    i, n = 1, len(form) - 1
    while i < n:
        c = form[i]
        if c.isspace():
            i += 1
        elif c == ";":
            while i < n and form[i] != "\n":
                i += 1
        elif c in "([":
            e = form_end(form, i)
            items.append(form[i:e])
            i = e
        elif c == '"':
            j = i + 1
            while j < n and form[j] != '"':
                j += 2 if form[j] == "\\" else 1
            items.append(form[i:j + 1])
            i = j + 1
        elif c in "'`,#" and form[i + 1: i + 2] in "([":
            e = form_end(form, i + 1)
            items.append(form[i:e])
            i = e
        else:
            j = i
            while j < n and not form[j].isspace() and form[j] not in "()":
                j += 1
            items.append(form[i:j])
            i = max(j, i + 1)
    return items


def unquote(s: str) -> str:
    return re.sub(r"\\(.)", r"\1", s[1:-1]) if s.startswith('"') and s.endswith('"') else s


def first_sentence(s: str) -> str:
    s = " ".join(s.split())
    return re.split(r"(?<=[.!?])\s", s, maxsplit=1)[0][:240]


def comment_before(text: str, pos: int) -> str:
    """Contiguous ';' comment lines directly above pos."""
    lines = text[:pos].rstrip("\n").split("\n")
    out: list[str] = []
    for ln in reversed(lines):
        s = ln.strip()
        if s.startswith(";"):
            s = s.lstrip(";").strip()
            if s.startswith(("SPDX", "Copyright", "This file", "This program")) or re.fullmatch(r"[-=~*]+|(Code|Commentary|Header|Tests?):?", s):
                continue
            s = re.sub(r"^Commentary:\s*", "", s)
            out.append(s)
        else:
            break
    return first_sentence(" ".join(reversed(out)))


# ------------------------------------------------------------------ Scheme
def new_lisp() -> LispFile:
    return {"modules": [], "symbols": [], "records": [], "imports": Counter(), "tests": 0, "own": [], "import_names": [], "hooks": 0}


def scheme_file(rel: str, text: str) -> LispFile:
    res = new_lisp()
    exports: set[str] = set()
    for mm in re.finditer(r"^\(define-module\s+", text, re.M):
        form = text[mm.start(): form_end(text, mm.start())]
        items = toplevel(form)
        name = items[1].strip("()") if len(items) > 1 else rel
        res["own"].append(name)
        for sec in re.finditer(r"#:(export|re-export)\s*(\([^#]*?\))(?=\s*(?:#:|\)$))", form, re.S):
            exports.update(re.findall(NAME_CHARS, sec.group(2).strip("()")))
        for u in re.finditer(r"#:use-module\s+\(?\s*(\([^()]+\))", form):
            nm = " ".join(u.group(1).strip("()").split())
            res["imports"][" ".join(nm.split()[:2])] += 1
            res["import_names"].append(nm)
        res["modules"].append({"name": name, "path": rel, "doc": comment_before(text, mm.start()), "exports": 0})
    for um in re.finditer(r"^\(use-modules\s", text, re.M):
        form = text[um.start(): form_end(text, um.start())]
        for u in re.finditer(r"\(([\w\-/ .!?*<>=]+)\)", form[12:]):
            res["imports"][" ".join(u.group(1).split()[:2])] += 1
            res["import_names"].append(" ".join(u.group(1).split()))
    for m in SCM_DEF.finditer(text):
        kw, name = m.group(1), m.group(2)
        form = text[m.start(): form_end(text, m.start())]
        items = toplevel(form)
        if kw == "define-record-type":
            fields: list[tuple[str, str]] = []
            for spec in items[4:]:
                if spec.startswith("("):
                    parts = toplevel(spec)
                    if parts:
                        fields.append((parts[0], " ".join(parts[1:])))
            rname = name.strip("<>")
            res["records"].append({"name": rname, "kind": "record", "path": rel, "doc": comment_before(text, m.start()),
                                   "layer": "entity", "fields": fields[:14], "values": []})
            continue
        doc = ""
        if len(items) > 3 and items[1].startswith("(") and items[2].startswith('"'):
            doc = first_sentence(unquote(items[2]))
        doc = doc or comment_before(text, m.start())
        sig = items[1] if len(items) > 1 and items[1].startswith("(") else name
        public = kw.endswith("-public") or name in exports
        res["symbols"].append({"name": name, "kind": kw.replace("-public", "").replace("define", "def") or "def",
                               "sig": " ".join(sig.split())[:100], "doc": doc, "path": rel, "public": public})
    for mod in res["modules"]:
        mod["exports"] = len(exports)
    res["tests"] = len(re.findall(r"^\s*\((?:test-assert|test-equal|test-eqv|test-eq|test-approximate|test-error|test-group|test-begin)\b", text, re.M))
    return res


# ------------------------------------------------------------------ Emacs Lisp
def elisp_file(rel: str, text: str) -> LispFile:
    res = new_lisp()
    hm = re.match(r"\s*;;;\s*([^\s]+\.el)\s*---\s*(.*?)(?:\s+-\*-.*)?$", text, re.M)
    feats = re.findall(r"^\(provide\s+'([^\s)]+)", text, re.M)
    base = rel.rsplit("/", 1)[-1]
    res["own"] = feats or [base[:-3]]
    res["modules"].append({"name": feats[0] if feats else base, "path": rel, "doc": hm.group(2).strip() if hm else "", "exports": 0})
    for r in re.finditer(r"^\s*\((?:require|use-package)\s+'?([\w\-+/.]+)", text, re.M):
        res["imports"][r.group(1)] += 1
        res["import_names"].append(r.group(1))
    res["hooks"] = len(re.findall(r"\((?:add-hook|advice-add)\b", text))
    for m in EL_DEF.finditer(text):
        kw, name = m.group(1), m.group(2)
        form = text[m.start(): form_end(text, m.start())]
        items = toplevel(form)
        strs = [unquote(i) for i in items[2:] if i.startswith('"')]
        if kw.startswith(("defun", "defmacro", "cl-def", "defsubst", "define-")):
            doc = strs[0] if strs and len(items) > 3 else ""
        else:
            doc = strs[-1] if len(strs) > 1 or (strs and len(items) > 3) else ""
        if kw == "cl-defstruct":
            fields = [(toplevel(i)[0] if i.startswith("(") else i, "") for i in items[2:] if not i.startswith(('"', ":", "("))
                      or i.startswith("(") and not i.startswith("(:")]
            res["records"].append({"name": name, "kind": "struct", "path": rel, "doc": first_sentence(doc), "layer": "entity",
                                   "fields": fields[:14], "values": []})
            continue
        doc = first_sentence(doc) or comment_before(text, m.start())
        sig = items[2] if kw.startswith(("defun", "defmacro", "cl-def", "defsubst")) and len(items) > 2 and items[2].startswith("(") else ""
        interactive = bool(re.search(r"\(interactive\b", form)) or kw.startswith(("define-minor", "define-derived", "define-globalized"))
        private = "--" in name
        res["symbols"].append({"name": name, "kind": kw.replace("cl-", ""), "sig": " ".join(sig.split())[:100], "doc": doc, "path": rel,
                               "public": not private, "command": interactive})
    res["modules"][0]["exports"] = sum(1 for s in res["symbols"] if s["public"])
    res["tests"] = len(re.findall(r"^\(ert-deftest\b", text, re.M))
    return res


# ------------------------------------------------------------------ Org
def org_summary(text: str) -> OrgMeta:
    meta: OrgMeta = {}
    for key in ("title", "subtitle", "author"):
        m = re.search(rf"^#\+{key}:\s*(.+)$", text, re.M | re.I)
        if m:
            if key == "title":
                meta["title"] = m.group(1).strip()
            elif key == "subtitle":
                meta["subtitle"] = m.group(1).strip()
            else:
                meta["author"] = m.group(1).strip()
    body = re.sub(r"^#\+.*$|^#.*$", "", text, flags=re.M)
    body = re.sub(r"#\+begin_\w+.*?#\+end_\w+", "", body, flags=re.S | re.I)
    para = ""
    for block in re.split(r"\n\s*\n", body):
        b = " ".join(block.split())
        if len(b) > 40 and not b.startswith(("[[", "*", "|", ":", "-")):
            para = b
            break
    para = re.sub(r"\[\[[^\]]*\]\[([^\]]+)\]\]", r"\1", para)
    para = re.sub(r"\[\[([^\]]+)\]\]", r"\1", para)
    para = re.sub(r"([/~=*_+])(\S[^/~=*_+]*?\S|\S)\1", r"\2", para)
    meta["summary"] = para[:400]
    meta["headings"] = [h.group(1).strip() for h in re.finditer(r"^\*{1,2}\s+(?:(?:TODO|DONE|NEXT|WAIT)\s+)?(.+?)(?:\s+:[\w:@]+:)?$", text, re.M)][:25]
    meta["todo_open"] = len(re.findall(r"^\*+\s+(?:TODO|NEXT|WAIT)\b", text, re.M))
    meta["todo_done"] = len(re.findall(r"^\*+\s+DONE\b", text, re.M))
    return meta


def release_headings(text: str) -> list[str]:
    out: list[str] = []
    for m in re.finditer(r"^(?:#{1,3}|\*{1,3})\s+(.*\d+\.\d+.*)$", text, re.M):
        out.append(m.group(1).strip())
        if len(out) >= 6:
            break
    return out
