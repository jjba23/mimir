"""Typed data model shared by the analysis and rendering stages.

Everything the analyzer produces is a plain ``TypedDict`` so results stay cheap to pickle across worker processes while the
type checker still knows every key.
"""
from __future__ import annotations

from collections import Counter
from typing import NotRequired, TypedDict

# A project reference / component edge: "from" is a keyword, so the functional syntax is required.
Edge = TypedDict("Edge", {"from": str, "to": str, "weight": int, "evidence": list[str]})
ComponentEdge = TypedDict("ComponentEdge", {"from": str, "to": str, "weight": int})


class ClassInfo(TypedDict):
    name: str
    kind: str
    path: str
    doc: str
    layer: str
    fields: list[tuple[str, str]]
    values: list[str]
    supers: NotRequired[list[str]]
    annotations: NotRequired[list[str]]
    methods: NotRequired[list[tuple[str, str]]]


class Endpoint(TypedDict):
    method: str
    path: str
    src: str


class Symbol(TypedDict):
    name: str
    kind: str
    sig: str
    doc: str
    path: str
    public: bool
    command: NotRequired[bool]


class Module(TypedDict):
    name: str
    path: str
    doc: str
    exports: int


class Dependency(TypedDict):
    name: str
    version: str
    scope: str
    eco: str
    file: str


class External(TypedDict):
    system: str
    evidence: str


class ConfigKey(TypedDict):
    key: str
    kind: str
    file: str


class ComponentMetric(TypedDict):
    component: str
    fan_in: int
    fan_out: int
    instability: float
    files: int


class ComponentGraph(TypedDict):
    edges: list[ComponentEdge]
    metrics: list[ComponentMetric]
    cycles: list[list[str]]


class ArchStyle(TypedDict):
    style: str
    why: str


class Architecture(TypedDict):
    styles: list[ArchStyle]
    components: ComponentGraph
    stereotypes: dict[str, int]


class Pattern(TypedDict):
    pattern: str
    count: int
    examples: list[str]


class Workflow(TypedDict):
    file: str
    name: str
    triggers: list[str]
    jobs: list[str]
    uses: list[str]


class DockerInfo(TypedDict("DockerInfoBase", {"from": list[str]})):
    file: str
    expose: list[str]
    entry: str


class HelmInfo(TypedDict):
    file: str
    name: str
    version: str
    deps: list[str]


class Runtime(TypedDict, total=False):
    workflows: list[Workflow]
    docker: list[DockerInfo]
    helm: list[HelmInfo]
    terraform: dict[str, int]
    kubernetes: dict[str, int]


class Decision(TypedDict):
    file: str
    title: str
    status: str


class Acronym(TypedDict):
    abbr: str
    expansion: str
    file: str


class DefinedTerm(TypedDict):
    term: str
    definition: str
    file: str


class Glossary(TypedDict):
    acronyms: list[Acronym]
    defined: list[DefinedTerm]


class OrgNote(TypedDict):
    path: str
    title: str
    open: int
    done: int


class Todo(TypedDict):
    path: str
    line: int
    text: str


class OrgMeta(TypedDict, total=False):
    title: str
    subtitle: str
    author: str
    summary: str
    headings: list[str]
    todo_open: int
    todo_done: int


class Meta(TypedDict, total=False):
    description: str
    readme_title: str
    readme_summary: str
    readme_headings: list[str]
    catalog: str
    artifact: str
    group: str
    api_titles: list[str]
    releases: list[str]
    vision: str
    uses: list[str]
    documented_pct: int | None


class Project(TypedDict):
    name: str
    path: str
    kind: str
    tags: list[str]
    languages: dict[str, int]
    language_files: dict[str, int]
    total_files: int
    meta: Meta
    root_package: str
    packages: dict[str, int]
    classes: list[ClassInfo]
    layer_counts: dict[str, int]
    endpoints: list[Endpoint]
    topics: list[str]
    collections: list[str]
    notable_deps: list[str]
    dirs: list[str]
    manifests: list[str]
    modules: list[Module]
    symbols: list[Symbol]
    tests: int
    test_files: list[str]
    org_notes: list[OrgNote]
    org_note_count: int
    org_open: int
    todos: list[Todo]
    dependencies: list[Dependency]
    externals: list[External]
    hosts: list[tuple[str, int]]
    config: list[ConfigKey]
    architecture: Architecture
    patterns: list[Pattern]
    runtime: Runtime
    decisions: list[Decision]
    acronyms: list[Acronym]
    defined_terms: list[DefinedTerm]
    keywords: dict[str, int]
    topics_produced: list[str]
    topics_consumed: list[str]
    # transient: present between analysis stages only
    _texts: NotRequired[list[tuple[str, str]]]
    _edges: NotRequired[list[Edge]]


class TermStat(TypedDict):
    score: int
    projects: Counter[str]
    classes: list[str]


Terms = dict[str, TermStat]


class SharedDep(TypedDict):
    name: str
    projects: dict[str, list[str]]
    drift: bool
    versions: list[str]


class ContextPair(TypedDict):
    a: str
    b: str
    shared: int


class AcronymAgg(TypedDict):
    expansions: Counter[str]
    projects: set[str]


class DefinedAgg(TypedDict):
    definition: str
    projects: set[str]


class Insights(TypedDict):
    shared_deps: list[SharedDep]
    externals: dict[str, list[str]]
    patterns: dict[str, dict[str, int]]
    styles: dict[str, list[str]]
    context: list[ContextPair]
    keywords: dict[str, list[str]]
    acronyms: dict[str, AcronymAgg]
    defined: dict[str, DefinedAgg]
    concept_edges: list[tuple[str, str, str]]


# Per-file results of the Scheme / Emacs Lisp extractors
class LispFile(TypedDict):
    modules: list[Module]
    symbols: list[Symbol]
    records: list[ClassInfo]
    imports: Counter[str]
    import_names: list[str]
    tests: int
    own: list[str]
    hooks: int


class JvmDetails(TypedDict):
    imports: list[tuple[str, str, list[str]]]
    produced: list[str]
    consumed: list[str]
    stereotypes: dict[str, int]


class ArchInput(TypedDict):
    """The subset of project facts that architecture detection needs (it runs before the Project is fully assembled)."""
    layer_counts: dict[str, int]
    topics: list[str]
    endpoints: list[Endpoint]
    classes: list[ClassInfo]
    tags: list[str]
    kind: str
    modules: list[Module]
    topics_consumed: NotRequired[list[str]]
    topics_produced: NotRequired[list[str]]
