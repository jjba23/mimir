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
- **Dependencies:** structured list with versions and scopes from `pom.xml`, Gradle, `package.json`, `requirements.txt`, Guix manifests/channels, Nix flakes and Elisp lock files; cross-project shared dependencies and **version drift**.
- **Architecture:** detected styles (layered, hexagonal, event-driven, CQRS, REST service, modular, IaC...), component dependency graph from imports (Kotlin/Java packages, Scheme modules, Elisp features) with fan-in/fan-out/instability metrics and **dependency cycles**, framework stereotypes, type hierarchy (extends/implements), key operations per class.
- **Design patterns:** factories, builders, strategies, adapters/ports, repositories, rules/specifications, value objects, sealed hierarchies, macros/DSLs, generic functions, hooks.
- **Integrations & runtime:** external systems (databases, brokers, cloud, observability), Kafka topics consumed/produced, referenced hosts, environment variables and config properties, GitHub workflows (triggers, jobs, reusable workflows), Dockerfiles, Helm charts, Terraform resources, Kubernetes kinds, ADRs.
- **Domain language:** acronyms and defined terms from docs, tf-idf distinctive vocabulary per project, cross-project concept map, context map (projects sharing domain concepts), glossary.

## HTML features

- Sidebar search over projects, concepts, endpoints, topics, collections, modules, public symbols, dependencies, config keys, systems, patterns, decisions, acronyms and vocabulary (press `/`)
- An **Architecture** page: styles per project, shared dependencies and drift, external-systems matrix, pattern totals, context map
- Clickable system map with hover highlighting and filters (project kind, minimum references, focus text)
- Per-project relations graph (referenced-by / references)
- Sortable and filterable tables, on-page contents
- Offline Mermaid: `mermaid.min.js` is downloaded once to `~/.cache/workatlas` and copied to `assets/`; falls back to the CDN if unavailable

## Usage

```sh
cd ~/Hacking/work-atlas
python3 -m workatlas                 # everything in ~/Work
python3 -m workatlas --no-video      # fast
python3 -m workatlas -j 4            # limit parallel workers
python3 -m workatlas --source ~/Work ~/Hacking          # several roots in one atlas
python3 -m workatlas --source ~/Hacking --out ~/Documents/work-atlas-hacking
python3 -m workatlas --only ah-mdm-sourcing-ctms-request-handler --no-video
open ~/Documents/work-atlas/index.html
```

A partial run (`--only`, or a different `--source`) rewrites the whole output for just those projects, so use a separate `--out` if you want to keep a full atlas.

**The output directory is wiped at the start of every run**, so stale pages never survive. As a safeguard, a non-empty directory is only wiped if it looks like a previous atlas (it has a `.work-atlas` marker, or `index.html` plus `assets/`); the run refuses to wipe your home directory, the current directory, a source directory or any directory containing one.

## Performance

Projects are analyzed in parallel processes (`-j N`, default = CPU count; `-j 1` for serial, which gives identical output), project references are resolved with one combined regex pass per file, HTML pages are converted by `pandoc` in parallel threads, and videos are rendered up to 4 at a time. A full `--no-video` run over ~40 projects takes a few seconds; the run prints per-phase timings. A project that fails to analyze is reported and skipped instead of aborting the run.

## Limits

Analysis is heuristic and static (regexes and paren matching over Kotlin/Java/Scheme/Elisp, manifests, OpenAPI files, YAML, Org). The
"explanations" are templated from what was found; domain definitions come from KDoc and docstrings, so undocumented code
shows no description. Project relations come from names mentioned in other projects' files, not from runtime tracing.
Without internet on the first run, Mermaid in HTML loads from a CDN, so offline you only get the static SVG images (the `.mmd` sources remain).

## Development

```sh
python3 -m unittest discover -s tests -t .   # tests
basedpyright                                 # type check (recommended mode, must stay at 0 errors / 0 warnings)
```

The data model lives in `workatlas/models.py` (TypedDicts); `analyze.py` and `deep.py` produce it, `render.py` and `media.py` consume it.
