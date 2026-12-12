// SPDX-License-Identifier: AGPL-3.0-or-later
//! The minimal flow format, `stroma.flow.v1` (`schemas/flows/flow.v1.schema.json`).
//!
//! A flow says what happens while a call waits: triggers (`held`, `settled`,
//! `graph`) and steps (`solicit`, `wait`, `remind`, `notify`, `expire`,
//! `cancel`), with named delays. Only what approval needs: no variables, no
//! branches, no calls of actions (stroma-flows will extend it).
//!
//! The format has no step that decides. A step named `decide`, `approve` or
//! `reject` (outside the schema) is still loaded: the runner hands it to the core
//! as a decision of the flow, which the core always refuses and records. The
//! guarantee lives in the core, whatever flow runs.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;
use stroma_actions::Decision;

/// The format of this version.
pub const FORMAT: &str = "stroma.flow.v1";
/// The default approval flow of `stroma/default`.
pub const DEFAULT_FLOW: &str = "stroma/default/approval";
pub const DEFAULT_FLOW_YAML: &str = include_str!("../../../models/flows/approval.yaml");
/// The setup's approval flow (stroma-17): every owner named at installation is asked, all are told.
pub const SETUP_FLOW: &str = "stroma/default/setup";
pub const SETUP_FLOW_YAML: &str = include_str!("../../../models/flows/setup.yaml");
/// Changes of the graph a flow may react to.
pub const GRAPH_CHANGES: [&str; 7] = [
    "node.archived",
    "node.moved",
    "node.restored",
    "node.kind_changed",
    "node.parent_added",
    "node.parent_removed",
    "node.renamed",
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("flow: {0}")]
pub struct FlowError(pub String);

/// Who a message goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    /// Who may decide (the holders of `by`, never an agent).
    Approvers,
    /// Who asked.
    Requester,
}

/// One step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Solicit(Audience),
    Remind(Audience),
    Notify(Audience),
    /// A delay since the previous step (a duration or a parameter), or
    /// `deadline`.
    Wait(String),
    Expire,
    Cancel(String),
    /// Not in the format: handed to the core, which refuses it.
    Decide(Decision),
}

/// A graph trigger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphTrigger {
    pub changes: Vec<String>,
    pub steps: Vec<Step>,
}

/// A loaded flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow {
    pub name: String,
    pub summary: String,
    pub params: BTreeMap<String, String>,
    pub deadline: String,
    pub held: Vec<Step>,
    pub settled: Vec<Step>,
    pub graph: Option<GraphTrigger>,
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
    deadline: String,
    on: RawOn,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOn {
    #[serde(default)]
    held: Vec<Value>,
    #[serde(default)]
    settled: Vec<Value>,
    #[serde(default)]
    graph: Option<RawGraph>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGraph {
    changes: Vec<String>,
    steps: Vec<Value>,
}

/// Parses a duration: seconds, or a number with `s`, `m`, `h` or `d`; in ms.
pub fn parse_duration(s: &str) -> Result<i64, FlowError> {
    let t = s.trim();
    let (num, unit) = match t.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => (&t[..i], c),
        _ => (t, 's'),
    };
    let n: i64 = num
        .parse()
        .map_err(|_| FlowError(format!("bad duration {s:?} (e.g. 30s, 15m, 48h, 7d)")))?;
    let unit_ms = match unit {
        's' => 1_000,
        'm' => 60_000,
        'h' => 3_600_000,
        'd' => 86_400_000,
        _ => return Err(FlowError(format!("bad duration unit in {s:?}"))),
    };
    if n < 0 {
        return Err(FlowError(format!("negative duration {s:?}")));
    }
    n.checked_mul(unit_ms)
        .ok_or_else(|| FlowError(format!("duration too long {s:?}")))
}

fn audience(v: &Value, verb: &str) -> Result<Audience, FlowError> {
    match v.as_str() {
        Some("approvers") => Ok(Audience::Approvers),
        Some("requester") => Ok(Audience::Requester),
        _ => Err(FlowError(format!("{verb}: approvers or requester"))),
    }
}

