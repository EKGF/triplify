//! Orchestration: walk → one pipeline per source → one writer.
//!
//! The pipeline of a source fingerprints it, reads it and encodes it as text,
//! all in one task. A bounded number of them runs at once, and each waits for
//! the writer when its buffers are full (see [`crate::text`]).

use {
    crate::{
        checksum::TrailerIris,
        dialect::CsvOptions,
        distribution::{DistributionIndex, Distributions},
        emit::{GraphEmitter, Header, SourceEmitter},
        git::GitMetadataKeys,
        iri::{ActivityIri, ContentDigest, RunIri, SourceIris},
        location::Location,
        manifest::DigestManifest,
        mapping::Mapping,
        null::NullMarkers,
        path_record::PathPolicy,
        profile::{
            PersonalDataCheck,
            ProfileBudget,
            Profiling,
            SourceProfiling,
        },
        s3::S3Store,
        scratch::Scratch,
        source::{Input, Source},
        temporal::XsdLexical,
        text::TextSender,
        vocab::{dcat, dpv, dqv, prov, rdf, xsd},
        walk::{Candidate, Walker},
        writer::{Cancelled, Output},
    },
    futures::StreamExt,
    oxrdf::{Literal, NamedNode},
    std::{
        collections::HashSet,
        sync::{
            Arc,
            Mutex,
            atomic::{AtomicU64, Ordering},
        },
    },
    tokio::{runtime::Handle, sync::oneshot},
    tokio_stream::wrappers::ReceiverStream,
    tokio_util::{sync::CancellationToken, task::TaskTracker},
    tracing::{info, warn},
};

/// Outcome of a run.
#[derive(Debug, Default, Clone, Copy)]
pub struct Summary {
    pub sources: u64,
    pub failed:  u64,
    /// Sources with the same content as another source in this run.
    pub skipped: u64,
    /// Sources whose digest the `--skip-known` manifest already lists.
    pub known:   u64,
    pub quads:   u64,
}

#[derive(Debug, Clone)]
pub struct Triplify {
    roots:         Vec<Location>,
    output:        Output,
    store:         Arc<S3Store>,
    concurrency:   usize,
    profile:       Profiling,
    /// The budget [`Self::profile`] resolves to when the run starts.
    budget:        Option<ProfileBudget>,
    personal:      PersonalDataCheck,
    header:        Header,
    nulls:         NullMarkers,
    csv:           CsvOptions,
    mapping:       Option<Mapping>,
    known:         Arc<DigestManifest>,
    manifest:      Option<Location>,
    activity:      Option<ActivityIri>,
    paths:         PathPolicy,
    distributions: Arc<Distributions>,
}

/// The graphs triplified from one source. A run keeps one for every source
/// until it ends, so it holds what names them, not their IRIs.
#[derive(Debug, Clone, Copy)]
struct Produced {
    digest: ContentDigest,
    /// Whether a mapping produced triples for this source.
    mapped: bool,
    /// The `--distribution` that names the source, if one does.
    named:  Option<DistributionIndex>,
}

impl Produced {
    /// Describe the graphs of this source in the run's graph.
    fn describe(
        self,
        out: &mut GraphEmitter,
        activity: &NamedNode,
        output: &NamedNode,
        personal: PersonalDataCheck,
        distributions: &Distributions,
    ) {
        let iris = self.iris(distributions);
        let (source, graph) = (iris.source(), iris.graph());
        out.quad(
            graph.clone(),
            dcat::DISTRIBUTION_P,
            output.clone(),
        );
        out.quad(activity.clone(), prov::USED, source.clone());
        Self::describe_dataset(out, &graph, source, activity);
        // The mapped graph (`--mapping`) is derived from the raw one.
        if self.mapped {
            let mapped = iris.mapped_graph();
            out.quad(
                mapped.clone(),
                dcat::DISTRIBUTION_P,
                output.clone(),
            );
            Self::describe_dataset(out, &mapped, graph.clone(), activity);
            Self::declare_personal(out, mapped, personal);
        }
        Self::declare_personal(out, graph, personal);
    }

