// SPDX-License-Identifier: AGPL-3.0-or-later
//! The fake adapter: a service in memory, with a sheet of capabilities that can be changed (with or
//! without posting under another name, editing, hosts, private places, sign-in). Tests and the bench's
//! CHANNELS series drive it: they put events in (`inject`) and read what the connector did (`ops`).
//! The logic of the trunk is the same for the real services.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::adapter::{Adapter, AdapterError, AdapterResult, Events};
use crate::caps::Caps;
use crate::model::{Created, ExtUser, Inbound, OAuthProof, Outgoing, PlaceSpec};

#[derive(Debug, Default)]
struct Place {
    members: BTreeMap<String, ExtUser>,
    admin: bool,
}

#[derive(Debug, Default)]
struct State {
    caps: Caps,
    ops: Vec<Value>,
    places: HashMap<String, Place>,
    events: Option<Events>,
    next: u64,
}

#[derive(Debug)]
pub struct FakeAdapter {
    account: String,
    label: String,
    /// The service it plays (`fake`, or a real one's name: an application's bench names its fake
    /// accounts after the services they stand for, and their identities and guests follow).
    platform: String,
    /// Where the fake sign-in page lives (Stroma's own fake routes).
    public_url: String,
    state: Mutex<State>,
}

impl FakeAdapter {
    pub fn new(account: &str, label: &str, public_url: &str, caps: Caps) -> Self {
        Self {
            account: account.to_owned(),
            label: label.to_owned(),
            platform: "fake".to_owned(),
            public_url: public_url.trim_end_matches('/').to_owned(),
            state: Mutex::new(State {
                caps,
                ..State::default()
            }),
        }
    }

