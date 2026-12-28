//! Emitted quads in the syntaxes that group statements: TriG, N3, RDF/XML and
//! JSON-LD.
//!
//! N3 and RDF/XML have no names for graphs, so they get the union of all
//! graphs, as N-Triples does. What triplify writes needs nothing that N3 has
//! and Turtle lacks, so the N3 text is Turtle, which N3 includes.
//!
//! The pipeline of a file writes its own groups. They are closed whenever
//! their text goes to the output, so that the text of several files can follow
//! each other in any order. What a document starts and ends with, and what
//! stands between two pieces of it, is for the writer.
//!
//! A view of an IRI is proof that it is valid, so writing cannot emit an
//! invalid one. Parsing is the expensive part and the same few IRIs repeat
//! (predicates, classes and datatypes), so [`iris::CheckedIris`] remembers
//! what it parsed. The IRIs that triplify mints are recognized by their form.

mod encoder;
mod error;
mod groups;
mod iris;
mod json_ld;
mod prefixes;
mod rdf_xml;
mod syntax;
#[cfg(test)]
mod tests;
mod turtle;

pub use error::GroupedError;
pub(crate) use {groups::Groups, syntax::GroupedSyntax};
