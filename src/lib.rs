//! Triplify: capture any tabular data as raw RDF first, map later.

#[cfg(feature = "standalone")]
pub mod archive;
#[cfg(feature = "standalone")]
pub mod canonical;
#[cfg(feature = "standalone")]
pub mod checksum;
pub mod compression;
pub mod dialect;
#[cfg(feature = "standalone")]
pub mod distribution;
pub mod emit;
#[cfg(feature = "standalone")]
pub mod encode;
pub mod formula;
#[cfg(feature = "standalone")]
pub mod git;
#[cfg(feature = "standalone")]
pub mod gsp;
#[cfg(feature = "standalone")]
mod gzip;
pub mod iri;
pub mod lexical;
#[cfg(feature = "standalone")]
pub mod location;
#[cfg(feature = "standalone")]
pub mod manifest;
pub mod mapping;
pub mod metadata;
pub mod null;
#[cfg(feature = "standalone")]
pub mod partition;
#[cfg(feature = "standalone")]
pub mod path_record;
#[cfg(feature = "standalone")]
pub mod personal_data;
pub mod profile;
#[cfg(feature = "standalone")]
pub mod reader;
pub mod row_digest;
#[cfg(feature = "standalone")]
pub mod s3;
#[cfg(feature = "standalone")]
mod scratch;
pub mod source;
pub mod spill;
#[cfg(feature = "standalone")]
pub mod structural;
pub mod suggest;
pub mod temporal;
pub mod term;
#[cfg(feature = "standalone")]
mod text;
#[cfg(feature = "standalone")]
pub mod triplify;
pub mod vocab;
#[cfg(feature = "standalone")]
pub mod walk;
#[cfg(feature = "standalone")]
pub mod writer;

#[cfg(feature = "standalone")]
pub use triplify::{Summary, Triplify};
