//! Mimir: scan project directories and generate architecture, domain and dependency documentation.
//!
//! Pipeline: [`analyze`] (per project, in parallel) → [`deep`]/[`lisp`] extractors → [`render`] (pure markdown/diagram
//! generation into a [`model::Site`]) → [`html`] (writes pages, assets and the search index) → optional [`media`] videos.

pub mod analyze;
pub mod cli;
pub mod deep;
pub mod docs;
pub mod html;
pub mod lisp;
pub mod llm;
pub mod media;
pub mod model;
pub mod render;
pub mod rust;
pub mod textutil;