    /// The fake account plays that service's platform (identities and guests named after it).
    #[must_use]
    pub fn with_platform(mut self, platform: &str) -> Self {
        if !platform.trim().is_empty() {
            platform.trim().clone_into(&mut self.platform);
        }
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn op(&self, mut v: Value) -> u64 {
        let mut s = self.lock();
        s.next += 1;
        v["seq"] = json!(s.next);
        let n = s.next;
        s.ops.push(v);
        n
    }

    /// What the connector did, after `since` (a sequence number).
    pub fn ops(&self, since: u64) -> Vec<Value> {
        self.lock()
            .ops
            .iter()
            .filter(|o| o["seq"].as_u64().unwrap_or(0) > since)
            .cloned()
            .collect()
    }

    pub fn set_caps(&self, caps: Caps) {
        self.lock().caps = caps;
    }

    /// A place as the service sees it (its members, the account administrator or not).
    pub fn set_place(&self, place: &str, members: Vec<ExtUser>, admin: bool) {
        let mut s = self.lock();
        let p = s.places.entry(place.to_owned()).or_default();
        p.admin = admin;
        for m in members {
            p.members.insert(m.id.clone(), m);
        }
    }

    /// An event of the service, given to the connector; false when the connector is not running.
    pub async fn inject(&self, ev: Inbound) -> bool {
        if let Inbound::Joined { place, user } | Inbound::JoinRequest { place, user } = &ev {
            let mut s = self.lock();
            let p = s.places.entry(place.clone()).or_default();
            if matches!(ev, Inbound::Joined { .. }) {
                p.members.insert(user.id.clone(), user.clone());
            }
        }
        if let Inbound::Added { place, admin, .. } = &ev {
            let mut s = self.lock();
            s.places.entry(place.clone()).or_default().admin = *admin;
        }
        if let Inbound::Message {
            place: Some(place),
            author,
            ..
        } = &ev
        {
            let mut s = self.lock();
            s.places
                .entry(place.clone())
                .or_default()
                .members
                .entry(author.id.clone())
                .or_insert_with(|| author.clone());
        }
        let tx = self.lock().events.clone();
        match tx {
            Some(tx) => tx.send(ev).await.is_ok(),
            None => false,
        }
    }

    fn new_id(&self) -> String {
        let mut s = self.lock();
        s.next += 1;
        format!("f{}", s.next)
    }
}

#[async_trait]
impl Adapter for FakeAdapter {
    fn platform(&self) -> &str {
        &self.platform
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn caps(&self) -> Caps {
        self.lock().caps.clone()
    }

    async fn run(&self, events: Events) {
        self.lock().events = Some(events);
        // Nothing to read: events come from `inject`. Keep the task alive.
        std::future::pending::<()>().await;
    }

    async fn send(&self, place: &str, msg: &Outgoing) -> AdapterResult<String> {
        let id = self.new_id();
        self.op(json!({"op": "send", "place": place, "id": id, "text": msg.text, "as_user": msg.as_user,
                       "mentions": msg.mentions, "reply_to": msg.reply_to, "attachments": msg.attachments.len()}));
        Ok(id)
    }
    async fn edit(&self, place: &str, id: &str, msg: &Outgoing) -> AdapterResult<()> {
        if !self.caps().edit {
            return Err(AdapterError::Unsupported("edits"));
        }
        self.op(json!({"op": "edit", "place": place, "id": id, "text": msg.text, "reply_to": msg.reply_to}));
        Ok(())
    }
    async fn delete(&self, place: &str, id: &str) -> AdapterResult<()> {
        self.op(json!({"op": "delete", "place": place, "id": id}));
        Ok(())
    }
    async fn react(&self, place: &str, id: &str, key: &str) -> AdapterResult<()> {
        self.op(json!({"op": "react", "place": place, "id": id, "key": key}));
        Ok(())
    }
    async fn typing(&self, place: Option<&str>, user: &str, on: bool) -> AdapterResult<()> {
        if !self.caps().typing {
            return Err(AdapterError::Unsupported("typing"));
        }
        self.op(json!({"op": "typing", "place": place, "user": user, "on": on}));
        Ok(())
    }
    async fn read(&self, place: Option<&str>, author: &str, id: &str) -> AdapterResult<()> {
        if !self.caps().read_receipts {
            return Err(AdapterError::Unsupported("read receipts"));
        }
        self.op(json!({"op": "read", "place": place, "author": author, "id": id}));
        Ok(())
    }
    async fn direct(&self, user: &str, text: &str) -> AdapterResult<()> {
        self.op(json!({"op": "direct", "user": user, "text": text}));
        Ok(())
    }
    async fn direct_id(&self, user: &str, text: &str) -> AdapterResult<Option<String>> {
        let id = self.new_id();
        self.op(json!({"op": "direct", "user": user, "text": text, "id": id}));
        Ok(Some(id))
    }
    fn direct_edits(&self) -> bool {
        self.caps().edit
    }
    async fn direct_reply(
        &self,
        user: &str,
        text: &str,
        reply_to: Option<&str>,
    ) -> AdapterResult<Option<String>> {
        let id = self.new_id();
        self.op(
            json!({"op": "direct", "user": user, "text": text, "id": id, "reply_to": reply_to}),
        );
        Ok(Some(id))
    }
    async fn direct_edit(
        &self,
        user: &str,
        id: &str,
        text: &str,
        reply_to: Option<&str>,
    ) -> AdapterResult<()> {
        if !self.caps().edit {
            return Err(AdapterError::Unsupported("edits"));
        }
        self.op(json!({"op": "direct_edit", "user": user, "id": id, "text": text, "reply_to": reply_to}));
        Ok(())
    }
    async fn answer(&self, reply: &str, text: &str) -> AdapterResult<()> {
        self.op(json!({"op": "answer", "reply": reply, "text": text}));
        Ok(())
    }
    async fn members(&self, place: &str) -> AdapterResult<Vec<ExtUser>> {
        Ok(self
            .lock()
            .places
            .get(place)
            .map(|p| p.members.values().cloned().collect())
            .unwrap_or_default())
    }
    async fn is_admin(&self, place: &str) -> AdapterResult<bool> {
        Ok(self.lock().places.get(place).is_some_and(|p| p.admin))
    }
    async fn approve_join(&self, place: &str, user: &str, accept: bool) -> AdapterResult<()> {
        self.op(json!({"op": "approve_join", "place": place, "user": user, "accept": accept}));
        Ok(())
    }
    async fn create_place(&self, spec: &PlaceSpec) -> AdapterResult<Created> {
        let caps = self.caps();
        if !caps.create_place {
            return Err(AdapterError::Unsupported("creating places"));
        }
        let place = format!("p{}", self.new_id());
        self.lock().places.insert(
            place.clone(),
            Place {
                members: BTreeMap::new(),
                admin: true,
            },
        );
        self.op(json!({"op": "create_place", "place": place, "name": spec.name, "host": spec.host, "group": spec.group,
                       "private": spec.private, "topic": spec.topic}));
        Ok(Created {
            place: place.clone(),
            name: spec.name.clone(),
            invite: Some(format!("https://fake.invalid/join/{place}")),
        })
    }
    async fn describe(&self, place: &str, text: &str) -> AdapterResult<()> {
        self.op(json!({"op": "describe", "place": place, "text": text}));
        Ok(())
    }
    async fn set_acl(&self, place: &str, allowed: &[String]) -> AdapterResult<()> {
        if !self.caps().place_acl {
            return Err(AdapterError::Unsupported("private places"));
        }
        let sorted: BTreeSet<&String> = allowed.iter().collect();
        self.op(json!({"op": "acl", "place": place, "allowed": sorted}));
        Ok(())
    }
    async fn move_place(&self, place: &str, host: &str, group: Option<&str>) -> AdapterResult<()> {
        self.op(json!({"op": "move", "place": place, "host": host, "group": group}));
        Ok(())
    }
    async fn archive_place(&self, place: &str, host: Option<&str>) -> AdapterResult<()> {
        self.op(json!({"op": "archive", "place": place, "host": host}));
        Ok(())
    }
    async fn rename_place(&self, place: &str, name: &str) -> AdapterResult<()> {
        self.op(json!({"op": "rename", "place": place, "name": name}));
        Ok(())
    }
    async fn leave(&self, place: &str) -> AdapterResult<()> {
        self.op(json!({"op": "leave", "place": place}));
        Ok(())
    }
    async fn invite(&self, place: &str) -> AdapterResult<Option<String>> {
        Ok(self
            .caps()
            .create_place
            .then(|| format!("https://fake.invalid/join/{place}")))
    }
    fn oauth_url(&self, state: &str, redirect: &str, install: bool) -> AdapterResult<String> {
        let caps = self.caps();
        if !(caps.oauth_identity || install) {
            return Err(AdapterError::Unsupported("sign-in with the service"));
        }
        let mut u = reqwest::Url::parse(&format!(
            "{}/_stroma/channels/fake/{}/authorize",
            self.public_url, self.account
        ))
        .map_err(|e| AdapterError::Refused(e.to_string()))?;
        u.query_pairs_mut()
            .append_pair("state", state)
            .append_pair("redirect_uri", redirect)
            .append_pair("install", if install { "1" } else { "0" });
        Ok(u.to_string())
    }
    async fn oauth_finish(
        &self,
        code: &str,
        _redirect: &str,
        query: &HashMap<String, String>,
    ) -> AdapterResult<OAuthProof> {
        // The fake service's code is the account it proves, its `guild_id` the host installed in.
        if code.is_empty() {
            return Err(AdapterError::Refused("no code".into()));
        }
        Ok(OAuthProof {
            user: ExtUser {
                id: code.to_owned(),
                name: query.get("name").cloned().unwrap_or_default(),
                avatar: None,
            },
            host: query.get("guild_id").cloned().filter(|h| !h.is_empty()),
        })
    }
}