    fn iris(self, distributions: &Distributions) -> SourceIris {
        SourceIris::new(self.digest)
            .named(self.named.map(|n| distributions.iri(n).clone()))
    }

    /// State that the dataset contains personal data, if it is known to.
    fn declare_personal(
        out: &mut GraphEmitter,
        graph: NamedNode,
        personal: PersonalDataCheck,
    ) {
        if personal == PersonalDataCheck::Known {
            out.quad(graph, dpv::HAS_PERSONAL_DATA, dpv::PERSONAL_DATA);
        }
    }

    fn describe_dataset(
        out: &mut GraphEmitter,
        graph: &NamedNode,
        derived_from: NamedNode,
        activity: &NamedNode,
    ) {
        out.quad(
            graph.clone(),
            rdf::TYPE,
            dcat::DATASET.into_owned(),
        );
        out.quad(
            graph.clone(),
            prov::WAS_DERIVED_FROM,
            derived_from,
        );
        out.quad(
            graph.clone(),
            prov::WAS_GENERATED_BY,
            activity.clone(),
        );
    }
}

/// What became of the sources of a run.
#[derive(Debug, Default)]
struct Captured {
    /// Does not count the quads yet.
    summary:  Summary,
    produced: Vec<Produced>,
}

impl Captured {
    fn add(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Done(p) => {
                self.summary.sources += 1;
                self.produced.push(p);
            },
            Outcome::Duplicate => self.summary.skipped += 1,
            Outcome::Known => self.summary.known += 1,
            Outcome::Failed => self.summary.failed += 1,
        }
    }
}

/// One unit of work: a walker candidate, or a member of an archive that
/// was already opened and extracted.
enum Task {
    Candidate(Candidate),
    Member(Box<Source>),
}

impl std::fmt::Display for Task {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Candidate(c) => write!(f, "{c}"),
            Self::Member(s) => f.write_str(&s.display()),
        }
    }
}

enum Outcome {
    Done(Produced),
    Duplicate,
    Known,
    Failed,
}

/// Runs the pipelines of a run's sources, each as a task of its own.
struct Pipelines {
    triplify: Arc<Triplify>,
    writer:   TextSender,
    seen:     Arc<Mutex<HashSet<ContentDigest>>>,
    cancel:   CancellationToken,
    tasks:    TaskTracker,
}

impl Pipelines {
    fn new(
        triplify: Arc<Triplify>,
        writer: TextSender,
        cancel: CancellationToken,
        tasks: TaskTracker,
    ) -> Self {
        Self {
            triplify,
            writer,
            seen: Arc::default(),
            cancel,
            tasks,
        }
    }

    /// Run the pipeline of one source to its end.
    async fn run(&self, task: Task) -> Outcome {
        let pipeline = Arc::clone(&self.triplify).triplify(
            task,
            self.writer.clone(),
            Arc::clone(&self.seen),
        );
        let pipeline = self.cancel.clone().run_until_cancelled_owned(pipeline);
        match self.tasks.spawn(pipeline).await {
            Ok(outcome) => outcome.unwrap_or(Outcome::Failed),
            Err(e) => {
                match e.try_into_panic() {
                    Ok(panic) => std::panic::resume_unwind(panic),
                    Err(_) => Outcome::Failed,
                }
            },
        }
    }
}

impl Triplify {
    /// Triplify every source under `roots` (local paths or `s3://` URLs).
    pub fn new(
        roots: impl IntoIterator<Item = impl Into<Location>>,
        output: Output,
    ) -> Self {
        let concurrency =
            std::thread::available_parallelism().map_or(4, |n| n.get());
        Self {
            roots: roots.into_iter().map(Into::into).collect(),
            output,
            store: Arc::new(S3Store::default()),
            concurrency,
            profile: Profiling::default(),
            personal: PersonalDataCheck::default(),
            budget: None,
            header: Header::FirstRow,
            nulls: NullMarkers::default(),
            csv: CsvOptions::default(),
            mapping: None,
            known: Arc::new(DigestManifest::default()),
            manifest: None,
            activity: None,
            paths: PathPolicy::default(),
            distributions: Arc::default(),
        }
    }

