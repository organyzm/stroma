// SPDX-License-Identifier: AGPL-3.0-or-later
//! Flows of actions (stroma-17): what Stroma does by itself is a flow, a list of actions with a trigger
//! (a flow is a plan with a trigger, Julien 2026-12-11), run through the write path as **Stroma**
//! (`@stroma`), an actor whose role is limited to the actions of its flows (`matrix.reconcile`,
//! `person.notify`: [`crate::instance::STROMA_ONLY`]).
//!
//! Format `stroma.flow.v1` with a `trigger` and `steps` (the approval flows of stroma-approval are
//! the same format with `on: held / settled / graph`):
//!
//! ```yaml
//! format: stroma.flow.v1
//! name: stroma/default/reconcile
//! params: {every: 10m}
//! trigger:
//!   start: 15s             # once, this long after the daemon starts
//!   every: every           # a period: a duration or a parameter
//!   cron: "0 3 * * *"      # minute hour day month weekday, UTC (*, */n, a-b, a,b)
//!   matrix: [structure]    # a structure event someone else wrote in a room of the tree
//!   roles: [granted]       # a role given to someone
//! steps:
//!   - action: matrix.reconcile
//!     input: {node: "{{trigger.node}}"}
//! ```
//!
//! Depth is bounded: what a flow's own actions change never triggers a flow (a role given by
//! Stroma), so a flow never starts another one.
//!
//! The default flows (`models/flows/`): `stroma/default/reconcile` (every night, every
//! `[graph] reconcile_interval_secs`, and a room at once when someone changes its structure by
//! hand), `stroma/default/news` (a role received: the person's command center and Impulse opened,
//! and told), plus the approval flows `stroma/default/approval` (deadlines and reminders) and
//! `stroma/default/setup`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use stroma_actions::composed::fill;
use stroma_actions::{CallOutcome, CallRequest, Pipeline};
use stroma_graph::{Actor, NodeKey, UserId};

/// The default flows of actions, shipped with Stroma.
pub const RECONCILE_FLOW: &str = "stroma/default/reconcile";
pub const NEWS_FLOW: &str = "stroma/default/news";
pub const DEFAULT_FLOWS: [(&str, &str); 2] = [
    (
        RECONCILE_FLOW,
        include_str!("../../../models/flows/reconcile.yaml"),
    ),
    (NEWS_FLOW, include_str!("../../../models/flows/news.yaml")),
];

/// A Matrix change a flow may listen to.
pub const MATRIX_EVENTS: [&str; 1] = ["structure"];
/// A role change a flow may listen to.
pub const ROLE_EVENTS: [&str; 1] = ["granted"];

/// A cron expression: minute hour day-of-month month day-of-week (0 = Sunday), UTC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    fields: [Vec<u32>; 5],
    text: String,
}

const CRON_RANGES: [(u32, u32); 5] = [(0, 59), (0, 23), (1, 31), (1, 12), (0, 6)];

impl Cron {
    pub fn parse(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(format!(
                "cron {text:?}: five fields (minute hour day month weekday)"
            ));
        }
        let mut fields: [Vec<u32>; 5] = Default::default();
        for (i, p) in parts.iter().enumerate() {
            let (lo, hi) = CRON_RANGES[i];
            let mut vals = Vec::new();
            for item in p.split(',') {
                let (range, step) = match item.split_once('/') {
                    Some((r, s)) => (
                        r,
                        s.parse::<u32>()
                            .ok()
                            .filter(|s| *s > 0)
                            .ok_or_else(|| format!("cron {text:?}: bad step in {item:?}"))?,
                    ),
                    None => (item, 1),
                };
                let (a, b) = if range == "*" {
                    (lo, hi)
                } else if let Some((a, b)) = range.split_once('-') {
                    (num(a, text)?, num(b, text)?)
                } else {
                    let a = num(range, text)?;
                    (a, if step > 1 { hi } else { a })
                };
                if a < lo || b > hi || a > b {
                    return Err(format!("cron {text:?}: {item:?} is out of {lo}-{hi}"));
                }
                vals.extend((a..=b).step_by(step as usize));
            }
            vals.sort_unstable();
            vals.dedup();
            fields[i] = vals;
        }
        Ok(Self {
            fields,
            text: text.to_owned(),
        })
    }

    /// Whether the minute starting at `unix_secs` (UTC) matches.
    pub fn matches(&self, unix_secs: i64) -> bool {
        let (min, hour, day, month, wday) = civil(unix_secs);
        self.fields[0].contains(&min)
            && self.fields[1].contains(&hour)
            && self.fields[2].contains(&day)
            && self.fields[3].contains(&month)
            && self.fields[4].contains(&wday)
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }
}

