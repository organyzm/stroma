// SPDX-License-Identifier: AGPL-3.0-or-later
//! The installation by actions (stroma-17): the instance's own settings change through the write
//! path, like everything else.
//!
//! - **Owners named at installation** (`[setup] owners`, `stroma init --owner`): the people who set
//!   the organisation up and who decide the instance's own settings (`by: owners`: always an explicit
//!   approval, from a verified device).
//! - **The setup** (`instance.setup`, a composed action: `kinds.set`, `flow.enable` for the default
//!   flows, `space.create`, `role.grant` for the other owners, `instance.done`): asked in Impulse at
//!   the first start ([`crate::setup`]); offered while the instance is not set up, never again after.
//!   An instance whose graph already had spaces when `[setup]` appeared is **already configured**:
//!   the setup is skipped (Organyzm's production never does it).
//! - **Settings by actions**: the kind set (`kinds.set`, at once, without a restart), the model
//!   (`model.preview`, `model.set`: approved by an owner, applied at the next start), the flows
//!   (`flow.list`, `flow.create`, `flow.enable`, `flow.disable`).
//! - **Stroma itself** (`@stroma`) is the actor of the default flows ([`crate::flows`]); its role is
//!   limited to `matrix.reconcile` and `person.notify`, which nobody else may run
//!   ([`InstanceGate`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock, RwLock, Weak};

use async_trait::async_trait;
use serde_json::{Value, json};
use sqlx::PgPool;
use stroma_actions::executor::{ExecCall, ExecError, ExecMode, ExecOutput, Executor};
use stroma_actions::{
    Catalog, CatalogError, ExecutorRef, Gate, GateDecision, GateRequest, Pipeline,
};
use stroma_authz::model::Model;
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{CallStatus, GraphStore, JournalEntry};
use stroma_graph::{KindSet, NodeKey, UserId};
use stroma_matrix::MatrixCtx;

use crate::flows::{FlowRegistry, TriggerFlow, is_trigger_flow};

/// The executor of the instance's own actions.
pub const INSTANCE_EXECUTOR: &str = "instance";
/// The actions only Stroma's flows run (its limited role).
pub const STROMA_ONLY: [&str; 2] = ["matrix.reconcile", "person.notify"];
/// The actions only the owners named at installation may launch.
pub const OWNERS_ONLY: [&str; 8] = [
    "instance.setup",
    "instance.done",
    "kinds.set",
    "model.preview",
    "model.set",
    "flow.create",
    "flow.enable",
    "flow.disable",
];
/// The socle actions of this module (`actions/stroma/<id>/`).
pub const INSTANCE_ACTIONS: [&str; 11] = [
    "instance.done",
    "kinds.set",
    "model.preview",
    "model.set",
    "flow.list",
    "flow.create",
    "flow.enable",
    "flow.disable",
    "matrix.reconcile",
    "person.notify",
    "instance.setup",
];
/// The setup.
pub const SETUP: &str = "instance.setup";

/// Registers the instance's actions in the catalog.
pub fn register(catalog: &Catalog) -> Result<(), CatalogError> {
    for name in INSTANCE_ACTIONS {
        catalog.register_socle(name, ExecutorRef(INSTANCE_EXECUTOR.to_owned()))?;
    }
    Ok(())
}

/// A kind set that an action may replace while Stroma runs (`kinds.set`).
#[derive(Debug)]
pub struct SwitchKinds(RwLock<Arc<KindSet>>);

impl SwitchKinds {
    pub fn new(set: KindSet) -> Self {
        Self(RwLock::new(Arc::new(set)))
    }

    pub fn set(&self, set: KindSet) {
        if let Ok(mut k) = self.0.write() {
            *k = Arc::new(set);
        }
    }
}

