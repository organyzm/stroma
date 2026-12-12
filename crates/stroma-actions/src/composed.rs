// SPDX-License-Identifier: AGPL-3.0-or-later
//! The executor `actions`: an action made of other actions (its manifest's
//! `[[steps]]`). Each step is a call of its own through the whole path, for the
//! person who launched the composed action: her rights decide every step, so a
//! composed action never gives more than she has (decision 14). A step must be
//! declared in `depends_on`; composed actions nest at most [`MAX_DEPTH`] deep;
//! every step is journaled under the composed call (`parent_call`). A step that
//! fails or waits for an approval stops the sequence: the steps before it stay
//! done (they are journaled), the ones after it do not run.

use std::future::Future;
use std::pin::Pin;

use serde_json::{Map, Value, json};
use stroma_graph::Actor;
use stroma_graph::ports::store::{CallStatus, JournalEntry};

use crate::descriptor::ActionDescriptor;
use crate::journal;
use crate::manifest::MAX_DEPTH;
use crate::pipeline::{CallError, CallFailure, CallOutcome, CallRequest, Pipeline};

type Boxed<'a> = Pin<Box<dyn Future<Output = Result<CallOutcome, CallFailure>> + Send + 'a>>;

/// The value at `path` (`input.x`, `steps.0.output.y`) of `ctx`.
fn lookup<'a>(ctx: &'a Value, path: &str) -> Option<&'a Value> {
    let mut v = ctx;
    for part in path.split('.') {
        v = match v {
            Value::Object(m) => m.get(part)?,
            Value::Array(a) => a.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(v)
}

/// A step's input with its `{{…}}` replaced from `ctx`: a whole string by the
/// value (absent: the field is left out), else inside the text.
pub fn fill(template: &Value, ctx: &Value) -> Value {
    match template {
        Value::String(s) => {
            let t = s.trim();
            if let Some(path) = t.strip_prefix("{{").and_then(|r| r.strip_suffix("}}"))
                && !path.contains("{{")
            {
                return lookup(ctx, path.trim()).cloned().unwrap_or(Value::Null);
            }
            let mut out = String::new();
            let mut rest = s.as_str();
            while let Some(i) = rest.find("{{") {
                out.push_str(&rest[..i]);
                let after = &rest[i + 2..];
                let Some(j) = after.find("}}") else {
                    out.push_str(&rest[i..]);
                    rest = "";
                    break;
                };
                match lookup(ctx, after[..j].trim()) {
                    Some(Value::String(v)) => out.push_str(v),
                    Some(Value::Null) | None => {}
                    Some(v) => out.push_str(&v.to_string()),
                }
                rest = &after[j + 2..];
            }
            out.push_str(rest);
            Value::String(out)
        }
        Value::Object(m) => {
            let mut o = Map::new();
            for (k, v) in m {
                let v = fill(v, ctx);
                if !v.is_null() {
                    o.insert(k.clone(), v);
                }
            }
            Value::Object(o)
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| fill(v, ctx)).collect()),
        v => v.clone(),
    }
}

