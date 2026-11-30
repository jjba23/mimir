//! Deeper static analysis: dependencies, architecture, design patterns, integrations, delivery pipeline, decisions and
//! domain language. Port of `workatlas/deep.py`. All heuristic; nothing is executed.

pub mod manifests;
pub mod structure;

pub use manifests::{
    decisions, env_and_config, external_systems, glossary_terms, keyword_counts, outbound_hosts,
    parse_deps, runtime_info,
};
pub use structure::{
    architecture_styles, component_graph, design_patterns, insights, jvm_details, tarjan,
};
