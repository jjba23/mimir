# work-atlas

Scans project directories (default `~/Work`; any number via `--source`) and generates, into `~/Documents/work-atlas`:

- Markdown **and** styled HTML (sidebar, dark mode, Mermaid rendering) for every project plus index, system map, domain overview and glossary
- Mermaid diagrams (embedded and as `diagrams/*.mmd`): system map, request flow, package structure, domain class diagram
- SVG images (`assets/`): system map, per-project relations graph, language breakdown per project
- Explainer videos (`videos/*.mp4`): one overview and one per project (slides rendered by headless Chrome, assembled by ffmpeg)

A single self-contained Rust binary (no pandoc, no runtime dependencies). Optional external tools: Google Chrome and `ffmpeg` (videos), `curl` (one-time download of Mermaid for offline diagrams).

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

## Install and usage

```sh
nix run github:jjba23/work-atlas -- --no-video       # with Nix (flake)
nix develop                                          # dev shell: cargo, clippy, rustfmt, rust-analyzer, ffmpeg
cargo build --release                                # or plain cargo (Rust 1.85+)

work-atlas                                  # everything in ~/Work -> ~/Documents/work-atlas
work-atlas --no-video                       # skip videos (much faster)
work-atlas -j 4                             # limit parallel workers
work-atlas --source ~/Work ~/Hacking        # several roots in one atlas
work-atlas --source ~/Hacking --out ~/Documents/work-atlas-hacking
work-atlas --only ah-mdm-sourcing-ctms-request-handler --no-video
work-atlas --offline                        # never download Mermaid (CDN fallback); same as WORK_ATLAS_OFFLINE=1
work-atlas --dump-json analysis.json        # also dump the raw analysis for debugging
open ~/Documents/work-atlas/index.html
```

A partial run (`--only`, or a different `--source`) rewrites the whole output for just those projects, so use a separate `--out` if you want to keep a full atlas.

**The output directory is wiped at the start of every run**, so stale pages never survive. As a safeguard, a non-empty directory is only wiped if it looks like a previous atlas (it has a `.work-atlas` marker, or `index.html` plus `assets/`); the run refuses to wipe your home directory, the current directory, a source directory or any directory containing one.

## Performance

Projects are analyzed in parallel (`-j N`, default = CPU count; `-j 1` is serial and gives identical output); every text file is read once and shared by all extractors; project references are found with one Aho-Corasick pass per file; Markdown is converted in-process (pulldown-cmark) and pages are written in parallel; videos render up to 4 at a time. A full `--no-video` run over ~40 projects takes about 1.5 s (the Python implementation took ~4 s); the run prints per-phase timings. A project that fails to analyze is reported and skipped instead of aborting the run.

Environment: `WORK_ATLAS_CACHE_DIR` overrides the cache directory (default `~/.cache/workatlas`, holds `mermaid.min.js`); `WORK_ATLAS_OFFLINE=1` is the same as `--offline`.

## Limits

Analysis is heuristic and static (regexes and paren matching over Kotlin/Java/Scheme/Elisp, manifests, OpenAPI files, YAML, Org). The
"explanations" are templated from what was found; domain definitions come from KDoc and docstrings, so undocumented code
shows no description. Project relations come from names mentioned in other projects' files, not from runtime tracing.
Without internet on the first run, Mermaid in HTML loads from a CDN, so offline you only get the static SVG images (the `.mmd` sources remain).

## Development

```sh
cargo test                                   # unit + integration tests
cargo clippy --all-targets -- -D warnings    # lints (must stay clean)
cargo fmt --check
nix build                                    # reproducible build (runs the tests)
```

Layout: `model.rs` (data model), `textutil.rs` (shared helpers), `analyze.rs` (per-project scan), `lisp.rs` (Scheme / Emacs Lisp / Org), `deep/manifests.rs` (dependencies, systems, runtime, glossary) and `deep/structure.rs` (JVM details, architecture, patterns, insights), `render/` (markdown pages, SVG, Mermaid → `Site`), `html.rs` (Markdown → HTML, shell, search index), `media.rs` (videos), `cli.rs`.
