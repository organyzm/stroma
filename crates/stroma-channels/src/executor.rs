// SPDX-License-Identifier: AGPL-3.0-or-later
//! The actions of channels, in the single write path: each write and its journal entry in one
//! transaction; what the outside services must then see (announcements, private places) follows the
//! commit, in a task of its own.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_actions::{ExecCall, ExecError, ExecMode, ExecOutput, Executor};
use stroma_graph::ports::store::{CallStatus, JournalEntry};
use stroma_graph::{Actor, NodeKey, UserId};

use crate::caps::Host as HostCap;
use crate::model::PlaceSpec;
use crate::store::{Host, Identity, Link};
use crate::{
    CHANNEL_ADMIT, CHANNEL_ATTACH_HOST, CHANNEL_CREATE_PLACE, CHANNEL_DETACH_HOST, CHANNEL_LINK,
    CHANNEL_UNLINK, Channels, IDENTITY_BIND, IDENTITY_UNBIND, Unlinked, connector, matrix,
};

#[derive(Debug, Clone)]
pub struct ChannelExecutor {
    ch: Arc<Channels>,
}

fn s<'a>(input: &'a Value, k: &str) -> Option<&'a str> {
    input
        .get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn done(journal: &JournalEntry, output: &Value) -> JournalEntry {
    let mut e = journal.clone();
    e.status = CallStatus::Done;
    e.output = Some(output.clone());
    e
}

fn out(output: Value) -> ExecOutput {
    ExecOutput {
        node: None,
        changes: Vec::new(),
        output,
    }
}

impl ChannelExecutor {
    pub fn new(ch: Arc<Channels>) -> Self {
        Self { ch }
    }

    fn account(&self, input: &Value) -> Result<&crate::Account, ExecError> {
        let id =
            s(input, "channel").ok_or_else(|| ExecError::Invalid("name the channel".into()))?;
        self.ch.account(id).ok_or_else(|| {
            ExecError::Invalid(format!("no channel {id} on this Stroma ({})", self.known()))
        })
    }

    fn known(&self) -> String {
        let all: Vec<&str> = self.ch.accounts.keys().map(String::as_str).collect();
        if all.is_empty() {
            "none configured".into()
        } else {
            format!("channels: {}", all.join(", "))
        }
    }

    /// The node named by `node`: it exists, is not archived and is not of an encrypted kind.
    async fn linkable(&self, input: &Value) -> Result<stroma_graph::Node, ExecError> {
        let raw =
            s(input, "node").ok_or_else(|| ExecError::Invalid("name the space (node)".into()))?;
        let key = self
            .ch
            .resolve(raw)
            .await
            .ok_or_else(|| ExecError::NotFound(format!("no space {raw}")))?;
        let node = self
            .ch
            .node(&key)
            .await
            .ok_or_else(|| ExecError::NotFound(format!("no space {raw}")))?;
        if self.ch.encrypted(&node) {
            return Err(ExecError::Invalid(format!(
                "{} is of an encrypted kind ({}): a place outside would read what is said there, it is never linked",
                node.name, node.kind
            )));
        }
        if self.ch.archived(&node.key).await {
            return Err(ExecError::Invalid(format!("{} is archived", node.name)));
        }
        Ok(node)
    }

    async fn link(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let acc = self.account(&call.input)?.clone();
        let node = self.linkable(&call.input).await?;
        let place = s(&call.input, "place")
            .ok_or_else(|| ExecError::Invalid("name the place".into()))?
            .to_owned();
        if let Some(l) = self.ch.store.live_link_at(&acc.id, &place).await? {
            return Err(ExecError::Invalid(format!(
                "this place is already linked to {}",
                l.node
            )));
        }
        let link = Link {
            id: format!("chl_{}", uuid::Uuid::now_v7().simple()),
            node: node.key.clone(),
            channel: acc.id.clone(),
            place,
            place_name: s(&call.input, "place_name").unwrap_or_default().to_owned(),
            host: s(&call.input, "host").map(str::to_owned),
            created_place: false,
            created_by: call.actor.user.clone(),
            call_id: call.call_id.clone(),
            created_at_ms: call.now_ms,
            ended_at_ms: None,
        };
        let output = json!({ "link": link.id, "node": node.id().to_string(), "channel": link.channel, "place": link.place });
        if mode == ExecMode::Commit {
            self.ch
                .store
                .link_insert(&link, &done(journal, &output))
                .await?;
            tracing::info!(link = %link.id, node = %link.node, channel = %link.channel, "place linked");
            tokio::spawn(connector::after_link(
                self.ch.clone(),
                link,
                call.actor.user.clone(),
            ));
        }
        Ok(out(output))
    }