impl Pipeline {
    fn call_boxed(&self, req: CallRequest, parent: String, depth: usize) -> Boxed<'_> {
        Box::pin(self.call_in(req, Some(parent), depth))
    }

    /// Runs a composed action's steps for `actor`, then journals it as done
    /// with what each step answered.
    pub(crate) async fn run_composed(
        &self,
        desc: &ActionDescriptor,
        req: &CallRequest,
        actor: &Actor,
        call_id: &str,
        entry: JournalEntry,
        depth: usize,
    ) -> Result<CallOutcome, CallError> {
        if depth >= MAX_DEPTH {
            return Err(CallError::Refused(format!(
                "composed actions nest deeper than {MAX_DEPTH} levels"
            )));
        }
        let mut done: Vec<Value> = Vec::new();
        let mut changes = Vec::new();
        let mut node = None;
        for (i, step) in desc.steps.iter().enumerate() {
            let n = i + 1;
            let Some(name) = self.catalog.canonical(&step.action) else {
                return Err(CallError::Unavailable(format!(
                    "step {n}: {} is not in the catalog",
                    step.action
                )));
            };
            let declared = desc
                .depends_on
                .iter()
                .any(|d| self.catalog.canonical(d).as_deref() == Some(name.as_str()));
            if !declared {
                return Err(CallError::Refused(format!(
                    "step {n}: {name} is not declared in depends_on"
                )));
            }
            let ctx = json!({ "input": req.input, "steps": done, "actor": actor.user.as_str() });
            if let Some(path) = &step.for_each {
                // One call per item; the answers are one entry of `steps`.
                let items = lookup(
                    &ctx,
                    path.trim()
                        .trim_start_matches("{{")
                        .trim_end_matches("}}")
                        .trim(),
                )
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
                let mut answers = Vec::new();
                for item in items {
                    let mut c = ctx.clone();
                    c["item"] = item;
                    let child = CallRequest {
                        actor: actor.clone(),
                        action: name.clone(),
                        input: fill(&step.input, &c),
                    };
                    match self.call_boxed(child, call_id.to_owned(), depth + 1).await {
                        Ok(CallOutcome::Done {
                            call_id: c,
                            node: nd,
                            changes: ch,
                            output,
                        }) => {
                            answers.push(json!({
                                "call_id": c, "node": nd.as_ref().map(ToString::to_string), "output": output,
                            }));
                            changes.extend(ch);
                        }
                        Ok(CallOutcome::Held { call_id: c, reason }) => {
                            return Err(CallError::Executor(format!(
                                "step {n} ({name}) waits for an approval (call {c}: {reason}); the steps after it did not run"
                            )));
                        }
                        Err(f) => {
                            let why = format!("step {n} ({name}), call {}: {}", f.call_id, f.error);
                            return Err(match f.error {
                                CallError::Refused(_) => CallError::Refused(why),
                                CallError::Denied(_) => CallError::Denied(why),
                                _ => CallError::Executor(why),
                            });
                        }
                    }
                }
                done.push(json!({ "action": name, "items": answers }));
                continue;
            }
            let child = CallRequest {
                actor: actor.clone(),
                action: name.clone(),
                input: fill(&step.input, &ctx),
            };
            match self.call_boxed(child, call_id.to_owned(), depth + 1).await {
                Ok(CallOutcome::Done {
                    call_id: c,
                    node: nd,
                    changes: ch,
                    output,
                }) => {
                    done.push(json!({
                        "action": name, "call_id": c,
                        "node": nd.as_ref().map(ToString::to_string), "output": output,
                    }));
                    changes.extend(ch);
                    if nd.is_some() {
                        node = nd;
                    }
                }
                Ok(CallOutcome::Held { call_id: c, reason }) => {
                    return Err(CallError::Executor(format!(
                        "step {n} ({name}) waits for an approval (call {c}: {reason}); the steps after it did not run"
                    )));
                }
                Err(f) => {
                    let why = format!("step {n} ({name}), call {}: {}", f.call_id, f.error);
                    return Err(match f.error {
                        CallError::Refused(_) => CallError::Refused(why),
                        CallError::Denied(_) => CallError::Denied(why),
                        _ => CallError::Executor(why),
                    });
                }
            }
        }
        let output = json!({ "steps": done });
        let mut e = entry;
        e.status = CallStatus::Done;
        e.output = Some(output.clone());
        journal::record(self.store.as_ref(), &e).await?;
        Ok(CallOutcome::Done {
            call_id: call_id.to_owned(),
            node,
            changes,
            output,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_take_values_and_text() {
        let ctx = json!({"input": {"name": "Dupont", "node": "k3x9a2", "n": 3},
                          "steps": [{"node": "dupont~k3x9a2", "output": {"id": "x"}}]});
        let t = json!({"name": "{{input.name}}", "parent": "{{ steps.0.node }}",
                        "title": "Project {{input.name}} ({{input.n}})", "missing": "{{input.nope}}",
                        "list": ["{{steps.0.output.id}}"]});
        assert_eq!(
            fill(&t, &ctx),
            json!({"name": "Dupont", "parent": "dupont~k3x9a2", "title": "Project Dupont (3)",
                   "list": ["x"]})
        );
    }
}