impl KindSource for SwitchKinds {
    fn kind_set(&self) -> Arc<KindSet> {
        self.0
            .read()
            .map(|k| k.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }
}

/// Where the setup stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStatus {
    /// No owner named at installation: no setup (an instance of before stroma-17).
    Off,
    /// Waiting for the owners' answers and approval.
    Pending,
    Done,
    /// The graph already had spaces: an instance already configured.
    Skipped,
}

impl SetupStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "pending" => Self::Pending,
            "done" => Self::Done,
            "skipped" => Self::Skipped,
            _ => Self::Off,
        }
    }
}

/// A flow's row (`instance_flows`).
#[derive(Debug, Clone)]
pub struct FlowRow {
    pub name: String,
    pub source: String,
    pub document: Option<String>,
    pub enabled: bool,
}

/// The instance's settings in Postgres (`instance_settings`, `instance_flows`).
#[derive(Debug, Clone)]
pub struct Settings {
    db: PgPool,
}

fn db_err(e: sqlx::Error) -> String {
    e.to_string()
}

impl Settings {
    pub fn new(db: PgPool) -> Self {
        Self { db }
    }

    pub async fn get(&self, key: &str) -> Result<Option<Value>, String> {
        let row: Option<(Value,)> =
            sqlx::query_as("SELECT value FROM instance_settings WHERE key = $1")
                .bind(key)
                .fetch_optional(&self.db)
                .await
                .map_err(db_err)?;
        Ok(row.map(|r| r.0))
    }

    pub async fn set(&self, key: &str, value: &Value, by: Option<&str>) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO instance_settings (key, value, updated_by) VALUES ($1, $2, $3)
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(key)
        .bind(value)
        .bind(by)
        .execute(&self.db)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    /// The setup's state, recorded at the first start with owners: `pending` on an empty graph,
    /// `skipped` (already configured) otherwise.
    pub async fn setup(&self, owners: bool) -> Result<SetupStatus, String> {
        if let Some(v) = self.get("setup").await? {
            return Ok(SetupStatus::parse(
                v.get("status").and_then(Value::as_str).unwrap_or(""),
            ));
        }
        if !owners {
            return Ok(SetupStatus::Off);
        }
        let status = if self.node_count().await? > 0 {
            SetupStatus::Skipped
        } else {
            SetupStatus::Pending
        };
        let mut v = json!({ "status": status.as_str() });
        if status == SetupStatus::Skipped {
            v["reason"] = json!("the graph already had spaces: an instance already configured");
        }
        self.set("setup", &v, None).await?;
        Ok(status)
    }

    pub async fn node_count(&self) -> Result<i64, String> {
        let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM nodes")
            .fetch_one(&self.db)
            .await
            .map_err(db_err)?;
        Ok(n)
    }

    pub async fn kinds_in_use(&self) -> Result<Vec<String>, String> {
        let rows: Vec<(String,)> = sqlx::query_as("SELECT DISTINCT kind FROM nodes ORDER BY kind")
            .fetch_all(&self.db)
            .await
            .map_err(db_err)?;
        Ok(rows.into_iter().map(|r| r.0).collect())
    }

