// SPDX-License-Identifier: AGPL-3.0-or-later
//! Agreements given for good ("always allow here", oz-confirmations): a person lets her agent do one
//! action on a space, and below it down to a barrier, without asking her again. Only for held calls
//! of level `server` (never what needs her device); recorded by her decision (`approval.decide` with
//! `always`), taken back by `approval.forget`.

use std::fmt;
use std::sync::Mutex;

use crate::actor::UserId;
use crate::ids::NodeKey;
use crate::ports::held::Standing;
use crate::ports::store::StoreError;
use async_trait::async_trait;

#[async_trait]
pub trait Standings: Send + Sync + fmt::Debug {
    /// Records one (the same person, action and space once: the first stays).
    async fn add(&self, s: &Standing) -> Result<Standing, StoreError>;
    /// Takes one of `user`'s back; `false` when she has none with this ID.
    async fn remove(&self, user: &UserId, id: &str) -> Result<bool, StoreError>;
    /// `user`'s, newest first; on one of `nodes` only when given.
    async fn of(
        &self,
        user: &UserId,
        nodes: Option<&[NodeKey]>,
    ) -> Result<Vec<Standing>, StoreError>;
    /// The one that lets `user`'s agent do `action` on one of `nodes` (a space and the ancestors
    /// whose rights reach it), if any.
    async fn covering(
        &self,
        user: &UserId,
        action: &str,
        nodes: &[NodeKey],
    ) -> Result<Option<Standing>, StoreError> {
        Ok(self
            .of(user, Some(nodes))
            .await?
            .into_iter()
            .find(|s| s.action == action))
    }
}

/// In memory (tests, and deployments without a store).
#[derive(Debug, Default)]
pub struct MemStandings(Mutex<Vec<Standing>>);

#[async_trait]
impl Standings for MemStandings {
    async fn add(&self, s: &Standing) -> Result<Standing, StoreError> {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = all
            .iter()
            .find(|o| o.user == s.user && o.action == s.action && o.node == s.node)
        {
            return Ok(old.clone());
        }
        all.push(s.clone());
        Ok(s.clone())
    }

    async fn remove(&self, user: &UserId, id: &str) -> Result<bool, StoreError> {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let before = all.len();
        all.retain(|s| !(s.id == id && &s.user == user));
        Ok(all.len() != before)
    }

    async fn of(
        &self,
        user: &UserId,
        nodes: Option<&[NodeKey]>,
    ) -> Result<Vec<Standing>, StoreError> {
        let all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<Standing> = all
            .iter()
            .filter(|s| &s.user == user && nodes.is_none_or(|n| n.contains(&s.node)))
            .cloned()
            .collect();
        out.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then(b.id.cmp(&a.id)));
        Ok(out)
    }
}
