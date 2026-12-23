//! The RDF terms that triplify emits: absolute IRIs, and literals with a
//! datatype of [`Datatype`]. It emits no blank nodes and no language tags.
//!
//! An IRI is checked once, when it enters: [`Node`] is made from an [`Iri`]
//! of the RDF structural model. IRIs that triplify builds itself, from a UUID
//! or as a constant of its vocabulary, are valid by construction and never
//! parsed. From then on a term is only its text: an [`Iri`] also holds where
//! its components are, which nothing here needs and every cell would copy.
//!
//! [`crate::emit::QuadBatch::into_quads`] gives consumers the terms of the
//! structural model.

use {
    crate::vocab::xsd,
    iri_rfc3987::{Iri, IriParseError},
    rdf_structural_model as model,
    std::{
        fmt::{self, Write as _},
        sync::Arc,
    },
};

/// A shared absolute IRI: cloning it is a reference-count bump, not an
/// allocation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Node(Arc<str>);

impl Node {
    /// Check that `text` is an absolute IRI.
    pub fn parse(text: &str) -> Result<Self, IriParseError> {
        Iri::parse(text).map(Self::from)
    }

    /// The IANA registration of a media type.
    pub(crate) fn media_type(name: &'static str) -> Self {
        let iana = "https://www.iana.org/assignments/media-types/";
        Self(format!("{iana}{name}").into())
    }

    pub fn as_str(&self) -> &str { &self.0 }

    pub fn as_ref(&self) -> NodeRef<'_> { NodeRef(&self.0) }
}

impl From<NodeRef<'_>> for Node {
    fn from(node: NodeRef<'_>) -> Self { Self(node.0.into()) }
}

impl<T> From<Iri<T>> for Node
where Iri<T>: AsRef<str>
{
    fn from(iri: Iri<T>) -> Self { Self(iri.as_ref().into()) }
}

/// An absolute IRI where its text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeRef<'a>(&'a str);

impl<'a> NodeRef<'a> {
    /// Text that is an absolute IRI by construction.
    pub(crate) const fn new_unchecked(text: &'a str) -> Self { Self(text) }

    pub const fn as_str(self) -> &'a str { self.0 }

    /// The IRI in the structural model.
    ///
    /// # Panics
    /// Never: the text is an absolute IRI.
    pub fn to_iri(self) -> Iri<String> {
        Iri::parse(self.0).expect("an absolute IRI").to_owned()
    }
}

impl<'a, T> From<&'a Iri<T>> for NodeRef<'a>
where Iri<T>: AsRef<str>
{
    fn from(iri: &'a Iri<T>) -> Self { Self(iri.as_ref()) }
}

/// As N-Triples writes it.
impl fmt::Display for NodeRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{}>", self.0)
    }
}

impl PartialEq<NodeRef<'_>> for Node {
    fn eq(&self, other: &NodeRef<'_>) -> bool { self.as_ref() == *other }
}

impl PartialEq<Node> for NodeRef<'_> {
    fn eq(&self, other: &Node) -> bool { *self == other.as_ref() }
}

impl<T> PartialEq<NodeRef<'_>> for Iri<T>
where Iri<T>: AsRef<str>
{
    fn eq(&self, other: &NodeRef<'_>) -> bool { self.as_ref() == other.0 }
}

impl<T> PartialEq<Iri<T>> for NodeRef<'_>
where Iri<T>: AsRef<str>
{
    fn eq(&self, other: &Iri<T>) -> bool { self.0 == other.as_ref() }
}

macro_rules! datatypes {
    ($($name:ident = $term:ident),* $(,)?) => {
        /// The datatype of a literal, one of XML Schema's.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Datatype { $($name),* }

        impl Datatype {
            /// Every datatype, in the order of their discriminants.
            pub(crate) const ALL: &[Self] = &[$(Self::$name),*];

            pub const fn iri(self) -> NodeRef<'static> {
                match self { $(Self::$name => xsd::$term),* }
            }
        }
    };
}

datatypes! {
    String = STRING, Integer = INTEGER, Double = DOUBLE, Boolean = BOOLEAN,
    Decimal = DECIMAL, Date = DATE, Time = TIME, DateTime = DATE_TIME,
    Duration = DURATION, NonNegativeInteger = NON_NEGATIVE_INTEGER,
    HexBinary = HEX_BINARY,
}

