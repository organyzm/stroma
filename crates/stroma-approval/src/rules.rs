// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which actions wait for an approval, by whom, with which flow: the
//! `approvals:` of the model (and, from stroma-07, the `approval` of a
//! capability's manifest), as the daemon hands them over.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::flow::{DEFAULT_FLOW, Flow, FlowError, Flows, parse_duration};

/// Who decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum By {
    /// Anyone holding this permission on the call's node.
    Permission(String),
    /// `self`: the person the caller acts for (an agent's user).
    Requester,
    /// `owners`: one of the owners the administrator named at installation
    /// (`[setup] owners`, `stroma init --owner`). Such a call always waits,
    /// even when an owner asks it: the setup and the instance's own settings
    /// are approved explicitly, from a verified device.
    Owners,
}

impl By {
    pub fn parse(s: &str) -> Self {
        match s {
            "self" => Self::Requester,
            "owners" => Self::Owners,
            _ => Self::Permission(s.to_owned()),
        }
    }
}

/// Which calls wait.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum When {
    #[default]
    Always,
    /// Only calls made by an agent.
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub by: By,
    pub when: When,
    /// The flow's name (`None`: the default flow).
    pub flow: Option<String>,
    /// The flow's parameters for this action (`expire_after: 3d`).
    pub params: BTreeMap<String, String>,
    /// The target (its role in the call) whose node `by` is held on (`None`: the call's node). A model's
    /// `approvals.<a>.on`: who may accept on the other side of a joint call (`space.add_parent` on `parent`).
    pub on: Option<String>,
    /// What a decision needs (`confirm: server`: the person's session; default: her device).
    pub level: stroma_graph::ports::held::Level,
}

/// Rules by action name or `prefix.*`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    rules: BTreeMap<String, Rule>,
}

impl Rules {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, pattern: impl Into<String>, rule: Rule) {
        self.rules.insert(pattern.into(), rule);
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Rule)> {
        self.rules.iter()
    }

    /// The rule of `action`: its exact name first, then the longest
    /// matching `prefix.*`.
    pub fn find(&self, action: &str) -> Option<&Rule> {
        if let Some(r) = self.rules.get(action) {
            return Some(r);
        }
        if let Some(r) = stroma_actions::former_names(action).find_map(|f| self.rules.get(f)) {
            return Some(r);
        }
        self.rules
            .iter()
            .filter_map(|(p, r)| {
                let prefix = p.strip_suffix(".*")?;
                let rest = action.strip_prefix(prefix)?;
                rest.starts_with('.').then_some((prefix.len(), r))
            })
            .max_by_key(|(n, _)| *n)
            .map(|(_, r)| r)
    }
}

/// Rules, flows and the delays the configuration sets: what the Gate and the
/// runner share.
#[derive(Debug, Clone)]
pub struct Policy {
    pub rules: Rules,
    pub flows: Arc<Flows>,
    /// Parameters set by the configuration (`[approval.params]`), for every
    /// flow; a rule's own `params` win.
    pub overrides: BTreeMap<String, String>,
    /// The owners named at installation (`[setup] owners`): who decides `by: owners`.
    pub owners: Vec<stroma_graph::UserId>,
}

impl Policy {
    /// The owners named at installation decide the rules `by: owners`.
    pub fn with_owners(mut self, owners: Vec<stroma_graph::UserId>) -> Self {
        self.owners = owners;
        self
    }

    /// Checks that every rule names a known flow and every delay parses.
    pub fn new(
        rules: Rules,
        flows: Flows,
        overrides: BTreeMap<String, String>,
    ) -> Result<Self, FlowError> {
        let p = Self {
            rules,
            flows: Arc::new(flows),
            overrides,
            owners: Vec::new(),
        };
        for (action, rule) in p.rules.iter() {
            let name = rule.flow.as_deref().unwrap_or(DEFAULT_FLOW);
            let flow = p.flows.get(name).ok_or_else(|| {
                FlowError(format!("approvals: {action} names an unknown flow {name}"))
            })?;
            let params = p.params(flow, Some(rule));
            flow.check_params(&params)
                .map_err(|e| FlowError(format!("approvals: {action}: {}", e.0)))?;
        }
        for v in p.overrides.values() {
            parse_duration(v).map_err(|e| FlowError(format!("approval.params: {}", e.0)))?;
        }
        Ok(p)
    }

    /// The flow of a rule (or of a held call, by name); unknown: the default.
    pub fn flow(&self, name: Option<&str>) -> &Flow {
        self.flows
            .get(name.unwrap_or(DEFAULT_FLOW))
            .unwrap_or_else(|| self.flows.default_flow())
    }

    /// The parameters of `flow` for a call under `rule`: the flow's
    /// defaults, then the configuration, then the rule.
    pub fn params(&self, flow: &Flow, rule: Option<&Rule>) -> BTreeMap<String, String> {
        let mut out = flow.params.clone();
        for (k, v) in &self.overrides {
            if out.contains_key(k) {
                out.insert(k.clone(), v.clone());
            }
        }
        if let Some(r) = rule {
            out.extend(r.params.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(by: &str) -> Rule {
        Rule {
            by: By::parse(by),
            when: When::Always,
            flow: None,
            params: BTreeMap::new(),
            on: None,
            level: Default::default(),
        }
    }

    #[test]
    fn exact_names_then_longest_prefix() {
        let mut r = Rules::new();
        r.insert("space.archive", rule("manage"));
        r.insert("mail.*", rule("manage"));
        r.insert("mail.bulk.*", rule("self"));
        assert_eq!(
            r.find("space.archive").unwrap().by,
            By::Permission("manage".into())
        );
        assert!(r.find("space.rename").is_none());
        assert_eq!(
            r.find("mail.send").unwrap().by,
            By::Permission("manage".into())
        );
        assert_eq!(r.find("mail.bulk.send").unwrap().by, By::Requester);
        assert!(r.find("mailx.send").is_none());
        assert!(r.find("mail").is_none());
    }

    #[test]
    fn rule_params_win_over_the_configuration() {
        let flows = Flows::with_default();
        let mut rules = Rules::new();
        let mut fast = rule("manage");
        fast.params.insert("expire_after".into(), "60s".into());
        rules.insert("space.rename", fast.clone());
        let overrides = BTreeMap::from([("remind_after".to_owned(), "1h".to_owned())]);
        let p = Policy::new(rules, flows, overrides).unwrap();
        let flow = p.flow(None);
        let params = p.params(flow, Some(&fast));
        assert_eq!(params["expire_after"], "60s");
        assert_eq!(params["remind_after"], "1h");
        assert_eq!(flow.deadline_ms(&params).unwrap(), 60_000);
        let mut bad = Rules::new();
        let mut r = rule("manage");
        r.flow = Some("nope".into());
        bad.insert("x.y", r);
        assert!(Policy::new(bad, Flows::with_default(), BTreeMap::new()).is_err());
    }
}