    /// A setup waiting for its approval (or running).
    pub async fn setup_waiting(&self) -> Result<Option<String>, String> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT call_id FROM held_calls WHERE action = $1 AND state IN ('pending', 'approved', 'running') LIMIT 1",
        )
        .bind(SETUP)
        .fetch_optional(&self.db)
        .await
        .map_err(db_err)?;
        Ok(row.map(|r| r.0))
    }

    pub async fn flows(&self) -> Result<Vec<FlowRow>, String> {
        let rows: Vec<(String, String, Option<String>, bool)> = sqlx::query_as(
            "SELECT name, source, document, enabled FROM instance_flows ORDER BY name",
        )
        .fetch_all(&self.db)
        .await
        .map_err(db_err)?;
        Ok(rows
            .into_iter()
            .map(|(name, source, document, enabled)| FlowRow {
                name,
                source,
                document,
                enabled,
            })
            .collect())
    }

    /// A default flow's row, written once (`enabled` only when absent).
    pub async fn default_flow(&self, name: &str, enabled: bool) -> Result<bool, String> {
        sqlx::query(
            "INSERT INTO instance_flows (name, source, enabled) VALUES ($1, 'default', $2) ON CONFLICT (name) DO NOTHING",
        )
        .bind(name)
        .bind(enabled)
        .execute(&self.db)
        .await
        .map_err(db_err)?;
        let (on,): (bool,) = sqlx::query_as("SELECT enabled FROM instance_flows WHERE name = $1")
            .bind(name)
            .fetch_one(&self.db)
            .await
            .map_err(db_err)?;
        Ok(on)
    }

    pub async fn add_flow(&self, name: &str, document: &str, by: &str) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO instance_flows (name, source, document, enabled, created_by) VALUES ($1, 'created', $2, true, $3)",
        )
        .bind(name)
        .bind(document)
        .bind(by)
        .execute(&self.db)
        .await
        .map_err(|e| format!("flow {name}: {e}"))?;
        Ok(())
    }

    pub async fn set_flow_enabled(&self, name: &str, on: bool) -> Result<(), String> {
        sqlx::query("UPDATE instance_flows SET enabled = $2, updated_at = now() WHERE name = $1")
            .bind(name)
            .bind(on)
            .execute(&self.db)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}

/// The instance's rules, first in the Gate: Stroma's limited role, the owners' actions, the setup
/// offered only while the instance is not set up.
#[derive(Debug)]
pub struct InstanceGate {
    inner: Arc<dyn Gate>,
    owners: Vec<UserId>,
    stroma: UserId,
    settings: Option<Settings>,
}

impl InstanceGate {
    pub fn new(
        inner: Arc<dyn Gate>,
        owners: Vec<UserId>,
        stroma: UserId,
        settings: Option<Settings>,
    ) -> Self {
        Self {
            inner,
            owners,
            stroma,
            settings,
        }
    }

    async fn own_check(&self, r: &GateRequest) -> Option<String> {
        let action = r.action.as_str();
        if r.actor.user == self.stroma {
            if STROMA_ONLY.contains(&action) {
                return None;
            }
            return Some(format!(
                "Stroma's flows may only run {}, not {action}",
                STROMA_ONLY.join(" and ")
            ));
        }
        if STROMA_ONLY.contains(&action) {
            return Some(format!("{action} is run by Stroma's flows only"));
        }
        if !OWNERS_ONLY.contains(&action) {
            return None;
        }
        if self.owners.is_empty() {
            return Some(format!(
                "{action}: no owner was named at installation ([setup] owners, stroma init --owner)"
            ));
        }
        if !self.owners.contains(&r.actor.user) {
            return Some(format!(
                "{action} is for the owners named at installation, not {}",
                r.actor.user
            ));
        }
        if action == SETUP {
            let Some(s) = &self.settings else {
                return Some("the setup needs Postgres".into());
            };
            match s.setup(true).await {
                Ok(SetupStatus::Pending) => {}
                Ok(SetupStatus::Done) => {
                    return Some("the organisation is already set up".into());
                }
                Ok(_) => {
                    return Some(
                        "this Stroma was already configured: there is no setup to do".into(),
                    );
                }
                Err(e) => return Some(format!("cannot read the setup's state: {e}")),
            }
            match s.setup_waiting().await {
                Ok(Some(call)) => {
                    return Some(format!(
                        "a setup already waits for its approval (call {call}): approve or reject it in Impulse"
                    ));
                }
                Ok(None) => {}
                Err(e) => return Some(format!("cannot read the setup's state: {e}")),
            }
        }
        None
    }
}

#[async_trait]
impl Gate for InstanceGate {
    async fn check(&self, r: &GateRequest) -> GateDecision {
        if let Some(reason) = self.own_check(r).await {
            return GateDecision::Deny { reason };
        }
        self.inner.check(r).await
    }
}

