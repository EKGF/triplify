//! The personal data a run wrote about itself, reported as SHACL warnings.

use {
    super::{HostName, PersonalData, PersonalDataDetector},
    crate::{
        emit::{GraphEmitter, Node},
        vocab::{rdf, sh},
    },
    oxrdf::{Literal, NamedNode, NamedNodeRef},
    std::sync::{Arc, Mutex},
};

/// The constraint component of a finding: no personal data in metadata.
pub const NO_PERSONAL_DATA: &str = "urn:triplify:constraint:NoPersonalData";

/// Personal data found in one written value.
#[derive(Debug, Clone)]
struct Disclosure {
    focus: Node,
    path:  NamedNodeRef<'static>,
    kinds: PersonalData,
}

/// Collects what the run's metadata disclosed, for the quality report.
#[derive(Debug, Clone)]
pub struct Disclosures {
    detector: Arc<PersonalDataDetector>,
    // bounded: values are recorded only with --record-paths=full or for a
    // Git remote, at most two per source, like the run's list of sources.
    found:    Arc<Mutex<Vec<Disclosure>>>,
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
        }
    }

    pub fn detector(&self) -> &PersonalDataDetector { &self.detector }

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

    /// Write an `sh:ValidationReport` with one `sh:Warning` per kind of
    /// personal data and value, naming the kind and never the value. No
    /// report when nothing was found. `result` mints the result IRIs.
    pub fn describe(
        &self,
        report: &NamedNode,
        result: impl Fn(usize) -> NamedNode,
        out: &mut GraphEmitter,
    ) {
        let found = match self.found.lock() {
            Ok(found) => found.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if found.is_empty() {
            return;
        }
        let report: Node = Arc::new(report.clone());
        out.quad(report.clone(), rdf::TYPE, sh::VALIDATION_REPORT);
        out.quad(report.clone(), sh::CONFORMS, Literal::from(false));
        let component = NamedNode::new_unchecked(NO_PERSONAL_DATA);
        let results = found
            .iter()
            .flat_map(|d| d.kinds.kinds().map(move |k| (d, k)));
        for (n, (d, kind)) in results.enumerate() {
            let r: Node = Arc::new(result(n + 1));
            out.quad(report.clone(), sh::RESULT, &r);
            out.quad(r.clone(), rdf::TYPE, sh::VALIDATION_RESULT);
            out.quad(r.clone(), sh::FOCUS_NODE, &d.focus);
            out.quad(r.clone(), sh::RESULT_PATH, d.path);
            out.quad(r.clone(), sh::RESULT_SEVERITY, sh::WARNING);
            out.quad(
                r.clone(),
                sh::SOURCE_CONSTRAINT_COMPONENT,
                component.clone(),
            );
            out.quad(
                r,
                sh::RESULT_MESSAGE,
                Literal::new_simple_literal(format!(
                    "The output names {kind}. Mark the dataset with \
                     dprod:informationSensitivityClassification or a DPV \
                     personal data category, or record less (see \
                     --record-paths)."
                )),
            );
        }
    }
}