fn num(s: &str, text: &str) -> Result<u32, String> {
    s.parse()
        .map_err(|_| format!("cron {text:?}: {s:?} is not a number"))
}

/// (minute, hour, day, month, weekday 0 = Sunday) of a Unix time, UTC.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn civil(unix_secs: i64) -> (u32, u32, u32, u32, u32) {
    let days = unix_secs.div_euclid(86_400);
    let rem = unix_secs.rem_euclid(86_400);
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    // 1970-01-01 was a Thursday (4).
    let wday = (days + 4).rem_euclid(7);
    (
        ((rem % 3600) / 60) as u32,
        (rem / 3600) as u32,
        d as u32,
        m as u32,
        wday as u32,
    )
}

/// One step: an action and its input (templates `{{trigger.x}}`, `{{params.x}}`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowStep {
    pub action: String,
    #[serde(default)]
    pub input: Value,
}

/// A flow of actions, loaded.
#[derive(Debug, Clone, PartialEq)]
pub struct TriggerFlow {
    pub name: String,
    pub summary: String,
    pub start: Option<Duration>,
    pub every: Option<Duration>,
    pub cron: Option<Cron>,
    pub matrix: Vec<String>,
    pub roles: Vec<String>,
    pub steps: Vec<FlowStep>,
    pub params: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFlow {
    format: String,
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    params: BTreeMap<String, String>,
    trigger: RawTrigger,
    steps: Vec<FlowStep>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTrigger {
    start: Option<String>,
    every: Option<String>,
    cron: Option<String>,
    #[serde(default)]
    matrix: Vec<String>,
    #[serde(default)]
    roles: Vec<String>,
}

/// Whether a flow document is a flow of actions (it has a `trigger`), not an approval flow.
pub fn is_trigger_flow(yaml: &str) -> bool {
    serde_yaml_ng::from_str::<Value>(yaml)
        .ok()
        .and_then(|v| v.get("trigger").cloned())
        .is_some()
}

impl TriggerFlow {
    /// Parses a flow of actions; `overrides` win over its `params` (the configuration's).
    pub fn from_yaml(yaml: &str, overrides: &BTreeMap<String, String>) -> Result<Self, String> {
        let raw: RawFlow = serde_yaml_ng::from_str(yaml).map_err(|e| format!("flow: {e}"))?;
        if raw.format != stroma_approval::flow::FORMAT {
            return Err(format!(
                "flow {}: format {} (expected {})",
                raw.name,
                raw.format,
                stroma_approval::flow::FORMAT
            ));
        }
        let mut params = raw.params.clone();
        for (k, v) in overrides {
            if params.contains_key(k) {
                params.insert(k.clone(), v.clone());
            }
        }
        let duration = |what: &str, v: &Option<String>| -> Result<Option<Duration>, String> {
            let Some(v) = v else { return Ok(None) };
            let text = params.get(v).cloned().unwrap_or_else(|| v.clone());
            let ms = stroma_approval::flow::parse_duration(&text)
                .map_err(|e| format!("flow {}: trigger {what}: {}", raw.name, e.0))?;
            Ok(Some(Duration::from_millis(u64::try_from(ms).unwrap_or(0))))
        };
        let start = duration("start", &raw.trigger.start)?;
        let every = duration("every", &raw.trigger.every)?;
        if every.is_some_and(|d| d < Duration::from_secs(10)) {
            return Err(format!(
                "flow {}: trigger every: 10 seconds at least",
                raw.name
            ));
        }
        let cron = match &raw.trigger.cron {
            Some(c) => Some(Cron::parse(params.get(c).unwrap_or(c))?),
            None => None,
        };
        for m in &raw.trigger.matrix {
            if !MATRIX_EVENTS.contains(&m.as_str()) {
                return Err(format!(
                    "flow {}: trigger matrix: {m} (one of {})",
                    raw.name,
                    MATRIX_EVENTS.join(", ")
                ));
            }
        }
        for r in &raw.trigger.roles {
            if !ROLE_EVENTS.contains(&r.as_str()) {
                return Err(format!(
                    "flow {}: trigger roles: {r} (one of {})",
                    raw.name,
                    ROLE_EVENTS.join(", ")
                ));
            }
        }
        if start.is_none()
            && every.is_none()
            && cron.is_none()
            && raw.trigger.matrix.is_empty()
            && raw.trigger.roles.is_empty()
        {
            return Err(format!(
                "flow {}: a trigger needs at least one of start, every, cron, matrix, roles",
                raw.name
            ));
        }
        if raw.steps.is_empty() {
            return Err(format!("flow {}: no steps", raw.name));
        }
        for s in &raw.steps {
            if !(s.input.is_object() || s.input.is_null()) {
                return Err(format!(
                    "flow {}: step {}: input must be a map",
                    raw.name, s.action
                ));
            }
        }
        Ok(Self {
            name: raw.name,
            summary: raw.summary,
            start,
            every,
            cron,
            matrix: raw.trigger.matrix,
            roles: raw.trigger.roles,
            steps: raw.steps,
            params,
        })
    }

    /// What triggers it, for people.
    pub fn triggers(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(d) = self.start {
            out.push(format!("{}s after Stroma starts", d.as_secs()));
        }
        if let Some(d) = self.every {
            out.push(format!("every {}s", d.as_secs()));
        }
        if let Some(c) = &self.cron {
            out.push(format!("cron {} (UTC)", c.as_str()));
        }
        for m in &self.matrix {
            out.push(format!("a {m} change made by hand in Matrix"));
        }
        for r in &self.roles {
            out.push(format!("a role {r}"));
        }
        out
    }
}

type Entry = (Arc<TriggerFlow>, bool, &'static str);

/// The flows of actions this Stroma knows, and whether each is on.
#[derive(Debug, Default)]
pub struct FlowRegistry {
    flows: RwLock<BTreeMap<String, Entry>>,
}

impl FlowRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) a flow; `source`: `default` or `created`.
    pub fn add(&self, flow: TriggerFlow, enabled: bool, source: &'static str) {
        if let Ok(mut f) = self.flows.write() {
            f.insert(flow.name.clone(), (Arc::new(flow), enabled, source));
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.flows.read().is_ok_and(|f| f.contains_key(name))
    }

    /// Turns a flow on or off; `false`: no such flow.
    pub fn set_enabled(&self, name: &str, on: bool) -> bool {
        match self.flows.write() {
            Ok(mut f) => match f.get_mut(name) {
                Some(e) => {
                    e.1 = on;
                    true
                }
                None => false,
            },
            Err(_) => false,
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.flows
            .read()
            .map(|f| f.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The flows that are on.
    pub fn enabled(&self) -> Vec<Arc<TriggerFlow>> {
        self.flows
            .read()
            .map(|f| {
                f.values()
                    .filter(|(_, on, _)| *on)
                    .map(|(fl, _, _)| fl.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Every flow, for `flow.list`.
    pub fn describe(&self) -> Vec<Value> {
        self.flows
            .read()
            .map(|f| {
                f.values()
                    .map(|(fl, on, source)| {
                        json!({ "name": fl.name, "summary": fl.summary, "on": on, "source": source,
                                "triggers": fl.triggers(),
                                "actions": fl.steps.iter().map(|s| s.action.clone()).collect::<Vec<_>>() })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Default)]
struct RunState {
    last_every: Option<Instant>,
    started: bool,
    last_cron_minute: Option<i64>,
}

/// Runs the flows of actions: on their times (one [`FlowRunner::tick`] every few seconds) and on
/// the events of Matrix and roles ([`FlowRunner::fire`]).
#[derive(Debug)]
pub struct FlowRunner {
    registry: Arc<FlowRegistry>,
    pipeline: Arc<Pipeline>,
    /// Stroma itself (`@stroma`), the actor of every flow.
    actor: Actor,
    born: Instant,
    state: Mutex<HashMap<String, RunState>>,
}

impl FlowRunner {
    pub fn new(registry: Arc<FlowRegistry>, pipeline: Arc<Pipeline>, stroma: UserId) -> Self {
        Self {
            registry,
            pipeline,
            actor: Actor::person(stroma),
            born: Instant::now(),
            state: Mutex::new(HashMap::new()),
        }
    }

    pub fn registry(&self) -> &Arc<FlowRegistry> {
        &self.registry
    }

    /// Runs the flows whose time came; the number run.
    pub async fn tick(&self) -> usize {
        let now = Instant::now();
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let minute = unix - unix.rem_euclid(60);
        let mut due = Vec::new();
        {
            let Ok(mut st) = self.state.lock() else {
                return 0;
            };
            for f in self.registry.enabled() {
                let s = st.entry(f.name.clone()).or_default();
                let mut run = false;
                if let Some(d) = f.start
                    && !s.started
                    && now.duration_since(self.born) >= d
                {
                    s.started = true;
                    run = true;
                }
                if let Some(d) = f.every {
                    let since = s.last_every.unwrap_or(self.born);
                    if now.duration_since(since) >= d {
                        run = true;
                    }
                }
                if let Some(c) = &f.cron
                    && s.last_cron_minute != Some(minute)
                    && c.matches(minute)
                {
                    s.last_cron_minute = Some(minute);
                    run = true;
                }
                if run {
                    if f.every.is_some() {
                        s.last_every = Some(now);
                    }
                    due.push(f);
                }
            }
        }
        for f in &due {
            self.run(f, json!({ "event": "time" })).await;
        }
        due.len()
    }

    /// Runs the flows listening to `event` of `kind` (`matrix`: `structure`; `roles`: `granted`)
    /// with `trigger`; `true` when at least one ran. A change made by Stroma itself triggers
    /// nothing (depth 1: a flow never starts another one).
    pub async fn fire(&self, kind: &str, event: &str, trigger: Value) -> bool {
        if trigger.get("by").and_then(Value::as_str) == Some(self.actor.user.as_str()) {
            return false;
        }
        let flows: Vec<_> = self
            .registry
            .enabled()
            .into_iter()
            .filter(|f| match kind {
                "matrix" => f.matrix.iter().any(|m| m == event),
                "roles" => f.roles.iter().any(|r| r == event),
                _ => false,
            })
            .collect();
        for f in &flows {
            self.run(f, trigger.clone()).await;
        }
        !flows.is_empty()
    }

    /// Plays a flow's steps, in order, as Stroma; a step that fails stops the flow.
    pub async fn run(&self, flow: &TriggerFlow, trigger: Value) {
        let ctx = json!({ "trigger": trigger, "params": flow.params });
        for (i, s) in flow.steps.iter().enumerate() {
            let input = if s.input.is_null() {
                json!({})
            } else {
                fill(&s.input, &ctx)
            };
            let req = CallRequest {
                actor: self.actor.clone(),
                action: s.action.clone(),
                input,
            };
            match self.pipeline.call(req).await {
                Ok(CallOutcome::Done { output, .. }) => {
                    tracing::debug!(flow = %flow.name, step = i + 1, action = %s.action, output = %output, "flow step done");
                }
                Ok(CallOutcome::Held { call_id, .. }) => {
                    tracing::warn!(flow = %flow.name, step = i + 1, action = %s.action, call = %call_id, "a flow's step waits for an approval: the flow stops there");
                    return;
                }
                Err(f) => {
                    tracing::warn!(flow = %flow.name, step = i + 1, action = %s.action, call = %f.call_id, error = %f.error, "a flow's step failed: the flow stops there");
                    return;
                }
            }
        }
    }
}

#[async_trait]
impl stroma_matrix::inbound::MatrixTriggers for FlowRunner {
    async fn structure_changed(&self, node: &NodeKey) -> bool {
        self.fire(
            "matrix",
            "structure",
            json!({ "event": "matrix.structure", "node": node.to_string() }),
        )
        .await
    }
}

/// A role given: the flows listening to `roles: [granted]` (the news flow) run.
#[async_trait]
impl stroma_authz::rooms::Arrivals for FlowRunner {
    async fn granted(&self, user: &UserId, node: &NodeKey, role: &str, by: Option<&UserId>) {
        self.fire(
            "roles",
            "granted",
            json!({ "event": "role.granted", "user": user.as_str(), "node": node.to_string(),
                    "role": role, "by": by.map(UserId::as_str) }),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_fields() {
        let c = Cron::parse("0 3 * * *").unwrap();
        // 2026-12-11 03:00 UTC
        let t = 1_796_958_000;
        assert_eq!(civil(t).0, 0);
        assert_eq!(civil(t).1, 3);
        assert!(c.matches(t));
        assert!(!c.matches(t + 60));
        let c = Cron::parse("*/15 8-18 * * 1-5").unwrap();
        // 2026-12-11 is a Friday (5).
        assert_eq!(civil(t).4, 5);
        assert!(c.matches(t + 5 * 3600 + 30 * 60));
        assert!(!c.matches(t + 5 * 3600 + 31 * 60));
        assert!(Cron::parse("61 * * * *").is_err());
        assert!(Cron::parse("* * *").is_err());
    }

    #[test]
    fn the_default_flows_load() {
        for (name, yaml) in DEFAULT_FLOWS {
            let f = TriggerFlow::from_yaml(yaml, &BTreeMap::new()).unwrap();
            assert_eq!(f.name, name);
            assert!(is_trigger_flow(yaml));
            for s in &f.steps {
                assert!(
                    crate::instance::STROMA_ONLY.contains(&s.action.as_str()),
                    "{}",
                    s.action
                );
            }
        }
        let r = TriggerFlow::from_yaml(
            DEFAULT_FLOWS[0].1,
            &BTreeMap::from([("every".to_owned(), "120s".to_owned())]),
        )
        .unwrap();
        assert_eq!(r.every, Some(Duration::from_secs(120)));
        assert!(r.cron.is_some() && r.matrix == ["structure"]);
        assert!(!is_trigger_flow(stroma_approval::flow::DEFAULT_FLOW_YAML));
        stroma_approval::flow::Flow::from_yaml(stroma_approval::flow::SETUP_FLOW_YAML).unwrap();
    }

    #[test]
    fn bad_flows_are_refused() {
        let base = "format: stroma.flow.v1\nname: acme/x\n";
        for (y, why) in [
            ("trigger: {}\nsteps: [{action: a.b}]", "at least one"),
            ("trigger: {every: 2s}\nsteps: [{action: a.b}]", "10 seconds"),
            (
                "trigger: {matrix: [chat]}\nsteps: [{action: a.b}]",
                "matrix",
            ),
            (
                "trigger: {cron: \"0 3 * *\"}\nsteps: [{action: a.b}]",
                "five fields",
            ),
            ("trigger: {every: 1h}\nsteps: []", "no steps"),
        ] {
            let e = TriggerFlow::from_yaml(&format!("{base}{y}"), &BTreeMap::new()).unwrap_err();
            assert!(e.contains(why), "{y}: {e}");
        }
    }
}