/// A literal that owns its text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Literal {
    lexical:  String,
    datatype: Datatype,
}

impl Literal {
    /// An `xsd:string`.
    pub fn string(text: impl Into<String>) -> Self {
        Self::typed(text, Datatype::String)
    }

    pub fn typed(lexical: impl Into<String>, datatype: Datatype) -> Self {
        Self { lexical: lexical.into(), datatype }
    }

    pub fn lexical(&self) -> &str { &self.lexical }

    pub fn datatype(&self) -> Datatype { self.datatype }

    pub fn as_ref(&self) -> LiteralRef<'_> {
        LiteralRef::typed(&self.lexical, self.datatype)
    }
}

impl From<bool> for Literal {
    fn from(value: bool) -> Self {
        Self::typed(value.to_string(), Datatype::Boolean)
    }
}

impl From<i64> for Literal {
    fn from(value: i64) -> Self {
        Self::typed(value.to_string(), Datatype::Integer)
    }
}

impl From<f64> for Literal {
    fn from(value: f64) -> Self {
        let mut text = String::new();
        LiteralRef::write_double(value, &mut text);
        Self::typed(text, Datatype::Double)
    }
}

/// A literal where its text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiteralRef<'a> {
    lexical:  &'a str,
    datatype: Datatype,
}

impl<'a> LiteralRef<'a> {
    /// An `xsd:string`.
    pub const fn string(text: &'a str) -> Self {
        Self::typed(text, Datatype::String)
    }

    pub const fn typed(lexical: &'a str, datatype: Datatype) -> Self {
        Self { lexical, datatype }
    }

    pub const fn lexical(self) -> &'a str { self.lexical }

    pub const fn datatype(self) -> Datatype { self.datatype }

    pub fn into_owned(self) -> Literal {
        Literal::typed(self.lexical, self.datatype)
    }

    /// Append the `xsd:double` lexical form of `value` to `text`.
    pub(crate) fn write_double(value: f64, text: &mut String) {
        if value.is_infinite() {
            text.push_str(if value > 0.0 { "INF" } else { "-INF" });
        } else {
            write!(text, "{value}").expect("writing to a string");
        }
    }

    /// The literal in the structural model.
    pub fn to_model(self) -> model::Literal {
        match self.datatype {
            Datatype::String => model::Literal::string(self.lexical),
            other => {
                model::Literal::typed(self.lexical, other.iri().to_iri())
                    .expect("no datatype here needs a language tag")
            },
        }
    }
}

/// As canonical N-Triples writes it.
impl fmt::Display for LiteralRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        for c in self.lexical.chars() {
            match c {
                '\u{8}' => f.write_str("\\b")?,
                '\t' => f.write_str("\\t")?,
                '\n' => f.write_str("\\n")?,
                '\u{C}' => f.write_str("\\f")?,
                '\r' => f.write_str("\\r")?,
                '"' => f.write_str("\\\"")?,
                '\\' => f.write_str("\\\\")?,
                '\0'..='\u{1F}' | '\u{7F}' | '\u{FFFE}' | '\u{FFFF}' => {
                    write!(f, "\\u{:04X}", u32::from(c))?;
                },
                _ => f.write_char(c)?,
            }
        }
        f.write_char('"')?;
        match self.datatype {
            Datatype::String => Ok(()),
            other => write!(f, "^^{}", other.iri()),
        }
    }
}

/// What tests compare with.
#[cfg(test)]
mod oxrdf_terms {
    use {
        super::{LiteralRef, NodeRef},
        crate::emit::{ObjectRef, QuadBatch, TripleRef},
        oxrdf::GraphNameRef,
    };

    impl<'a> From<NodeRef<'a>> for oxrdf::NamedNodeRef<'a> {
        fn from(node: NodeRef<'a>) -> Self { Self::new_unchecked(node.0) }
    }

