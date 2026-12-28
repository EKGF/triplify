//! Triplify a small directory and check the raw shape of the output.

#![cfg(feature = "standalone")]

mod support;

use {
    oxrdf::{Dataset, NamedNodeRef, QuadRef},
    oxrdfio::{JsonLdProfileSet, RdfFormat, RdfParser},
    std::{io::Read, path::Path},
    support::vocab::{dcat, prov, raw, rdf, rdfs, spdx, xsd},
    triplify::{
        Triplify,
        checksum::ChecksumMode,
        mapping::Mapping,
        writer::Output,
    },
};

async fn fixtures(dir: &Path) {
    support::write(
        dir.join("people.csv"),
        "\u{feff}id,name,code\n1,Alice,00123\n2,,7,extra\n",
    )
    .await;
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet().set_name("Orders").unwrap();
    ws.write_string(0, 0, "order").unwrap();
    ws.write_string(0, 1, "amount").unwrap();
    ws.write_string(0, 2, "paid").unwrap();
    ws.write_number(1, 0, 42).unwrap();
    ws.write_number(1, 1, 9.5).unwrap();
    ws.write_boolean(1, 2, true).unwrap();
    wb.add_worksheet().set_name("Empty").unwrap();
    let ws = wb.add_worksheet().set_name("Calc").unwrap();
    for (c, h) in ["qty", "price", "total"].iter().enumerate() {
        ws.write_string(0, c as u16, *h).unwrap();
    }
    for r in 1..=3u32 {
        ws.write_number(r, 0, f64::from(r)).unwrap();
        ws.write_number(r, 1, 10.0).unwrap();
        ws.write_formula(r, 2, format!("=A{0}*B{0}", r + 1).as_str())
            .unwrap();
    }
    wb.save(dir.join("orders.xlsx")).unwrap();
    // Excel lock file and an unsupported file are ignored.
    support::write(dir.join("~$orders.xlsx"), b"junk").await;
    support::write(dir.join("notes.txt"), b"hello").await;
}

async fn run(dir: &Path, out: &Path, canonical: bool) -> triplify::Summary {
    Triplify::new(
        vec![dir.to_owned()],
        Output::file(out.to_owned(), canonical).unwrap(),
    )
    .run()
    .await
    .unwrap()
}

fn load(bytes: &[u8], format: RdfFormat) -> Dataset {
    RdfParser::from_format(format)
        .for_slice(bytes)
        .collect::<Result<Dataset, _>>()
        .unwrap()
}

