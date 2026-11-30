# Changelog

## 0.4.0

### Safety
- No production code path can panic on hostile input: all indexing/slicing replaced with checked access, UTF-8 boundary-safe string handling (fixes a real panic in `kdoc_before` on non-boundary offsets), `unwrap`/`expect`/`panic`/`indexing_slicing` lints enforced for non-test code.
- New fuzz-style robustness tests feed 10,000 random syntax mixes plus degenerate inputs (50k nested parens, multibyte text) into every extractor.
- Child processes (Chrome, ffmpeg, curl) run with timeouts; the Mermaid cache is written atomically; SVG inlining rejects path traversal; a missing `HOME` gives a clear error.

### Performance
- Per-file work inside a project (read, decode, line count, class/endpoint extraction) now runs in parallel on the shared rayon pool, with deterministic in-order folding; each file is opened once. Independent whole-text analyses run concurrently. End-to-end time is unchanged on a warm cache (~1.3 s for 37 projects, I/O-bound), but a single huge project no longer serialises on one thread.

### Changed
- `analyze_project` split into small documented helpers; clippy `pedantic` enabled and clean with `-D warnings`.
- New `--offline` flag / `WORK_ATLAS_OFFLINE=1` skips the Mermaid download (falls back to the CDN); `WORK_ATLAS_CACHE_DIR` overrides the cache directory. Integration tests are hermetic.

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
