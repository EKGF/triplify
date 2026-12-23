//! CSV encodings and delimiters are read from the file and recorded; text
//! invalid in its encoding fails the source instead of being replaced.

mod support;

use {
    oxrdf::{Dataset, Literal, NamedNodeRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::path::Path,
    support::vocab::{csvw, raw, rdfs},
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        dialect::{CsvOptions, TextEncoding},
        writer::Output,
    },
};

async fn capture(
    input: &Path,
    options: CsvOptions,
) -> (triplify::Summary, Dataset) {
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input.to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .with_csv_options(options)
    .run()
    .await
    .unwrap();
    let ds = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&support::read(&file).await)
        .collect::<Result<_, _>>()
        .unwrap();
    (summary, ds)
}

fn literals(ds: &Dataset, p: NamedNodeRef<'_>) -> Vec<String> {
    let mut v: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == p)
        .map(|q| {
            match q.object {
                oxrdf::TermRef::Literal(l) => l.value().to_owned(),
                o => panic!("{o}"),
            }
        })
        .collect();
    v.sort();
    v
}

/// `naam;stad;prijs` / `Café;Zürich;3,50` in Windows-1252, as Excel writes it
/// with Dutch or German regional settings.
async fn windows_1252(dir: &Path) {
    support::write(
        dir.join("prijzen.csv"),
        b"naam;stad;prijs\r\nCaf\xE9;Z\xFCrich;3,50\r\n",
    )
    .await;
}

#[tokio::test]
async fn invalid_utf8_fails_the_source_instead_of_being_replaced() {
    let input = tempfile::tempdir().unwrap();
    windows_1252(input.path()).await;
    let (summary, ds) = capture(input.path(), CsvOptions::default()).await;
    assert_eq!(
        (summary.sources, summary.failed),
        (0, 1),
        "the source fails"
    );
    assert!(literals(&ds, raw::LITERAL_VALUE).is_empty());
}

#[tokio::test]
async fn a_semicolon_windows_1252_file_is_read_with_its_encoding() {
    let input = tempfile::tempdir().unwrap();
    windows_1252(input.path()).await;
    let options = CsvOptions {
        encoding:  Some("windows-1252".parse::<TextEncoding>().unwrap()),
        delimiter: None,
    };
    let (summary, ds) = capture(input.path(), options).await;
    assert_eq!(summary.failed, 0);
    assert_eq!(literals(&ds, rdfs::LABEL), [
        "naam", "prijs", "stad"
    ]);
    assert_eq!(literals(&ds, raw::LITERAL_VALUE), [
        "3,50", "Café", "Zürich"
    ]);
    assert_eq!(literals(&ds, csvw::DELIMITER), [";"]);
    assert_eq!(literals(&ds, csvw::ENCODING), ["windows-1252"]);
    assert!(ds.iter().any(|q| {
        q.predicate == csvw::HEADER &&
            q.object == Literal::from(true).as_ref().into()
    }));
}

#[tokio::test]
async fn a_utf16_file_with_a_byte_order_mark_needs_no_options() {
    let input = tempfile::tempdir().unwrap();
    let mut bytes = vec![0xFF, 0xFE];
    for unit in "id\tnaam\n1\tCafé\n".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    support::write(input.path().join("t.tsv"), bytes).await;
    let (summary, ds) = capture(input.path(), CsvOptions::default()).await;
    assert_eq!(summary.failed, 0);
    assert_eq!(literals(&ds, rdfs::LABEL), ["id", "naam"]);
    assert_eq!(literals(&ds, raw::LITERAL_VALUE), ["1", "Café"]);
    assert_eq!(literals(&ds, csvw::ENCODING), ["utf-16le"]);
}
