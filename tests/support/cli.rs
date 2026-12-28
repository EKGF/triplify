//! Run the `triplify` command and look at what it wrote about its inputs.

use {
    oxrdf::{Dataset, NamedNodeRef, NamedOrBlankNodeRef, TermRef},
    oxrdfio::{RdfFormat, RdfParser},
    std::{
        path::{Path, PathBuf},
        process::Command,
    },
};

/// The output formats `-o` selects by extension.
pub const FORMATS: [&str; 6] = ["nq", "nt", "trig", "n3", "rdf", "jsonld"];

/// The output of one run, as text and as a dataset.
pub struct Run {
    pub text: String,
    pub data: Dataset,
    pub out:  PathBuf,
}

impl Run {
    /// Triplify `input` to `out_dir/raw.<ext>` with `args`; the run must
    /// succeed.
    pub async fn new(
        input: &Path,
        out_dir: &Path,
        ext: &str,
        args: &[&str],
    ) -> Self {
        let out = out_dir.join(format!("raw.{ext}"));
        let status = Command::new(env!("CARGO_BIN_EXE_triplify"))
            .arg(input)
            .arg("-o")
            .arg(&out)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "triplify {args:?} failed");
        let text = super::read_to_string(&out).await;
        let format = RdfFormat::from_extension(ext).unwrap();
        let data = RdfParser::from_format(format)
            .for_slice(text.as_bytes())
            .collect::<Result<Dataset, _>>()
            .unwrap();
        Self { text, data, out }
    }

    /// The one object of `p` on `s`, if any.
    pub fn object<'a>(
        &'a self,
        s: impl Into<NamedOrBlankNodeRef<'a>>,
        p: NamedNodeRef<'_>,
    ) -> Option<TermRef<'a>> {
        let s = s.into();
        let mut objects = self
            .data
            .iter()
            .filter(|q| q.subject == s && q.predicate == p)
            .map(|q| q.object);
        let first = objects.next();
        assert!(
            objects.next().is_none() || first.is_none(),
            "{s} {p} twice"
        );
        first
    }

    /// The one subject that has `p`, if any.
    pub fn subject_with(
        &self,
        p: NamedNodeRef<'_>,
    ) -> Option<NamedOrBlankNodeRef<'_>> {
        self.data
            .iter()
            .find(|q| q.predicate == p)
            .map(|q| q.subject)
    }

    /// The text of a literal object.
    pub fn text_of<'a>(
        &'a self,
        s: impl Into<NamedOrBlankNodeRef<'a>>,
        p: NamedNodeRef<'_>,
    ) -> Option<&'a str> {
        match self.object(s, p)? {
            TermRef::Literal(l) => Some(l.value()),
            other => panic!("{other} is not a literal"),
        }
    }

    /// The IRI of an IRI object.
    pub fn iri_of<'a>(
        &'a self,
        s: impl Into<NamedOrBlankNodeRef<'a>>,
        p: NamedNodeRef<'_>,
    ) -> Option<&'a str> {
        match self.object(s, p)? {
            TermRef::NamedNode(n) => Some(n.as_str()),
            other => panic!("{other} is not an IRI"),
        }
    }

    /// Whether any quad has predicate `p`.
    pub fn has(&self, p: NamedNodeRef<'_>) -> bool {
        self.data.iter().any(|q| q.predicate == p)
    }

    /// Fail if the output names any of `private`.
    pub fn assert_omits(&self, private: &[String]) {
        for text in private {
            assert!(
                !self.text.contains(text.as_str()),
                "output names {text:?}:\n{}",
                self.text
            );
        }
    }
}

/// What the default output must never contain about this machine: the
/// paths given, the working directory, the home directory and the user.
pub async fn private_texts(paths: &[&Path]) -> Vec<String> {
    let mut texts = Vec::new();
    for p in paths {
        texts.push(p.display().to_string());
        if let Ok(canonical) = async_fs_io::canonicalize(p).await {
            texts.push(canonical.display().to_string());
        }
    }
    texts.push(std::env::current_dir().unwrap().display().to_string());
    if let Some(home) = std::env::var_os("HOME") {
        texts.push(PathBuf::from(home).display().to_string());
    }
    for var in ["USER", "USERNAME", "LOGNAME"] {
        if let Ok(user) = std::env::var(var) &&
            user.len() >= 3
        {
            texts.push(format!("/{user}/"));
        }
    }
    texts.push("file:".to_owned());
    texts
}

/// Run `git` in `dir` with a configuration of its own, no hooks and no
/// signing.
pub fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.org",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

/// The commit `HEAD` names in `dir`.
pub fn head(dir: &Path) -> String {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
