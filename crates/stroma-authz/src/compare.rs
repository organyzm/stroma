// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rebuild and comparison: every tuple recomputed from Postgres (the source
//! of truth) and compared with what OpenFGA holds. `fix` writes the
//! difference and resets the mirror. Run by `stroma authz compare` and every
//! night by the daemon; the last report is kept in `authz_meta`
//! (`last_compare`).

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::json;

use crate::Authz;
use crate::store::AuthzError;
use crate::tuple::Tuple;

/// Meta key of the last comparison.
pub const META_COMPARE: &str = "last_compare";

/// What the comparison found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CompareReport {
    pub nodes: usize,
    /// Tuples Postgres implies.
    pub expected: usize,
    /// Tuples OpenFGA holds (objects of type node).
    pub actual: usize,
    pub missing: usize,
    pub extra: usize,
    /// Up to 20 of each, for people.
    pub missing_sample: Vec<String>,
    pub extra_sample: Vec<String>,
    /// Changes not yet through the tuples writer when comparing (differences
    /// may be in flight).
    pub lagging: bool,
    pub fixed: bool,
    pub at_ms: i64,
}

impl CompareReport {
    pub fn differences(&self) -> usize {
        self.missing + self.extra
    }
}

impl Authz {
    /// Recomputes every tuple and compares with OpenFGA; writes the
    /// difference when `fix`.
    pub async fn compare(&self, fix: bool) -> Result<CompareReport, AuthzError> {
        let Some(fga) = self.fga() else {
            return Err(AuthzError::Other("no OpenFGA configured".into()));
        };
        self.ensure_model().await?;
        let lagging = self.lagging().await?;
        let nodes = self.engine.all_nodes().await?;
        let expected = self.engine.tuples_of(&nodes).await?;
        let actual = fga
            .read_all()
            .await
            .map_err(|e| AuthzError::Other(e.to_string()))?;
        let missing: Vec<Tuple> = expected.difference(&actual).cloned().collect();
        let extra: Vec<Tuple> = actual.difference(&expected).cloned().collect();
        let mut report = CompareReport {
            nodes: nodes.len(),
            expected: expected.len(),
            actual: actual.len(),
            missing: missing.len(),
            extra: extra.len(),
            missing_sample: missing.iter().take(20).map(ToString::to_string).collect(),
            extra_sample: extra.iter().take(20).map(ToString::to_string).collect(),
            lagging,
            fixed: false,
            at_ms: stroma_matrix::now_ms(),
        };
        if fix {
            if !missing.is_empty() || !extra.is_empty() {
                fga.write(&missing, &extra, |_, _| async { Ok(()) })
                    .await
                    .map_err(|e| AuthzError::Other(e.to_string()))?;
            }
            let all: BTreeSet<Tuple> = expected;
            self.store().mirror_replace(&all).await?;
            report.fixed = true;
            self.bump();
        }
        self.store().meta_set(META_COMPARE, &json!(report)).await?;
        tracing::info!(
            nodes = report.nodes,
            expected = report.expected,
            actual = report.actual,
            missing = report.missing,
            extra = report.extra,
            fixed = report.fixed,
            "authz: comparison"
        );
        Ok(report)
    }
}
