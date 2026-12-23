//! Local paths are private by default; `--record-paths` records them.

#![cfg(feature = "standalone")]

mod support;

use {
    std::path::PathBuf,
    support::{
        cli::{FORMATS, Run, private_texts},
        vocab::{dcat, dcterms, prov, raw, spdx},
    },
};

/// A CSV file in a directory whose name has a space and non-ASCII text.
async fn input() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("Clïent Ä dir").join("export 1.csv");
    support::write_below(&file, "id,name\n1,Alice\n").await;
    (root, file)
}

#[tokio::test]
async fn by_default_no_local_path_is_written_in_any_format() {
    let (root, file) = input().await;
    let out = tempfile::tempdir().unwrap();
    let private = private_texts(&[root.path(), &file, out.path()]).await;
    for ext in FORMATS {
        let run = Run::new(root.path(), out.path(), ext, &[]).await;
        run.assert_omits(&private);
        assert!(!run.has(prov::AT_LOCATION), "{ext}");
        assert!(!run.has(dcat::DOWNLOAD_URL), "{ext}");
        // What the file is stays.
        let source = run.subject_with(raw::FILE_NAME).unwrap();
        assert_eq!(
            run.text_of(source, raw::FILE_NAME),
            Some("export 1.csv")
        );
        assert_eq!(
            run.text_of(source, dcterms::TITLE),
            Some("export 1.csv")
        );
        assert_eq!(run.text_of(source, dcat::BYTE_SIZE), Some("16"));
        assert!(run.object(source, dcat::MEDIA_TYPE).is_some());
        assert!(run.object(source, spdx::CHECKSUM).is_some());
    }
}

/// Paths are compared as their bytes, which only Unix exposes.
#[cfg(unix)]
mod recorded {
    use {
        super::{input, support},
        sha2::{Digest as _, Sha256},
        std::path::Path,
        support::{
            cli::{FORMATS, Run, private_texts},
            vocab::{dcat, prov, raw, rdf, spdx},
        },
    };

    fn sha256_hex(bytes: &[u8]) -> String { hex::encode(Sha256::digest(bytes)) }

    fn path_bytes(path: &Path) -> &[u8] {
        use std::os::unix::ffi::OsStrExt as _;
        path.as_os_str().as_bytes()
    }

    /// The path checksum on a `prov:Location`.
    fn path_checksum<'a>(run: &'a Run, location: &'a str) -> &'a str {
        let location = oxrdf::NamedNodeRef::new(location).unwrap();
        assert_eq!(
            run.iri_of(location, rdf::TYPE),
            Some(prov::LOCATION.as_str())
        );
        let Some(oxrdf::TermRef::NamedNode(ck)) =
            run.object(location, spdx::CHECKSUM)
        else {
            panic!("{location} has no checksum")
        };
        assert_eq!(
            run.iri_of(ck, spdx::ALGORITHM),
            Some(spdx::SHA256.as_str())
        );
        run.text_of(ck, spdx::CHECKSUM_VALUE).unwrap()
    }

    #[tokio::test]
    async fn full_records_the_canonical_path_and_its_hash() {
        let (root, file) = input().await;
        let canonical = async_fs_io::canonicalize(&file).await.unwrap();
        let out = tempfile::tempdir().unwrap();
        for (ext, args) in FORMATS.into_iter().flat_map(|ext| {
            [(ext, "--record-paths"), (ext, "--record-paths=full")]
        }) {
            let run = Run::new(root.path(), out.path(), ext, &[args]).await;
            let source = run.subject_with(raw::FILE_NAME).unwrap();
            let location = run.iri_of(source, prov::AT_LOCATION).unwrap();
            let url = url::Url::from_file_path(&canonical).unwrap();
            assert_eq!(location, url.as_str(), "{ext} {args}");
            assert!(
                location.contains("Cl%C3%AFent%20%C3%84%20dir"),
                "{location}"
            );
            assert_eq!(
                path_checksum(&run, location),
                sha256_hex(path_bytes(&canonical))
            );
            assert!(run.object(source, dcat::DOWNLOAD_URL).is_none());
            // The output file is recorded the same way.
            let written = async_fs_io::canonicalize(&run.out).await.unwrap();
            let written = url::Url::from_file_path(written).unwrap();
            assert!(
                run.text.contains(written.as_str()),
                "{ext}: no output path"
            );
        }
    }

    #[tokio::test]
    async fn hash_records_only_the_hash_of_the_path() {
        let (root, file) = input().await;
        let canonical = async_fs_io::canonicalize(&file).await.unwrap();
        let out = tempfile::tempdir().unwrap();
        let private = private_texts(&[root.path(), &file, out.path()]).await;
        for ext in FORMATS {
            let run = Run::new(root.path(), out.path(), ext, &[
                "--record-paths=hash",
            ])
            .await;
            run.assert_omits(&private);
            let source = run.subject_with(raw::FILE_NAME).unwrap();
            let location = run.iri_of(source, prov::AT_LOCATION).unwrap();
            assert!(location.starts_with("urn:uuid:"), "{location}");
            assert_eq!(
                path_checksum(&run, location),
                sha256_hex(path_bytes(&canonical))
            );
        }
    }

    #[tokio::test]
    async fn a_symlink_is_recorded_as_the_file_it_points_to() {
        let (root, file) = input().await;
        let links = tempfile::tempdir().unwrap();
        let link = links.path().join("link.csv");
        // async-fs-io makes no links; `ln` does.
        let ln = std::process::Command::new("ln")
            .arg("-s")
            .arg(&file)
            .arg(&link)
            .status()
            .unwrap();
        assert!(ln.success());
        let canonical = async_fs_io::canonicalize(&file).await.unwrap();
        let out = tempfile::tempdir().unwrap();
        let private =
            private_texts(&[root.path(), links.path(), &link, out.path()])
                .await;
        let run = Run::new(&link, out.path(), "nq", &[]).await;
        run.assert_omits(&private);
        let run = Run::new(&link, out.path(), "nq", &["--record-paths"]).await;
        let source = run.subject_with(raw::FILE_NAME).unwrap();
        let url = url::Url::from_file_path(&canonical).unwrap();
        assert_eq!(
            run.iri_of(source, prov::AT_LOCATION),
            Some(url.as_str())
        );
    }
}

#[tokio::test]
async fn an_unknown_mode_is_refused() {
    let (root, _file) = input().await;
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_triplify"))
        .arg(root.path())
        .arg("--record-paths=everything")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success());
}