    /// Whether CSV/TSV files and worksheets start with a header row.
    /// Parquet column names always come from its schema.
    pub fn with_header(mut self, header: Header) -> Self {
        self.header = header;
        self
    }

    /// Text that means no value (`--null-markers`); empty text always does.
    /// The character encoding and delimiter of CSV/TSV files, when they
    /// are not read from the files themselves.
    pub fn with_csv_options(mut self, csv: CsvOptions) -> Self {
        self.csv = csv;
        self
    }

    pub fn with_null_markers(mut self, nulls: NullMarkers) -> Self {
        self.nulls = nulls;
        self
    }

    /// Key rows, strip prefixes and map columns as a mapping file says
    /// (`--mapping`).
    pub fn with_mapping(mut self, mapping: Option<Mapping>) -> Self {
        self.mapping = mapping;
        self
    }

    /// Skip sources whose content digest is in `known` (`--skip-known`).
    pub fn with_known(mut self, known: DigestManifest) -> Self {
        self.known = Arc::new(known);
        self
    }

    /// After a run in which every source succeeded, write the known digests
    /// plus those of every source captured to this manifest
    /// (`--write-manifest`). A failed run writes nothing.
    pub fn with_manifest_output(mut self, manifest: Option<Location>) -> Self {
        self.manifest = manifest;
        self
    }

    /// Whether, and how, local paths are recorded (`--record-paths`). By
    /// default none is.
    pub fn with_path_policy(mut self, paths: PathPolicy) -> Self {
        self.paths = paths;
        self
    }

    /// Describe the run as part of the caller's `prov:Activity`
    /// (`--activity`) instead of minting one.
    pub fn with_activity(mut self, activity: Option<ActivityIri>) -> Self {
        self.activity = activity;
        self
    }

    /// The S3 user metadata keys that state an object's git origin
    /// (`--git-metadata`).
    pub fn with_git_metadata(mut self, keys: GitMetadataKeys) -> Self {
        self.store = Arc::new(S3Store::default().with_git_metadata(keys));
        self
    }

    /// The user's own IRIs for inputs (`--distribution`).
    pub fn with_distributions(mut self, distributions: Distributions) -> Self {
        self.distributions = Arc::new(distributions);
        self
    }

    /// What to do about columns that look like personal data. By default
    /// the run's quality report warns about them.
    pub fn with_personal_data(mut self, check: PersonalDataCheck) -> Self {
        self.personal = check;
        self
    }

    /// Whether to profile columns, and within which memory budget. By
    /// default columns are profiled within a share of the memory this
    /// process may use ([`crate::profile::ProfileMemory::detect`]).
    pub fn with_profile(mut self, profile: Profiling) -> Self {
        self.profile = profile;
        self
    }

    pub async fn run(self) -> anyhow::Result<Summary> {
        self.run_until(std::future::pending()).await
    }

    /// Like [`Self::run`], but give up with the error `stop` resolves to, if
    /// it does so first. Uploads are aborted and temporary files removed
    /// before this returns. Dropping the future stops the run as well, and
    /// leaves that cleanup to the runtime.
    pub async fn run_until(
        self,
        stop: impl Future<Output = anyhow::Error>,
    ) -> anyhow::Result<Summary> {
        let mut this = self;
        if let Some(memory) = this.profile.budget().await? {
            info!("profiling columns within {memory}");
            this.budget = Some(ProfileBudget::new(memory));
        }
        let scratch = Scratch::create().await?;
        let result = this.run_in(&scratch, stop).await;
        scratch.remove().await;
        result
    }

