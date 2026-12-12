// SPDX-License-Identifier: AGPL-3.0-or-later
//! The first start (stroma-17): Stroma asks each owner named at installation to set the organisation
//! up, in Impulse.
//!
//! While the setup is pending ([`crate::instance::SetupStatus`]), for each owner: their command
//! center and Impulse are opened; a message in Impulse says what happens, and its thread is the
//! questionnaire (the form of `instance.setup`: the actions they will have, for information, then the
//! organisation's name and the kinds of its spaces, a poll); Stroma's device asks them to verify it
//! (a verification request, emojis on the verification page). The last answer proposes the setup,
//! which waits for one of the owners (`by: owners`): the request and its poll go to every owner's
//! Impulse; once one approves it, it runs, and they are all told. Forms live in memory: after a
//! restart, the questionnaire is sent again (unless a setup already waits for its approval).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use stroma_actions::{Category, Pipeline};
use stroma_graph::UserId;
use stroma_requests::DeviceHandle;

use crate::instance::{SETUP, Settings, SetupStatus};

/// How long a questionnaire waits for its answers (it is sent again after a restart).
pub const QUESTIONNAIRE_TTL_MS: i64 = 30 * 86_400_000;
/// Stroma asks once: its own request does not reach the emojis yet (Element Web accepts it and starts
/// the SAS, Stroma's device does not answer it: docs/ECARTS.md), and a request still pending cancels the
/// one the person starts from Stroma's member (the Matrix rule). The welcome says how to start it.
const VERIFY_AGAIN: Duration = Duration::from_secs(10 * 60);
const VERIFY_TIMES: u32 = 1;

/// The setup worker.
#[derive(Debug, Clone)]
pub struct SetupWorker {
    pub settings: Settings,
    pub owners: Vec<UserId>,
    pub device: DeviceHandle,
    pub pipeline: Arc<Pipeline>,
    pub verify_url: Option<String>,
    /// The default flows of actions the setup starts.
    pub flows: Vec<String>,
    /// The authorization model defines its own kinds: the questionnaire does not ask them.
    pub model_kinds: bool,
}

/// The first sentence of a summary, short.
fn short(s: &str) -> String {
    let first = s.split(". ").next().unwrap_or(s).trim_end_matches('.');
    let mut out: String = first.chars().take(110).collect();
    if out.len() < first.len() {
        out.push('…');
    }
    out
}

/// What the owners will be able to do, by category (nothing to install).
pub fn actions_list(pipeline: &Pipeline) -> String {
    let mut by: BTreeMap<u8, Vec<String>> = BTreeMap::new();
    for d in pipeline.catalog().list() {
        let rank = match d.category {
            Category::Main => 0,
            Category::Expert => 1,
            Category::Internal => continue,
        };
        let word = d.command.clone().unwrap_or_else(|| d.name.clone());
        by.entry(rank)
            .or_default()
            .push(format!("!{word} — {}", short(&d.summary)));
    }
    let mut out = String::from(
        "📋 What you and your members will be able to do, from your command centers (nothing to install: every action comes with Stroma):\n",
    );
    for (rank, title) in [
        (0u8, "Main actions (!help):"),
        (1, "Expert actions (!help expert):"),
    ] {
        if let Some(list) = by.get_mut(&rank) {
            list.sort();
            out.push('\n');
            out.push_str(title);
            out.push('\n');
            for l in list.iter() {
                out.push_str("• ");
                out.push_str(l);
                out.push('\n');
            }
        }
    }
    out
}

fn intro(verify_url: Option<&str>, others: &[String]) -> String {
    let verify = verify_url.map_or_else(
        || "on Stroma's verification page".to_owned(),
        |u| format!("on {u}"),
    );
    let others = if others.is_empty() {
        String::new()
    } else {
        format!(
            " The other owners ({}) got the same questions: the first answers are enough.",
            others.join(", ")
        )
    };
    format!(
        "👋 Welcome! Stroma is installed and you are one of the owners of this organisation. Let's set it up: answer \
         the questions in the thread of this message (the name of your organisation, then how its spaces nest).{others} \
         Then one owner approves the setup, here, with a poll. To approve, Stroma must know your device: accept the \
         verification request Stroma sent you (or open the member Stroma in your command center → Verify) and compare \
         the emojis with those shown {verify}."
    )
}

#[derive(Default)]
struct Asked {
    questionnaire: BTreeSet<UserId>,
    verification: BTreeMap<UserId, (Instant, u32)>,
}

