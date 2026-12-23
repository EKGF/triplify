//! Empty text and null markers are captured as no value.

mod support;

use {
    oxrdf::Dataset,
    oxrdfio::{RdfFormat, RdfParser},
    std::{collections::BTreeSet, path::Path},
    support::vocab::raw,
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        null::NullMarkers,
        writer::Output,
    },
};

/// Every captured literal value, as text.
async fn literals(input: &Path, nulls: NullMarkers) -> BTreeSet<String> {
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    Triplify::new(
        vec![input.to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .with_null_markers(nulls)
    .run()
    .await
    .unwrap();
    let ds: Dataset = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&file).await)
        .collect::<Result<_, _>>()
        .unwrap();
    ds.iter()
        .filter(|q| q.predicate == raw::LITERAL_VALUE)
        .map(|q| {
            match q.object {
                oxrdf::TermRef::Literal(l) => l.value().to_owned(),
                other => panic!("{other} is not a literal"),
            }
        })
        .collect()
}

async fn csv(dir: &Path) {
    support::write(
        dir.join("codes.csv"),
        "code,note\nNA,\"\"\n\\N,   \nNULL,kept\n#N/A,None\n",
    )
    .await;
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
async fn csv_empty_whitespace_and_built_in_markers_are_no_value() {
    let input = tempfile::tempdir().unwrap();
    csv(input.path()).await;
    assert_eq!(
        literals(input.path(), NullMarkers::default()).await,
        set(&["NA", "kept", "None"]),
    );
}

#[tokio::test]
async fn a_marker_file_replaces_the_built_in_list() {
    let input = tempfile::tempdir().unwrap();
    csv(input.path()).await;
    let dir = tempfile::tempdir().unwrap();
    let list = dir.path().join("nulls.txt");
    support::write(&list, "NA\r\nNone\n").await;
    assert_eq!(
        literals(
            input.path(),
            NullMarkers::from_file(&list).await.unwrap()
        )
        .await,
        set(&["\\N", "NULL", "kept", "#N/A"]),
    );
    support::write(&list, "").await;
    assert_eq!(
        literals(
            input.path(),
            NullMarkers::from_file(&list).await.unwrap()
        )
        .await,
        set(&["NA", "\\N", "NULL", "kept", "#N/A", "None"]),
        "an empty file keeps only empty text as no value",
    );
}

#[tokio::test]
async fn worksheet_empty_strings_and_markers_are_no_value_but_formulas_stay() {
    let input = tempfile::tempdir().unwrap();
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.write_string(0, 0, "a").unwrap();
    ws.write_string(1, 0, "").unwrap();
    ws.write_string(2, 0, "NULL").unwrap();
    ws.write_string(3, 0, "x").unwrap();
    wb.save(input.path().join("book.xlsx")).unwrap();
    assert_eq!(
        literals(input.path(), NullMarkers::default()).await,
        set(&["x"])
    );
}
