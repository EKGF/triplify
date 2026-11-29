//! Triplify: capture any tabular data as raw RDF first, map later.

pub mod checksum;
pub mod emit;
pub mod encode;
pub mod formula;
pub mod git;
pub mod iri;
pub mod location;
pub mod metadata;
pub mod profile;
pub mod reader;
pub mod s3;
pub mod source;
pub mod triplify;
pub mod vocab;
pub mod walk;
pub mod writer;

pub use triplify::{Summary, Triplify};
