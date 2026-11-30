//! Markdown → HTML conversion, page shell (CSS/JS), search index and writing the site to disk.
//!
//! Port of the HTML half of `workatlas/render.py`. Markdown is converted with `pulldown-cmark` (no external
//! `pandoc`); the CSS/JS below are the UI and are kept byte-for-byte identical to the Python implementation.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result};
use pulldown_cmark::{
    CodeBlockKind, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeStream,
    html::push_html,
};
use rayon::prelude::*;
use regex::{Captures, Regex};

use crate::media::run_with_timeout;
use crate::model::{Page, Project, Site};
use crate::render::{KINDS, kind_label};

/// Stylesheet embedded in every page.
pub const CSS: &str = r#"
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
"#;

/// Script embedded in every page: search dropdown, relation filters, table of contents, sortable tables.
pub const JS: &str = r##"
(function(){
const q=document.getElementById("navq");
if(q){const res=document.getElementById("sres"),R=window.ATLAS_ROOT||"";
 const esc=s=>String(s).replace(/[&<>]/g,c=>({"&":"&amp;","<":"&lt;",">":"&gt;"}[c]));
 q.addEventListener("input",()=>{const v=q.value.trim().toLowerCase();
  document.querySelectorAll("nav a").forEach(a=>{if(!a.closest("#sres"))a.style.display=!v||a.textContent.toLowerCase().includes(v)?"":"none"});
  if(!v){res.innerHTML="";return;}
  const terms=v.split(/\s+/),hits=[];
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
"##;

/// Page template; placeholders `{title}`, `{css}`, `{nav}`, `{body}`, `{prefix}`, `{js}`, `{mermaid}`.
pub const SHELL: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} · Work Atlas</title><style>{css}</style></head><body>
<nav>{nav}</nav><main>{body}</main>
<script>var ATLAS_ROOT="{prefix}";</script><script src="{prefix}search-index.js"></script>
<script>{js}</script>
{mermaid}</body></html>"#;

/// Mermaid loader using the local copy in `assets/`; `{prefix}` is substituted per page.
pub const MERMAID_LOCAL: &str = r#"<script src="{prefix}assets/mermaid.min.js"></script>
<script>mermaid.initialize({startOnLoad:true,theme:matchMedia("(prefers-color-scheme: dark)").matches?"dark":"default",securityLevel:"loose"});</script>"#;

/// Mermaid loader from the CDN, used when the local copy cannot be obtained.
pub const MERMAID_CDN: &str = r#"<script type="module">
import mermaid from "https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.esm.min.mjs";
const dark=matchMedia("(prefers-color-scheme: dark)").matches;
mermaid.initialize({startOnLoad:true,theme:dark?"dark":"default",securityLevel:"loose"});
</script>"#;

/// Where the bundled Mermaid script is downloaded from.
pub const MERMAID_URL: &str = "https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.min.js";

/// A cached Mermaid bundle smaller than this is considered corrupt.
const MERMAID_MIN_BYTES: u64 = 100_000;

/// Escape text for HTML (same character set as Python's `html.escape`).
#[must_use]
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// Escape only what is needed inside element content (`&`, `<`, `>`), as for `<pre>` bodies.
fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// GitHub/pandoc-gfm style heading id: lowercase, whitespace → `-`, punctuation dropped except `-` and `_`.
fn slug(text: &str) -> String {
    let s: String = text
        .trim()
        .chars()
        .filter_map(|c| {
            if c.is_whitespace() {
                Some('-')
            } else if c.is_alphanumeric() || c == '-' || c == '_' {
                Some(c)
            } else {
                None
            }
        })
        .collect::<String>()
        .to_lowercase();
    if s.is_empty() {
        "section".to_string()
    } else {
        s
    }
}

/// Rewrite `x.md` / `x.md#a` link targets to `.html` (only relative targets without `:` in the path part).
fn rewrite_md_href(dest: &str) -> Option<String> {
    let (path, frag) = dest.find('#').map_or((dest, ""), |i| dest.split_at(i));
    let stem = path.strip_suffix(".md")?;
    if stem.is_empty() || stem.contains(':') || stem.contains('"') {
        return None;
    }
    Some(format!("{stem}.html{frag}"))
}

/// Convert GitHub-flavoured markdown to an HTML fragment: heading ids, `mermaid` fences as `<pre class="mermaid">`,
/// `.md` links rewritten to `.html`, raw HTML (inline SVG) passed through.
pub fn markdown_to_html(md: &str) -> String {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut events: Vec<Event> = Vec::new();
    let mut seen_ids: HashMap<String, usize> = HashMap::new();
    let mut heading: Option<(usize, String)> = None;
    let mut mermaid: Option<String> = None;
    for ev in autolink(TextMergeStream::new(Parser::new_ext(md, opts))) {
        match ev {
            Event::Start(Tag::Heading { .. }) => {
                heading = Some((events.len(), String::new()));
                events.push(ev);
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((idx, text)) = heading.take() {
                    let base = slug(&text);
                    let n = seen_ids.entry(base.clone()).or_insert(0);
                    let id = if *n == 0 { base } else { format!("{base}-{n}") };
                    *n += 1;
                    if let Some(Event::Start(Tag::Heading { id: slot, .. })) = events.get_mut(idx) {
                        *slot = Some(CowStr::from(id));
                    }
                }
                events.push(ev);
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref info)))
                if info.split_whitespace().next() == Some("mermaid") =>
            {
                mermaid = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) if mermaid.is_some() => {
                let src = mermaid.take().unwrap_or_default();
                events.push(Event::Html(CowStr::from(format!(
                    "<pre class=\"mermaid\">{}</pre>\n",
                    escape_text(&src)
                ))));
            }
            Event::Text(ref t) if mermaid.is_some() => {
                if let Some(buf) = mermaid.as_mut() {
                    buf.push_str(t);
                }
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let dest_url = rewrite_md_href(&dest_url).map_or(dest_url, CowStr::from);
                events.push(Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                }));
            }
            other => {
                if let (Some((_, text)), Event::Text(t) | Event::Code(t)) =
                    (heading.as_mut(), &other)
                {
                    text.push_str(t);
                }
                events.push(other);
            }
        }
    }
    let mut html = String::with_capacity(md.len() * 2);
    push_html(&mut html, events.into_iter());
    strip_empty_thead(&html)
}