fn step(v: &Value) -> Result<Step, FlowError> {
    let (verb, arg) = match v {
        Value::String(s) => (s.clone(), Value::Null),
        Value::Object(m) if m.len() == 1 => {
            let (k, a) = m
                .iter()
                .next()
                .map(|(k, a)| (k.clone(), a.clone()))
                .unwrap_or_default();
            (k, a)
        }
        _ => return Err(FlowError(format!("a step is one verb: {v}"))),
    };
    Ok(match verb.as_str() {
        "solicit" => Step::Solicit(audience(&arg, "solicit")?),
        "remind" => Step::Remind(audience(&arg, "remind")?),
        "notify" => Step::Notify(audience(&arg, "notify")?),
        "wait" => Step::Wait(
            arg.as_str()
                .ok_or_else(|| FlowError("wait: a delay or deadline".into()))?
                .to_owned(),
        ),
        "expire" => Step::Expire,
        "cancel" => Step::Cancel(arg.as_str().unwrap_or("cancelled by the flow").to_owned()),
        "decide" => Step::Decide(
            arg.as_str()
                .and_then(Decision::parse)
                .unwrap_or(Decision::Approve),
        ),
        "approve" => Step::Decide(Decision::Approve),
        "reject" => Step::Decide(Decision::Reject),
        other => return Err(FlowError(format!("unknown step {other}"))),
    })
}

impl Flow {
    /// Parses a flow (YAML or JSON) and checks it.
    pub fn from_yaml(text: &str) -> Result<Self, FlowError> {
        let raw: RawFlow = serde_yaml_ng::from_str(text).map_err(|e| FlowError(e.to_string()))?;
        if raw.format != FORMAT {
            return Err(FlowError(format!(
                "format {:?}: this Stroma reads {FORMAT}",
                raw.format
            )));
        }
        let name_ok = !raw.name.is_empty()
            && raw.name.len() <= 100
            && raw
                .name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_./-".contains(c));
        if !name_ok {
            return Err(FlowError(format!("bad name {:?}", raw.name)));
        }
        let held = raw
            .on
            .held
            .iter()
            .map(step)
            .collect::<Result<Vec<_>, _>>()?;
        let settled = raw
            .on
            .settled
            .iter()
            .map(step)
            .collect::<Result<Vec<_>, _>>()?;
        if settled.iter().any(|s| !matches!(s, Step::Notify(_))) {
            return Err(FlowError("on.settled: only notify".into()));
        }
        let graph = match raw.on.graph {
            None => None,
            Some(g) => {
                for c in &g.changes {
                    if !GRAPH_CHANGES.contains(&c.as_str()) {
                        return Err(FlowError(format!("on.graph: unknown change {c}")));
                    }
                }
                let steps = g.steps.iter().map(step).collect::<Result<Vec<_>, _>>()?;
                if steps
                    .iter()
                    .any(|s| matches!(s, Step::Wait(_) | Step::Expire | Step::Remind(_)))
                {
                    return Err(FlowError(
                        "on.graph: only cancel, notify and solicit".into(),
                    ));
                }
                Some(GraphTrigger {
                    changes: g.changes,
                    steps,
                })
            }
        };
        let flow = Self {
            name: raw.name,
            summary: raw.summary,
            params: raw.params,
            deadline: raw.deadline,
            held,
            settled,
            graph,
        };
        flow.check_params(&flow.params)?;
        Ok(flow)
    }

    /// A delay: a parameter's value, or a duration.
    pub fn delay_ms(&self, d: &str, params: &BTreeMap<String, String>) -> Result<i64, FlowError> {
        match params.get(d) {
            Some(v) => parse_duration(v),
            None => parse_duration(d),
        }
    }

    /// Time from the hold to the deadline.
    pub fn deadline_ms(&self, params: &BTreeMap<String, String>) -> Result<i64, FlowError> {
        self.delay_ms(&self.deadline, params)
    }