/// What the executor needs once the pipeline and the Matrix side exist.
#[derive(Debug)]
pub struct Late {
    pub pipeline: Weak<Pipeline>,
    pub ctx: MatrixCtx,
    pub device: Option<stroma_requests::DeviceHandle>,
}

/// Runs the instance's actions.
#[derive(Debug)]
pub struct InstanceExecutor {
    pub store: Arc<dyn GraphStore>,
    pub settings: Option<Settings>,
    pub kinds: Arc<SwitchKinds>,
    /// The model defines its own kinds: `kinds.set` is refused.
    pub model_kinds: bool,
    pub model: Arc<Model>,
    pub registry: Arc<FlowRegistry>,
    /// The approval flows known at start (they cannot be stopped).
    pub approval_flows: Vec<String>,
    pub late: OnceLock<Late>,
}

fn text<'a>(input: &'a Value, f: &str) -> Result<&'a str, ExecError> {
    input
        .get(f)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ExecError::Invalid(format!("{f} is required")))
}

/// A model named or written: `stroma/default`, or its YAML.
pub fn parse_model(text: &str) -> Result<(Model, String), ExecError> {
    let yaml = if text.trim() == "stroma/default" {
        stroma_authz::model::DEFAULT_MODEL_YAML.to_owned()
    } else {
        text.to_owned()
    };
    let m = Model::from_yaml(&yaml).map_err(|e| ExecError::Invalid(format!("model: {e}")))?;
    Ok((m, yaml))
}

fn set_diff<T: Ord + Clone + std::fmt::Display>(
    old: &BTreeSet<T>,
    new: &BTreeSet<T>,
) -> (Vec<String>, Vec<String>) {
    (
        new.difference(old).map(ToString::to_string).collect(),
        old.difference(new).map(ToString::to_string).collect(),
    )
}

/// What a new model changes: roles, permissions (who holds them), actions, approvals, device-only
/// actions; and a sentence for people.
fn keys<V>(m: &BTreeMap<String, V>) -> BTreeSet<String> {
    m.keys().cloned().collect()
}

pub fn model_effects(old: &Model, new: &Model) -> Value {
    let (roles_added, roles_removed) = set_diff(&keys(&old.roles), &keys(&new.roles));
    let mut permissions = Vec::new();
    let all: BTreeSet<String> = keys(&old.permissions)
        .union(&keys(&new.permissions))
        .cloned()
        .collect();
    for p in all {
        let o: BTreeSet<String> = old
            .permissions
            .get(&p)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let n: BTreeSet<String> = new
            .permissions
            .get(&p)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        if o != n {
            let (plus, minus) = set_diff(&o, &n);
            permissions.push(json!({ "permission": p, "given_to": plus, "taken_from": minus }));
        }
    }
    let changed = |a: &BTreeMap<String, String>, b: &BTreeMap<String, String>| a != b;
    let mut actions = Vec::new();
    let names: BTreeSet<String> = keys(&old.actions)
        .union(&keys(&new.actions))
        .cloned()
        .collect();
    for a in names {
        match (old.actions.get(&a), new.actions.get(&a)) {
            (Some(x), Some(y)) if changed(x, y) => {
                actions.push(json!({ "action": a, "was": x, "now": y }))
            }
            (None, Some(y)) => actions.push(json!({ "action": a, "was": null, "now": y })),
            (Some(x), None) => actions.push(json!({ "action": a, "was": x, "now": null })),
            _ => {}
        }
    }
    let approvals_of = |m: &Model| {
        m.approvals
            .iter()
            .map(|(k, v)| (k.clone(), format!("{v:?}")))
            .collect::<BTreeMap<_, _>>()
    };
    let (oa, na) = (approvals_of(old), approvals_of(new));
    let mut approvals = Vec::new();
    for a in keys(&oa).union(&keys(&na)) {
        match (oa.get(a), na.get(a)) {
            (Some(x), Some(y)) if x != y => {
                approvals.push(json!({ "action": a, "change": "changed" }))
            }
            (None, Some(_)) => {
                approvals.push(json!({ "action": a, "change": "now waits for an approval" }))
            }
            (Some(_), None) => approvals.push(json!({ "action": a, "change": "no longer waits" })),
            _ => {}
        }
    }
    let od: BTreeSet<String> = old.device.iter().cloned().collect();
    let nd: BTreeSet<String> = new.device.iter().cloned().collect();
    let (device_added, device_removed) = set_diff(&od, &nd);
    let n = roles_added.len()
        + roles_removed.len()
        + permissions.len()
        + actions.len()
        + approvals.len()
        + device_added.len()
        + device_removed.len();
    let summary = if n == 0 {
        "Nothing changes: the new model gives the same rights.".to_owned()
    } else {
        format!(
            "{n} change(s): roles +{} -{}, permissions {}, actions {}, approvals {}, device-only +{} -{}.",
            roles_added.len(),
            roles_removed.len(),
            permissions.len(),
            actions.len(),
            approvals.len(),
            device_added.len(),
            device_removed.len()
        )
    };
    json!({
        "from": old.name, "to": new.name, "summary": summary,
        "roles": { "added": roles_added, "removed": roles_removed },
        "permissions": permissions, "actions": actions, "approvals": approvals,
        "device": { "added": device_added, "removed": device_removed },
        "kinds": new.kinds.as_ref().map(|k| k.name.clone()),
    })
}