    impl<'a> From<LiteralRef<'a>> for oxrdf::LiteralRef<'a> {
        fn from(literal: LiteralRef<'a>) -> Self {
            Self::new_typed_literal(
                literal.lexical,
                oxrdf::NamedNodeRef::from(literal.datatype.iri()),
            )
        }
    }

    impl<'a> From<NodeRef<'a>> for GraphNameRef<'a> {
        fn from(node: NodeRef<'a>) -> Self { Self::NamedNode(node.into()) }
    }

    impl<'a> From<TripleRef<'a>> for oxrdf::TripleRef<'a> {
        fn from(t: TripleRef<'a>) -> Self {
            let object: oxrdf::TermRef<'_> = match t.object {
                ObjectRef::Iri(n) => oxrdf::NamedNodeRef::from(n).into(),
                ObjectRef::Literal(l) => oxrdf::LiteralRef::from(l).into(),
            };
            Self::new(
                oxrdf::NamedNodeRef::from(t.subject),
                oxrdf::NamedNodeRef::from(t.predicate),
                object,
            )
        }
    }

    impl QuadBatch {
        /// The quads, in the default graph unless `keep_graph`.
        pub(crate) fn to_oxrdf(
            &self,
            keep_graph: bool,
        ) -> impl Iterator<Item = oxrdf::QuadRef<'_>> {
            let graph = if keep_graph {
                self.graph.as_ref().into()
            } else {
                GraphNameRef::DefaultGraph
            };
            self.triples.iter().map(move |t| {
                oxrdf::TripleRef::from(t.as_ref()).in_graph(graph)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_an_absolute_iri() {
        for bad in ["", "a/b", "urn:x:a b", "http://example.org/<"] {
            assert!(Node::parse(bad).is_err(), "{bad:?}");
        }
        let node = Node::parse("http://example.org/é").unwrap();
        assert_eq!(node.as_ref().to_iri(), node.as_ref());
        assert_eq!(Node::from(node.as_ref().to_iri()), node);
    }

    /// They are never parsed, so this is what makes them IRIs.
    #[test]
    fn every_vocabulary_term_is_an_absolute_iri() {
        use crate::vocab::*;
        for terms in [
            raw::ALL,
            rdf::ALL,
            rdfs::ALL,
            prov::ALL,
            dcat::ALL,
            dqv::ALL,
            dcterms::ALL,
            dpv::ALL,
            dpv_pd::ALL,
            csvw::ALL,
            spdx::ALL,
            sh::ALL,
            xsd::ALL,
            &[crate::personal_data::UNDECLARED_PERSONAL_DATA],
        ] {
            for term in terms {
                assert_eq!(Node::parse(term.as_str()).unwrap(), *term);
            }
        }
    }

    #[test]
    fn datatypes_are_in_the_order_of_their_discriminants() {
        for (at, datatype) in Datatype::ALL.iter().enumerate() {
            assert_eq!(*datatype as usize, at);
            assert_eq!(datatype.iri().to_iri(), datatype.iri());
        }
    }

    /// Ties between the most frequent values are broken on this text.
    #[test]
    fn literals_are_written_as_oxrdf_writes_them() {
        let characters: String = ('\0'..='\u{A0}')
            .chain(['\u{2028}', '\u{FFFD}', '\u{FFFE}', '\u{FFFF}', '😀'])
            .collect();
        for datatype in Datatype::ALL {
            let ours = LiteralRef::typed(&characters, *datatype);
            let theirs = oxrdf::LiteralRef::from(ours);
            assert_eq!(ours.to_string(), theirs.to_string());
            let model = ours.to_model();
            assert_eq!(model.lexical(), characters);
            assert_eq!(*model.metadata().datatype(), datatype.iri());
        }
    }

    #[test]
    fn values_have_the_lexical_forms_of_oxrdf() {
        let same = |ours: Literal, theirs: oxrdf::Literal| {
            assert_eq!(
                oxrdf::LiteralRef::from(ours.as_ref()),
                theirs.as_ref()
            );
        };
        for value in [true, false] {
            same(value.into(), value.into());
        }
        for value in [0, -1, i64::MIN, i64::MAX] {
            same(value.into(), value.into());
        }
        let doubles = [0.0, -0.0, 1.5, 1e300, 1e-300, f64::NAN];
        for value in doubles.into_iter().chain([f64::INFINITY, -f64::INFINITY])
        {
            same(value.into(), value.into());
        }
    }
}
