use {
    anyhow::Context as _,
    clap::Parser,
    triplify::{
        Triplify,
        canonical::SortMemory,
        checksum::ChecksumMode,
        dialect::{CsvOptions, Delimiter, TextEncoding},
        distribution::{DistributionName, Distributions},
        emit::Header,
        git::{GitMetadataKeys, GitMetadataRule},
        gsp::{BearerToken, GspDelivery, GspGraph, GspTarget},
        iri::ActivityIri,
        location::Location,
        manifest::DigestManifest,
        mapping::{Mapping, Namespace},
        null::NullMarkers,
        path_record::{PathPolicy, PathRecord},
        personal_data::Disclosures,
        profile::{PersonalDataCheck, ProfileMemory, Profiling},
        s3::S3Store,
        writer::{Destination, Output},
    },
};

/// Turn every CSV/TSV/XLSX/XLS/ODS/Parquet/Avro/ORC file under the given paths
/// or S3 prefixes into raw RDF.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    /// Files, directories (walked, honouring .gitignore), S3 objects
    /// (s3://bucket/key) or S3 prefixes (s3://bucket/prefix/).
    #[arg(default_value = ".")]
    paths: Vec<Location>,

    /// Output file or S3 object: .nq, .trig, .jsonld, or with the graphs
    /// merged .nt, .n3 or .rdf, optionally .gz. Defaults to N-Quads on stdout. An http:// or
    /// https:// URL is an RDF store's dataset endpoint: the output is
    /// POSTed to it as N-Quads (Graph Store Protocol) once the run
    /// succeeded. Credentials: user:password@ in the URL, or a bearer token
    /// in TRIPLIFY_GSP_TOKEN.
    #[arg(short, long)]
    output: Option<Destination>,

    /// With a store output: POST N-Triples into this one named graph
    /// (?graph=IRI, graphs merged) instead of N-Quads.
    #[arg(long, value_name = "IRI")]
    gsp_graph: Option<GspGraph>,

    /// With a store output: POST while the run writes (no temporary file).
    /// A failed run then aborts the request, and a store that does not load
    /// a request atomically may keep part of it.
    #[arg(long)]
    gsp_stream: bool,

    /// Emit RDFC-1.0 canonical N-Quads/N-Triples: sorted, without
    /// duplicates. Output that outgrows --canonical-memory is sorted in the
    /// system's temporary directory.
    #[arg(long)]
    canonical: bool,

    /// How much memory --canonical may sort in, at least 16 (default 256).
    #[arg(long, value_name = "MIB", requires = "canonical")]
    canonical_memory: Option<SortMemory>,

    /// Do not profile columns. By default every column gets exact
    /// value/null/distinct counts, its most frequent value, an inferred
    /// datatype with its conforming count, and min/max/mean/std/quartiles.
    #[arg(long, conflicts_with = "profile_memory")]
    no_profile: bool,

    /// The memory all column profiles of the run may share, in MiB.
    /// Defaults to a quarter of the memory this process may use (the cgroup
    /// limit on Linux, physical memory elsewhere). When it is spent, the
    /// columns holding the most drop their distinct counts, most frequent
    /// values or quartiles; the output and a warning name them.
    #[arg(long, value_name = "MIB")]
    profile_memory: Option<ProfileMemory>,

    /// What to do about columns whose values look like e-mail addresses,
    /// bank account numbers (IBAN), payment card numbers or US social
    /// security numbers. `detect` (the default) warns, in the log and in the
    /// output's validation report, without naming a value; `known` states
    /// that the data set contains personal data, and in which of these
    /// columns, instead of warning; `off` does not look. Other personal
    /// data, such as names, is not detected. Part of the column profiles.
    #[arg(long, value_enum, value_name = "MODE")]
    personal_data: Option<PersonalDataCheck>,

    /// CSV/TSV files and worksheets have no header row: the first row is
    /// data and columns get no labels. Parquet, Avro and ORC always use
    /// their schema.
    #[arg(long)]
    no_header: bool,

    /// Replace the built-in null markers (NULL, null, Null, \N, N/A, n/a,
    /// #N/A, #NULL!, NaN) with the lines of this text file, matched
    /// exactly against whole cells. Matching cells, empty or
    /// whitespace-only ones and a format's nulls are captured as no value.
    /// An empty file keeps only empty cells and nulls as no value.
    #[arg(long, value_name = "FILE", conflicts_with = "keep_nulls")]
    null_markers: Option<std::path::PathBuf>,

    /// Capture nulls instead of leaving them out: empty text and null
    /// markers stay text values, and a format's nulls (JSON null, Parquet,
    /// Avro, ORC and SQL nulls) are raw:NullValue.
    #[arg(long)]
    keep_nulls: bool,

    /// The character encoding of CSV/TSV files without a byte-order mark,
    /// such as windows-1252 or latin1 (default utf-8). Text invalid in the
    /// encoding fails the source.
    #[arg(long, value_name = "LABEL")]
    encoding: Option<TextEncoding>,

    /// The delimiter of CSV files: one character, or `tab`. By default it is
    /// read from each file (`,` `;` tab `|`); TSV files are tab-delimited.
    #[arg(long, value_name = "CHAR")]
    delimiter: Option<Delimiter>,

    /// Opt-in mapping file (TOML): mint row IRIs from key columns, strip
    /// configured prefixes from text values (as raw:normalizedValue), and
    /// map selected columns to predicates and linked resources in a
    /// separate mapped graph. Raw capture stays complete. See
    /// https://ekgf.org/triplify/mapping/.
    #[arg(long, value_name = "FILE")]
    mapping: Option<std::path::PathBuf>,

    /// Map every column to a predicate in the mapped graph, not only those a
    /// --mapping file lists, named after its header in lowerCamelCase
    /// (`Data Point Name` becomes dataPointName). A column without a usable
    /// header, or whose name an earlier column has, is named by its
    /// position (column7). Needs --predicate-namespace, or a --mapping file
    /// with a namespace.
    #[arg(long)]
    all_columns: bool,

    /// The namespace of the predicates --all-columns names, ending with /
    /// or #. Defaults to the --mapping file's.
    #[arg(long, value_name = "IRI", requires = "all_columns")]
    predicate_namespace: Option<Namespace>,

    /// The S3 user metadata key that states a git origin property of an
    /// object: gitRepository, gitCommit, gitPath or gitModified (true or
    /// false). Repeatable. By default git-repository, git-commit and
    /// git-path state the first three.
    #[arg(long, value_name = "KEY=PROPERTY")]
    git_metadata: Vec<GitMetadataRule>,

    /// Describe the run as part of this prov:Activity of the caller, instead
    /// of minting one. Its start and end times are left to the caller.
    #[arg(long, value_name = "IRI")]
    activity: Option<ActivityIri>,

    /// Give an input file an IRI of your own instead of the one from its
    /// checksum, as <PATH>=<IRI>: the path of a file among the inputs, or an
    /// s3:// URL as triplify lists it. Repeat for more inputs. The path is
    /// not in the output; --record-paths still decides that.
    #[arg(long = "distribution", value_name = "PATH=IRI")]
    distributions: Vec<DistributionName>,

    /// Skip every source whose content SHA-256 is listed in this manifest
    /// (local file or s3://bucket/key): one lowercase hex SHA-256 per line;
    /// blank lines and lines starting with # are ignored, anything else
    /// fails the run. A partitioned dataset is matched by its dataset
    /// digest. Local files are still read once to fingerprint them; S3
    /// objects with a full-object SHA-256 are skipped without reading.
    #[arg(long, value_name = "MANIFEST")]
    skip_known: Option<Location>,

    /// After a run in which every source succeeded, write the manifest
    /// (local file, replaced atomically, or s3://bucket/key): the
    /// --skip-known digests plus those of every source captured. Give the
    /// same file as --skip-known to keep one growing manifest. A failed run
    /// writes nothing.
    #[arg(long, value_name = "MANIFEST")]
    write_manifest: Option<Location>,

    /// End the output with the SHA-256 of all its preceding bytes, in the
    /// run's provenance graph: a final gzip member for .gz output, final
    /// lines otherwise. Verify with `head -c <checksumByteCount> FILE |
    /// sha256sum`. Defaults to trailer, or to none for a store output,
    /// which cannot have one.
    #[arg(long, value_enum)]
    checksum: Option<ChecksumMode>,

    /// Record where each local file was read and the output written. By
    /// default no local path is: output gets shared, and paths name users,
    /// clients and folders. `full` (the default with the bare flag) adds
    /// the path as a file: IRI and its SHA-256; `hash` only the SHA-256 of
    /// the path, which anyone can match against a path they guess.
    #[arg(
        long,
        value_name = "MODE",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "full"
    )]
    record_paths: Option<PathRecord>,

    #[command(flatten)]
    verbose: clap_verbosity_flag::Verbosity<clap_verbosity_flag::WarnLevel>,
}

