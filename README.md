# work-atlas

Scans project directories (default `~/Work`; any number via `--source`) and generates, into `~/Documents/work-atlas`:

- Markdown **and** styled HTML (sidebar, dark mode, Mermaid rendering) for every project plus index, system map, domain overview and glossary
- Mermaid diagrams (embedded and as `diagrams/*.mmd`): system map, request flow, package structure, domain class diagram
- SVG images (`assets/`): system map, per-project relations graph, language breakdown per project
- Explainer videos (`videos/*.mp4`): one overview and one per project (slides rendered by headless Chrome, assembled by ffmpeg)

Pure Python standard library. External tools: `pandoc` (required), Google Chrome and `ffmpeg` (videos, optional).

## What is extracted

- **Kotlin/Java services:** classes, entities, enums (with KDoc), REST endpoints (annotations and OpenAPI files), Kafka topics, MongoDB collections, notable dependencies, layers and package structure.
- **Scheme (Guile) and Emacs Lisp:** modules, public API (name, kind, signature, docstring, documented %), interactive commands, records/structs as domain concepts, libraries used, test counts and test files.
- **Org and docs:** `README.org` parsing, Org notes with open/done TODO counts, release headings from `CHANGELOG`/`NEWS`, `VISION.md` summary.
- **All languages:** TODO/FIXME markers, tooling tags (Maven, Gradle, Guix, Nix, Maak, Docker, Helm, Terraform...), project-to-project references.

## HTML features

- Sidebar search over projects, concepts, endpoints, topics, collections, modules, public symbols and vocabulary (press `/`)
- Clickable system map with hover highlighting and filters (project kind, minimum references, focus text)
- Per-project relations graph (referenced-by / references)
- Sortable and filterable tables, on-page contents
- Offline Mermaid: `mermaid.min.js` is downloaded once to `~/.cache/workatlas` and copied to `assets/`; falls back to the CDN if unavailable

## Usage

```sh
cd ~/Hacking/work-atlas
python3 -m workatlas                 # everything in ~/Work
python3 -m workatlas --no-video      # fast
python3 -m workatlas --source ~/Work ~/Hacking          # several roots in one atlas
python3 -m workatlas --source ~/Hacking --out ~/Documents/work-atlas-hacking
python3 -m workatlas --only ah-mdm-sourcing-ctms-request-handler --no-video
open ~/Documents/work-atlas/index.html
```

A partial run (`--only`, or a different `--source`) rewrites the index, sidebar and system map for just those projects, so use a separate `--out` if you want to keep a full atlas.

## Limits

Analysis is heuristic and static (regexes and paren matching over Kotlin/Java/Scheme/Elisp, manifests, OpenAPI files, YAML, Org). The
"explanations" are templated from what was found; domain definitions come from KDoc and docstrings, so undocumented code
shows no description. Project relations come from names mentioned in other projects' files, not from runtime tracing.
Without internet on the first run, Mermaid in HTML loads from a CDN, so offline you only get the static SVG images (the `.mmd` sources remain).
