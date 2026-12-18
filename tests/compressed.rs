//! Compressed CSV, TSV and SQL dump files are captured as stored: their
//! checksum covers the compressed bytes, and their content is decompressed.

use {
    oxrdf::{Dataset, NamedNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    sha2::Digest as _,
    std::{io::Write, path::Path},
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        vocab::{dcat, raw, spdx},
        writer::Output,
    },
};

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    );
    gz.write_all(data).unwrap();
    gz.finish().unwrap()
}

async fn capture(input: &Path) -> (triplify::Summary, Dataset) {
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("raw.nq");
    let summary = Triplify::new(
        vec![input.to_owned()],
        Output::file(file.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    let ds = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&std::fs::read(&file).unwrap())
        .collect::<Result<_, _>>()
        .unwrap();
    (summary, ds)
}

fn objects(ds: &Dataset, p: NamedNodeRef<'_>) -> Vec<String> {
    let mut v: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == p)
        .map(|q| {
            match q.object {
                TermRef::Literal(l) => l.value().to_owned(),
                TermRef::NamedNode(n) => n.as_str().to_owned(),
                o => o.to_string(),
            }
        })
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn gzip_and_zstd_text_sources_are_decompressed_and_checksummed_as_stored()
{
    let input = tempfile::tempdir().unwrap();
    let csv_gz = gzip(b"id,name\n1,Acme\n");
    std::fs::write(input.path().join("customers.csv.gz"), &csv_gz).unwrap();
    std::fs::write(
        input.path().join("orders.tsv.zst"),
        zstd::encode_all(&b"order\tamount\n1001\t250.00\n"[..], 3).unwrap(),
    )
    .unwrap();
    let dump = std::fs::read("tests/fixtures/pg_dump/db.sql").unwrap();
    std::fs::write(input.path().join("db.sql.gz"), gzip(&dump)).unwrap();
    // Formats that need random access are not read compressed.
    std::fs::write(
        input.path().join("book.xlsx.gz"),
        gzip(b"not read"),
    )
    .unwrap();

    let (summary, ds) = capture(input.path()).await;
    assert_eq!((summary.sources, summary.failed), (3, 0));
    let values = objects(&ds, raw::LITERAL_VALUE);
    for v in ["Acme", "1001", "250.00"] {
        assert!(
            values.contains(&v.to_owned()),
            "{v} in {values:?}"
        );
    }
    assert!(
        ds.iter()
            .any(|q| q.object == raw::POSTGRES_DUMP_FILE.into()),
        "the dump is sniffed through gzip"
    );

    let iana = "https://www.iana.org/assignments/media-types/";
    let formats = objects(&ds, dcat::COMPRESS_FORMAT);
    assert_eq!(formats, [
        format!("{iana}application/gzip"),
        format!("{iana}application/gzip"),
        format!("{iana}application/zstd")
    ]);
    assert!(
        objects(&ds, dcat::MEDIA_TYPE).contains(&format!("{iana}text/csv")),
        "the media type is the content's"
    );

    // The checksum is that of the bytes as stored.
    let stored = hex::encode(sha2::Sha256::digest(&csv_gz));
    assert!(objects(&ds, spdx::CHECKSUM_VALUE).contains(&stored));
}