    async fn create_place(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let acc = self.account(&call.input)?.clone();
        let caps = acc.adapter.caps();
        if !caps.create_place {
            return Err(ExecError::Invalid(format!(
                "{} cannot create places: add the connector to a place and write {}connect there",
                acc.adapter.label(),
                self.ch.cfg.prefix
            )));
        }
        let node = self.linkable(&call.input).await?;
        // A host attached to the node or above (Discord: the server the bot was installed in).
        let mut host: Option<Host> = None;
        if caps.host == HostCap::Required {
            let mut line = self.ch.ancestors(&node.key).await;
            line.push(node.key.clone());
            let hosts = self.ch.store.hosts(&acc.id).await?;
            host = hosts.into_iter().find(|h| line.contains(&h.node));
            if host.is_none() {
                return Err(ExecError::Invalid(format!(
                    "install the connector of {} for this organisation first (channel.attach_host): no host is attached to this space or above",
                    acc.adapter.label()
                )));
            }
        }
        // Its group: the node of the first level under the host's node (Discord: a category).
        let group = match &host {
            Some(h) if h.node != node.key => {
                let mut g = node.clone();
                let mut found = None;
                for _ in 0..64 {
                    if g.parents.first() == Some(&h.node) {
                        found = Some(g.name.clone());
                        break;
                    }
                    let Some(p) = g.parents.first().cloned() else {
                        break;
                    };
                    let Some(n) = self.ch.node(&p).await else {
                        break;
                    };
                    g = n;
                }
                found
            }
            _ => None,
        };
        let public = self.ch.queries.visibility(&node.key).await?.as_deref() == Some("public");
        let spec = PlaceSpec {
            name: s(&call.input, "name").map_or_else(|| node.name.clone(), str::to_owned),
            host: host.as_ref().map(|h| h.host.clone()),
            group,
            private: caps.place_acl && !public,
            topic: node.description.clone(),
        };
        if mode == ExecMode::DryRun {
            return Ok(out(
                json!({ "would_create": spec, "channel": acc.id, "node": node.id().to_string() }),
            ));
        }
        let made = acc
            .adapter
            .create_place(&spec)
            .await
            .map_err(|e| ExecError::Failed(e.to_string()))?;
        let link = Link {
            id: format!("chl_{}", uuid::Uuid::now_v7().simple()),
            node: node.key.clone(),
            channel: acc.id.clone(),
            place: made.place.clone(),
            place_name: made.name.clone(),
            host: spec.host.clone(),
            created_place: true,
            created_by: call.actor.user.clone(),
            call_id: call.call_id.clone(),
            created_at_ms: call.now_ms,
            ended_at_ms: None,
        };
        let output = json!({ "link": link.id, "place": made.place, "name": made.name, "invite": made.invite,
                             "private": spec.private, "group": spec.group, "host": spec.host, "node": node.id().to_string() });
        self.ch
            .store
            .link_insert(&link, &done(journal, &output))
            .await?;
        tracing::info!(link = %link.id, node = %link.node, channel = %link.channel, "place created and linked");
        tokio::spawn(connector::after_link(
            self.ch.clone(),
            link,
            call.actor.user.clone(),
        ));
        Ok(out(output))
    }

