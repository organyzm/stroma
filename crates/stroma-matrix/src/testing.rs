// SPDX-License-Identifier: AGPL-3.0-or-later
//! An in-memory homeserver for tests: [`FakeMatrix`] implements
//! [`MatrixApi`] and lets a test act as other people (`as_user`). It checks
//! power levels for people (not for @stroma, the creator of the rooms it
//! creates), so tests see the same refusals as on a real homeserver.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_graph::{RoomId, UserId};

use crate::transport::client::{MatrixApi, MatrixError, StateEvent};

#[derive(Debug, Default)]
struct Room {
    /// (type, state key) -> (sender, content)
    state: BTreeMap<(String, String), (String, Value)>,
}

#[derive(Debug, Default)]
struct Inner {
    rooms: BTreeMap<String, Room>,
    next: u64,
    sent: Vec<(String, String, String, Value)>,
    created: u64,
}

/// An in-memory homeserver.
#[derive(Debug, Clone)]
pub struct FakeMatrix {
    inner: Arc<Mutex<Inner>>,
    me: UserId,
    via: String,
}

impl FakeMatrix {
    pub fn new(me: &str) -> Self {
        let me = UserId::parse(me).expect("valid user id");
        let via = me.server_name().to_owned();
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            me,
            via,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Rooms created by @stroma so far.
    pub fn created_rooms(&self) -> u64 {
        self.lock().created
    }

    pub fn rooms(&self) -> Vec<String> {
        self.lock().rooms.keys().cloned().collect()
    }

    pub fn state_of(&self, room: &str, event_type: &str, key: &str) -> Option<Value> {
        self.lock()
            .rooms
            .get(room)?
            .state
            .get(&(event_type.to_owned(), key.to_owned()))
            .map(|(_, c)| c.clone())
            .filter(|c| c.as_object().is_none_or(|o| !o.is_empty()))
    }

    pub fn membership(&self, room: &str, user: &str) -> Option<String> {
        self.state_of(room, "m.room.member", user)
            .and_then(|c| c.get("membership")?.as_str().map(str::to_owned))
    }

    /// Messages sent to a room: (sender, type, content).
    pub fn sent_to(&self, room: &str) -> Vec<(String, String, Value)> {
        self.lock()
            .sent
            .iter()
            .filter(|(r, ..)| r == room)
            .map(|(_, s, t, c)| (s.clone(), t.clone(), c.clone()))
            .collect()
    }

    /// A person creates a room (v12, they are its creator).
    pub fn create_as(&self, user: &str, space: bool, name: &str) -> String {
        let mut m = self.lock();
        m.next += 1;
        let id = format!("!human{}", m.next);
        let mut room = Room::default();
        let mut create = json!({ "room_version": "12" });
        if space {
            create["type"] = json!("m.space");
        }
        room.state.insert(
            ("m.room.create".into(), String::new()),
            (user.into(), create),
        );
        room.state.insert(
            ("m.room.member".into(), user.into()),
            (user.into(), json!({ "membership": "join" })),
        );
        room.state.insert(
            ("m.room.power_levels".into(), String::new()),
            (
                user.into(),
                json!({ "users": {}, "state_default": 50, "events_default": 0, "invite": 0 }),
            ),
        );
        room.state.insert(
            ("m.room.name".into(), String::new()),
            (user.into(), json!({ "name": name })),
        );
        m.rooms.insert(id.clone(), room);
        id
    }

    /// A person writes a state event, checked against the room's power levels.
    pub fn set_state_as(
        &self,
        user: &str,
        room: &str,
        event_type: &str,
        key: &str,
        content: Value,
    ) -> Result<(), MatrixError> {
        let mut m = self.lock();
        let r = m
            .rooms
            .get_mut(room)
            .ok_or_else(|| MatrixError::new(404, "M_NOT_FOUND", "no room"))?;
        let level = level_in(r, user);
        let needed = needed_for(r, event_type, true);
        if level < needed {
            return Err(MatrixError::new(403, "M_FORBIDDEN", "level too low"));
        }
        r.state
            .insert((event_type.into(), key.into()), (user.into(), content));
        Ok(())
    }

    /// Sets a membership directly (a person joins, leaves, is invited).
    pub fn set_membership(&self, room: &str, user: &str, membership: &str) {
        let mut m = self.lock();
        if let Some(r) = m.rooms.get_mut(room) {
            r.state.insert(
                ("m.room.member".into(), user.into()),
                (user.into(), json!({ "membership": membership })),
            );
        }
    }
}

fn creators(r: &Room) -> Vec<String> {
    r.state
        .get(&("m.room.create".to_owned(), String::new()))
        .map(|(s, _)| vec![s.clone()])
        .unwrap_or_default()
}

fn level_in(r: &Room, user: &str) -> i64 {
    if creators(r).iter().any(|c| c == user) {
        return i64::MAX;
    }
    let pl = r
        .state
        .get(&("m.room.power_levels".to_owned(), String::new()))
        .map(|(_, c)| c.clone())
        .unwrap_or(Value::Null);
    pl.get("users")
        .and_then(|u| u.get(user))
        .and_then(Value::as_i64)
        .or_else(|| pl.get("users_default").and_then(Value::as_i64))
        .unwrap_or(0)
}

fn needed_for(r: &Room, event_type: &str, state: bool) -> i64 {
    let pl = r
        .state
        .get(&("m.room.power_levels".to_owned(), String::new()))
        .map(|(_, c)| c.clone())
        .unwrap_or(Value::Null);
    pl.get("events")
        .and_then(|e| e.get(event_type))
        .and_then(Value::as_i64)
        .or_else(|| {
            pl.get(if state {
                "state_default"
            } else {
                "events_default"
            })
            .and_then(Value::as_i64)
        })
        .unwrap_or(if state { 50 } else { 0 })
}

fn not_found() -> MatrixError {
    MatrixError::new(404, "M_NOT_FOUND", "unknown room")
}

#[async_trait]
impl MatrixApi for FakeMatrix {
    fn me(&self) -> &UserId {
        &self.me
    }

