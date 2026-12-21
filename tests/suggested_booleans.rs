//! Boolean columns get suggested values beside their captured text.

mod support;

use {
    oxrdf::{Dataset, Literal, NamedNode, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::path::Path,
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        vocab::{raw, rdfs, xsd},
        writer::Output,
    },
};

async fn capture(input: &Path) -> Dataset {
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    Triplify::new(
        vec![input.to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&file).await)
        .collect::<Result<_, _>>()
        .unwrap()
}

/// The column labelled `label`.
fn column(ds: &Dataset, label: &str) -> NamedNode {
    ds.iter()
        .find(|q| {
            q.predicate == rdfs::LABEL &&
                q.object ==
                    Literal::new_simple_literal(label).as_ref().into()
        })
        .and_then(|q| {
            match q.subject {
                oxrdf::NamedOrBlankNodeRef::NamedNode(n) => {
                    Some(n.into_owned())
                },
                _ => None,
            }
        })
        .unwrap()
}

fn object<'a>(
    ds: &'a Dataset,
    s: &NamedNode,
    p: oxrdf::NamedNodeRef<'_>,
) -> Option<TermRef<'a>> {
    ds.iter()
        .find(|q| q.subject == s.as_ref().into() && q.predicate == p)
        .map(|q| q.object)
}

#[tokio::test]
async fn a_y_n_column_gets_suggested_booleans_and_keeps_its_text() {
    let input = tempfile::tempdir().unwrap();
    support::write(
        input.path().join("flags.csv"),
        "active,size,mixed\nY,S,yes\nN,M,no\n,L,Y\nY,S,no\n",
    )
    .await;
    let ds = capture(input.path()).await;

    let active = column(&ds, "active");
    assert_eq!(
        object(&ds, &active, raw::SUGGESTED_DATATYPE),
        Some(xsd::BOOLEAN.into())
    );
    assert_eq!(
        object(&ds, &active, raw::SUGGESTED_TRUE_TEXT),
        Some(Literal::new_simple_literal("Y").as_ref().into())
    );
    assert_eq!(
        object(&ds, &active, raw::SUGGESTED_FALSE_TEXT),
        Some(Literal::new_simple_literal("N").as_ref().into())
    );
    for name in ["size", "mixed"] {
        assert!(
            object(&ds, &column(&ds, name), raw::SUGGESTED_DATATYPE).is_none(),
            "{name}"
        );
    }

    // Three values (the empty field is no value), each keeping its text.
    let mut pairs: Vec<(String, bool)> = ds
        .iter()
        .filter(|q| q.predicate == raw::SUGGESTED_VALUE)
        .map(|q| {
            let v = q.subject;
            let text = ds
                .iter()
                .find(|l| l.subject == v && l.predicate == raw::LITERAL_VALUE)
                .map(|l| {
                    match l.object {
                        TermRef::Literal(l) => l.value().to_owned(),
                        o => panic!("{o}"),
                    }
                })
                .unwrap();
            let TermRef::Literal(b) = q.object else {
                panic!()
            };
            assert_eq!(b.datatype(), xsd::BOOLEAN);
            (text, b.value() == "true")
        })
        .collect();
    pairs.sort();
    assert_eq!(pairs, [
        ("N".into(), false),
        ("Y".into(), true),
        ("Y".into(), true)
    ]);
}
