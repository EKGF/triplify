use {
    super::{GroupedError, GroupedSyntax, Groups},
    crate::{
        emit::{Object, Triple},
        term::{Datatype, Literal, Node, NodeRef},
        vocab::{raw, rdf},
    },
    oxrdfio::{JsonLdProfileSet, RdfFormat, RdfParser},
};

fn node(s: &str) -> Node { NodeRef::new_unchecked(s).into() }

fn triple(subject: &Node, object: impl Into<Object>) -> Triple {
    Triple {
        subject:   subject.clone(),
        predicate: raw::LITERAL_VALUE.into(),
        object:    object.into(),
    }
}

fn trig(graph: &str, triples: &[Triple]) -> Result<String, GroupedError> {
    let graph = node(graph);
    let text = Groups::text_of(
        GroupedSyntax::TriG,
        graph.as_ref(),
        triples.iter().map(Triple::as_ref),
    )?;
    Ok(String::from_utf8(text).unwrap())
}

/// Wherever it occurs, also after valid quads that share its terms.
#[test]
fn an_invalid_iri_is_an_error() {
    const BAD: &str = "http://example.org/a b";
    let (good, bad) = (node("urn:x:s"), node(BAD));
    let predicate = Triple {
        subject:   good.clone(),
        predicate: (&bad).into(),
        object:    raw::ROW.into(),
    };
    for (graph, last) in [
        (BAD, triple(&good, raw::ROW)),
        ("urn:x:g", triple(&bad, raw::ROW)),
        ("urn:x:g", predicate),
        ("urn:x:g", triple(&good, &bad)),
    ] {
        let error = trig(graph, &[triple(&good, raw::ROW), last]).unwrap_err();
        assert!(
            matches!(&error, GroupedError::Iri { iri, .. } if iri == BAD),
            "{error}"
        );
    }
}

/// More IRIs than are remembered, and each again later.
#[test]
fn every_quad_keeps_its_own_iris() {
    let nodes: Vec<Node> =
        (0..500).map(|i| node(&format!("urn:x:{i}"))).collect();
    let pairs: Vec<(usize, usize)> =
        (0..5_000).map(|i| (i * 7 % 500, i * 13 % 500)).collect();
    let triples: Vec<Triple> = pairs
        .iter()
        .map(|&(s, o)| {
            Triple {
                subject:   nodes[s].clone(),
                predicate: rdf::TYPE.into(),
                object:    (&nodes[o]).into(),
            }
        })
        .collect();
    let text = trig("urn:x:g", &triples).unwrap();
    let mut read: Vec<oxrdf::Quad> = RdfParser::from_format(RdfFormat::TriG)
        .for_slice(text.as_bytes())
        .map(Result::unwrap)
        .collect();
    let mut expected: Vec<oxrdf::Quad> = pairs
        .iter()
        .map(|&(s, o)| {
            oxrdf::Quad::new(
                oxrdf::NamedNodeRef::from(nodes[s].as_ref()),
                oxrdf::NamedNodeRef::from(rdf::TYPE),
                oxrdf::NamedNodeRef::from(nodes[o].as_ref()),
                oxrdf::NamedNodeRef::from(node("urn:x:g").as_ref()),
            )
        })
        .collect();
    for quads in [&mut read, &mut expected] {
        quads.sort_by_key(ToString::to_string);
    }
    assert_eq!(read, expected);
}

#[test]
fn literals_keep_their_text_and_datatype() {
    let s = node("urn:x:s");
    let text = trig("urn:x:g", &[
        triple(&s, Literal::typed("007", Datatype::HexBinary)),
        triple(&s, Literal::string("007")),
    ])
    .unwrap();
    let hex = format!("\"007\"^^{}", Datatype::HexBinary.iri());
    for part in [hex.as_str(), ", \"007\""] {
        assert!(text.contains(part), "{part} in {text}");
    }
}

/// Every syntax, and the format that reads it.
const SYNTAXES: [(GroupedSyntax, RdfFormat); 4] = [
    (GroupedSyntax::TriG, RdfFormat::TriG),
    (GroupedSyntax::N3, RdfFormat::N3),
    (GroupedSyntax::RdfXml, RdfFormat::RdfXml),
    (GroupedSyntax::JsonLd, RdfFormat::JsonLd {
        profile: JsonLdProfileSet::empty(),
    }),
];

/// A document of `pieces`, as the writer puts it together.
fn document(syntax: GroupedSyntax, pieces: &[Vec<u8>]) -> Vec<u8> {
    let mut text = syntax.prologue().unwrap();
    text.extend(pieces.join(syntax.separator()));
    text.extend(syntax.epilogue().unwrap());
    text
}

fn read(text: &[u8], format: RdfFormat) -> oxrdf::Dataset {
    RdfParser::from_format(format)
        .for_slice(text)
        .collect::<Result<oxrdf::Dataset, _>>()
        .unwrap()
}

/// Text taken at any point is whole groups, so the groups of several files
/// can follow each other in any order.
#[test]
fn groups_are_whole_wherever_they_are_taken() {
    let graphs = [node("urn:x:g1"), node("urn:x:g2")];
    for (syntax, format) in SYNTAXES {
        let mut groups = [syntax; 2].map(Groups::new);
        let mut pieces = Vec::new();
        for i in 0..20 {
            let row = triple(&node(&format!("urn:x:{}", i / 6)), raw::ROW);
            for (graph, groups) in graphs.iter().zip(&mut groups) {
                groups.push(graph.as_ref(), row.as_ref()).unwrap();
                let t = triple(&node("urn:x:s"), Literal::from(i64::from(i)));
                groups.push(graph.as_ref(), t.as_ref()).unwrap();
                assert!(groups.len() > 0);
                if i % 3 == 0 {
                    pieces.push(groups.take().unwrap());
                    assert_eq!(groups.len(), 0);
                }
            }
        }
        for groups in &mut groups {
            pieces.push(groups.take().unwrap());
        }
        let graphs = if syntax.names_graphs() { 2 } else { 1 };
        for _ in 0..2 {
            let read = read(&document(syntax, &pieces), format);
            assert_eq!(read.len(), graphs * (20 + 4), "{syntax:?}");
            pieces.reverse();
        }
    }
}

#[test]
fn a_document_without_statements_is_valid() {
    for (syntax, format) in SYNTAXES {
        assert!(read(&document(syntax, &[]), format).is_empty());
    }
}

/// XML 1.0 cannot hold most control characters; the error names a way out.
#[test]
fn what_xml_cannot_hold_is_an_error() {
    let graph = node("urn:x:g");
    let bell = triple(&node("urn:x:s"), Literal::string("\u{7}"));
    for (syntax, format) in SYNTAXES {
        let text = Groups::text_of(syntax, graph.as_ref(), [bell.as_ref()]);
        if syntax == GroupedSyntax::RdfXml {
            let error = text.unwrap_err();
            assert!(matches!(error, GroupedError::RdfXml(_)));
            assert!(error.to_string().contains(".nq"), "{error}");
        } else {
            let text = document(syntax, &[text.unwrap()]);
            assert_eq!(read(&text, format).len(), 1, "{syntax:?}");
        }
    }
}