impl SetupWorker {
    /// Runs until the setup is done (or there is none).
    pub async fn run(self) {
        let mut asked = Asked::default();
        let mut logged = BTreeSet::new();
        loop {
            match self.settings.setup(true).await {
                Ok(SetupStatus::Pending) => {}
                Ok(s) => {
                    tracing::info!(setup = s.as_str(), "setup: nothing to ask");
                    return;
                }
                Err(e) => tracing::warn!(error = %e, "setup: cannot read its state"),
            }
            if self.device.is_ready() {
                self.pass(&mut asked, &mut logged).await;
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    }

    async fn pass(&self, asked: &mut Asked, logged: &mut BTreeSet<String>) {
        let waiting = self.settings.setup_waiting().await.ok().flatten();
        // Spaces made without the setup (an organisation created from the API or the command line):
        // the instance is configured; the setup is no longer offered.
        if waiting.is_none() && self.settings.node_count().await.is_ok_and(|n| n > 0) {
            let v =
                json!({ "status": "skipped", "reason": "spaces were created without the setup" });
            if self.settings.set("setup", &v, None).await.is_ok() {
                tracing::info!(
                    "setup: spaces exist without it, skipped (an instance already configured)"
                );
            }
            return;
        }
        for owner in &self.owners {
            if !asked.questionnaire.contains(owner) {
                let others: Vec<String> = self
                    .owners
                    .iter()
                    .filter(|o| *o != owner)
                    .map(ToString::to_string)
                    .collect();
                let result = if let Some(call) = &waiting {
                    // A setup already waits: its request (and poll) is in Impulse.
                    use stroma_matrix::inbound::SecureRooms as _;
                    tracing::info!(owner = %owner, call = %call, "setup: a proposal already waits for approval");
                    self.device.open_for(owner).await.map(|_| String::new())
                } else if !self.device.has_device(owner).await {
                    // Not signed in anywhere yet: the rooms and the questionnaire wait (a message
                    // encrypted before their first device exists could never be read by it).
                    if logged.insert(format!("d{owner}")) {
                        tracing::info!(owner = %owner, "setup: waiting for the owner's first device before the questionnaire");
                    }
                    continue;
                } else {
                    let mut input = json!({ "owners": others, "flows": self.flows });
                    let mut missing = vec!["name".to_owned()];
                    if self.model_kinds {
                        input["kinds"] = json!("model");
                    } else {
                        missing.push("kinds".to_owned());
                    }
                    self.device
                        .start_form(
                            owner,
                            &intro(self.verify_url.as_deref(), &others),
                            Some(&actions_list(&self.pipeline)),
                            SETUP,
                            input,
                            missing,
                            false,
                            QUESTIONNAIRE_TTL_MS,
                        )
                        .await
                };
                match result {
                    Ok(root) => {
                        if !root.is_empty() {
                            tracing::info!(owner = %owner, thread = %root, "setup: questionnaire sent in Impulse");
                        }
                        asked.questionnaire.insert(owner.clone());
                    }
                    Err(e) => {
                        if logged.insert(format!("q{owner}")) {
                            tracing::info!(owner = %owner, error = %e, "setup: questionnaire not sent yet (retried)");
                        }
                    }
                }
            }
            // The request is an event of a room they share: asked once they are in Impulse.
            if !asked.questionnaire.contains(owner)
                || self.device.is_verified(owner).await
                || !self.device.has_joined(owner).await
            {
                continue;
            }
            let again = match asked.verification.get(owner) {
                None => true,
                Some((at, n)) => *n < VERIFY_TIMES && at.elapsed() >= VERIFY_AGAIN,
            };
            if !again {
                continue;
            }
            match self.device.request_verification(owner).await {
                Ok(_) => {
                    let n = asked.verification.get(owner).map_or(0, |(_, n)| *n) + 1;
                    asked
                        .verification
                        .insert(owner.clone(), (Instant::now(), n));
                }
                Err(e) => {
                    if logged.insert(format!("v{owner}")) {
                        tracing::info!(owner = %owner, error = %e, "setup: verification not asked yet (retried)");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_intro_is_plain_and_names_the_others() {
        let t = intro(
            Some("https://stroma.acme.example/_stroma/verify"),
            &["@tom:acme.example".into()],
        );
        assert!(
            t.contains("@tom:acme.example") && t.contains("/_stroma/verify"),
            "{t}"
        );
        assert!(!t.contains('{') && !t.contains("call"), "{t}");
        assert_eq!(
            short("Create a space under a parent. More."),
            "Create a space under a parent"
        );
    }
}