    async fn unlink(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let raw = s(&call.input, "node")
            .ok_or_else(|| ExecError::Invalid("name the space (node)".into()))?;
        let key = self
            .ch
            .resolve(raw)
            .await
            .ok_or_else(|| ExecError::NotFound(format!("no space {raw}")))?;
        let channel = s(&call.input, "channel");
        let place = s(&call.input, "place");
        let links: Vec<Link> = self
            .ch
            .store
            .live_links()
            .await?
            .into_iter()
            .filter(|l| {
                l.node == key
                    && channel.is_none_or(|c| l.channel == c)
                    && place.is_none_or(|p| l.place == p)
            })
            .collect();
        if links.is_empty() {
            return Err(ExecError::NotFound(
                "no place is linked to this space".into(),
            ));
        }
        let ids: Vec<&str> = links.iter().map(|l| l.id.as_str()).collect();
        let output = json!({ "ended": ids });
        if mode == ExecMode::Commit {
            let entry = done(journal, &output);
            for (i, l) in links.iter().enumerate() {
                // One journal entry for the call, with the first write.
                self.ch
                    .store
                    .link_end(
                        &l.id,
                        &call.actor.user,
                        call.now_ms,
                        (i == 0).then_some(&entry),
                    )
                    .await?;
            }
            for l in links {
                tokio::spawn(connector::after_unlink(
                    self.ch.clone(),
                    l,
                    call.actor.user.clone(),
                    false,
                ));
            }
        }
        Ok(out(output))
    }

    async fn admit(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let id =
            s(&call.input, "link").ok_or_else(|| ExecError::Invalid("name the link".into()))?;
        let link = self
            .ch
            .store
            .link(id)
            .await?
            .filter(|l| l.ended_at_ms.is_none())
            .ok_or_else(|| ExecError::NotFound(format!("no live link {id}")))?;
        // Entries are let in on the authority of who linked the place (she accepted that people of the place
        // enter as guests): only her calls, and the connector makes them.
        if call.actor.user != link.created_by {
            return Err(ExecError::Invalid(
                "entries are declared by the connector, for the person who linked the place".into(),
            ));
        }
        let acc = self
            .ch
            .account(&link.channel)
            .ok_or_else(|| ExecError::NotFound(format!("no channel {}", link.channel)))?;
        let ext = s(&call.input, "external_id")
            .ok_or_else(|| ExecError::Invalid("name the outside account".into()))?;
        let filtered = call
            .input
            .get("admin")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let bound = self
            .ch
            .store
            .identity(acc.adapter.platform(), ext)
            .await?
            .map(|(i, _)| i);
        let audience = self
            .ch
            .access
            .audience(&link.node)
            .await
            .map_err(|e| ExecError::Failed(e.to_string()))?;
        let (decision, user) = match &bound {
            Some(i) if audience.members.contains(&i.user) => ("member", i.user.clone()),
            Some(i) => ("request", i.user.clone()),
            None if self.ch.cfg.unlinked == Unlinked::Guest => {
                ("guest", self.ch.guest_of(acc.adapter.platform(), ext))
            }
            None => ("refused", self.ch.guest_of(acc.adapter.platform(), ext)),
        };
        let output = json!({ "decision": decision, "user": user.as_str(), "link": link.id,
                             "how": if filtered { "filtered" } else { "declared" } });
        if mode == ExecMode::Commit {
            self.ch.store.journal(&done(journal, &output)).await?;
        }
        Ok(out(output))
    }

