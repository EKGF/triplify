//! The personal data in a run's output, reported as SHACL warnings: what the
//! run wrote about itself, and the columns that look like it.

use {
    super::{HostName, PersonalData, PersonalDataDetector, PersonalDataKind},
    crate::{
        emit::{GraphEmitter, Node},
        profile::{PersonalDataCheck, Suspect, Suspects},
        vocab::{dcterms, rdf, sh},
    },
    oxrdf::{Literal, NamedNode, NamedNodeRef},
    std::sync::{Arc, Mutex},
};

/// The kind of issue that a finding reports, a term of the EKGF Data Quality
/// Ontology.
pub const UNDECLARED_PERSONAL_DATA: &str =
    "https://ekgf.org/ontology/data-quality#UndeclaredPersonalData";

/// Personal data found in one written value.
#[derive(Debug, Clone)]
struct Disclosure {
    focus: Node,
    path:  NamedNodeRef<'static>,
    kinds: PersonalData,
}

impl Disclosure {
    fn message(kind: PersonalDataKind) -> String {
        let remedy = match kind {
            // Reported for data known to contain personal data as well.
            PersonalDataKind::Credential => "Record",
            _ => {
                "If the data set is known to contain personal data, state it \
                 with --personal-data known; otherwise record"
            },
        };
        format!("The output names {kind}. {remedy} less (see --record-paths).")
    }
}

/// One `sh:ValidationResult`: a warning that names a kind of personal data
/// and never a value.
#[derive(Debug)]
struct Warning {
    focus:   Node,
    path:    Option<NamedNodeRef<'static>>,
    /// The kind, as a category of the Data Privacy Vocabulary.
    subject: Option<NamedNodeRef<'static>>,
    message: String,
}

impl From<Suspect> for Warning {
    fn from(suspect: Suspect) -> Self {
        Self {
            message: format!(
                "{suspect}. If the data set is known to contain personal \
                 data, state it with --personal-data known."
            ),
            focus:   suspect.node,
            path:    None,
            subject: Some(suspect.finding.kind.category()),
        }
    }
}

impl Warning {
    fn describe(self, result: Node, out: &mut GraphEmitter) {
        out.quad(result.clone(), rdf::TYPE, sh::VALIDATION_RESULT);
        out.quad(result.clone(), sh::FOCUS_NODE, &self.focus);
        if let Some(path) = self.path {
            out.quad(result.clone(), sh::RESULT_PATH, path);
        }
        if let Some(subject) = self.subject {
            out.quad(result.clone(), dcterms::SUBJECT, subject);
        }
        out.quad(result.clone(), sh::RESULT_SEVERITY, sh::WARNING);
        out.quad(
            result.clone(),
            sh::SOURCE_CONSTRAINT_COMPONENT,
            NamedNode::new_unchecked(UNDECLARED_PERSONAL_DATA),
        );
        out.quad(
            result,
            sh::RESULT_MESSAGE,
            Literal::new_simple_literal(self.message),
        );
    }
}

/// Collects what the run's metadata disclosed, and the columns that look
/// like personal data, for the quality report.
#[derive(Debug, Clone)]
pub struct Disclosures {
    detector: Arc<PersonalDataDetector>,
    // bounded: values are recorded only with --record-paths=full or for a
    // Git remote, at most two per source, like the run's list of sources.
    found:    Arc<Mutex<Vec<Disclosure>>>,
    suspects: Suspects,
}

impl Default for Disclosures {
    fn default() -> Self {
        Self::new(PersonalDataDetector::new(HostName::current()))
    }
}

impl Disclosures {
    pub fn new(detector: PersonalDataDetector) -> Self {
        Self {
            detector: Arc::new(detector),
            found:    Arc::default(),
            suspects: Suspects::default(),
        }
    }

    pub fn detector(&self) -> &PersonalDataDetector { &self.detector }

    /// Where the profiles note columns that look like personal data.
    pub fn suspects(&self) -> &Suspects { &self.suspects }

    /// Note that `focus` was written with `path` to a value holding `kinds`.
    pub fn note(
        &self,
        focus: &Node,
        path: NamedNodeRef<'static>,
        kinds: PersonalData,
    ) {
        if kinds.is_empty() {
            return;
        }
        let disclosure = Disclosure { focus: focus.clone(), path, kinds };
        match self.found.lock() {
            Ok(mut found) => found.push(disclosure),
            // A panicking writer has failed the run already.
            Err(poisoned) => poisoned.into_inner().push(disclosure),
        }
    }

    /// Write an `sh:ValidationReport` with one `sh:Warning` for each kind of
    /// personal data in a value or column, naming the kind and never the
    /// value. No report when nothing was found. Data known to contain
    /// personal data gets warnings about credentials only. `result` mints
    /// the result IRIs.
    pub async fn describe(
        &self,
        check: PersonalDataCheck,
        report: &NamedNode,
        result: impl Fn(usize) -> NamedNode,
        out: &mut GraphEmitter,
    ) -> anyhow::Result<()> {
        let found = match self.found.lock() {
            Ok(found) => found.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let known = check == PersonalDataCheck::Known;
        let metadata = found.into_iter().flat_map(|d| {
            let kinds = if known {
                d.kinds.credentials()
            } else {
                d.kinds
            };
            kinds.kinds().map(move |kind| {
                Warning {
                    focus:   d.focus.clone(),
                    path:    Some(d.path),
                    subject: None,
                    message: Disclosure::message(kind),
                }
            })
        });
        let columns = self.suspects.sorted().into_iter().map(Warning::from);
        // bounded: like the findings it is made from.
        let warnings: Vec<Warning> = metadata.chain(columns).collect();
        if warnings.is_empty() {
            return Ok(());
        }
        let report: Node = Arc::new(report.clone());
        out.quad(report.clone(), rdf::TYPE, sh::VALIDATION_REPORT);
        out.quad(report.clone(), sh::CONFORMS, Literal::from(false));
        for (n, warning) in warnings.into_iter().enumerate() {
            let r: Node = Arc::new(result(n + 1));
            out.quad(report.clone(), sh::RESULT, &r);
            warning.describe(r, out);
            out.flush_if_full().await?;
        }
        Ok(())
    }
}