fn count(ds: &Dataset, p: NamedNodeRef<'_>, o: NamedNodeRef<'_>) -> usize {
    ds.iter()
        .filter(|q: &QuadRef<'_>| q.predicate == p && q.object == o.into())
        .count()
}

#[tokio::test]
async fn csv_and_xlsx_to_gzipped_nquads() {
    let input = tempfile::tempdir().unwrap();
    fixtures(input.path()).await;
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("raw.nq.gz");
    let summary = run(input.path(), &out, false).await;
    assert_eq!((summary.sources, summary.failed), (2, 0));

    let mut nq = Vec::new();
    flate2::read::MultiGzDecoder::new(&support::read(&out).await[..])
        .read_to_end(&mut nq)
        .unwrap();
    let ds = load(&nq, RdfFormat::NQuads);
    assert_eq!(ds.len() as u64, summary.quads);

    assert_eq!(count(&ds, rdf::TYPE, raw::CSV_FILE), 1);
    assert_eq!(count(&ds, rdf::TYPE, raw::XLSX_FILE), 1);
    // Two source graphs, and the dataset of both inputs.
    assert_eq!(count(&ds, rdf::TYPE, dcat::DATASET), 3);
    assert_eq!(count(&ds, rdf::TYPE, raw::VIEW), 4);
    // CSV: 3 header columns + 1 ragged; Orders: 3; Calc: 3.
    assert_eq!(count(&ds, rdf::TYPE, raw::COLUMN), 10);
    assert_eq!(count(&ds, rdf::TYPE, raw::ROW), 6);
    // CSV: 1,Alice,00123,2,7,extra ; XLSX: 42,9.5,true
    // CSV 6 + Orders 3 + Calc 9 (formula cells carry their cached result).
    assert_eq!(count(&ds, rdf::TYPE, raw::VALUE), 18);
    assert_eq!(count(&ds, rdf::TYPE, raw::NULL_VALUE), 0);

    let texts = |p: NamedNodeRef<'_>| -> Vec<String> {
        let mut v: Vec<String> = ds
            .iter()
            .filter(|q| q.predicate == p)
            .filter_map(|q| {
                match q.object {
                    oxrdf::TermRef::Literal(l) => Some(l.value().to_owned()),
                    _ => None,
                }
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(texts(raw::FORMULA), ["A2*B2", "A3*B3", "A4*B4"]);
    // 3 cells + 1 column-level rule, all the same relative form.
    assert_eq!(texts(raw::FORMULA_R1C1), ["RC[-2]*RC[-1]"; 4]);

    let literals: Vec<_> = ds
        .iter()
        .filter(|q| q.predicate == raw::LITERAL_VALUE)
        .filter_map(|q| {
            match q.object {
                oxrdf::TermRef::Literal(l) => {
                    Some((l.value().to_owned(), l.datatype().into_owned()))
                },
                _ => None,
            }
        })
        .collect();
    assert!(
        literals.contains(&("00123".into(), xsd::STRING.into_owned())),
        "no guessing"
    );
    assert!(
        literals.contains(&("1".into(), xsd::STRING.into_owned())),
        "BOM stripped from header only"
    );
    assert!(
        literals.contains(&("42".into(), xsd::DOUBLE.into_owned())),
        "{literals:?}"
    );
    assert!(literals.contains(&("true".into(), xsd::BOOLEAN.into_owned())));
}

#[tokio::test]
async fn canonical_ntriples_is_sorted_and_deterministic() {
    let input = tempfile::tempdir().unwrap();
    fixtures(input.path()).await;
    let out_dir = tempfile::tempdir().unwrap();
    let a = out_dir.path().join("a.nt");
    let b = out_dir.path().join("b.nt");
    run(input.path(), &a, true).await;
    run(input.path(), &b, true).await;
    // Everything except the run (a UUIDv7 event), its output file and the
    // output's checksum must be identical. The checksum trailer follows
    // the canonical data, so it is not part of the sorted lines.
    let strip_run = async |p: &Path| -> Vec<String> {
        let text = support::read_to_string(p).await;
        let subject_of = |suffix: &str| {
            text.lines()
                .find(|l| l.ends_with(suffix))
                .and_then(|l| l.split_whitespace().next())
                .unwrap()
                .to_owned()
        };
        let run = subject_of("<http://www.w3.org/ns/prov#Activity> .");
        let output = subject_of("<http://www.w3.org/ns/dcat#Distribution> .");
        let output = if text.contains(&format!(
            "{output} <http://www.w3.org/ns/prov#wasGeneratedBy> {run}"
        )) {
            output
        } else {
            text.lines()
                .find(|l| l.contains("<http://www.w3.org/ns/dcat#mediaType> <https://www.iana.org/assignments/media-types/application/n-triples>"))
                .and_then(|l| l.split_whitespace().next())
                .unwrap()
                .to_owned()
        };
        let checksum = text
            .lines()
            .find(|l| {
                l.starts_with(&format!(
                    "{output} <http://spdx.org/rdf/terms#checksum> "
                ))
            })
            .and_then(|l| l.split_whitespace().nth(2))
            .unwrap()
            .to_owned();
        // The dataset of all inputs, which the quality metadata is about.
        let inputs = text
            .lines()
            .find(|l| {
                l.contains("<http://www.w3.org/ns/dqv#hasQualityMetadata>")
            })
            .and_then(|l| l.split_whitespace().next())
            .unwrap()
            .to_owned();
        // The run's graph, the quality metadata.
        let graph = text
            .lines()
            .find(|l| l.contains("<http://www.w3.org/ns/dqv#QualityMetadata>"))
            .and_then(|l| l.split_whitespace().next())
            .unwrap()
            .to_owned();
        text.lines()
            .filter(|l| {
                ![&run, &output, &checksum, &inputs, &graph]
                    .iter()
                    .any(|id| l.contains(id.as_str()))
            })
            .map(str::to_owned)
            .collect()
    };
    let (la, lb) = (strip_run(&a).await, strip_run(&b).await);
    assert!(!la.is_empty());
    assert!(
        la.windows(2).all(|w| w[0] < w[1]),
        "sorted and unique"
    );
    assert_eq!(la, lb, "same input, same canonical source graphs");
}

#[tokio::test]
async fn profile_states_inferred_datatypes_on_columns() {
    let input = tempfile::tempdir().unwrap();
    let mut csv = String::from("when,amount,code\n");
    for d in 1..=20 {
        csv.push_str(&format!("2026-03-{d:02},{d}.5,00{d}\n"));
    }
    csv.push_str("unknown,,X\n");
    support::write(input.path().join("ledger.csv"), csv).await;
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("p.nq");
    Triplify::new(
        vec![input.path().to_owned()],
        Output::file(out.clone(), false).unwrap(),
    )
    .run()
    .await
    .unwrap();
    let ds = load(&support::read(&out).await, RdfFormat::NQuads);
    // `when`: 20 of 21 are dates (95.2%); `amount`: 20 decimals; `code`:
    // leading zeros are identifiers, so no datatype.
    assert_eq!(count(&ds, raw::INFERRED_DATATYPE, xsd::DATE), 1);
    assert_eq!(
        count(&ds, raw::INFERRED_DATATYPE, xsd::DECIMAL),
        1
    );
    assert_eq!(
        ds.iter()
            .filter(|q| q.predicate == raw::INFERRED_DATATYPE)
            .count(),
        2
    );
    let values = |p: NamedNodeRef<'_>| -> Vec<String> {
        let mut v: Vec<String> = ds
            .iter()
            .filter(|q| q.predicate == p)
            .filter_map(|q| {
                match q.object {
                    oxrdf::TermRef::Literal(l) => Some(l.value().to_owned()),
                    _ => None,
                }
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(values(raw::CONFORMING_COUNT), ["20", "20"]);
    assert_eq!(values(raw::COUNT), ["20", "21", "21"]);
    // `amount`'s empty cell in the last row is not captured, but its
    // profile still counts it as a null.
    assert_eq!(values(raw::NULL_COUNT), ["0", "0", "1"]);
    // Values keep their source literals: still plain strings.
    assert!(ds.iter().all(|q| q.predicate != raw::LITERAL_VALUE
        || matches!(q.object, oxrdf::TermRef::Literal(l) if l.datatype() == xsd::STRING)));
}

#[tokio::test]
async fn no_header_makes_the_first_row_data() {
    use triplify::emit::Header;
    let input = tempfile::tempdir().unwrap();
    support::write(input.path().join("plain.csv"), "1,Alice\n2,Bob\n").await;
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.write_number(0, 0, 10).unwrap();
    ws.write_number(1, 0, 20).unwrap();
    wb.save(input.path().join("plain.xlsx")).unwrap();

    let run = |header: Header| {
        let dir = input.path().to_owned();
        async move {
            let out_dir = tempfile::tempdir().unwrap();
            let out = out_dir.path().join("o.nq");
            Triplify::new(
                vec![dir],
                Output::file(out.clone(), false).unwrap(),
            )
            .with_header(header)
            .run()
            .await
            .unwrap();
            load(&support::read(&out).await, RdfFormat::NQuads)
        }
    };
    let absent = run(Header::Absent).await;
    // CSV: 2 rows × 2 values; XLSX: 2 rows × 1 value.
    assert_eq!(count(&absent, rdf::TYPE, raw::ROW), 4);
    assert_eq!(count(&absent, rdf::TYPE, raw::VALUE), 6);
    assert_eq!(
        absent.iter().filter(|q| q.predicate == rdfs::LABEL).count(),
        1,
        "only the worksheet's own name; columns have no labels"
    );
    let numbers: Vec<String> = {
        let mut v: Vec<String> = absent
            .iter()
            .filter(|q| q.predicate == raw::VIEW_ROW_NUMBER)
            .map(|q| q.object.to_string())
            .collect();
        v.sort();
        v
    };
    assert!(
        numbers[0].starts_with("\"0\""),
        "rows count from 0: {numbers:?}"
    );

    let first_row = run(Header::FirstRow).await;
    assert_eq!(count(&first_row, rdf::TYPE, raw::ROW), 2);
    assert_eq!(count(&first_row, rdf::TYPE, raw::VALUE), 3);
}

/// The value of `raw:checksumByteCount` and `spdx:checksumValue` in the
/// output's trailer.
fn trailer(ds: &Dataset) -> (usize, String) {
    let literal = |t: oxrdf::TermRef<'_>| {
        match t {
            oxrdf::TermRef::Literal(l) => l.value().to_owned(),
            other => panic!("{other} is not a literal"),
        }
    };
    let covered = ds
        .iter()
        .find(|q| q.predicate == raw::CHECKSUM_BYTE_COUNT)
        .expect("a checksum with a byte count");
    let hash = ds
        .iter()
        .find(|q| {
            q.subject == covered.subject && q.predicate == spdx::CHECKSUM_VALUE
        })
        .expect("the same checksum's value");
    (
        literal(covered.object).parse().unwrap(),
        literal(hash.object),
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(bytes))
}

#[tokio::test]
async fn gzip_trailer_member_checksums_the_data_member() {
    let input = tempfile::tempdir().unwrap();
    fixtures(input.path()).await;
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("raw.nq.gz");
    run(input.path(), &out, false).await;
    let file = support::read(&out).await;

    let mut first = Vec::new();
    flate2::read::GzDecoder::new(&file[..])
        .read_to_end(&mut first)
        .unwrap();
    let mut all = Vec::new();
    flate2::read::MultiGzDecoder::new(&file[..])
        .read_to_end(&mut all)
        .unwrap();
    assert!(
        all.len() > first.len(),
        "a second gzip member follows the data"
    );

    let (covered, hash) = trailer(&load(&all, RdfFormat::NQuads));
    assert!(covered < file.len());
    assert_eq!(
        sha256_hex(&file[..covered]),
        hash,
        "head -c N | sha256sum"
    );
    // The covered bytes are exactly the first member: the data alone.
    let mut data = Vec::new();
    flate2::read::MultiGzDecoder::new(&file[..covered])
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, first);
}

#[tokio::test]
async fn plain_trailer_checksums_the_preceding_lines_and_none_omits_it() {
    let input = tempfile::tempdir().unwrap();
    fixtures(input.path()).await;
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("raw.trig");
    run(input.path(), &out, false).await;
    let file = support::read(&out).await;
    let ds = load(&file, RdfFormat::TriG);
    let (covered, hash) = trailer(&ds);
    assert_eq!(sha256_hex(&file[..covered]), hash);
    assert_eq!(
        count(&ds, rdf::TYPE, spdx::CHECKSUM_CLASS),
        3,
        "2 sources + the output"
    );

    let bare = out_dir.path().join("bare.nq");
    Triplify::new(
        vec![input.path().to_owned()],
        Output::file(bare.clone(), false)
            .unwrap()
            .with_checksum(ChecksumMode::None),
    )
    .run()
    .await
    .unwrap();
    let ds = load(&support::read(&bare).await, RdfFormat::NQuads);
    assert!(ds.iter().all(|q| q.predicate != raw::CHECKSUM_BYTE_COUNT));
}

#[tokio::test]
async fn output_is_a_distribution_of_every_dataset() {
    let input = tempfile::tempdir().unwrap();
    fixtures(input.path()).await;
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("raw.nq");
    run(input.path(), &out, false).await;
    let ds = load(&support::read(&out).await, RdfFormat::NQuads);
    // The run generated one distribution: the output, whose local path is
    // not written.
    let output = ds
        .iter()
        .find(|q| {
            q.predicate == prov::WAS_GENERATED_BY &&
                ds.iter().any(|t| {
                    t.subject == q.subject &&
                        t.predicate == rdf::TYPE &&
                        t.object == dcat::DISTRIBUTION.into()
                })
        })
        .map(|q| q.subject.into_owned())
        .expect("the output file is a distribution the run generated");
    assert!(ds.iter().all(|q| {
        q.subject != output.as_ref() || q.predicate != dcat::DOWNLOAD_URL
    }));
    let linked = ds
        .iter()
        .filter(|q| {
            q.predicate == dcat::DISTRIBUTION_P &&
                q.object == output.as_ref().into()
        })
        .count();
    // Every source graph; not the dataset of all inputs.
    assert_eq!(linked, count(&ds, rdf::TYPE, dcat::DATASET) - 1);
}

/// Every quad that does not mention the run or its output, whose IRIs and
/// times differ between runs.
fn captured(ds: &Dataset) -> std::collections::BTreeSet<String> {
    let sources: std::collections::HashSet<_> = ds
        .iter()
        .filter(|q| q.predicate == rdf::TYPE && q.object == raw::VIEW.into())
        .map(|q| q.graph_name.into_owned())
        .collect();
    ds.iter()
        .filter(|q| sources.contains(&q.graph_name.into_owned()))
        .map(|q| q.to_string())
        .collect()
}

#[tokio::test]
async fn trig_holds_the_quads_of_nquads_with_prefixes() {
    let input = tempfile::tempdir().unwrap();
    fixtures(input.path()).await;
    support::write(
        input.path().join("tricky.csv"),
        "name,note\n\"a \"\"b\"\" \\ c\",\"two\nlines\tand \
         \u{7f}\u{85}\u{fffe}é中\"\n",
    )
    .await;
    let out_dir = tempfile::tempdir().unwrap();
    let nq = out_dir.path().join("raw.nq");
    let trig = out_dir.path().join("raw.trig");
    let zipped = out_dir.path().join("raw.trig.gz");
    run(input.path(), &nq, false).await;
    run(input.path(), &trig, false).await;
    run(input.path(), &zipped, false).await;

    let text = support::read(&trig).await;
    let expected = captured(&load(
        &support::read(&nq).await,
        RdfFormat::NQuads,
    ));
    assert!(!expected.is_empty());
    assert_eq!(captured(&load(&text, RdfFormat::TriG)), expected);
    let mut unzipped = Vec::new();
    flate2::read::MultiGzDecoder::new(&support::read(&zipped).await[..])
        .read_to_end(&mut unzipped)
        .unwrap();
    assert_eq!(
        captured(&load(&unzipped, RdfFormat::TriG)),
        expected
    );

    let text = String::from_utf8(text).unwrap();
    assert!(text.starts_with(
        "PREFIX raw: <https://ekgf.org/ontology/raw#>\nPREFIX rdfs: "
    ));
    assert!(text.contains(" a raw:Value ;\n"));
}

/// N3 has no names for graphs, so the statements of all graphs are together.
#[tokio::test]
async fn n3_holds_the_statements_of_all_graphs_with_prefixes() {
    let input = tempfile::tempdir().unwrap();
    fixtures(input.path()).await;
    support::write(
        input.path().join("tricky.csv"),
        "name,note\n\"a \"\"b\"\" \\ c\",\"{ ?x => two\nlines\tand \
         \u{7f}\u{85}\u{fffe}é中\"\n",
    )
    .await;
    let out_dir = tempfile::tempdir().unwrap();
    let path = |name: &str| out_dir.path().join(name);
    for name in ["raw.nq", "raw.nt", "raw.n3", "raw.n3.gz"] {
        run(input.path(), &path(name), false).await;
    }
    let triples = |ds: &Dataset| {
        ds.iter()
            .map(|q| format!("{} {} {}", q.subject, q.predicate, q.object))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let quads = load(
        &support::read(&path("raw.nq")).await,
        RdfFormat::NQuads,
    );
    let sources: std::collections::HashSet<_> = quads
        .iter()
        .filter(|q| q.predicate == rdf::TYPE && q.object == raw::VIEW.into())
        .map(|q| q.graph_name)
        .collect();
    let captured: Dataset = quads
        .iter()
        .filter(|q| sources.contains(&q.graph_name))
        .collect();
    let captured = triples(&captured);
    assert!(!captured.is_empty());
    let lines = load(
        &support::read(&path("raw.nt")).await,
        RdfFormat::NTriples,
    );

    let text = support::read(&path("raw.n3")).await;
    let mut unzipped = Vec::new();
    flate2::read::MultiGzDecoder::new(
        &support::read(&path("raw.n3.gz")).await[..],
    )
    .read_to_end(&mut unzipped)
    .unwrap();
    // A compressed output also states how it is compressed.
    for (text, compressed) in [(&text, 0), (&unzipped, 1)] {
        let read = load(text, RdfFormat::N3);
        assert!(read.iter().all(|q| q.graph_name.is_default_graph()));
        let read = triples(&read);
        assert!(captured.is_subset(&read));
        // The statements about the run differ, but not in number.
        assert_eq!(read.len(), triples(&lines).len() + compressed);
    }
    let (covered, hash) = trailer(&load(&text, RdfFormat::N3));
    assert_eq!(sha256_hex(&text[..covered]), hash);
    let text = String::from_utf8(text).unwrap();
    // Not every N3 reader knows `PREFIX`.
    assert!(text.starts_with(
        "@prefix raw: <https://ekgf.org/ontology/raw#> .\n@prefix rdfs: "
    ));
    assert!(text.contains(" a raw:Value ;\n") && !text.contains("GRAPH"));
}

/// RDF/XML has no named graphs. Both formats have to be closed, whether a
/// trailer follows the data or not.
#[tokio::test]
async fn rdf_xml_and_json_ld_hold_the_quads_of_nquads() {
    let input = tempfile::tempdir().unwrap();
    fixtures(input.path()).await;
    support::write(
        input.path().join("tricky.csv"),
        "name,note\n\"a \"\"b\"\" \\ <c> & ]]>\",\"two\nlines\r\n\tand \
         \u{7f}\u{85}é中\"\n",
    )
    .await;
    let out_dir = tempfile::tempdir().unwrap();
    // The statements of the mapping are in a graph of their own.
    let run = async |name: &str, checksum: ChecksumMode| {
        let out = out_dir.path().join(name);
        let mapping = Mapping::parse(
            "source = \"test\"\nnamespace = \"urn:v#\"\n[[table]]\nid = \
             \"t\"\nfile = \"*.csv\"\n[[table.column]]\ncolumn = \"name\"\n",
        )
        .unwrap();
        Triplify::new(
            vec![input.path().to_owned()],
            Output::file(out.clone(), false)
                .unwrap()
                .with_checksum(checksum),
        )
        .with_mapping(Some(mapping))
        .run()
        .await
        .unwrap();
        let bytes = support::read(&out).await;
        if !name.ends_with(".gz") {
            return bytes;
        }
        let mut unzipped = Vec::new();
        flate2::read::MultiGzDecoder::new(&bytes[..])
            .read_to_end(&mut unzipped)
            .unwrap();
        unzipped
    };
    let quads = load(
        &run("raw.nq", ChecksumMode::Trailer).await,
        RdfFormat::NQuads,
    );
    let named = captured(&quads);
    // The terms of the same statements, without their graph.
    let merged = |ds: &Dataset, of: &std::collections::BTreeSet<String>| {
        ds.iter()
            .filter(|q| of.is_empty() || of.contains(&q.to_string()))
            .map(|q| format!("{} {} {}", q.subject, q.predicate, q.object))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let none = std::collections::BTreeSet::new();
    let mapped = NamedNodeRef::new_unchecked("urn:v#name");
    let json = RdfFormat::JsonLd { profile: JsonLdProfileSet::empty() };
    for checksum in [ChecksumMode::Trailer, ChecksumMode::None] {
        for name in ["raw.jsonld", "raw.jsonld.gz"] {
            let text = run(name, checksum).await;
            let read = load(&text, json);
            assert_eq!(captured(&read), named, "{name}");
            assert!(
                read.iter().any(|q| q.predicate == mapped),
                "{name}"
            );
            assert!(text.starts_with(b"[{") && text.ends_with(b"}]"));
        }
        for name in ["raw.rdf", "raw.rdf.gz"] {
            let text = run(name, checksum).await;
            let read = load(&text, RdfFormat::RdfXml);
            assert!(read.iter().all(|q| q.graph_name.is_default_graph()));
            assert!(
                read.iter().any(|q| q.predicate == mapped),
                "{name}"
            );
            assert!(
                merged(&quads, &named).is_subset(&merged(&read, &none)),
                "{name}"
            );
            let text = String::from_utf8(text).unwrap();
            assert!(text.contains("<raw:Value "), "typed elements");
            assert_eq!(text.matches("</rdf:RDF>").count(), 1);
        }
    }
    for (name, format) in [("raw.jsonld", json), ("raw.rdf", RdfFormat::RdfXml)]
    {
        let text = run(name, ChecksumMode::Trailer).await;
        let (covered, hash) = trailer(&load(&text, format));
        assert_eq!(sha256_hex(&text[..covered]), hash, "{name}");
    }
}

/// The names of RDF/XML itself cannot be property elements. That is known
/// before anything is read.
#[tokio::test]
async fn a_mapping_that_rdf_xml_cannot_write_is_refused_at_once() {
    let out_dir = tempfile::tempdir().unwrap();
    let mapping = Mapping::parse(
        "source = \"test\"\n\
         namespace = \"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"\n\
         [[table]]\nid = \"t\"\nfile = \"*.csv\"\n\
         [[table.column]]\ncolumn = \"name\"\npredicate = \"li\"\n",
    )
    .unwrap();
    let out = out_dir.path().join("raw.rdf");
    let error = Triplify::new(
        vec![out_dir.path().join("no such input")],
        Output::file(out.clone(), false).unwrap(),
    )
    .with_mapping(Some(mapping))
    .run()
    .await
    .unwrap_err();
    let error = format!("{error:#}");
    assert!(
        error.contains("22-rdf-syntax-ns#li") && error.contains(".nq"),
        "{error}"
    );
    assert!(!out.exists());
}