    fn via(&self) -> &str {
        &self.via
    }

    async fn create_room(&self, body: &Value) -> Result<RoomId, MatrixError> {
        let me = self.me.to_string();
        let mut m = self.lock();
        m.next += 1;
        m.created += 1;
        let id = format!("!room{}", m.next);
        let mut room = Room::default();
        let mut create =
            json!({ "room_version": body.get("room_version").cloned().unwrap_or(json!("12")) });
        if let Some(t) = body.pointer("/creation_content/type") {
            create["type"] = t.clone();
        }
        let mut put = |t: &str, k: &str, c: Value| {
            room.state.insert((t.into(), k.into()), (me.clone(), c));
        };
        put("m.room.create", "", create);
        put("m.room.member", &me, json!({ "membership": "join" }));
        if let Some(pl) = body.get("power_level_content_override") {
            put("m.room.power_levels", "", pl.clone());
        }
        if let Some(n) = body.get("name") {
            put("m.room.name", "", json!({ "name": n }));
        }
        for s in body
            .get("initial_state")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            put(
                s["type"].as_str().unwrap_or_default(),
                s.get("state_key").and_then(Value::as_str).unwrap_or(""),
                s["content"].clone(),
            );
        }
        m.rooms.insert(id.clone(), room);
        Ok(RoomId::parse(&id).expect("room id"))
    }

    async fn room_state(&self, room: &RoomId) -> Result<Vec<StateEvent>, MatrixError> {
        let m = self.lock();
        let r = m.rooms.get(room.as_str()).ok_or_else(not_found)?;
        Ok(r.state
            .iter()
            .map(|((t, k), (s, c))| StateEvent {
                event_type: t.clone(),
                state_key: k.clone(),
                sender: s.clone(),
                content: c.clone(),
            })
            .collect())
    }

    async fn state_event(
        &self,
        room: &RoomId,
        event_type: &str,
        state_key: &str,
    ) -> Result<Option<Value>, MatrixError> {
        let m = self.lock();
        let r = m.rooms.get(room.as_str()).ok_or_else(not_found)?;
        Ok(r.state
            .get(&(event_type.to_owned(), state_key.to_owned()))
            .map(|(_, c)| c.clone()))
    }

