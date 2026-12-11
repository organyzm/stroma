// SPDX-License-Identifier: AGPL-3.0-or-later
//! Packages of received actions (`action.create`): a zip of an action's folder,
//! sent first (an upload), then kept once the action is added. Implemented over
//! Postgres by stroma-store; in memory here, for the tests.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use async_trait::async_trait;

use crate::ports::store::StoreError;

/// A package sent before the call that uses it (`POST /action-packages`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub id: String,
    /// Who sent it: only they may use it.
    pub user: String,
    pub bytes: Vec<u8>,
    pub at_ms: i64,
}

/// An action received and added to the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedPackage {
    /// The action's id.
    pub id: String,
    pub version: u32,
    /// The zip of its folder.
    pub package: Vec<u8>,
    pub created_by: String,
    pub created_at_ms: i64,
    pub updated_by: Option<String>,
    pub updated_at_ms: i64,
}

/// How long an upload is kept when nothing uses it (a held `action.create` waits 7 days at most).
pub const UPLOAD_TTL_MS: i64 = 8 * 24 * 3600 * 1000;

#[async_trait]
pub trait PackageStore: Send + Sync + fmt::Debug {
    /// Keeps an upload (and forgets those older than [`UPLOAD_TTL_MS`]).
    async fn put_upload(&self, upload: &Upload) -> Result<(), StoreError>;
    async fn upload(&self, id: &str) -> Result<Option<Upload>, StoreError>;
    /// Adds or replaces a received action.
    async fn save(&self, p: &ReceivedPackage) -> Result<(), StoreError>;
    async fn remove(&self, id: &str) -> Result<bool, StoreError>;
    async fn get(&self, id: &str) -> Result<Option<ReceivedPackage>, StoreError>;
    async fn list(&self) -> Result<Vec<ReceivedPackage>, StoreError>;
}

/// In memory, for the tests.
#[derive(Debug, Default)]
pub struct MemPackages {
    uploads: Mutex<BTreeMap<String, Upload>>,
    actions: Mutex<BTreeMap<String, ReceivedPackage>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[async_trait]
impl PackageStore for MemPackages {
    async fn put_upload(&self, upload: &Upload) -> Result<(), StoreError> {
        let mut u = lock(&self.uploads);
        u.retain(|_, v| v.at_ms + UPLOAD_TTL_MS > upload.at_ms);
        u.insert(upload.id.clone(), upload.clone());
        Ok(())
    }

    async fn upload(&self, id: &str) -> Result<Option<Upload>, StoreError> {
        Ok(lock(&self.uploads).get(id).cloned())
    }

    async fn save(&self, p: &ReceivedPackage) -> Result<(), StoreError> {
        lock(&self.actions).insert(p.id.clone(), p.clone());
        Ok(())
    }

    async fn remove(&self, id: &str) -> Result<bool, StoreError> {
        Ok(lock(&self.actions).remove(id).is_some())
    }

    async fn get(&self, id: &str) -> Result<Option<ReceivedPackage>, StoreError> {
        Ok(lock(&self.actions).get(id).cloned())
    }

    async fn list(&self) -> Result<Vec<ReceivedPackage>, StoreError> {
        Ok(lock(&self.actions).values().cloned().collect())
    }
}
