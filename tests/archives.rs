//! Members of zip and tar archives are captured like local files and
//! described as parts of their archive.

#![cfg(feature = "standalone")]

mod support;

use {
    oxrdf::{Dataset, NamedNodeRef, NamedOrBlankNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    sha2::Digest as _,
    std::{io::Write as _, path::Path},
    triplify::{
        Triplify,
        vocab::{dcat, dcterms, raw, spdx},
        writer::Output,
    },
};

const PEOPLE: &[u8] = b"id,name\n1,Alice\n2,Bob\n";
const CITIES: &[u8] = b"city\tcountry\nUtrecht\tNL\n";
const ORDERS: &[u8] = b"order,amount\n42,9.5\n";

fn sha256(bytes: &[u8]) -> String { hex::encode(sha2::Sha256::digest(bytes)) }

async fn write_zip(path: &Path, members: &[(&str, &[u8])]) {
    let mut file = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in members {
        zip.start_file(*name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    support::write(path, file.into_inner()).await;
}

async fn write_tar_gz(path: &Path, members: &[(&str, &[u8])]) {
    let gz = flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    );
    let mut tar = tar::Builder::new(gz);
    for (name, bytes) in members {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, name, *bytes).unwrap();
    }
    let file = tar.into_inner().unwrap().finish().unwrap();
    support::write(path, file).await;
}

async fn run(dir: &Path, out: &Path) -> triplify::Summary {
    Triplify::new(
        vec![dir.to_owned()],
        Output::file(out.to_owned(), false).unwrap(),
    )
    .run()
    .await
    .unwrap()
}

fn object<'a>(
    ds: &'a Dataset,
    s: NamedOrBlankNodeRef<'a>,
    p: NamedNodeRef<'_>,
) -> Option<TermRef<'a>> {
    ds.iter()
        .find(|q| q.subject == s && q.predicate == p)
        .map(|q| q.object)
}

fn literal(t: Option<TermRef<'_>>) -> String {
    match t {
        Some(TermRef::Literal(l)) => l.value().to_owned(),
        other => panic!("not a literal: {other:?}"),
    }
}

/// The SHA-256 checksum value of `s`.
fn checksum<'a>(ds: &'a Dataset, s: NamedOrBlankNodeRef<'a>) -> String {
    let Some(TermRef::NamedNode(ck)) = object(ds, s, spdx::CHECKSUM) else {
        panic!("no checksum")
    };
    literal(object(ds, ck.into(), spdx::CHECKSUM_VALUE))
}

#[tokio::test]
async fn zip_and_tar_gz_members_are_sources() {
    let input = tempfile::tempdir().unwrap();
    let zip_path = input.path().join("bundle.ZIP");
    write_zip(&zip_path, &[
        ("data/people.csv", PEOPLE),
        ("data/cities.tsv", CITIES),
        ("notes.txt", b"hello"),
        ("__MACOSX/data/._people.csv", b"junk"),
    ])
    .await;
    let tgz_path = input.path().join("orders.tar.gz");
    write_tar_gz(&tgz_path, &[("./orders.csv", ORDERS)]).await;

    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("raw.nq");
    let summary = run(input.path(), &out).await;
    assert_eq!((summary.sources, summary.failed), (3, 0));

    let text = support::read_to_string(&out).await;
    assert!(
        !text.contains("/triplify-"),
        "temporary path leaked"
    );
    assert!(
        !text.contains("/members/"),
        "temporary path leaked"
    );
    let ds = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(text.as_bytes())
        .collect::<Result<Dataset, _>>()
        .unwrap();

    let values: Vec<String> = ds
        .iter()
        .filter(|q| q.predicate == raw::LITERAL_VALUE)
        .map(|q| literal(Some(q.object)))
        .collect();
    for v in ["Alice", "Bob", "Utrecht", "NL", "42", "9.5"] {
        assert!(
            values.iter().any(|x| x == v),
            "{v} missing: {values:?}"
        );
    }

    let archive_sha = async |p: &Path| sha256(&support::read(p).await);
    let members = [
        (
            "people.csv",
            "data/people.csv",
            PEOPLE,
            &zip_path,
            false,
        ),
        (
            "cities.tsv",
            "data/cities.tsv",
            CITIES,
            &zip_path,
            false,
        ),
        (
            "orders.csv",
            "orders.csv",
            ORDERS,
            &tgz_path,
            true,
        ),
    ];
    for (name, title, bytes, archive_path, gz) in members {
        let member = ds
            .iter()
            .find(|q| {
                q.predicate == raw::FILE_NAME &&
                    matches!(q.object, TermRef::Literal(l) if l.value() == name)
            })
            .map(|q| q.subject)
            .unwrap_or_else(|| panic!("{name} not described"));
        assert_eq!(
            literal(object(&ds, member, dcterms::TITLE)),
            title
        );
        assert_eq!(checksum(&ds, member), sha256(bytes), "{name}");
        assert!(object(&ds, member, dcat::DOWNLOAD_URL).is_none());
        assert!(object(&ds, member, raw::GIT_REPOSITORY).is_none());
        let Some(TermRef::NamedNode(archive)) =
            object(&ds, member, dcterms::IS_PART_OF)
        else {
            panic!("{name} is not part of an archive")
        };
        let archive: NamedOrBlankNodeRef<'_> = archive.into();
        assert_eq!(
            checksum(&ds, archive),
            archive_sha(archive_path).await,
            "{name}"
        );
        let package = if gz {
            "application/x-tar"
        } else {
            "application/zip"
        };
        assert_eq!(
            object(&ds, archive, dcat::PACKAGE_FORMAT),
            Some(TermRef::NamedNode(NamedNodeRef::new_unchecked(
                &format!(
                    "https://www.iana.org/assignments/media-types/{package}"
                )
            )))
        );
        assert_eq!(
            object(&ds, archive, dcat::COMPRESS_FORMAT).is_some(),
            gz,
            "{name}"
        );
        let Some(TermRef::NamedNode(url)) =
            object(&ds, archive, dcat::DOWNLOAD_URL)
        else {
            panic!("archive has no download URL")
        };
        let file_name = archive_path.file_name().unwrap().to_str().unwrap();
        assert!(url.as_str().starts_with("file://"), "{url}");
        assert!(url.as_str().ends_with(file_name), "{url}");
    }
}

#[tokio::test]
async fn unsafe_member_path_fails_the_archive() {
    let input = tempfile::tempdir().unwrap();
    write_zip(&input.path().join("evil.zip"), &[
        ("ok.csv", PEOPLE),
        ("../evil.csv", CITIES),
    ])
    .await;
    support::write(input.path().join("plain.csv"), ORDERS).await;
    let out_dir = tempfile::tempdir().unwrap();
    let summary = run(input.path(), &out_dir.path().join("raw.nq")).await;
    assert_eq!((summary.sources, summary.failed), (1, 1));
}

#[tokio::test]
async fn corrupt_archive_fails() {
    let input = tempfile::tempdir().unwrap();
    support::write(input.path().join("broken.zip"), b"not a zip").await;
    support::write(input.path().join("broken.tgz"), b"not gzip").await;
    let out_dir = tempfile::tempdir().unwrap();
    let summary = run(input.path(), &out_dir.path().join("raw.nq")).await;
    assert_eq!((summary.sources, summary.failed), (0, 2));
}
