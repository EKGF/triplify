//! `--canonical` against oxrdf's RDFC-1.0 implementation, for every input
//! format, N-Quads and N-Triples, plain and gzipped.

#![cfg(feature = "standalone")]

use {
    arrow_array::{ArrayRef, Int64Array, RecordBatch, StringArray},
    oxrdf::{
        Dataset,
        GraphNameRef,
        NamedOrBlankNodeRef,
        Quad,
        TermRef,
        graph::{CanonicalizationAlgorithm, CanonicalizationHashAlgorithm},
    },
    oxrdfio::{RdfFormat, RdfParser},
    sha2::Digest as _,
    std::{
        io::{Read as _, Write as _},
        path::Path,
        sync::Arc,
    },
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        mapping::Mapping,
        vocab::raw,
        writer::{Cancelled, Output},
    },
};

const CSV: &str = "id,name,note\n1,Alice,\"a \"\"quoted\"\"\tcell\nof two \
                   lines\\\"\n2,Zoë \
                   中文,\u{1}\u{7f}\u{85}\u{fffe}\u{ffff}\n2,Zoë 中文,same\n";

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    );
    gz.write_all(data).unwrap();
    gz.finish().unwrap()
}

fn workbook(path: &Path) {
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet().set_name("Calc").unwrap();
    for (c, h) in ["qty", "price", "total"].iter().enumerate() {
        ws.write_string(0, c as u16, *h).unwrap();
    }
    for r in 1..=3u32 {
        ws.write_number(r, 0, f64::from(r)).unwrap();
        ws.write_boolean(r, 1, r == 2).unwrap();
        ws.write_formula(r, 2, format!("=A{0}*2", r + 1).as_str())
            .unwrap();
    }
    wb.save(path).unwrap();
}

fn parquet_file(path: &Path) {
    let columns: Vec<(&str, ArrayRef)> = vec![
        ("id", Arc::new(Int64Array::from(vec![1, 2, 3]))),
        (
            "name",
            Arc::new(StringArray::from(vec![
                Some("a\nb"),
                None,
                Some("c"),
            ])),
        ),
    ];
    let batch = RecordBatch::try_from_iter(columns).unwrap();
    let file = std::fs::File::create(path).unwrap();
    let mut writer =
        parquet::arrow::ArrowWriter::try_new(file, batch.schema(), None)
            .unwrap();
    writer.write(&batch).unwrap();
    writer.close().unwrap();
}

/// One source of every format.
fn sources(dir: &Path) {
    let write = |name: &str, data: &[u8]| {
        std::fs::write(dir.join(name), data).unwrap();
    };
    let fixture = |name: &str| {
        std::fs::read(Path::new("tests/fixtures").join(name)).unwrap()
    };
    write("people.csv", CSV.as_bytes());
    write("cities.tsv", b"city\tcountry\nUtrecht\tNL\n");
    write("zipped.csv.gz", &gzip(b"id,name\n1,Acme\n"));
    write(
        "events.json",
        br#"[{"a": 1, "b": [1, 2.5, "x"], "c": {"d": null, "e": true}}]"#,
    );
    write(
        "events.jsonl",
        b"{\"a\": \"\\u0000\\n\"}\n{\"a\": -0.0}\n",
    );
    write(
        "orders.xml",
        b"<orders><order id=\"1\"><item sku=\"x\">a &amp; b</item></order>\
          <order id=\"2\"/></orders>",
    );
    write("orders.avro", &fixture("arrow/orders.avro"));
    write("orders.orc", &fixture("arrow/orders.orc"));
    write("pg.sql", &fixture("pg_dump/db.sql"));
    for tool in ["mysql", "mariadb", "complete_insert"] {
        let dumps = Path::new("tests/fixtures/mysql_dump").join(tool);
        for entry in std::fs::read_dir(dumps).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            write(
                &format!("{tool}-{name}"),
                &std::fs::read(&path).unwrap(),
            );
        }
    }
    workbook(&dir.join("calc.xlsx"));
    parquet_file(&dir.join("table.parquet"));
    let file = std::fs::File::create(dir.join("members.zip")).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    zip.start_file("in.csv", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"k,v\nkey,value\n").unwrap();
    zip.finish().unwrap();
}

