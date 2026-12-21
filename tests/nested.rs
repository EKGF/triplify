//! Parquet lists, structs and maps are composite values whose members keep
//! their own types; an empty list is content and a null list a null.

mod support;

use {
    arrow_array::{
        ArrayRef,
        Int32Array,
        RecordBatch,
        builder::{Int32Builder, ListBuilder, MapBuilder, StringBuilder},
    },
    oxrdf::{Dataset, NamedNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    parquet::arrow::ArrowWriter,
    std::sync::Arc,
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        vocab::{raw, rdf},
        writer::Output,
    },
};

async fn write(path: &std::path::Path) {
    // scores: [1, 2], [], null
    let mut scores = ListBuilder::new(Int32Builder::new());
    scores.values().append_value(1);
    scores.values().append_value(2);
    scores.append(true);
    scores.append(true);
    scores.append(false);
    // attrs: {colour: red}, {}, {size: L, colour: blue}
    let mut attrs =
        MapBuilder::new(None, StringBuilder::new(), StringBuilder::new());
    attrs.keys().append_value("colour");
    attrs.values().append_value("red");
    attrs.append(true).unwrap();
    attrs.append(true).unwrap();
    attrs.keys().append_value("size");
    attrs.values().append_value("L");
    attrs.keys().append_value("colour");
    attrs.values().append_value("blue");
    attrs.append(true).unwrap();
    // matrix: [[1], [2, 3]] in every row, a list of lists
    let mut matrix = ListBuilder::new(ListBuilder::new(Int32Builder::new()));
    for _ in 0..3 {
        matrix.values().values().append_value(1);
        matrix.values().append(true);
        matrix.values().values().append_value(2);
        matrix.values().values().append_value(3);
        matrix.values().append(true);
        matrix.append(true);
    }
    let id: ArrayRef = Arc::new(Int32Array::from(vec![10, 20, 30]));
    let batch = RecordBatch::try_from_iter([
        ("id", id),
        ("scores", Arc::new(scores.finish()) as ArrayRef),
        ("attrs", Arc::new(attrs.finish()) as ArrayRef),
        ("matrix", Arc::new(matrix.finish()) as ArrayRef),
    ])
    .unwrap();
    let mut file = Vec::new();
    let mut writer =
        ArrowWriter::try_new(&mut file, batch.schema(), None).unwrap();
    writer.write(&batch).unwrap();
    writer.close().unwrap();
    support::write(path, file).await;
}

async fn capture() -> Dataset {
    let input = tempfile::tempdir().unwrap();
    write(&input.path().join("nested.parquet")).await;
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    Triplify::new(
        vec![input.path().to_owned()],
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

fn typed(ds: &Dataset, class: NamedNodeRef<'_>) -> usize {
    ds.iter()
        .filter(|q| q.predicate == rdf::TYPE && q.object == class.into())
        .count()
}

fn sorted(ds: &Dataset, p: NamedNodeRef<'_>) -> Vec<String> {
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

#[tokio::test]
async fn lists_structs_and_maps_keep_their_structure() {
    let ds = capture().await;
    // scores: two lists (one empty) and one null; matrix: 3 outer lists,
    // each with 2 inner lists.
    assert_eq!(typed(&ds, raw::LIST_VALUE), 2 + 3 + 3 * 2);
    assert_eq!(typed(&ds, raw::MAP_VALUE), 3);
    // Nulls are absent by default (--keep-nulls captures them).
    assert_eq!(typed(&ds, raw::NULL_VALUE), 0);
    // Map keys are typed literals, and an entry keeps its value's type.
    assert_eq!(sorted(&ds, raw::MEMBER_KEY), [
        "colour^^string",
        "colour^^string",
        "size^^string"
    ]);
    let values = sorted(&ds, raw::LITERAL_VALUE);
    for v in [
        "red^^string",
        "blue^^string",
        "L^^string",
        "2^^integer",
        "3^^integer",
    ] {
        assert!(
            values.contains(&v.to_owned()),
            "{v} in {values:?}"
        );
    }
    // Every member is a value of its composite's row and column.
    for q in ds.iter().filter(|q| q.predicate == raw::IS_MEMBER_OF) {
        let of = |s: TermRef<'_>, p: NamedNodeRef<'_>| {
            ds.iter()
                .find(|x| TermRef::from(x.subject) == s && x.predicate == p)
                .map(|x| x.object.to_string())
        };
        for p in [raw::VALUE_OF, raw::FOR_COLUMN] {
            assert_eq!(of(q.subject.into(), p), of(q.object, p));
        }
    }
}
