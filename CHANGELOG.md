# Changelog

## 0.3.0

### Changed
- **Complete rewrite in Rust** (single static binary, Nix flake for dev shell and reproducible builds). Roughly 2-3x faster end to end.
- No more `pandoc` dependency: Markdown is converted in-process with pulldown-cmark (GFM tables, heading ids, Mermaid fences, inline SVG).
- Deterministic output: sorted file walk, ordered maps, stable tie-breaking (small ordering differences versus 0.2.0 are expected).
- 230+ unit and integration tests; clippy clean with `-D warnings`.

### Added
- `--dump-json FILE` writes the raw analysis for debugging.
- GitHub Actions CI (fmt, clippy, tests).

### Removed
- The Python implementation and its tooling (basedpyright config, unittest suite).

## 0.2.0

### Added
- Global sidebar search, per-project relations graph, filterable and hoverable system map, sortable/filterable tables, offline Mermaid.
- Scheme (Guile), Emacs Lisp and Org extraction: modules, public API, records, tests, TODOs, release headings, Org notes.
- Deep analysis: structured dependencies with cross-project drift, architecture styles, component import graph with fan-in/fan-out/instability and cycles, type hierarchy, design patterns, external systems, Kafka produce/consume, hosts, config keys, CI/Docker/Helm/Terraform/Kubernetes, ADRs, acronyms and defined terms, distinctive vocabulary, concept and context maps.
- New Architecture page; richer project, domain and glossary pages.
- `--source` accepts several directories; `-j/--jobs`; `--version`.
- Unit tests (`python3 -m unittest discover -s tests -t .`).

### Changed
- The output directory is wiped at the start of every run (with safety checks).
- Projects are analysed in parallel processes, pages converted and videos rendered in parallel; a failing project no longer aborts the run.
- Fully type-annotated code base (TypedDict data model in `workatlas/models.py`), clean under `basedpyright` (recommended mode).

### Fixed
- "Recent releases" section never rendered (it read the wrong key).