/// The classes of the sources [`sources`] writes.
fn assert_every_format(text: &str) {
    for class in [
        raw::CSV_FILE,
        raw::TSV_FILE,
        raw::XLSX_FILE,
        raw::PARQUET_FILE,
        raw::AVRO_FILE,
        raw::ORC_FILE,
        raw::JSON_FILE,
        raw::JSON_LINES_FILE,
        raw::XML_FILE,
        raw::POSTGRES_DUMP_FILE,
        raw::MYSQL_DUMP_FILE,
    ] {
        assert!(text.contains(&format!("{class} ")), "no {class}");
    }
}

async fn capture(input: &Path, output: Output) -> triplify::Summary {
    Triplify::new(vec![input.to_owned()], output)
        .with_profile(true)
        .with_mapping(Some(Mapping::all_columns(
            "https://example.org/ns/".parse().unwrap(),
        )))
        .run()
        .await
        .unwrap()
}

fn is_blank(quad: &Quad) -> bool {
    let quad = quad.as_ref();
    matches!(quad.subject, NamedOrBlankNodeRef::BlankNode(_)) ||
        matches!(quad.object, TermRef::BlankNode(_)) ||
        matches!(quad.graph_name, GraphNameRef::BlankNode(_))
}

/// `text` as oxrdf canonicalizes and writes it.
fn oxrdf_canonical(text: &str, format: RdfFormat) -> String {
    let mut dataset = Dataset::new();
    for quad in RdfParser::from_format(format).for_slice(text.as_bytes()) {
        let quad = quad.unwrap();
        assert!(!is_blank(&quad), "{quad}");
        dataset.insert(&quad);
    }
    dataset.canonicalize(CanonicalizationAlgorithm::Rdfc10 {
        hash_algorithm: CanonicalizationHashAlgorithm::Sha256,
    });
    let mut lines: Vec<String> =
        dataset.iter().map(|q| format!("{q} .\n")).collect();
    lines.sort_unstable();
    lines.concat()
}

fn gunzip(bytes: &[u8]) -> String {
    let mut text = String::new();
    flate2::read::MultiGzDecoder::new(bytes)
        .read_to_string(&mut text)
        .unwrap();
    text
}

#[tokio::test]
async fn equals_oxrdf_for_every_format_and_syntax() {
    let input = tempfile::tempdir().unwrap();
    sources(input.path());
    let out = tempfile::tempdir().unwrap();
    for (name, format) in [
        ("raw.nq", RdfFormat::NQuads),
        ("raw.nt", RdfFormat::NTriples),
        ("raw.nq.gz", RdfFormat::NQuads),
        ("raw.nt.gz", RdfFormat::NTriples),
    ] {
        let file = out.path().join(name);
        let output = Output::file(file.clone(), true)
            .unwrap()
            .with_checksum(ChecksumMode::None);
        let summary = capture(input.path(), output).await;
        assert_eq!(summary.failed, 0, "{name}");
        let bytes = std::fs::read(&file).unwrap();
        let text = if name.ends_with(".gz") {
            gunzip(&bytes)
        } else {
            String::from_utf8(bytes).unwrap()
        };
        assert_every_format(&text);
        assert!(text == oxrdf_canonical(&text, format), "{name}");
    }
}

/// Canonical output holds the quads of streamed output: both describe the
/// same sources, so only their run graphs differ.
#[tokio::test]
async fn equals_oxrdf_on_the_streamed_quads() {
    let input = tempfile::tempdir().unwrap();
    sources(input.path());
    let out = tempfile::tempdir().unwrap();
    let mut texts = Vec::new();
    for canonical in [true, false] {
        let file = out.path().join(format!("{canonical}.nq"));
        let output = Output::file(file.clone(), canonical)
            .unwrap()
            .with_checksum(ChecksumMode::None);
        capture(input.path(), output).await;
        let text = std::fs::read_to_string(&file).unwrap();
        let graph = text
            .lines()
            .find(|l| l.contains("<http://www.w3.org/ns/prov#Activity>"))
            .and_then(|l| l.split(' ').nth(3))
            .unwrap()
            .to_owned();
        let sources: String = text
            .split_inclusive('\n')
            .filter(|l| !l.ends_with(&format!("{graph} .\n")))
            .collect();
        texts.push(sources);
    }
    assert!(texts[0] == oxrdf_canonical(&texts[1], RdfFormat::NQuads));
}

