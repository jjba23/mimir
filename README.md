# work-atlas

Scans the project directories in `~/Work` and generates, into `~/Documents/work-atlas`:

- Markdown **and** styled HTML (sidebar, dark mode, Mermaid rendering) for every project plus index, system map, domain overview and glossary
- Mermaid diagrams (embedded and as `diagrams/*.mmd`): system map, request flow, package structure, domain class diagram
- SVG images (`assets/`): system map, language breakdown per project
- Explainer videos (`videos/*.mp4`): one overview and one per project (slides rendered by headless Chrome, assembled by ffmpeg)

Pure Python standard library. External tools: `pandoc` (required), Google Chrome and `ffmpeg` (videos, optional).

## Usage

```sh
cd ~/Hacking/work-atlas
python3 -m workatlas                 # everything
python3 -m workatlas --no-video      # fast
python3 -m workatlas --only ah-mdm-sourcing-ctms-request-handler --no-video
python3 -m workatlas --source ~/Work --out ~/Documents/work-atlas
open ~/Documents/work-atlas/index.html
```

## Limits

Analysis is heuristic and static (regexes over Kotlin/Java, pom/package/gradle manifests, OpenAPI files, YAML). The
"explanations" are templated from what was found; domain definitions come from KDoc comments, so undocumented code
shows no description. Project relations come from names mentioned in other projects' files, not from runtime tracing.
Mermaid in HTML loads `mermaid` from a CDN, so offline you only get the static SVG images (the `.mmd` sources remain).