    async fn bind(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        if call.actor.is_agent() {
            return Err(ExecError::Invalid("an agent never links accounts".into()));
        }
        let acc = self.account(&call.input)?.clone();
        let ext = s(&call.input, "external_id")
            .ok_or_else(|| ExecError::Invalid("name the outside account".into()))?;
        let pid = s(&call.input, "pending")
            .ok_or_else(|| ExecError::Invalid("name the pending session (sign in first)".into()))?;
        let p = self.ch.store.pending(pid).await?.ok_or_else(|| {
            ExecError::NotFound("this sign-in is unknown or ended: sign in again".into())
        })?;
        if p.user != call.actor.user || p.external_id != ext || p.platform != acc.adapter.platform()
        {
            return Err(ExecError::NotFound(
                "this sign-in is unknown or ended: sign in again".into(),
            ));
        }
        if p.expires_at_ms < call.now_ms {
            return Err(ExecError::Invalid(
                "this sign-in expired: sign in again".into(),
            ));
        }
        let identity = Identity {
            platform: p.platform.clone(),
            external_id: p.external_id.clone(),
            user: p.user.clone(),
            device_id: p.device_id.clone(),
            name: p.name.clone(),
            call_id: call.call_id.clone(),
            created_at_ms: call.now_ms,
        };
        let output = json!({ "channel": acc.id, "platform": identity.platform, "external_id": identity.external_id,
                             "user": identity.user.as_str(), "device": identity.device_id });
        if mode == ExecMode::Commit {
            let session = self
                .ch
                .sealer
                .open(&p.session, &p.id)
                .map_err(|e| ExecError::Failed(e.to_string()))?;
            let sealed = self
                .ch
                .sealer
                .seal(&session, &identity.row())
                .map_err(|e| ExecError::Failed(e.to_string()))?;
            // A former identity of this outside account (another Matrix account): its session ends.
            if let Some((old, old_sealed)) = self
                .ch
                .store
                .identity(&identity.platform, &identity.external_id)
                .await?
                && let (Some(mas), Ok(s)) =
                    (&self.ch.mas, self.ch.sealer.open(&old_sealed, &old.row()))
                && old.device_id != identity.device_id
            {
                let _ = mas.revoke(&s).await;
            }
            self.ch
                .store
                .bind(&identity, &sealed, &p.id, &done(journal, &output))
                .await?;
            tracing::info!(platform = %identity.platform, user = %identity.user, device = %identity.device_id, "outside account linked");
            // What follows the linking (her own space, its agent) is asked as her, with the proof of
            // the device the linking was confirmed from, carried by this call (as a capability's
            // sub-calls are): never more than she may do.
            let mut by = call.actor.clone();
            by.proof = call.actor.proof.carried_by(&call.call_id);
            tokio::spawn(connector::after_bind(
                self.ch.clone(),
                acc.id.clone(),
                identity,
                by,
            ));
        }
        Ok(out(output))
    }

    async fn unbind(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let acc = self.account(&call.input)?.clone();
        let platform = acc.adapter.platform().to_owned();
        let me = call.actor.caller().clone();
        let mine: Vec<Identity> = self
            .ch
            .store
            .identities_of(&me)
            .await?
            .into_iter()
            .filter(|i| {
                i.platform == platform
                    && s(&call.input, "external_id").is_none_or(|e| e == i.external_id)
            })
            .collect();
        if mine.is_empty() {
            return Err(ExecError::NotFound(format!(
                "no account of {} is linked to {me}",
                acc.adapter.label()
            )));
        }
        let ids: Vec<&str> = mine.iter().map(|i| i.external_id.as_str()).collect();
        let output = json!({ "channel": acc.id, "unlinked": ids, "user": me.as_str() });
        if mode == ExecMode::Commit {
            let entry = done(journal, &output);
            for (n, i) in mine.iter().enumerate() {
                // Its session ends first: the device leaves the person's list.
                if let (Some(mas), Some((_, sealed))) = (
                    &self.ch.mas,
                    self.ch.store.identity(&i.platform, &i.external_id).await?,
                ) && let Ok(sess) = self.ch.sealer.open(&sealed, &i.row())
                    && let Err(e) = mas.revoke(&sess).await
                {
                    tracing::warn!(error = %e, "the session of an unlinked account could not be revoked");
                }
                self.ch
                    .store
                    .unbind(&i.platform, &i.external_id, (n == 0).then_some(&entry))
                    .await?;
            }
            for i in mine {
                tokio::spawn(connector::after_unbind(self.ch.clone(), acc.id.clone(), i));
            }
        }
        Ok(out(output))
    }