    async fn run_in(
        self,
        scratch: &Scratch,
        stop: impl Future<Output = anyhow::Error>,
    ) -> anyhow::Result<Summary> {
        tokio::pin!(stop);
        let started = jiff::Timestamp::now();
        let run = match self.activity.clone() {
            Some(activity) => RunIri::within(activity),
            None => RunIri::new(),
        };
        // pipelines -> writer; bounded for backpressure.
        let (texts, rx) =
            TextSender::new(self.output.syntax(), self.concurrency);
        let (verdict, verdict_rx) = oneshot::channel();
        let cancel = CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let output = self.output.clone().run(
            rx,
            Arc::clone(&self.store),
            verdict_rx,
            TrailerIris::new(
                run.output().clone(),
                run.checksum().clone(),
                run.graph().clone(),
            ),
            cancel.clone(),
        );
        // On a thread of its own: a task woken by a pipeline is queued behind
        // it on the same thread, and would not run beside it.
        let runtime = Handle::current();
        let mut writer =
            tokio::task::spawn_blocking(move || runtime.block_on(output));
        let this = Arc::new(self);
        let tasks = TaskTracker::new();
        let pipelines = Pipelines::new(
            Arc::clone(&this),
            texts,
            cancel.clone(),
            tasks.clone(),
        );
        let stopped = async |reason| {
            cancel.cancel();
            tasks.close();
            tasks.wait().await;
            reason
        };
        let captured = tokio::select! {
            biased;
            reason = &mut stop => {
                let reason = stopped(reason).await;
                let _ = (&mut writer).await;
                return Err(reason);
            },
            captured = this.capture(&run, started, pipelines, verdict, scratch)
                => captured,
        };
        let Captured { mut summary, produced } = match captured {
            Ok(captured) => captured,
            Err(error) => {
                cancel.cancel();
                // If the writer failed first, its error is the cause: the
                // producers only noticed that it was gone.
                return Err(match (&mut writer).await? {
                    Err(cause) if !cause.is::<Cancelled>() => cause,
                    _ => error,
                });
            },
        };
        summary.quads = tokio::select! {
            biased;
            reason = &mut stop => {
                let reason = stopped(reason).await;
                let _ = (&mut writer).await;
                return Err(reason);
            },
            written = &mut writer => written??,
        };
        // Record only a run whose output was published: every source
        // succeeded, so nothing listed can be missing from some output.
        if let Some(manifest) = &this.manifest &&
            summary.failed == 0
        {
            let mut digests = DigestManifest::clone(&this.known);
            digests.extend(produced.iter().map(|p| p.digest));
            digests.save(manifest, &this.store).await?;
            info!("wrote {} digest(s) to {manifest}", digests.len());
        }
        Ok(summary)
    }

    /// Run the pipeline of every source, describe the run and give the
    /// verdict.
    async fn capture(
        &self,
        run: &RunIri,
        started: jiff::Timestamp,
        pipelines: Pipelines,
        verdict: oneshot::Sender<bool>,
        scratch: &Scratch,
    ) -> anyhow::Result<Captured> {
        let unlisted = Arc::new(AtomicU64::new(0));
        let candidates =
            ReceiverStream::new(Walker::new(self.roots.clone()).spawn(
                1024,
                Arc::clone(&self.store),
                Arc::clone(&unlisted),
            ));
        let broken = AtomicU64::new(0);
        let mut captured = candidates
            .map(|c| self.expand(c, scratch, &broken))
            .buffer_unordered(self.concurrency)
            .flat_map(futures::stream::iter)
            .map(|t| pipelines.run(t))
            .buffer_unordered(self.concurrency)
            .fold(
                Captured::default(),
                async |mut captured, outcome| {
                    captured.add(outcome);
                    captured
                },
            )
            .await;

        // A root that could not be listed, or an archive that could not be
        // opened, is a failure, like a failed source.
        captured.summary.failed +=
            unlisted.load(Ordering::Relaxed) + broken.load(Ordering::Relaxed);
        // The last sender: the writer ends after this.
        let Pipelines { writer, .. } = pipelines;
        self.distributions.ensure_all_used()?;
        self.describe_run(run, started, &captured.produced, writer)
            .await?;
        // Publish (an S3 output) only if every source succeeded.
        let _ = verdict.send(captured.summary.failed == 0);
        Ok(captured)
    }