impl Cli {
    /// Whether and within which budget to profile columns.
    fn profiling(&self) -> Profiling {
        match (self.no_profile, self.profile_memory) {
            (true, _) => Profiling::Off,
            (false, Some(memory)) => Profiling::Within(memory),
            (false, None) => Profiling::Detected,
        }
    }

    /// What to do about columns that look like personal data.
    fn personal_data(&self) -> anyhow::Result<PersonalDataCheck> {
        anyhow::ensure!(
            !(self.no_profile &&
                self.personal_data == Some(PersonalDataCheck::Detect)),
            "--personal-data detect needs the column profiles that \
             --no-profile turns off"
        );
        Ok(self.personal_data.unwrap_or_default())
    }

    /// The mapping `--mapping` and `--all-columns` describe.
    async fn mapping(&self) -> anyhow::Result<Option<Mapping>> {
        let file = match &self.mapping {
            Some(path) => Some(Mapping::from_file(path).await?),
            None => None,
        };
        if !self.all_columns {
            return Ok(file);
        }
        let ns = self.predicate_namespace.clone();
        Ok(Some(match (file, ns) {
            (None, Some(ns)) => Mapping::all_columns(ns),
            (Some(file), ns) => {
                file.with_all_columns(ns).context(
                    "--all-columns: give --predicate-namespace <IRI>",
                )?
            },
            (None, None) => {
                anyhow::bail!(
                    "--all-columns needs --predicate-namespace <IRI>, or a \
                     --mapping file with a namespace"
                )
            },
        }))
    }