    async fn put_state(
        &self,
        room: &RoomId,
        event_type: &str,
        state_key: &str,
        content: &Value,
    ) -> Result<(), MatrixError> {
        let me = self.me.to_string();
        let mut m = self.lock();
        let r = m.rooms.get_mut(room.as_str()).ok_or_else(not_found)?;
        if level_in(r, &me) < needed_for(r, event_type, true) {
            return Err(MatrixError::new(403, "M_FORBIDDEN", "level too low"));
        }
        r.state
            .insert((event_type.into(), state_key.into()), (me, content.clone()));
        Ok(())
    }

    async fn invite(&self, room: &RoomId, user: &UserId) -> Result<(), MatrixError> {
        let me = self.me.to_string();
        let mut m = self.lock();
        let r = m.rooms.get_mut(room.as_str()).ok_or_else(not_found)?;
        r.state.insert(
            ("m.room.member".into(), user.to_string()),
            (me, json!({ "membership": "invite" })),
        );
        Ok(())
    }

    async fn kick(&self, room: &RoomId, user: &UserId, reason: &str) -> Result<(), MatrixError> {
        let me = self.me.to_string();
        let mut m = self.lock();
        let r = m.rooms.get_mut(room.as_str()).ok_or_else(not_found)?;
        r.state.insert(
            ("m.room.member".into(), user.to_string()),
            (me, json!({ "membership": "leave", "reason": reason })),
        );
        Ok(())
    }

    async fn join(&self, room: &str) -> Result<RoomId, MatrixError> {
        let me = self.me.to_string();
        let mut m = self.lock();
        let r = m.rooms.get_mut(room).ok_or_else(not_found)?;
        r.state.insert(
            ("m.room.member".into(), me.clone()),
            (me, json!({ "membership": "join" })),
        );
        Ok(RoomId::parse(room).expect("room id"))
    }

    async fn send(
        &self,
        room: &RoomId,
        event_type: &str,
        content: &Value,
    ) -> Result<String, MatrixError> {
        let me = self.me.to_string();
        let mut m = self.lock();
        if !m.rooms.contains_key(room.as_str()) {
            return Err(not_found());
        }
        m.next += 1;
        let id = format!("$ev{}", m.next);
        m.sent
            .push((room.to_string(), me, event_type.into(), content.clone()));
        Ok(id)
    }
}

/// An [`Access`](stroma_actions::Access) for tests: the same audience for
/// every node, and everyone sees everything (the real one is stroma-authz).
#[derive(Debug, Clone, Default)]
pub struct StaticAccess {
    audience: Arc<Mutex<stroma_actions::Audience>>,
}

impl StaticAccess {
    /// `members` belong in every room; `moderators` (among them) moderate.
    pub fn new(members: &[&str], moderators: &[&str]) -> Self {
        let a = Self::default();
        a.set(members, moderators);
        a
    }

    pub fn set(&self, members: &[&str], moderators: &[&str]) {
        let parse = |v: &[&str]| v.iter().filter_map(|u| UserId::parse(u).ok()).collect();
        *self
            .audience
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stroma_actions::Audience {
            members: parse(members),
            moderators: parse(moderators),
            invited: None,
        };
    }
}

#[async_trait]
impl stroma_actions::Access for StaticAccess {
    async fn visible(
        &self,
        _user: &UserId,
        nodes: &[stroma_graph::NodeKey],
    ) -> Result<std::collections::BTreeSet<stroma_graph::NodeKey>, stroma_actions::AccessError>
    {
        Ok(nodes.iter().cloned().collect())
    }

    async fn audience(
        &self,
        _node: &stroma_graph::NodeKey,
    ) -> Result<stroma_actions::Audience, stroma_actions::AccessError> {
        Ok(self
            .audience
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    async fn explain(
        &self,
        _user: &UserId,
        permission: &str,
        _node: &stroma_graph::NodeKey,
    ) -> Result<stroma_actions::Explanation, stroma_actions::AccessError> {
        Ok(stroma_actions::Explanation {
            allowed: true,
            reason: format!("static access ({permission})"),
            path: Vec::new(),
        })
    }
}