/// The trailer follows the sorted lines and covers exactly those.
#[tokio::test]
async fn the_checksum_trailer_covers_the_canonical_lines() {
    let input = tempfile::tempdir().unwrap();
    std::fs::write(input.path().join("people.csv"), CSV).unwrap();
    let out = tempfile::tempdir().unwrap();
    for name in ["raw.nq", "raw.nt.gz"] {
        let file = out.path().join(name);
        capture(
            input.path(),
            Output::file(file.clone(), true).unwrap(),
        )
        .await;
        let bytes = std::fs::read(&file).unwrap();
        let gzipped = name.ends_with(".gz");
        let text = if gzipped {
            gunzip(&bytes)
        } else {
            String::from_utf8(bytes.clone()).unwrap()
        };
        let trailer: Vec<&str> = text.lines().rev().take(5).collect::<Vec<_>>();
        let literal = |predicate: &str| {
            let line = trailer.iter().find(|l| l.contains(predicate)).unwrap();
            line.split('"').nth(1).unwrap().to_owned()
        };
        let covered: usize = literal("#checksumByteCount>").parse().unwrap();
        assert_eq!(
            literal("#checksumValue>"),
            hex::encode(sha2::Sha256::digest(&bytes[..covered])),
            "{name}"
        );
        let data = if gzipped {
            gunzip(&bytes[..covered])
        } else {
            text[..covered].to_owned()
        };
        assert_eq!(data.lines().count() + 5, text.lines().count());
        let lines: Vec<&str> = data.lines().collect();
        assert!(
            lines.is_sorted_by(|a, b| a < b),
            "sorted, no duplicates"
        );
    }
}

#[tokio::test]
async fn a_stopped_run_returns_its_reason() {
    let input = tempfile::tempdir().unwrap();
    std::fs::write(input.path().join("people.csv"), CSV).unwrap();
    let out = tempfile::tempdir().unwrap();
    let output = Output::file(out.path().join("raw.nq"), true).unwrap();
    let error = Triplify::new(vec![input.path().to_owned()], output)
        .run_until(async { Cancelled.into() })
        .await
        .unwrap_err();
    assert!(error.is::<Cancelled>());
}

/// Interrupting the command while it sorts on disk leaves nothing there.
#[cfg(unix)]
#[test]
fn a_signal_removes_the_spilled_runs() {
    use std::{fmt::Write as _, process::Command, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let mut csv = String::from("a,b,c,d\n");
    for r in 0..60_000 {
        writeln!(csv, "{r},{},{},same", r * 7, r % 13).unwrap();
    }
    let input = dir.path().join("big.csv");
    std::fs::write(&input, csv).unwrap();
    for (signal, code) in [("-INT", 130), ("-TERM", 143)] {
        let scratch = tempfile::tempdir().unwrap();
        let entries = || std::fs::read_dir(scratch.path()).unwrap();
        // A run is a file in the sort's directory in the sorter's directory.
        let spilled = || {
            entries()
                .flatten()
                .filter_map(|e| std::fs::read_dir(e.path()).ok())
                .flatten()
                .flatten()
                .filter_map(|e| std::fs::read_dir(e.path()).ok())
                .flatten()
                .next()
                .is_some()
        };
        let mut run = Command::new(env!("CARGO_BIN_EXE_triplify"))
            .args(["--canonical", "--canonical-memory", "16", "-o"])
            .arg(dir.path().join("out.nq"))
            .arg(&input)
            .env("TMPDIR", scratch.path())
            .spawn()
            .unwrap();
        while !spilled() {
            assert!(
                run.try_wait().unwrap().is_none(),
                "ended before a spill"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let pid = run.id().to_string();
        assert!(
            Command::new("kill")
                .args([signal, &pid])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(run.wait().unwrap().code(), Some(code), "{signal}");
        assert_eq!(entries().count(), 0, "{signal} left files behind");
    }
}