    /// The output `-o` and the store options describe.
    fn output(&self) -> anyhow::Result<Output> {
        let store_options = self.gsp_graph.is_some() || self.gsp_stream;
        let output = match &self.output {
            Some(Destination::Store(endpoint)) => {
                let delivery = if self.gsp_stream {
                    GspDelivery::Streamed
                } else {
                    GspDelivery::Buffered
                };
                let target = GspTarget::new(
                    endpoint.clone(),
                    self.gsp_graph.clone(),
                    delivery,
                    BearerToken::from_env()?,
                )?;
                Output::to_store(target, self.canonical)
            },
            Some(Destination::Location(location)) => {
                anyhow::ensure!(
                    !store_options,
                    "--gsp-graph and --gsp-stream need an http(s):// store \
                     output"
                );
                Output::to(location.clone(), self.canonical)?
            },
            None => {
                anyhow::ensure!(
                    !store_options,
                    "--gsp-graph and --gsp-stream need an http(s):// store \
                     output"
                );
                Output::stdout(self.canonical)
            },
        };
        output
            .with_sort_memory(self.canonical_memory.unwrap_or_default())
            .with_requested_checksum(self.checksum)
    }
}

/// A signal asked the process to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
enum Interrupted {
    #[error("interrupted; the output is incomplete")]
    Interrupt,
    #[cfg(unix)]
    #[error("terminated; the output is incomplete")]
    Terminate,
}

impl Interrupted {
    /// Wait for a signal; resolves to it, or to why it cannot be awaited.
    async fn received() -> anyhow::Error {
        match Self::signal().await {
            Ok(signal) => signal.into(),
            Err(e) => anyhow::Error::new(e).context("cannot await signals"),
        }
    }

    #[cfg(unix)]
    async fn signal() -> std::io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            interrupt = tokio::signal::ctrl_c() => {
                interrupt.map(|()| Self::Interrupt)
            },
            _ = terminate.recv() => Ok(Self::Terminate),
        }
    }

    #[cfg(not(unix))]
    async fn signal() -> std::io::Result<Self> {
        tokio::signal::ctrl_c().await.map(|()| Self::Interrupt)
    }

    /// The exit code a shell reports for a process this signal ended.
    fn exit_code(self) -> i32 {
        match self {
            Self::Interrupt => 130,
            #[cfg(unix)]
            Self::Terminate => 143,
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut cli = Cli::parse();
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if cli.canonical {
        cli.canonical_memory.unwrap_or_default().limit_allocator();
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| {
                    tracing_subscriber::EnvFilter::new(
                        cli.verbose
                            .tracing_level()
                            .map_or("off", |l| l.as_str()),
                    )
                }),
        )
        .without_time()
        .with_target(false)
        .init();
    let output = cli.output()?;
    let nulls = match (&cli.null_markers, cli.keep_nulls) {
        (_, true) => NullMarkers::keep_all(),
        (Some(path), false) => NullMarkers::from_file(path).await?,
        (None, false) => NullMarkers::default(),
    };
    let mapping = cli.mapping().await?;
    let known = match &cli.skip_known {
        Some(location) => {
            DigestManifest::load(location, &S3Store::default()).await?
        },
        None => DigestManifest::default(),
    };
    let distributions =
        Distributions::resolve(std::mem::take(&mut cli.distributions)).await?;
    let profiling = cli.profiling();
    let personal_data = cli.personal_data()?;
    let outcome = Triplify::new(cli.paths, output)
        .with_known(known)
        .with_manifest_output(cli.write_manifest)
        .with_profile(profiling)
        .with_personal_data(personal_data)
        .with_mapping(mapping)
        .with_activity(cli.activity)
        .with_distributions(distributions)
        .with_path_policy(PathPolicy::new(
            cli.record_paths,
            Disclosures::default(),
        ))
        .with_git_metadata(GitMetadataKeys::from_iter(cli.git_metadata))
        .with_null_markers(nulls)
        .with_csv_options(CsvOptions {
            encoding:  cli.encoding,
            delimiter: cli.delimiter,
        })
        .with_header(
            if cli.no_header {
                Header::Absent
            } else {
                Header::FirstRow
            },
        )
        .run_until(Interrupted::received())
        .await;
    // Everything is cleaned up by now; exit without waiting for readers
    // that cannot be interrupted.
    if let Err(e) = &outcome &&
        let Some(signal) = e.downcast_ref::<Interrupted>()
    {
        eprintln!("Error: {e}");
        std::process::exit(signal.exit_code());
    }
    let summary = outcome?;
    tracing::info!(?summary, "done");
    anyhow::ensure!(
        summary.failed == 0,
        "{} source(s) failed",
        summary.failed
    );
    Ok(())
}
