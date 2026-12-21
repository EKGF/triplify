//! `--skip-known` / `--write-manifest`: a re-run over unchanged sources
//! captures nothing but the run graph.

#![cfg(feature = "standalone")]

mod support;

use {
    oxrdf::Dataset,
    oxrdfio::{RdfFormat, RdfParser},
    std::path::Path,
    triplify::{
        Summary,
        Triplify,
        iri::ContentDigest,
        location::Location,
        manifest::DigestManifest,
        s3::S3Store,
        writer::Output,
    },
};

async fn run(
    dir: &Path,
    out: &Path,
    known: Option<&Path>,
    write: &Path,
) -> anyhow::Result<Summary> {
    let known = match known {
        Some(p) => {
            DigestManifest::load(
                &Location::Local(p.to_owned()),
                &S3Store::default(),
            )
            .await?
        },
        None => DigestManifest::default(),
    };
    Triplify::new(
        vec![dir.to_owned()],
        Output::file(out.to_owned(), false)?,
    )
    .with_known(known)
    .with_manifest_output(Some(Location::Local(write.to_owned())))
    .run()
    .await
}

async fn graphs(out: &Path) -> usize {
    let bytes = support::read(out).await;
    let ds: Dataset = RdfParser::from_format(RdfFormat::NQuads)
        .for_slice(&bytes)
        .map(Result::unwrap)
        .collect();
    let mut names: Vec<String> =
        ds.iter().map(|q| q.graph_name.to_string()).collect();
    names.sort();
    names.dedup();
    names.len()
}

fn sha256(bytes: &[u8]) -> ContentDigest {
    use sha2::Digest as _;
    ContentDigest::new(sha2::Sha256::digest(bytes).into())
}

async fn manifest(path: &Path) -> DigestManifest {
    DigestManifest::load(
        &Location::Local(path.to_owned()),
        &S3Store::default(),
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn second_run_skips_known_and_captures_only_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    async_fs_io::create_dir(&data).await.unwrap();
    support::write(data.join("a.csv"), "x\n1\n").await;
    support::write(data.join("b.csv"), "y\n2\n").await;
    support::write(data.join("c.csv"), "z\n3\n").await;
    let m = tmp.path().join("known.txt");
    let out = tmp.path().join("out.nq");

    let first = run(&data, &out, None, &m).await.unwrap();
    assert_eq!(
        (first.sources, first.known, first.failed),
        (3, 0, 0)
    );
    assert_eq!(manifest(&m).await.len(), 3);

    let second = run(&data, &out, Some(&m), &m).await.unwrap();
    assert_eq!(
        (second.sources, second.known, second.failed),
        (0, 3, 0)
    );
    // Only the run's own provenance graph.
    assert_eq!(graphs(&out).await, 1);
    assert_eq!(manifest(&m).await.len(), 3);

    support::write(data.join("b.csv"), "y\n22\n").await;
    let third = run(&data, &out, Some(&m), &m).await.unwrap();
    assert_eq!(
        (third.sources, third.known, third.failed),
        (1, 2, 0)
    );
    assert_eq!(graphs(&out).await, 2);
    let after = manifest(&m).await;
    assert_eq!(after.len(), 4);
    assert!(after.contains(&sha256(b"y\n22\n")));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_run_records_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    async_fs_io::create_dir(&data).await.unwrap();
    support::write(data.join("good.csv"), "x\n1\n").await;
    support::write(data.join("bad.xlsx"), b"not a workbook").await;
    let m = tmp.path().join("known.txt");
    let out = tmp.path().join("out.nq");

    let s = run(&data, &out, None, &m).await.unwrap();
    assert_eq!((s.sources, s.failed), (1, 1));
    assert!(
        !m.exists(),
        "a failed run must not write the manifest"
    );

    // Once the bad source is gone, the run records only what succeeded.
    async_fs_io::remove_file(data.join("bad.xlsx"))
        .await
        .unwrap();
    let s = run(&data, &out, None, &m).await.unwrap();
    assert_eq!((s.sources, s.failed), (1, 0));
    let recorded = manifest(&m).await;
    assert_eq!(recorded.len(), 1);
    assert!(recorded.contains(&sha256(b"x\n1\n")));
    assert!(!recorded.contains(&sha256(b"not a workbook")));
}

#[tokio::test]
async fn malformed_manifest_fails_with_line_number() {
    let tmp = tempfile::tempdir().unwrap();
    let m = tmp.path().join("known.txt");
    support::write(&m, "# ok\n\nnope\n").await;
    let e = DigestManifest::load(&Location::Local(m), &S3Store::default())
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("line 3"), "{e:#}");
}