    /// Every delay of the flow resolves with `params`.
    pub fn check_params(&self, params: &BTreeMap<String, String>) -> Result<(), FlowError> {
        for v in params.values() {
            parse_duration(v)?;
        }
        self.deadline_ms(params)?;
        for s in &self.held {
            if let Step::Wait(w) = s
                && w != "deadline"
            {
                self.delay_ms(w, params)?;
            }
        }
        Ok(())
    }
}

/// The flows a daemon knows, by name; the default one always.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flows {
    flows: BTreeMap<String, Flow>,
}

impl Flows {
    /// Stroma's own: `stroma/default/approval` and `stroma/default/setup`.
    pub fn with_default() -> Self {
        let default =
            Flow::from_yaml(DEFAULT_FLOW_YAML).unwrap_or_else(|e| panic!("default flow: {e}"));
        let setup = Flow::from_yaml(SETUP_FLOW_YAML).unwrap_or_else(|e| panic!("setup flow: {e}"));
        Self {
            flows: BTreeMap::from([(default.name.clone(), default), (setup.name.clone(), setup)]),
        }
    }

    /// Adds a flow; a name already known is refused.
    pub fn add(&mut self, flow: Flow) -> Result<(), FlowError> {
        if self.flows.contains_key(&flow.name) {
            return Err(FlowError(format!("two flows are named {}", flow.name)));
        }
        self.flows.insert(flow.name.clone(), flow);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&Flow> {
        self.flows.get(name)
    }

    pub fn default_flow(&self) -> &Flow {
        self.flows
            .get(DEFAULT_FLOW)
            .unwrap_or_else(|| unreachable!("the default flow is always there"))
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.flows.keys()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_flow_asks_reminds_and_expires() {
        let f = Flows::with_default();
        let d = f.default_flow();
        assert_eq!(d.name, DEFAULT_FLOW);
        assert_eq!(
            d.held,
            vec![
                Step::Solicit(Audience::Approvers),
                Step::Wait("remind_after".into()),
                Step::Remind(Audience::Approvers),
                Step::Wait("deadline".into()),
                Step::Expire,
            ]
        );
        assert_eq!(d.deadline_ms(&d.params).unwrap(), 7 * 86_400_000);
        assert_eq!(
            d.delay_ms("remind_after", &d.params).unwrap(),
            48 * 3_600_000
        );
        assert_eq!(d.settled, vec![Step::Notify(Audience::Requester)]);
        assert!(!d.held.iter().any(|s| matches!(s, Step::Decide(_))));
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30").unwrap(), 30_000);
        assert_eq!(parse_duration("30s").unwrap(), 30_000);
        assert_eq!(parse_duration("15m").unwrap(), 900_000);
        assert_eq!(parse_duration("2d").unwrap(), 172_800_000);
        for bad in ["", "x", "3w", "-1s", "1.5h"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bad_flows_are_refused_and_decisions_are_kept_for_the_core() {
        let base = "format: stroma.flow.v1\nname: t\ndeadline: 1h\n";
        assert!(Flow::from_yaml(&format!("{base}on: {{held: [jump]}}\n")).is_err());
        assert!(Flow::from_yaml(&format!("{base}on: {{settled: [expire]}}\n")).is_err());
        assert!(Flow::from_yaml(&format!("{base}on: {{held: [{{wait: soon}}]}}\n")).is_err());
        assert!(
            Flow::from_yaml("format: stroma.flow.v2\nname: t\ndeadline: 1h\non: {}\n").is_err()
        );
        assert!(
            Flow::from_yaml(&format!(
                "{base}on: {{graph: {{changes: [node.exploded], steps: []}}}}\n"
            ))
            .is_err()
        );
        let f = Flow::from_yaml(&format!(
            "{base}on: {{held: [{{decide: approve}}, {{cancel: done}}]}}\n"
        ))
        .unwrap();
        assert_eq!(f.held[0], Step::Decide(Decision::Approve));
        let mut flows = Flows::with_default();
        flows.add(f.clone()).unwrap();
        assert!(flows.add(f).is_err());
    }
}