    async fn attach_host(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let acc = self.account(&call.input)?.clone();
        if acc.adapter.caps().host != HostCap::Required {
            return Err(ExecError::Invalid(format!(
                "{} has no level above its places",
                acc.adapter.label()
            )));
        }
        let raw = s(&call.input, "node")
            .ok_or_else(|| ExecError::Invalid("name the space (node)".into()))?;
        let key: NodeKey = self
            .ch
            .resolve(raw)
            .await
            .ok_or_else(|| ExecError::NotFound(format!("no space {raw}")))?;
        let host = s(&call.input, "host")
            .ok_or_else(|| ExecError::Invalid("name the host".into()))?
            .to_owned();
        // A host the operator installed the connector in himself (configuration): no proof.
        let operator = s(&call.input, "proof").is_none() && acc.hosts.iter().any(|h| h == &host);
        if !operator {
            self.proven(call, mode, &acc.id, &host).await?;
        }
        let h = Host {
            channel: acc.id.clone(),
            host: host.clone(),
            node: key.clone(),
            created_by: call.actor.user.clone(),
            call_id: call.call_id.clone(),
            created_at_ms: call.now_ms,
        };
        let output = json!({ "channel": acc.id, "host": host, "node": key.as_str(),
                             "by": if operator { "operator" } else { "installation" } });
        if mode == ExecMode::Commit {
            self.ch
                .store
                .host_attach(&h, &done(journal, &output))
                .await?;
        }
        Ok(out(output))
    }

    /// The proof of an installation: its way back (one-time, for this person and this host).
    async fn proven(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        channel: &str,
        host: &str,
    ) -> Result<(), ExecError> {
        let proof = s(&call.input, "proof").ok_or_else(|| {
            ExecError::Invalid(
                "install the connector first: its installation gives the proof".into(),
            )
        })?;
        let fits = |t: &crate::store::Token| {
            t.kind == "host"
                && t.channel == channel
                && t.data.get("host").and_then(Value::as_str) == Some(host)
                && t.data.get("user").and_then(Value::as_str) == Some(call.actor.user.as_str())
        };
        let refused = || {
            ExecError::Invalid(
                "this installation proof is unknown, used or expired: install again".into(),
            )
        };
        // Checked before it is used: someone else's attempt never spends it.
        if !self
            .ch
            .store
            .token_peek(&matrix::hash(proof), call.now_ms)
            .await?
            .is_some_and(|t| fits(&t))
        {
            return Err(refused());
        }
        if mode == ExecMode::Commit
            && !self
                .ch
                .store
                .token_take(&matrix::hash(proof), call.now_ms)
                .await?
                .is_some_and(|t| fits(&t))
        {
            return Err(refused());
        }
        Ok(())
    }

    async fn detach_host(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let acc = self.account(&call.input)?.clone();
        let raw = s(&call.input, "node")
            .ok_or_else(|| ExecError::Invalid("name the space (node)".into()))?;
        let key = self
            .ch
            .resolve(raw)
            .await
            .ok_or_else(|| ExecError::NotFound(format!("no space {raw}")))?;
        let host =
            s(&call.input, "host").ok_or_else(|| ExecError::Invalid("name the host".into()))?;
        if !self
            .ch
            .store
            .hosts(&acc.id)
            .await?
            .iter()
            .any(|h| h.host == host && h.node == key)
        {
            return Err(ExecError::NotFound(
                "this host is not attached to this space".into(),
            ));
        }
        let output =
            json!({ "channel": acc.id, "host": host, "node": key.as_str(), "detached": true });
        if mode == ExecMode::Commit {
            self.ch
                .store
                .host_detach(&acc.id, host, &done(journal, &output))
                .await?;
        }
        Ok(out(output))
    }
}

/// Who made a call, for messages.
pub fn who(actor: &Actor) -> &UserId {
    actor.caller()
}

#[async_trait]
impl Executor for ChannelExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        match call.action.as_str() {
            CHANNEL_LINK => self.link(call, mode, journal).await,
            CHANNEL_CREATE_PLACE => self.create_place(call, mode, journal).await,
            CHANNEL_UNLINK => self.unlink(call, mode, journal).await,
            CHANNEL_ADMIT => self.admit(call, mode, journal).await,
            IDENTITY_BIND => self.bind(call, mode, journal).await,
            IDENTITY_UNBIND => self.unbind(call, mode, journal).await,
            CHANNEL_ATTACH_HOST => self.attach_host(call, mode, journal).await,
            CHANNEL_DETACH_HOST => self.detach_host(call, mode, journal).await,
            other => Err(ExecError::Unsupported(other.to_owned())),
        }
    }
}
