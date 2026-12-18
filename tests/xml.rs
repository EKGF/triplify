//! XML: one view per record element (the root's children, by name);
//! attributes and child elements are columns, nested elements composites.

use {
    oxrdf::{Dataset, Literal, NamedNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        vocab::{raw, rdf, rdfs},
        writer::Output,
    },
};

/// Capture one file; `None` when the source failed.
async fn capture(name: &str, content: &[u8]) -> Option<Dataset> {
    let input = tempfile::tempdir().unwrap();
    std::fs::write(input.path().join(name), content).unwrap();
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input.path().to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    assert_eq!(summary.sources + summary.failed, 1);
    if summary.failed > 0 {
        return None;
    }
    Some(
        RdfParser::from_format(RdfFormat::NQuads)
            .for_slice(&std::fs::read(&file).unwrap())
            .collect::<Result<_, _>>()
            .unwrap(),
    )
}

fn typed(ds: &Dataset, class: NamedNodeRef<'_>) -> usize {
    ds.iter()
        .filter(|q| q.predicate == rdf::TYPE && q.object == class.into())
        .count()
}

fn objects(ds: &Dataset, p: NamedNodeRef<'_>) -> Vec<String> {
    let mut v: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == p)
        .map(|q| {
            match q.object {
                TermRef::Literal(l) => {
                    format!(
                        "{}^^{}",
                        l.value(),
                        l.datatype().as_str().rsplit('#').next().unwrap()
                    )
                },
                o => o.to_string(),
            }
        })
        .collect();
    v.sort();
    v
}

/// The `rdfs:label` of every column of the view labelled `view`, by column
/// number.
fn column_labels(ds: &Dataset, view: &str) -> Vec<(i64, String)> {
    let label = Literal::new_simple_literal(view);
    let view = ds
        .iter()
        .find(|q| {
            q.predicate == rdfs::LABEL && q.object == label.as_ref().into()
        })
        .map(|q| TermRef::from(q.subject))
        .unwrap();
    let mut v: Vec<(i64, String)> = ds
        .iter()
        .filter(|q| q.predicate == raw::IS_COLUMN_IN_VIEW && q.object == view)
        .map(|q| {
            let of = |p: NamedNodeRef<'_>| {
                ds.iter()
                    .find(|x| x.subject == q.subject && x.predicate == p)
                    .map(|x| {
                        match x.object {
                            TermRef::Literal(l) => l.value().to_owned(),
                            o => o.to_string(),
                        }
                    })
                    .unwrap()
            };
            (
                of(raw::COLUMN_NUMBER).parse().unwrap(),
                of(rdfs::LABEL),
            )
        })
        .collect();
    v.sort();
    v
}

const ORDERS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- a comment -->
<shop:orders xmlns:shop="urn:shop">
  <order id="1" status="new">
    <customer>Ann &amp; Bob</customer>
    <item sku="A"><qty>2</qty></item>
    <item sku="B"><qty>1</qty></item>
    <note>see <b>this</b> &#x21;</note>
  </order>
  <shop:customer ref="c1">Carol</shop:customer>
  <order id="2">
    <total><![CDATA[1 < 2]]></total>
    <empty/>
  </order>
</shop:orders>
"#;

#[tokio::test]
async fn record_elements_become_views() {
    let ds = capture("orders.xml", ORDERS.as_bytes()).await.unwrap();
    assert_eq!(typed(&ds, raw::VIEW), 2);
    assert_eq!(column_labels(&ds, "order"), [
        (1, "@id".to_owned()),
        (2, "@status".to_owned()),
        (3, "customer".to_owned()),
        (4, "item".to_owned()),
        (5, "note".to_owned()),
        (6, "total".to_owned()),
        (7, "empty".to_owned()),
    ]);
    assert_eq!(column_labels(&ds, "shop:customer"), [
        (1, "@ref".to_owned()),
        (2, "#text".to_owned()),
    ]);
    assert_eq!(typed(&ds, raw::ROW), 3);
    let values = objects(&ds, raw::LITERAL_VALUE);
    for v in [
        "1^^string",
        "new^^string",
        "Ann & Bob^^string",
        "1 < 2^^string",
        "Carol^^string",
        "c1^^string",
        "this^^string",
    ] {
        assert!(
            values.contains(&v.to_owned()),
            "{v} in {values:?}"
        );
    }
    // Two `item`s are one list of two structs (`@sku`, `qty`); `note` is
    // mixed content: a struct with `b` and `#text`.
    assert_eq!(typed(&ds, raw::LIST_VALUE), 1);
    assert_eq!(typed(&ds, raw::STRUCT_VALUE), 3);
    assert_eq!(objects(&ds, raw::MEMBER_KEY), [
        "#text^^string",
        "@sku^^string",
        "@sku^^string",
        "b^^string",
        "qty^^string",
        "qty^^string",
    ]);
    assert_eq!(objects(&ds, raw::MEMBER_INDEX), [
        "0^^nonNegativeInteger",
        "1^^nonNegativeInteger"
    ]);
    assert!(
        values.contains(&"see  !^^string".to_owned()),
        "{values:?}"
    );
    // `<empty/>` is empty text: no value.
    assert!(
        ds.iter().any(|q| {
            q.predicate == rdf::TYPE && q.object == raw::FILE.into()
        })
    );
}

#[tokio::test]
async fn utf16_with_a_byte_order_mark_is_read() {
    let text =
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?><r><x>caf\u{e9}</x></r>";
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    let ds = capture("u.xml", &bytes).await.unwrap();
    assert!(
        objects(&ds, raw::LITERAL_VALUE)
            .contains(&"caf\u{e9}^^string".to_owned())
    );
}

#[tokio::test]
async fn unsafe_or_unsupported_xml_fails_the_source() {
    for (name, content) in [
        (
            "external.xml",
            &b"<!DOCTYPE r SYSTEM \"http://example.org/r.dtd\"><r><x/></r>"[..],
        ),
        (
            "entity.xml",
            &b"<!DOCTYPE r [<!ENTITY e \"boom\">]><r><x>&e;</x></r>"[..],
        ),
        (
            "latin1.xml",
            &b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><r><x>caf\xE9</x></r>"[..],
        ),
        ("utf8.xml", &b"<r><x>caf\xE9</x></r>"[..]),
        ("broken.xml", &b"<r><x></y></r>"[..]),
    ] {
        assert!(capture(name, content).await.is_none(), "{name}");
    }
}