/// The root kind of a kind set (the first one that may be a root).
pub fn root_kind(set: &KindSet) -> Option<String> {
    set.kinds
        .iter()
        .find(|(_, d)| d.root)
        .map(|(k, _)| k.to_string())
}

impl InstanceExecutor {
    fn settings(&self) -> Result<&Settings, ExecError> {
        self.settings
            .as_ref()
            .ok_or_else(|| ExecError::Failed("the instance's settings need Postgres".into()))
    }

    async fn journal(
        &self,
        call: &ExecCall,
        entry: &JournalEntry,
        output: &Value,
    ) -> Result<(), ExecError> {
        if !call.journal {
            return Ok(());
        }
        let mut e = entry.clone();
        e.status = CallStatus::Done;
        e.output = Some(output.clone());
        stroma_actions::journal::record(self.store.as_ref(), &e).await?;
        Ok(())
    }

    async fn kinds_set(&self, call: &ExecCall, commit: bool) -> Result<Value, ExecError> {
        let name = text(&call.input, "set")?;
        // "model": the kinds the authorization model defines (the setup on such a model); nothing
        // changes, the root kind is told for the next steps.
        if name == "model" {
            if !self.model_kinds {
                return Err(ExecError::Invalid(
                    "set: the authorization model has no kinds of its own: choose a shipped kind set".into(),
                ));
            }
            let set = stroma_graph::ports::kinds::KindSource::kind_set(self.kinds.as_ref());
            let names: Vec<String> = set.kinds.keys().map(ToString::to_string).collect();
            return Ok(json!({ "set": "model", "root": root_kind(&set), "kinds": names }));
        }
        if self.model_kinds {
            return Err(ExecError::Failed(
                "the authorization model defines its own kinds: change the model instead".into(),
            ));
        }
        let yaml = crate::config::BUILTIN_KINDS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, y)| *y)
            .ok_or_else(|| {
                ExecError::Invalid(format!(
                    "set: {name} is not a shipped kind set ({})",
                    crate::config::BUILTIN_KINDS
                        .iter()
                        .map(|(n, _)| *n)
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        let set = KindSet::from_yaml(yaml).map_err(|e| ExecError::Failed(e.to_string()))?;
        let names: Vec<String> = set.kinds.keys().map(ToString::to_string).collect();
        let in_use = self
            .settings()?
            .kinds_in_use()
            .await
            .map_err(ExecError::Failed)?;
        let missing: Vec<&String> = in_use.iter().filter(|k| !names.contains(k)).collect();
        if !missing.is_empty() {
            return Err(ExecError::Failed(format!(
                "spaces of kinds {} exist, which {name} does not have",
                missing
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        let root = root_kind(&set);
        let out = json!({ "set": name, "root": root, "kinds": names });
        if commit {
            self.settings()?
                .set(
                    "kinds",
                    &json!({ "name": name }),
                    Some(call.actor.user.as_str()),
                )
                .await
                .map_err(ExecError::Failed)?;
            self.kinds.set(set);
        }
        Ok(out)
    }

    async fn flow_create(&self, call: &ExecCall, commit: bool) -> Result<Value, ExecError> {
        let doc = text(&call.input, "flow")?;
        let by = call.actor.user.as_str();
        if is_trigger_flow(doc) {
            let f = TriggerFlow::from_yaml(doc, &BTreeMap::new()).map_err(ExecError::Invalid)?;
            if f.name.starts_with("stroma/") {
                return Err(ExecError::Invalid(
                    "the names stroma/… are Stroma's own flows".into(),
                ));
            }
            if self.registry.contains(&f.name) {
                return Err(ExecError::Invalid(format!(
                    "a flow is already named {}",
                    f.name
                )));
            }
            for s in &f.steps {
                if !STROMA_ONLY.contains(&s.action.as_str()) {
                    return Err(ExecError::Invalid(format!(
                        "step {}: a flow runs as Stroma, whose role is limited to {} (a flow acting for a person comes with plan.run)",
                        s.action,
                        STROMA_ONLY.join(", ")
                    )));
                }
            }
            let out = json!({ "flow": f.name, "kind": "actions", "triggers": f.triggers(), "on": true,
                              "applies": "at once" });
            if commit {
                self.settings()?
                    .add_flow(&f.name, doc, by)
                    .await
                    .map_err(ExecError::Failed)?;
                self.registry.add(f, true, "created");
            }
            return Ok(out);
        }
        let f = stroma_approval::flow::Flow::from_yaml(doc)
            .map_err(|e| ExecError::Invalid(e.to_string()))?;
        if f.name.starts_with("stroma/") {
            return Err(ExecError::Invalid(
                "the names stroma/… are Stroma's own flows".into(),
            ));
        }
        if self.approval_flows.contains(&f.name) {
            return Err(ExecError::Invalid(format!(
                "a flow is already named {}",
                f.name
            )));
        }
        let out = json!({ "flow": f.name, "kind": "approval",
                          "applies": "at the next start of Stroma, for the approval rules that name it (flow:)" });
        if commit {
            self.settings()?
                .add_flow(&f.name, doc, by)
                .await
                .map_err(ExecError::Failed)?;
        }
        Ok(out)
    }

    async fn flow_switch(
        &self,
        call: &ExecCall,
        on: bool,
        commit: bool,
    ) -> Result<Value, ExecError> {
        let name = text(&call.input, "name")?;
        if self.approval_flows.iter().any(|n| n == name) {
            return Err(ExecError::Failed(format!(
                "{name} is an approval flow: it is always there (a waiting call needs it)"
            )));
        }
        if !self.registry.contains(name) {
            return Err(ExecError::NotFound(format!(
                "no flow {name} (!flows lists them)"
            )));
        }
        if commit {
            self.settings()?
                .set_flow_enabled(name, on)
                .await
                .map_err(ExecError::Failed)?;
            self.registry.set_enabled(name, on);
        }
        Ok(json!({ "flow": name, "on": on }))
    }

    async fn reconcile(&self, call: &ExecCall) -> Result<Value, ExecError> {
        let late = self
            .late
            .get()
            .ok_or_else(|| ExecError::Failed("not ready yet".into()))?;
        let pipeline = late.pipeline.upgrade();
        match call
            .input
            .get("node")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            Some(n) => {
                let key = n.rsplit('~').next().unwrap_or(n);
                let key =
                    NodeKey::parse(key).map_err(|e| ExecError::Invalid(format!("node: {e}")))?;
                let findings = stroma_matrix::projection::reconcile::reconcile_node(
                    &late.ctx,
                    pipeline.as_deref(),
                    &key,
                )
                .await
                .map_err(|e| ExecError::Failed(e.to_string()))?;
                Ok(json!({ "rooms": 1, "findings": findings.len() }))
            }
            None => {
                let (rooms, findings) = stroma_matrix::projection::reconcile::reconcile_all(
                    &late.ctx,
                    pipeline.as_deref(),
                )
                .await
                .map_err(|e| ExecError::Failed(e.to_string()))?;
                tracing::info!(
                    rooms,
                    findings,
                    "reconciliation done (stroma/default/reconcile)"
                );
                Ok(json!({ "rooms": rooms, "findings": findings }))
            }
        }
    }

    async fn notify(&self, call: &ExecCall) -> Result<Value, ExecError> {
        use stroma_matrix::inbound::SecureRooms as _;
        let late = self
            .late
            .get()
            .ok_or_else(|| ExecError::Failed("not ready yet".into()))?;
        let Some(device) = &late.device else {
            return Ok(
                json!({ "sent": false, "why": "no command centers here ([requests] is off)" }),
            );
        };
        let user = UserId::parse(text(&call.input, "user")?)
            .map_err(|e| ExecError::Invalid(format!("user: {e}")))?;
        if let Err(e) = device.open_for(&user).await {
            return Err(ExecError::Failed(format!(
                "command center not opened yet: {e}"
            )));
        }
        let by = call
            .input
            .get("by")
            .and_then(Value::as_str)
            .and_then(|b| UserId::parse(b).ok())
            .filter(|b| *b != user);
        let (Some(by), Some(role), Some(node)) = (
            by,
            call.input.get("role").and_then(Value::as_str),
            call.input.get("node").and_then(Value::as_str),
        ) else {
            return Ok(json!({ "opened": true, "told": false }));
        };
        let name = match NodeKey::parse(node.rsplit('~').next().unwrap_or(node)) {
            Ok(key) => match self.store.begin().await {
                Ok(mut tx) => {
                    let n = tx.node(&key).await.ok().flatten();
                    let _ = tx.rollback().await;
                    n.map(|n| format!("\"{}\" ({})", n.name, n.id()))
                }
                Err(_) => None,
            },
            Err(_) => None,
        }
        .unwrap_or_else(|| node.to_owned());
        let text = format!(
            "🎉 {by} gave you the role {role} in {name}. Your command center is open: write !help there to see what you can do."
        );
        device
            .tell(&user, &text)
            .await
            .map_err(|e| ExecError::Failed(format!("Impulse: the news was not sent: {e}")))?;
        Ok(json!({ "opened": true, "told": true }))
    }
}

#[async_trait]
impl Executor for InstanceExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let commit = mode == ExecMode::Commit;
        let output = match call.action.as_str() {
            "kinds.set" => self.kinds_set(call, commit).await?,
            "model.preview" => {
                let (m, _) = parse_model(text(&call.input, "model")?)?;
                json!({ "effects": model_effects(&self.model, &m) })
            }
            "model.set" => {
                let (m, yaml) = parse_model(text(&call.input, "model")?)?;
                let effects = model_effects(&self.model, &m);
                if commit {
                    self.settings()?
                        .set(
                            "model",
                            &json!({ "yaml": yaml, "name": m.name }),
                            Some(call.actor.user.as_str()),
                        )
                        .await
                        .map_err(ExecError::Failed)?;
                }
                json!({ "model": m.name, "effects": effects,
                        "applies": "at the next start of Stroma (the operator restarts it)" })
            }
            "flow.list" => {
                json!({ "flows": self.registry.describe(), "approval_flows": self.approval_flows })
            }
            "flow.create" => self.flow_create(call, commit).await?,
            "flow.enable" => self.flow_switch(call, true, commit).await?,
            "flow.disable" => self.flow_switch(call, false, commit).await?,
            "instance.done" => {
                let node = text(&call.input, "node")?.to_owned();
                let s = self.settings()?;
                if s.setup(true).await.map_err(ExecError::Failed)? == SetupStatus::Done {
                    return Err(ExecError::Failed(
                        "the organisation is already set up".into(),
                    ));
                }
                let v = json!({ "status": "done", "node": node, "by": call.actor.user.as_str(),
                                "at_ms": call.now_ms });
                if commit {
                    s.set("setup", &v, Some(call.actor.user.as_str()))
                        .await
                        .map_err(ExecError::Failed)?;
                }
                v
            }
            "matrix.reconcile" if commit => self.reconcile(call).await?,
            "person.notify" if commit => self.notify(call).await?,
            "matrix.reconcile" | "person.notify" => json!({ "preview": true }),
            other => return Err(ExecError::Unsupported(other.to_owned())),
        };
        if commit {
            self.journal(call, journal, &output).await?;
        }
        Ok(ExecOutput {
            node: None,
            changes: Vec::new(),
            output,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_model_says_what_it_changes() {
        let old = Model::default_model();
        let same = model_effects(&old, &old);
        assert!(
            same["summary"]
                .as_str()
                .unwrap()
                .starts_with("Nothing changes")
        );
        let new = Model::from_yaml(
            "name: acme/model\nversion: 2\nextends: stroma/default\nroles:\n  reviewer: {includes: [guest]}\n  owner: {includes: [reviewer]}\npermissions:\n  review: [reviewer]\nactions:\n  github.merge: {node: review}\n",
        )
        .unwrap();
        let e = model_effects(&old, &new);
        assert_eq!(e["roles"]["added"], json!(["reviewer"]));
        assert!(
            e["permissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["permission"] == "review")
        );
        assert!(
            e["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["action"] == "github.merge")
        );
        assert!(parse_model("stroma/default").is_ok());
        assert!(parse_model("name: x").is_err());
    }

    #[test]
    fn the_shipped_kind_sets_have_a_root() {
        for (name, yaml) in crate::config::BUILTIN_KINDS {
            let set = KindSet::from_yaml(yaml).unwrap();
            assert!(root_kind(&set).is_some(), "{name}");
        }
        let k = SwitchKinds::new(KindSet::from_yaml(crate::config::BUILTIN_KINDS[0].1).unwrap());
        k.set(KindSet::from_yaml(crate::config::BUILTIN_KINDS[1].1).unwrap());
        assert_eq!(k.kind_set().name, "simple");
    }

    #[test]
    fn the_setup_offers_the_shipped_kind_sets() {
        let c = Catalog::builtin().unwrap();
        stroma_authz::executor::register(&c).unwrap();
        register(&c).unwrap();
        c.check_all().unwrap();
        let d = c.get(SETUP).unwrap();
        let offered: Vec<String> = d.input_schema["properties"]["kinds"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        let shipped: Vec<String> = crate::config::BUILTIN_KINDS
            .iter()
            .map(|(n, _)| (*n).to_owned())
            .collect();
        // "model" (the model's own kinds) is accepted but hidden from the poll (x-hidden).
        let hidden = &d.input_schema["properties"]["kinds"]["x-hidden"];
        assert_eq!(hidden, &serde_json::json!(["model"]));
        for o in offered.iter().filter(|o| *o != "model") {
            assert!(shipped.contains(o), "{o}");
        }
        assert_eq!(d.category, stroma_actions::Category::Internal);
    }
}