    /// Turn an archive into its members; pass anything else through.
    async fn expand(
        &self,
        candidate: Candidate,
        scratch: &Scratch,
        broken: &AtomicU64,
    ) -> Vec<Task> {
        let Candidate::Archive(archive) = candidate else {
            return vec![Task::Candidate(candidate)];
        };
        match archive.open(&self.store, scratch).await {
            Ok(members) => {
                members
                    .into_iter()
                    .map(|m| Task::Member(Box::new(m)))
                    .collect()
            },
            Err(e) => {
                warn!("{e:#}");
                broken.fetch_add(1, Ordering::Relaxed);
                Vec::new()
            },
        }
    }

    async fn triplify(
        self: Arc<Self>,
        candidate: Task,
        writer: TextSender,
        seen: Arc<Mutex<HashSet<ContentDigest>>>,
    ) -> Outcome {
        let path = candidate.to_string();
        match self.triplify_inner(candidate, writer, seen).await {
            Ok(done @ Outcome::Done(_)) => {
                info!("triplified {path}");
                done
            },
            Ok(skipped) => skipped,
            Err(e) => {
                warn!("{path}: {e:#}");
                Outcome::Failed
            },
        }
    }

    async fn triplify_inner(
        &self,
        task: Task,
        writer: TextSender,
        seen: Arc<Mutex<HashSet<ContentDigest>>>,
    ) -> anyhow::Result<Outcome> {
        // S3 objects with a stored full-object SHA-256 are not read here;
        // local files and other S3 objects are read once to fingerprint.
        let source = match task {
            Task::Candidate(c) => Input::open(c, &self.store).await?,
            Task::Member(s) => Input::File(*s),
        };
        if self.known.contains(&source.digest()) {
            info!(
                "{} is listed in the --skip-known manifest ({}), skipping",
                source.display(),
                source.digest()
            );
            return Ok(Outcome::Known);
        }
        let fresh = seen
            .lock()
            .map_err(|_| anyhow::anyhow!("poisoned"))?
            .insert(source.digest());
        if !fresh {
            info!(
                "{} has identical content to a file already triplified, \
                 skipping",
                source.display()
            );
            return Ok(Outcome::Duplicate);
        }
        let named = self
            .distributions
            .find(&source.display(), source.local_path())
            .await;
        let iris = SourceIris::new(source.digest())
            .named(named.map(|n| self.distributions.iri(n).clone()));
        let mut out = GraphEmitter::text(iris.graph(), writer);
        source.describe(&iris, &self.paths, &mut out);
        let mut emitter = SourceEmitter::new(iris.clone(), out)
            .with_profile(self.budget.clone().map(|budget| {
                SourceProfiling::new(budget, source.display())
                    .with_personal_data(
                        self.personal,
                        self.paths.disclosures().suspects().clone(),
                    )
            }))
            .with_header(self.header)
            .with_null_markers(self.nulls.clone());
        if let Some(mapping) = &self.mapping {
            let name = source.file_name().unwrap_or_default();
            emitter = emitter
                .with_mapping(mapping.for_source(&name, source.display()));
        }
        let emitter =
            crate::reader::read(&source, emitter, &self.store, self.csv)
                .await?;
        emitter.finish_mapping()?;
        let mut out = emitter.into_inner();
        out.flush().await?;
        Ok(Outcome::Done(Produced {
            digest: source.digest(),
            mapped: out.used_mapped_graph().is_some(),
            named,
        }))
    }