/// Pandoc drops table header rows whose cells are all empty (`| | |`); do the same.
fn strip_empty_thead(html: &str) -> String {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"<thead><tr>(?:<th[^>]*></th>)+</tr></thead>\n?").ok());
    match re {
        Some(re) => re.replace_all(html, "").into_owned(),
        None => html.to_string(),
    }
}

/// End of the bare URL starting at the beginning of `s` (GFM extended autolink rules, simplified).
fn url_end(s: &str) -> usize {
    let mut end = s
        .find(|c: char| c.is_whitespace() || c == '<')
        .unwrap_or(s.len());
    loop {
        let url = &s[..end];
        let Some(last) = url.chars().next_back() else {
            break;
        };
        let unbalanced_paren = last == ')' && url.matches(')').count() > url.matches('(').count();
        if matches!(
            last,
            '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~' | '\'' | '"' | ';'
        ) || unbalanced_paren
        {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// Turn bare `http(s)://` URLs in plain text (outside links and code) into links, as GFM autolinks do.
fn autolink<'a>(events: impl Iterator<Item = Event<'a>>) -> Vec<Event<'a>> {
    let mut out = Vec::new();
    let (mut in_link, mut in_code) = (0usize, false);
    for ev in events {
        match &ev {
            Event::Start(Tag::Link { .. }) => in_link += 1,
            Event::End(TagEnd::Link) => in_link = in_link.saturating_sub(1),
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Text(t)
                if in_link == 0
                    && !in_code
                    && (t.contains("http://") || t.contains("https://")) =>
            {
                let mut rest: &str = t;
                let mut changed = false;
                while let Some(pos) = [rest.find("http://"), rest.find("https://")]
                    .into_iter()
                    .flatten()
                    .min()
                {
                    let tail = &rest[pos..];
                    let len = url_end(tail);
                    let scheme_len = if tail.starts_with("https://") { 8 } else { 7 };
                    if len <= scheme_len {
                        break;
                    }
                    if pos > 0 {
                        out.push(Event::Text(CowStr::from(rest[..pos].to_string())));
                    }
                    let url = tail[..len].to_string();
                    out.push(Event::Start(Tag::Link {
                        link_type: LinkType::Autolink,
                        dest_url: CowStr::from(url.clone()),
                        title: CowStr::from(""),
                        id: CowStr::from(""),
                    }));
                    out.push(Event::Text(CowStr::from(url)));
                    out.push(Event::End(TagEnd::Link));
                    rest = &tail[len..];
                    changed = true;
                }
                if changed {
                    if !rest.is_empty() {
                        out.push(Event::Text(CowStr::from(rest.to_string())));
                    }
                    continue;
                }
            }
            _ => {}
        }
        out.push(ev);
    }
    out
}

fn percent_decode(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        rest = tail;
        if b == b'%'
            && let Some((hex, after)) = tail.split_at_checked(2)
            && let Ok(hex) = std::str::from_utf8(hex)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            rest = after;
        } else {
            out.push(b);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn svg_img_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"<img src="(?:\.\./)?assets/((?:system-map|[^"/]+-relations))\.svg"[^>]*>"#)
            .ok()
    })
    .as_ref()
}

/// Inline relation/system-map SVGs so their nodes are clickable and filterable.
#[must_use]
pub fn inline_svgs(html: &str, out: &Path) -> String {
    let Some(re) = svg_img_regex() else {
        return html.to_string();
    };
    re.replace_all(html, |m: &Captures| {
        let whole = m.get(0).map_or("", |w| w.as_str());
        let Some(name) = m.get(1).map(|n| percent_decode(n.as_str())) else {
            return whole.to_string();
        };
        // a decoded name must stay a plain file name inside assets/
        if name.contains(['/', '\\']) {
            return whole.to_string();
        }
        std::fs::read_to_string(out.join("assets").join(format!("{name}.svg")))
            .unwrap_or_else(|_| whole.to_string())
    })
    .into_owned()
}

/// Navigation sidebar for pages at directory depth given by `prefix`, with no link marked current.
fn nav_base(projects: &[Project], prefix: &str) -> String {
    fn link(out: &mut String, prefix: &str, href: &str, label: &str) {
        let _ = write!(out, "<a href=\"{prefix}{href}\">{}</a>", escape(label));
    }
    let mut s = String::from(
        "<div class=\"brand\">🗺 Work Atlas</div><input id=\"navq\" type=\"search\" placeholder=\"Search everything (press /)\"><div id=\"sres\"></div><h2>Overview</h2>",
    );
    for (href, label) in [
        ("index.html", "Home"),
        ("system.html", "System map"),
        ("architecture.html", "Architecture"),
        ("domain.html", "Domain"),
        ("glossary.html", "Glossary"),
    ] {
        link(&mut s, prefix, href, label);
    }
    for k in KINDS {
        let mut group = projects.iter().filter(|p| p.kind == k).peekable();
        if group.peek().is_some() {
            let _ = write!(s, "<h2>{}</h2>", kind_label(k));
            for p in group {
                link(
                    &mut s,
                    prefix,
                    &format!("projects/{}.html", p.name),
                    &p.name,
                );
            }
        }
    }
    s
}

/// Mark the link to `current` (a site-relative `.html` path) as the active one in a [`nav_base`] string.
fn mark_current(base: &str, prefix: &str, current: &str) -> String {
    let plain = format!("<a href=\"{prefix}{current}\">");
    match base.find(&plain) {
        Some(i) => {
            let mut s = String::with_capacity(base.len() + 12);
            s.push_str(&base[..i]);
            let _ = write!(s, "<a class=\"on\" href=\"{prefix}{current}\">");
            s.push_str(&base[i + plain.len()..]);
            s
        }
        None => base.to_string(),
    }
}

/// Navigation sidebar: brand, search box, overview links and projects grouped by kind; `current` (e.g.
/// `projects/foo.html`) gets `class="on"`.
#[must_use]
pub fn nav_html(projects: &[Project], prefix: &str, current: &str) -> String {
    mark_current(&nav_base(projects, prefix), prefix, current)
}

/// Single-pass template substitution: `{key}` placeholders of the *template* are replaced; substituted values are
/// never rescanned, so page content containing `{title}` etc. stays intact.
fn fill(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out =
        String::with_capacity(template.len() + vars.iter().map(|(_, v)| v.len()).sum::<usize>());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let (head, tail) = rest.split_at(open);
        out.push_str(head);
        let after = tail.strip_prefix('{').unwrap_or(tail);
        let hit = vars.iter().find_map(|(k, v)| {
            let r = after.strip_prefix(*k)?.strip_prefix('}')?;
            Some((*v, r))
        });
        if let Some((val, remaining)) = hit {
            out.push_str(val);
            rest = remaining;
        } else {
            out.push('{');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Assemble a full HTML page from the shell template.
#[must_use]
pub fn render_page(title: &str, prefix: &str, nav: &str, body: &str, mermaid: &str) -> String {
    fill(
        SHELL,
        &[
            ("title", &escape(title)),
            ("css", CSS),
            ("prefix", prefix),
            ("nav", nav),
            ("body", body),
            ("js", JS),
            ("mermaid", mermaid),
        ],
    )
}

/// The Mermaid `<script>` snippet for a page with the given `prefix`.
fn mermaid_snippet(local: bool, prefix: &str) -> String {
    if local {
        MERMAID_LOCAL.replace("{prefix}", prefix)
    } else {
        MERMAID_CDN.to_string()
    }
}

/// Site-relative prefix (`../` per directory level) for a page path.
fn prefix_of(rel: &str) -> String {
    "../".repeat(rel.matches('/').count())
}

/// Serialize search entries as the `search-index.js` script (real UTF-8, not `\u` escapes).
#[must_use]
pub fn search_index_js(entries: &[[String; 4]]) -> String {
    let json = serde_json::to_string(entries).unwrap_or_else(|_| "[]".to_string());
    format!("window.ATLAS_INDEX={json};")
}

/// Environment variable overriding the cache directory for the downloaded Mermaid bundle
/// (default: `$HOME/.cache/workatlas`).
pub const ENV_CACHE_DIR: &str = "WORK_ATLAS_CACHE_DIR";
/// Environment variable that, when set to anything but empty/`0`, skips the Mermaid download (the CDN snippet is
/// used instead; a bundle already present in the cache is still used).
pub const ENV_OFFLINE: &str = "WORK_ATLAS_OFFLINE";
/// Give up on the Mermaid download after this long.
const CURL_TIMEOUT: Duration = Duration::from_secs(35);

/// Cache file location from the (optional) override directory and `$HOME`.
fn cache_path_from(dir: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let base = match dir.filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(home.filter(|h| !h.is_empty())?).join(".cache/workatlas"),
    };
    Some(base.join("mermaid.min.js"))
}

fn cache_path() -> Option<PathBuf> {
    cache_path_from(std::env::var_os(ENV_CACHE_DIR), std::env::var_os("HOME"))
}

/// Whether `WORK_ATLAS_OFFLINE` requests offline mode.
#[must_use]
pub fn offline() -> bool {
    std::env::var_os(ENV_OFFLINE).is_some_and(|v| !v.is_empty() && v != "0")
}

fn is_valid_cache(cache: &Path) -> bool {
    std::fs::metadata(cache).is_ok_and(|m| m.len() >= MERMAID_MIN_BYTES)
}

/// Produce `cache` atomically: `fetch` writes a uniquely named temporary file next to it, which is size-checked and
/// renamed into place; the temporary file is removed on any failure, so no half-written bundle is ever visible.
fn install_atomic(cache: &Path, fetch: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let dir = cache.parent().context("cache path has no parent")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = cache.with_extension(format!("js.{}.part", std::process::id()));
    let result = (|| {
        fetch(&tmp)?;
        let size = std::fs::metadata(&tmp).map_or(0, |m| m.len());
        anyhow::ensure!(
            size >= MERMAID_MIN_BYTES,
            "downloaded file too small ({size} bytes)"
        );
        std::fs::rename(&tmp, cache).with_context(|| format!("moving into {}", cache.display()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn download(tmp: &Path) -> Result<()> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "30", "-o"])
        .arg(tmp)
        .arg(MERMAID_URL);
    anyhow::ensure!(
        run_with_timeout(&mut cmd, CURL_TIMEOUT).context("running curl")?,
        "curl failed or timed out"
    );
    Ok(())
}

fn fetch_mermaid(cache: &Path, offline_mode: bool) -> Result<()> {
    if is_valid_cache(cache) {
        return Ok(());
    }
    anyhow::ensure!(!offline_mode, "offline mode");
    install_atomic(cache, download)
}

/// Make `assets/mermaid.min.js` available (cached in `$WORK_ATLAS_CACHE_DIR`, default `~/.cache/workatlas`);
/// `false` if it cannot be obtained.
///
/// Environment: `WORK_ATLAS_CACHE_DIR` overrides the cache directory; `WORK_ATLAS_OFFLINE=1` skips the download
/// (falling back to the CDN snippet unless the cache already holds a bundle).
#[must_use]
pub fn ensure_mermaid(out: &Path) -> bool {
    ensure_mermaid_with(out, offline())
}

/// [`ensure_mermaid`] with the offline decision made by the caller (`--offline`).
#[must_use]
pub fn ensure_mermaid_with(out: &Path, offline_mode: bool) -> bool {
    let result = (|| -> Result<()> {
        let cache = cache_path().context("neither WORK_ATLAS_CACHE_DIR nor HOME is set")?;
        fetch_mermaid(&cache, offline_mode)?;
        let dest = out.join("assets/mermaid.min.js");
        std::fs::copy(&cache, &dest).with_context(|| format!("copying to {}", dest.display()))?;
        Ok(())
    })();
    match result {
        Ok(()) => true,
        Err(e) => {
            println!("  (could not fetch mermaid for offline use: {e:#}; using CDN)");
            false
        }
    }
}

/// Write one page: markdown source and rendered HTML next to it.
fn write_page(
    out: &Path,
    page: &Page,
    nav_by_prefix: &HashMap<String, String>,
    local_mermaid: bool,
) -> Result<()> {
    let md_path = out.join(&page.rel);
    if let Some(dir) = md_path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(&md_path, &page.md).with_context(|| format!("writing {}", md_path.display()))?;
    let prefix = prefix_of(&page.rel);
    let current = format!("{}.html", page.rel.strip_suffix(".md").unwrap_or(&page.rel));
    let nav = nav_by_prefix
        .get(&prefix)
        .map_or_else(String::new, |base| mark_current(base, &prefix, &current));
    let body = inline_svgs(&markdown_to_html(&page.md), out);
    let html = render_page(
        &page.title,
        &prefix,
        &nav,
        &body,
        &mermaid_snippet(local_mermaid, &prefix),
    );
    let html_path = md_path.with_extension("html");
    std::fs::write(&html_path, html).with_context(|| format!("writing {}", html_path.display()))
}

/// Write markdown + HTML pages, assets, diagrams, `search-index.js` and (when obtainable) a local `mermaid.min.js`.
///
/// # Errors
/// Fails when the output directory cannot be written.
pub fn write_site(out: &Path, site: &Site, projects: &[Project], jobs: usize) -> Result<()> {
    write_site_opts(out, site, projects, jobs, offline())
}

/// [`write_site`] with the offline decision made by the caller (`--offline`): no network access when `true`.
///
/// # Errors
/// Fails when the output directory cannot be written.
pub fn write_site_opts(
    out: &Path,
    site: &Site,
    projects: &[Project],
    jobs: usize,
    offline_mode: bool,
) -> Result<()> {
    std::fs::create_dir_all(out.join("assets"))
        .with_context(|| format!("creating {}", out.join("assets").display()))?;
    let local = ensure_mermaid_with(out, offline_mode);
    write_site_with(out, site, projects, jobs, local)
}

/// [`write_site`] with the Mermaid decision made by the caller (no network access).
fn write_site_with(
    out: &Path,
    site: &Site,
    projects: &[Project],
    jobs: usize,
    local: bool,
) -> Result<()> {
    for d in ["assets", "diagrams"] {
        let dir = out.join(d);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(out.join("search-index.js"), search_index_js(&site.search))
        .context("writing search-index.js")?;
    // extra files first: pages inline the SVGs from disk
    for (rel, content) in &site.files {
        let path = out.join(rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    }
    let prefixes: BTreeSet<String> = site.pages.iter().map(|p| prefix_of(&p.rel)).collect();
    let nav_by_prefix: HashMap<String, String> = prefixes
        .into_iter()
        .map(|pre| {
            let nav = nav_base(projects, &pre);
            (pre, nav)
        })
        .collect();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.max(1))
        .build()
        .context("building thread pool")?;
    pool.install(|| {
        site.pages
            .par_iter()
            .try_for_each(|page| write_page(out, page, &nav_by_prefix, local))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proj(name: &str, kind: &str) -> Project {
        Project {
            name: name.into(),
            kind: kind.into(),
            ..Project::default()
        }
    }

    #[test]
    fn heading_ids_basic_and_punctuation() {
        let h =
            markdown_to_html("# Hello, World!\n\n## Docs & runbooks\n\n## Application / service\n");
        assert!(
            h.contains("<h1 id=\"hello-world\">Hello, World!</h1>"),
            "{h}"
        );
        assert!(h.contains("id=\"docs--runbooks\""), "{h}");
        assert!(h.contains("id=\"application--service\""), "{h}");
    }

    #[test]
    fn heading_ids_deduplicate() {
        let h = markdown_to_html("## Same\n\n## Same\n\n## Same\n");
        assert!(h.contains("id=\"same\""));
        assert!(h.contains("id=\"same-1\""));
        assert!(h.contains("id=\"same-2\""));
    }

    #[test]
    fn heading_ids_unicode_and_code() {
        let h = markdown_to_html("## Café Über\n\n## The `foo_bar` API\n");
        assert!(h.contains("id=\"café-über\""), "{h}");
        assert!(h.contains("id=\"the-foo_bar-api\""), "{h}");
    }

    #[test]
    fn heading_id_for_link_text_and_empty() {
        let h = markdown_to_html("### [my-proj](projects/my-proj.md)\n\n## !!!\n");
        assert!(h.contains("id=\"my-proj\""), "{h}");
        assert!(h.contains("id=\"section\""), "{h}");
    }

    #[test]
    fn tables_render_with_thead_and_tbody() {
        let h = markdown_to_html("| A | B |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n");
        assert!(h.contains("<table>") && h.contains("<thead>") && h.contains("<tbody>"));
        assert_eq!(h.matches("<tr>").count(), 3);
        assert_eq!(h.matches("<td>").count(), 4);
    }

    #[test]
    fn strikethrough_and_tasklists() {
        let h = markdown_to_html("~~gone~~\n\n- [x] done\n- [ ] todo\n");
        assert!(h.contains("<del>gone</del>"));
        assert_eq!(h.matches("type=\"checkbox\"").count(), 2);
        assert!(h.contains("checked"));
    }

    #[test]
    fn mermaid_fence_becomes_pre_mermaid_escaped() {
        let h = markdown_to_html("```mermaid\ngraph LR\n  A-->B\n  A[\"x & y\"]\n```\n");
        assert!(
            h.contains("<pre class=\"mermaid\">graph LR\n  A--&gt;B\n  A[\"x &amp; y\"]\n</pre>"),
            "{h}"
        );
        assert!(!h.contains("<code"));
    }

    #[test]
    fn other_fences_keep_code_and_language() {
        let h = markdown_to_html("```kotlin\nval x = 1 < 2\n```\n\n```\nplain\n```\n");
        assert!(
            h.contains("<pre><code class=\"language-kotlin\">val x = 1 &lt; 2\n</code></pre>"),
            "{h}"
        );
        assert!(h.contains("<pre><code>plain\n</code></pre>"));
    }

    #[test]
    fn md_links_rewritten() {
        let h = markdown_to_html(
            "[a](x.md) [b](projects/y.md#sec) [c](https://e.com/z.md) [d](q.md.txt) [e](../p.md)\n",
        );
        assert!(h.contains("href=\"x.html\""), "{h}");
        assert!(h.contains("href=\"projects/y.html#sec\""));
        assert!(h.contains("href=\"https://e.com/z.md\""));
        assert!(h.contains("href=\"q.md.txt\""));
        assert!(h.contains("href=\"../p.html\""));
    }

    #[test]
    fn bare_urls_autolinked() {
        let h = markdown_to_html(
            "see https://e.com/a?x=1&y=2. and (http://b.org/p) `https://code.io` [t](https://l.io)\n",
        );
        assert!(
            h.contains("<a href=\"https://e.com/a?x=1&amp;y=2\">https://e.com/a?x=1&amp;y=2</a>."),
            "{h}"
        );
        assert!(
            h.contains("<a href=\"http://b.org/p\">http://b.org/p</a>)"),
            "{h}"
        );
        assert!(h.contains("<code>https://code.io</code>"));
        assert_eq!(h.matches("<a ").count(), 3);
    }

    #[test]
    fn empty_header_row_dropped() {
        let h = markdown_to_html("| | |\n|---|---|\n| a | b |\n");
        assert!(!h.contains("<thead>") && h.contains("<td>a</td>"), "{h}");
    }

    #[test]
    fn rewrite_href_unit() {
        assert_eq!(rewrite_md_href("a.md").as_deref(), Some("a.html"));
        assert_eq!(rewrite_md_href("a.md#x").as_deref(), Some("a.html#x"));
        assert_eq!(rewrite_md_href(".md"), None);
        assert_eq!(rewrite_md_href("mailto:a.md"), None);
        assert_eq!(rewrite_md_href("a.html"), None);
    }

    #[test]
    fn raw_html_passes_through() {
        let h = markdown_to_html(
            "<!-- note -->\n\n<svg viewBox=\"0 0 1 1\"><g class=\"node\" data-name=\"a&b\"></g></svg>\n\ntext <b>bold</b> here\n",
        );
        assert!(h.contains("<!-- note -->"), "{h}");
        assert!(
            h.contains("<svg viewBox=\"0 0 1 1\"><g class=\"node\" data-name=\"a&b\"></g></svg>"),
            "{h}"
        );
        assert!(h.contains("<b>bold</b>"));
    }

    #[test]
    fn inline_svg_replaces_img() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("assets")).unwrap();
        std::fs::write(
            dir.path().join("assets/system-map.svg"),
            "<svg id=\"sys\"></svg>",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("assets/foo-relations.svg"),
            "<svg id=\"rel\"></svg>",
        )
        .unwrap();
        let h = markdown_to_html(
            "![map](assets/system-map.svg)\n\n![r](../assets/foo-relations.svg)\n\n![l](assets/foo-languages.svg)\n",
        );
        let h = inline_svgs(&h, dir.path());
        assert!(h.contains("<svg id=\"sys\"></svg>"), "{h}");
        assert!(h.contains("<svg id=\"rel\"></svg>"));
        assert!(h.contains("<img src=\"assets/foo-languages.svg\""));
    }

    #[test]
    fn inline_svg_missing_file_keeps_img() {
        let dir = tempfile::tempdir().unwrap();
        let h = inline_svgs(
            "<img src=\"assets/system-map.svg\" alt=\"x\" />",
            dir.path(),
        );
        assert!(h.starts_with("<img"));
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b%C3%A9"), "a bé");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
    }

    #[test]
    fn nav_marks_only_current() {
        let ps = [proj("alpha", "app"), proj("beta", "infra")];
        let n = nav_html(&ps, "../", "projects/beta.html");
        assert_eq!(n.matches("class=\"on\"").count(), 1);
        assert!(n.contains("<a class=\"on\" href=\"../projects/beta.html\">beta</a>"));
        assert!(n.contains("<a href=\"../projects/alpha.html\">alpha</a>"));
    }

    #[test]
    fn nav_structure_and_groups() {
        let ps = [
            proj("alpha", "app"),
            proj("beta", "infra"),
            proj("gamma", "app"),
        ];
        let n = nav_html(&ps, "", "index.html");
        assert!(n.contains("id=\"navq\"") && n.contains("id=\"sres\""));
        assert!(n.contains("<a class=\"on\" href=\"index.html\">Home</a>"));
        let app = n.find("<h2>Application / service</h2>").unwrap();
        let infra = n.find("<h2>Infrastructure</h2>").unwrap();
        assert!(app < infra);
        assert!(!n.contains("<h2>Other</h2>"));
        assert!(n.find("alpha").unwrap() < n.find("gamma").unwrap());
    }

    #[test]
    fn nav_escapes_labels() {
        let n = nav_html(&[proj("a<b>", "app")], "", "x.html");
        assert!(n.contains(">a&lt;b&gt;</a>"));
    }

    #[test]
    fn nav_unknown_current_unchanged() {
        let ps = [proj("alpha", "app")];
        assert_eq!(
            nav_html(&ps, "", "nope.html")
                .matches("class=\"on\"")
                .count(),
            0
        );
    }

    #[test]
    fn shell_placeholders_filled_once() {
        let p = render_page("T<1>", "../", "NAV", "BODY {title} {css}", "MER");
        assert!(p.contains("<title>T&lt;1&gt; · Work Atlas</title>"));
        assert!(p.contains("<nav>NAV</nav><main>BODY {title} {css}</main>"));
        assert!(p.contains("var ATLAS_ROOT=\"../\""));
        assert!(p.contains("src=\"../search-index.js\""));
        assert!(p.ends_with("MER</body></html>"));
        assert!(p.contains(CSS) && p.contains(JS));
    }

    #[test]
    fn fill_leaves_unknown_braces() {
        assert_eq!(fill("a{x}b{y}c{", &[("x", "1")]), "a1b{y}c{");
    }

    #[test]
    fn mermaid_snippets() {
        assert!(mermaid_snippet(true, "../").contains("src=\"../assets/mermaid.min.js\""));
        assert!(mermaid_snippet(true, "").contains("{startOnLoad:true"));
        assert!(mermaid_snippet(false, "../").contains("mermaid.esm.min.mjs"));
    }

    #[test]
    fn prefix_levels() {
        assert_eq!(prefix_of("index.md"), "");
        assert_eq!(prefix_of("projects/a.md"), "../");
        assert_eq!(prefix_of("a/b/c.md"), "../../");
    }

    #[test]
    fn search_index_is_utf8_json() {
        let e = [[
            "project".to_string(),
            "Café \"x\" </script>".to_string(),
            "naïve\nline 日本".to_string(),
            "u.html".to_string(),
        ]];
        let js = search_index_js(&e);
        assert!(js.starts_with("window.ATLAS_INDEX=[[") && js.ends_with("]];"));
        assert!(js.contains("Café") && js.contains("日本"));
        let json = js
            .trim_start_matches("window.ATLAS_INDEX=")
            .trim_end_matches(';');
        let v: Vec<Vec<String>> = serde_json::from_str(json).unwrap();
        assert_eq!(v[0][1], "Café \"x\" </script>");
        assert_eq!(v[0][2], "naïve\nline 日本");
        assert_eq!(search_index_js(&[]), "window.ATLAS_INDEX=[];");
    }

    #[test]
    fn escape_matches_python() {
        assert_eq!(
            escape("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#x27;&amp;&#x27;&lt;/a&gt;"
        );
    }

    #[test]
    fn cache_path_resolution() {
        let p = |d: Option<&str>, h: Option<&str>| {
            cache_path_from(d.map(Into::into), h.map(Into::into))
        };
        assert_eq!(
            p(Some("/c"), Some("/h")),
            Some(PathBuf::from("/c/mermaid.min.js"))
        );
        assert_eq!(
            p(None, Some("/h")),
            Some(PathBuf::from("/h/.cache/workatlas/mermaid.min.js"))
        );
        assert_eq!(p(Some(""), Some("/h")), p(None, Some("/h")));
        assert_eq!(p(None, None), None);
        assert_eq!(p(None, Some("")), None);
    }

    #[test]
    fn install_atomic_success_and_failure() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("sub/mermaid.min.js");
        let big = vec![b'x'; 200_000];
        install_atomic(&cache, |t| Ok(std::fs::write(t, &big)?)).unwrap();
        assert_eq!(std::fs::metadata(&cache).unwrap().len(), 200_000);
        assert_eq!(
            std::fs::read_dir(cache.parent().unwrap()).unwrap().count(),
            1
        );

        // too small: error, no cache file, no leftover temp file
        let cache2 = dir.path().join("other/mermaid.min.js");
        assert!(install_atomic(&cache2, |t| Ok(std::fs::write(t, b"tiny")?)).is_err());
        assert!(!cache2.exists());
        assert_eq!(
            std::fs::read_dir(cache2.parent().unwrap()).unwrap().count(),
            0
        );

        // failing fetch after a partial write
        assert!(
            install_atomic(&cache2, |t| {
                std::fs::write(t, &big)?;
                anyhow::bail!("boom")
            })
            .is_err()
        );
        assert!(!cache2.exists());
        assert_eq!(
            std::fs::read_dir(cache2.parent().unwrap()).unwrap().count(),
            0
        );
    }

    #[test]
    fn inline_svg_rejects_encoded_slash() {
        let dir = tempfile::tempdir().unwrap();
        let h = "<img src=\"assets/..%2Fx-relations.svg\" />";
        assert_eq!(inline_svgs(h, dir.path()), h);
    }

    #[test]
    fn write_site_unwritable_output_is_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, "x").unwrap();
        let site = Site::default();
        assert!(write_site_with(&file.join("out"), &site, &[], 1, false).is_err());
    }

    #[test]
    fn write_site_writes_everything() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let site = Site {
            pages: vec![
                Page {
                    rel: "index.md".into(),
                    md: "# Home\n\n## A\n\n## B\n\n## C\n\n[p](projects/p.md)\n".into(),
                    title: "Home".into(),
                },
                Page {
                    rel: "projects/p.md".into(),
                    md: "# P\n\n![m](../assets/p-relations.svg)\n".into(),
                    title: "p".into(),
                },
            ],
            files: vec![
                ("assets/p-relations.svg".into(), "<svg id=\"r\"/>".into()),
                ("diagrams/p-flow.mmd".into(), "graph LR".into()),
            ],
            search: vec![[
                "project".into(),
                "p".into(),
                "d".into(),
                "projects/p.html".into(),
            ]],
        };
        write_site_with(out, &site, &[proj("p", "app")], 2, false).unwrap();
        let idx = std::fs::read_to_string(out.join("index.html")).unwrap();
        assert!(idx.contains("<a class=\"on\" href=\"index.html\">Home</a>"));
        assert!(idx.contains("href=\"projects/p.html\""));
        let p = std::fs::read_to_string(out.join("projects/p.html")).unwrap();
        assert!(p.contains("<svg id=\"r\"/>"));
        assert!(p.contains("<a class=\"on\" href=\"../projects/p.html\">p</a>"));
        assert!(out.join("index.md").exists() && out.join("projects/p.md").exists());
        assert!(out.join("diagrams/p-flow.mmd").exists());
        assert!(
            std::fs::read_to_string(out.join("search-index.js"))
                .unwrap()
                .contains("projects/p.html")
        );
    }
}
