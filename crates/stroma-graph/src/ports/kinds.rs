// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where the active kind set comes from (a file, the database, the model of
//! stroma-authz later).

use std::fmt;
use std::sync::Arc;

use crate::kinds::{KindSet, KindsError};

pub trait KindSource: Send + Sync + fmt::Debug {
    /// The kind set the graph is checked against.
    fn kind_set(&self) -> Arc<KindSet>;
}

/// A kind set fixed at start-up.
#[derive(Debug, Clone)]
pub struct StaticKinds(Arc<KindSet>);

impl StaticKinds {
    pub fn new(set: KindSet) -> Self {
        Self(Arc::new(set))
    }

    pub fn from_yaml(yaml: &str) -> Result<Self, KindsError> {
        KindSet::from_yaml(yaml).map(Self::new)
    }
}

impl KindSource for StaticKinds {
    fn kind_set(&self) -> Arc<KindSet> {
        self.0.clone()
    }
}