    /// Link the data that the quality report is about to the run's graph,
    /// its quality metadata: the input if there is one, or else a dataset
    /// of all inputs.
    async fn link_quality(
        &self,
        run: &RunIri,
        produced: &[Produced],
        out: &mut GraphEmitter,
    ) -> anyhow::Result<()> {
        let graph = run.graph().clone();
        let data = match produced {
            [] => return Ok(()),
            [one] => one.iris(&self.distributions).source(),
            many => {
                let inputs = run.inputs();
                out.quad(
                    inputs.clone(),
                    rdf::TYPE,
                    dcat::DATASET.into_owned(),
                );
                for p in many {
                    out.quad(
                        inputs.clone(),
                        dcat::DISTRIBUTION_P,
                        p.iris(&self.distributions).source(),
                    );
                    out.flush_if_full().await?;
                }
                inputs
            },
        };
        out.quad(
            graph.clone(),
            rdf::TYPE,
            dqv::QUALITY_METADATA.into_owned(),
        );
        out.quad(data, dqv::HAS_QUALITY_METADATA, graph);
        Ok(())
    }

    /// PROV/DCAT for the run itself, in its own named graph.
    async fn describe_run(
        &self,
        run: &RunIri,
        started: jiff::Timestamp,
        produced: &[Produced],
        writer: TextSender,
    ) -> anyhow::Result<()> {
        let mut out = GraphEmitter::text(run.graph().clone(), writer);
        let a = run.node().clone();
        let agent = RunIri::agent();
        let time = |t: jiff::Timestamp| {
            Literal::new_typed_literal(t.xsd_lexical(), xsd::DATE_TIME)
        };
        out.quad(a.clone(), rdf::TYPE, prov::ACTIVITY.into_owned());
        // The caller's activity has its own start and end, which are not
        // triplify's: an activity has at most one of each.
        if self.activity.is_none() {
            out.quad(a.clone(), prov::STARTED_AT_TIME, time(started));
            out.quad(
                a.clone(),
                prov::ENDED_AT_TIME,
                time(jiff::Timestamp::now()),
            );
        }
        out.quad(
            a.clone(),
            prov::WAS_ASSOCIATED_WITH,
            agent.clone(),
        );
        out.quad(
            agent,
            rdf::TYPE,
            prov::SOFTWARE_AGENT.into_owned(),
        );
        // The output file: a distribution of every dataset produced here.
        // Its checksum can only follow the data, in the writer's trailer.
        let output = run.output().clone();
        out.quad(
            output.clone(),
            rdf::TYPE,
            dcat::DISTRIBUTION.into_owned(),
        );
        out.quad(output.clone(), prov::WAS_GENERATED_BY, a.clone());
        let media = |t: &str| {
            NamedNode::new_unchecked(format!(
                "https://www.iana.org/assignments/media-types/{t}"
            ))
        };
        out.quad(
            output.clone(),
            dcat::MEDIA_TYPE,
            media(self.output.media_type()),
        );
        if self.output.is_gzip() {
            out.quad(
                output.clone(),
                dcat::COMPRESS_FORMAT,
                media("application/gzip"),
            );
        }
        if let Some(url) = self.output.download_url() {
            out.quad(output.clone(), dcat::DOWNLOAD_URL, url);
        }
        if let Some(path) = self.output.local_path().await? {
            self.paths
                .describe(&Arc::new(output.clone()), &path, &mut out);
        }
        self.paths
            .disclosures()
            .describe(
                self.personal,
                &run.report(),
                |n| run.result(n),
                &mut out,
            )
            .await?;
        // Loaded into a store: no file to download, only the endpoint.
        if let Some(url) = self.output.access_url() {
            out.quad(output.clone(), dcat::ACCESS_URL, url);
        }
        for produced in produced {
            produced.describe(
                &mut out,
                &a,
                &output,
                self.personal,
                &self.distributions,
            );
            out.flush_if_full().await?;
        }
        self.link_quality(run, produced, &mut out).await?;
        out.flush().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run keeps this for every source until it ends.
    #[test]
    fn a_finished_source_takes_little_memory() {
        assert_eq!(size_of::<Produced>(), 38);
    }
}
