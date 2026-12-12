// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stroma's device (matrix-sdk, crypto store in SQLite): the only member of
//! Stroma that receives keys, and only in each person's two rooms with it.
//!
//! - [`DeviceHandle::open_for`] creates a person's **command center** and
//!   their **Impulse** room (stroma-16; Megolm session rotated after every
//!   message, `rotation_period_msgs: 1`) and invites them; the command center
//!   carries the widgets (the Tree, Actions, the capabilities' and the received
//!   actions'), written as state by the device, its creator;
//! - invited to a direct message by a person (an app that opens its own room
//!   with Stroma's device): joins, the room becomes their command center;
//! - the approvals and news (the approval flows' messages) go to Impulse, a
//!   solicitation with its poll (approve / reject);
//! - messages are handled one at a time per room, each in a task of its own: a
//!   long request (a large tree) never holds the device's sync;
//! - a message there: the evidence of rule R3 is gathered (the message's
//!   verification state from matrix-sdk-crypto, then the *current* device and
//!   identity, fetched again from the homeserver) and handed to the
//!   [`Processor`]; the answer is sent back encrypted;
//! - a message it could not decrypt is retried for a while (keys arrive late,
//!   or are imported), then refused;
//! - a verification request (in the room or to-device): accepted; the SAS
//!   emojis go to the verification page, where a human confirms. Done: the
//!   person's identity is verified (signed with Stroma's user-signing key).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::StreamExt;
use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::deserialized_responses::{
    DeviceLinkProblem, EncryptionInfo, VerificationLevel, VerificationState,
};
use matrix_sdk::encryption::verification::{
    SasState, SasVerification, Verification, VerificationRequest, VerificationRequestState,
};
use matrix_sdk::event_handler::RawEvent;
use matrix_sdk::media::{MediaFormat, MediaRequestParameters};
use matrix_sdk::ruma::api::client::room::create_room::v3::{Request as CreateRoom, RoomPreset};
use matrix_sdk::ruma::events::AnySyncMessageLikeEvent;
use matrix_sdk::ruma::events::InitialStateEvent;
use matrix_sdk::ruma::events::key::verification::request::ToDeviceKeyVerificationRequestEvent;
use matrix_sdk::ruma::events::room::encrypted::OriginalSyncRoomEncryptedEvent;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::member::{MembershipState, StrippedRoomMemberEvent};
use matrix_sdk::ruma::events::room::message::{MessageType, OriginalSyncRoomMessageEvent};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{OwnedEventId, OwnedRoomId, OwnedUserId, UInt, UserId as MxUserId};
use matrix_sdk::{Client, LoopCtrl, Room, RoomState, SessionMeta, SessionTokens};
use serde_json::{Value, json};
use stroma_graph::{IdentityTrust, UserId};
use stroma_matrix::inbound::SecureRooms;

use crate::device::{DeviceAccount, Proxy, device_id_for};
use crate::request::{Attachment, Incoming, Outgoing, Processor};
use crate::store::{IdentityRecord, RequestStore};
use crate::trust::{Evidence, Link};
use crate::verify::{DeviceOps, FlowView};
use crate::vouch::IdentityVerifier;

/// How long a message Stroma could not decrypt is retried before it is refused.
const UNDECRYPTABLE_AFTER: Duration = Duration::from_secs(90);

/// Where the device lives.
#[derive(Clone)]
pub struct DeviceSettings {
    pub homeserver_url: String,
    /// `@stroma_device:server` (the application service's namespace).
    pub user_id: String,
    pub display_name: String,
    pub as_token: String,
    /// Directory of the crypto store (SQLite) and of the device ID.
    pub store_path: PathBuf,
    pub store_passphrase: Option<String>,
    /// Name of the command centers Stroma creates.
    pub room_name: String,
    /// Name of the Impulse rooms (stroma-16).
    pub impulse_name: String,
    /// The verification page, for the welcome message.
    pub verify_url: Option<String>,
    /// The API as browsers reach it (`[api] public_url`): the widgets of the command center.
    pub api_url: Option<String>,
    /// Where the widgets of received actions are served (`[widgets] origin`).
    pub widgets_origin: Option<String>,
}

impl std::fmt::Debug for DeviceSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceSettings")
            .field("homeserver_url", &self.homeserver_url)
            .field("user_id", &self.user_id)
            .field("store_path", &self.store_path)
            .finish_non_exhaustive()
    }
}

struct Flow {
    view: FlowView,
    sas: Option<SasVerification>,
}

struct Pending {
    room: OwnedRoomId,
    event: OwnedEventId,
    since: Instant,
}

/// The running device.
pub struct DeviceClient {
    client: Client,
    me: OwnedUserId,
    settings: DeviceSettings,
    store: Arc<dyn RequestStore>,
    processor: Arc<Processor>,
    flows: Mutex<BTreeMap<String, Flow>>,
    pending: Mutex<Vec<Pending>>,
    open_lock: tokio::sync::Mutex<()>,
    /// One message of the device at a time (see [`DeviceClient::send_message`]).
    send_lock: tokio::sync::Mutex<()>,
    last_retry: Mutex<Option<Instant>>,
    /// One request at a time per room (each in its own task).
    room_locks: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Command centers whose widgets this process wrote.
    widgets_done: Mutex<BTreeSet<String>>,
}

impl std::fmt::Debug for DeviceClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceClient")
            .field("me", &self.me)
            .finish_non_exhaustive()
    }
}

/// Late-bound access to the device: wired before it starts (the `requests`
/// executor, the verification page, the unencrypted command rooms), set once
/// it runs. Before that, every call answers "not ready".
#[derive(Debug, Clone, Default)]
pub struct DeviceHandle {
    inner: Arc<OnceLock<Arc<DeviceClient>>>,
    /// Why the device will never start (a crypto store of another account).
    fatal: Arc<OnceLock<String>>,
}

impl DeviceHandle {
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self) -> Result<&Arc<DeviceClient>, String> {
        self.inner.get().ok_or_else(|| match self.fatal.get() {
            Some(why) => format!("Stroma's device cannot start: {why}"),
            None => "Stroma's device is not ready yet".to_owned(),
        })
    }

    /// Why the device cannot start, when it never will.
    pub fn fatal(&self) -> Option<&str> {
        self.fatal.get().map(String::as_str)
    }

    pub fn is_ready(&self) -> bool {
        self.inner.get().is_some()
    }

    /// Sends `content` (an `m.room.message` content) to `user` in their
    /// **Impulse** room (opened with the command center if needed), from
    /// Stroma's device: the way approvers are asked and people told
    /// (stroma-approval, stroma-16). A solicitation (`EVENT_NS.approval.v1`,
    /// kind `solicit` or `remind`) is followed by its poll (approve / reject).
    /// Returns the room and the event ID of the message.
    pub async fn send_to(&self, user: &UserId, content: Value) -> Result<(String, String), String> {
        let dc = self.get()?;
        dc.open_for(user).await?;
        let room_id = dc
            .store
            .impulse_of(user)
            .await?
            .ok_or_else(|| format!("{user} has no Impulse room"))?;
        let rid = OwnedRoomId::try_from(room_id.as_str()).map_err(|e| e.to_string())?;
        let room = dc
            .client
            .get_room(&rid)
            .ok_or_else(|| format!("Stroma's device does not know the room {room_id} yet"))?;
        let poll = approval_poll(&content);
        let event_id = dc
            .send_message(&room, content)
            .await
            .map_err(|e| format!("send to {user}: {e}"))?;
        if let Some((t, c)) = poll
            && let Err(e) = dc.send_event(&room, &t, c).await
        {
            tracing::warn!(user = %user, error = %e, "the approval poll was not sent");
        }
        Ok((room_id, event_id.to_string()))
    }

    /// Sends a notice to `user`'s Impulse room (news: a role received…).
    pub async fn tell(&self, user: &UserId, text: &str) -> Result<(), String> {
        self.send_to(user, json!({ "msgtype": "m.notice", "body": text }))
            .await
            .map(|_| ())
    }

    /// Posts `intro` in `user`'s Impulse room (opened with the command center if needed), then, in
    /// its thread, `info` and the form of `action` (stroma-17: the setup's questionnaire). Returns the
    /// thread's root.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_form(
        &self,
        user: &UserId,
        intro: &str,
        info: Option<&str>,
        action: &str,
        input: Value,
        missing: Vec<String>,
        confirm: bool,
        ttl_ms: i64,
    ) -> Result<String, String> {
        let dc = self.get()?;
        dc.open_for(user).await?;
        let room_id = dc
            .store
            .impulse_of(user)
            .await?
            .ok_or_else(|| format!("{user} has no Impulse room"))?;
        let rid = OwnedRoomId::try_from(room_id.as_str()).map_err(|e| e.to_string())?;
        let room = dc
            .client
            .get_room(&rid)
            .ok_or_else(|| format!("Stroma's device does not know the room {room_id} yet"))?;
        let root = dc
            .send_message(&room, json!({ "msgtype": "m.notice", "body": intro }))
            .await
            .map_err(|e| format!("send to {user}: {e}"))?
            .to_string();
        if let Some(info) = info {
            let content =
                crate::form::in_thread(json!({ "msgtype": "m.notice", "body": info }), &root);
            if let Err(e) = dc.send_message(&room, content).await {
                tracing::warn!(user = %user, error = %e, "the form's information was not sent");
            }
        }
        let out = dc.processor.open_form(
            user, &room_id, &root, action, input, missing, confirm, ttl_ms,
        );
        dc.send_all(&room, out).await;
        Ok(root)
    }

    /// Whether `user` has at least one device with end-to-end encryption (stroma-17): a message
    /// encrypted before a person's first device exists can never be read by it, so the setup's
    /// questionnaire waits for one. Asks the homeserver for the user's keys first.
    pub async fn has_device(&self, user: &UserId) -> bool {
        let Ok(dc) = self.get() else {
            return false;
        };
        let Ok(mx) = OwnedUserId::try_from(user.as_str()) else {
            return false;
        };
        let enc = dc.client.encryption();
        // A keys query (its answer also refreshes the user's devices in the crypto store).
        let _ = enc.request_user_identity(&mx).await;
        match enc.get_user_devices(&mx).await {
            Ok(devices) => devices.devices().next().is_some(),
            Err(e) => {
                tracing::debug!(user = %user, error = %e, "devices not read");
                false
            }
        }
    }

    /// Whether `user` joined their Impulse room (stroma-17): Stroma's verification request is an
    /// event of a room they share, which a client shows only once they are in it.
    pub async fn has_joined(&self, user: &UserId) -> bool {
        let Ok(dc) = self.get() else {
            return false;
        };
        let Ok(Some(room_id)) = dc.store.impulse_of(user).await else {
            return false;
        };
        let (Ok(rid), Ok(mx)) = (
            OwnedRoomId::try_from(room_id.as_str()),
            OwnedUserId::try_from(user.as_str()),
        ) else {
            return false;
        };
        let Some(room) = dc.client.get_room(&rid) else {
            return false;
        };
        matches!(room.get_member_no_sync(&mx).await, Ok(Some(m)) if *m.membership() == MembershipState::Join)
    }

    /// Whether Stroma holds `user`'s identity as verified (emojis or a vouch).
    pub async fn is_verified(&self, user: &UserId) -> bool {
        let Ok(dc) = self.get() else {
            return false;
        };
        matches!(dc.store.identity(user).await, Ok(Some(r)) if r.trust == IdentityTrust::Verified)
    }

    /// Stroma asks `user` to verify it (stroma-17, the setup): a verification request from its device,
    /// in a direct room they share (Element shows it); the emojis then appear on the verification
    /// page, where a human confirms them, as when the person starts it. Nothing when Stroma already
    /// verified them.
    pub async fn request_verification(&self, user: &UserId) -> Result<bool, String> {
        let dc = self.get()?.clone();
        if self.is_verified(user).await {
            return Ok(false);
        }
        let mx = OwnedUserId::try_from(user.as_str()).map_err(|e| e.to_string())?;
        let identity = dc
            .client
            .encryption()
            .request_user_identity(&mx)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                format!("{user} has no cross-signing identity yet (sign in once with Element)")
            })?;
        let req = identity
            .request_verification()
            .await
            .map_err(|e| e.to_string())?;
        tracing::info!(user = %user, flow = %req.flow_id(), "verification asked by Stroma");
        tokio::spawn(async move { dc.verification_we_started(req).await });
        Ok(true)
    }
}

/// The layout of a command center: the Tree, Actions, then the first other
/// widget (a capability's), side by side at the top (three at most).
fn center_layout(widgets: &[(String, Value)]) -> Value {
    use stroma_matrix::events::{ACTIONS_WIDGET_ID, TREE_WIDGET_ID, widget_layout};
    let mut ids: Vec<&str> = vec![ACTIONS_WIDGET_ID];
    ids.extend(
        widgets
            .iter()
            .map(|(id, _)| id.as_str())
            .filter(|id| *id != TREE_WIDGET_ID && *id != ACTIONS_WIDGET_ID),
    );
    widget_layout(&ids)
}

/// The poll that follows a solicitation: approve / reject that call.
fn approval_poll(content: &Value) -> Option<(String, Value)> {
    let key = format!("{}.approval.v1", stroma_graph::ns::EVENT_NS);
    let a = content.get(&key)?;
    if !matches!(
        a.get("kind").and_then(Value::as_str),
        Some("solicit" | "remind")
    ) {
        return None;
    }
    let call = a.get("call_id").and_then(Value::as_str)?;
    let action = a.get("action").and_then(Value::as_str).unwrap_or("?");
    let requester = a.get("requester").and_then(Value::as_str).unwrap_or("?");
    let node = a.get("node").and_then(Value::as_str).unwrap_or("-");
    let question = a.get("question").and_then(Value::as_str).map_or_else(
        || format!("{action} by {requester} on {node}: your decision?"),
        str::to_owned,
    );
    Some(crate::form::poll(
        &question,
        &[
            (
                format!("{}{call}", crate::form::POLL_APPROVE),
                "✅ Approve".to_owned(),
            ),
            (
                format!("{}{call}", crate::form::POLL_REJECT),
                "⛔ Reject".to_owned(),
            ),
        ],
    ))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn link_of(state: &VerificationState) -> Link {
    match state {
        VerificationState::Verified => Link::Authentic,
        VerificationState::Unverified(level) => match level {
            VerificationLevel::UnverifiedIdentity => Link::Authentic,
            VerificationLevel::VerificationViolation => Link::VerificationViolation,
            VerificationLevel::UnsignedDevice => Link::UnsignedDevice,
            VerificationLevel::None(DeviceLinkProblem::MissingDevice) => Link::MissingDevice,
            VerificationLevel::None(DeviceLinkProblem::InsecureSource) => Link::InsecureSource,
            VerificationLevel::MismatchedSender => Link::MismatchedSender,
        },
    }
}

fn to_user(u: &MxUserId) -> Option<UserId> {
    UserId::parse(u.as_str()).ok()
}

/// Starts the device: provisions it (MSC4190), opens the crypto store,
/// syncs, sets up cross-signing, then serves until the process stops.
/// Retries on failure; sets `handle` once running.
pub async fn run(
    settings: DeviceSettings,
    handle: DeviceHandle,
    processor: Arc<Processor>,
    store: Arc<dyn RequestStore>,
) {
    // A crypto store made for another account (the sender or the device's
    // localpart changed): said once, clearly, at start-up; never retried.
    let give_up = |e: crate::device::DeviceError| {
        tracing::error!(error = %e, store = %settings.store_path.display(), "Stroma's device cannot start");
        let _ = handle.fatal.set(e.to_string());
    };
    if let Err(e) = crate::device::check_store_owner(&settings.store_path, &settings.user_id) {
        give_up(e);
        return;
    }
    let mut delay = Duration::from_secs(2);
    loop {
        match start(&settings, &handle, processor.clone(), store.clone()).await {
            Ok(dc) => {
                if let Err(e) =
                    crate::device::mark_store_owner(&settings.store_path, &settings.user_id)
                {
                    tracing::warn!(error = %e, "the crypto store's owner not written");
                }
                tracing::info!(user = %dc.me, "Stroma's device is running");
                dc.sync_forever().await;
            }
            Err(e) => {
                if let Some(m) =
                    crate::device::store_mismatch(&settings.store_path, &settings.user_id, &e)
                {
                    give_up(m);
                    return;
                }
                tracing::warn!(error = %e, "Stroma's device cannot start yet");
            }
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(60));
    }
}

async fn start(
    settings: &DeviceSettings,
    handle: &DeviceHandle,
    processor: Arc<Processor>,
    store: Arc<dyn RequestStore>,
) -> Result<Arc<DeviceClient>, String> {
    if let Some(dc) = handle.inner.get() {
        return Ok(dc.clone());
    }
    let device_id = device_id_for(&settings.store_path).map_err(|e| e.to_string())?;
    let account = DeviceAccount {
        homeserver_url: settings.homeserver_url.clone(),
        user_id: settings.user_id.clone(),
        device_id: device_id.clone(),
        display_name: settings.display_name.clone(),
        as_token: settings.as_token.clone(),
    };
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    account.provision(&http).await.map_err(|e| e.to_string())?;
    let proxy = Proxy::start(account).await.map_err(|e| e.to_string())?;
    let client = Client::builder()
        .homeserver_url(&proxy.url)
        .sqlite_store(&settings.store_path, settings.store_passphrase.as_deref())
        .build()
        .await
        .map_err(|e| format!("client: {e}"))?;
    let me = OwnedUserId::try_from(settings.user_id.as_str()).map_err(|e| e.to_string())?;
    let session = MatrixSession {
        meta: SessionMeta {
            user_id: me.clone(),
            device_id: device_id.as_str().into(),
        },
        tokens: SessionTokens {
            access_token: proxy.token.clone(),
            refresh_token: None,
        },
    };
    client
        .restore_session(session)
        .await
        .map_err(|e| format!("session: {e}"))?;
    let dc = Arc::new(DeviceClient {
        client: client.clone(),
        me,
        settings: settings.clone(),
        store,
        processor,
        flows: Mutex::new(BTreeMap::new()),
        pending: Mutex::new(Vec::new()),
        open_lock: tokio::sync::Mutex::new(()),
        send_lock: tokio::sync::Mutex::new(()),
        last_retry: Mutex::new(None),
        room_locks: Mutex::new(BTreeMap::new()),
        widgets_done: Mutex::new(BTreeSet::new()),
    });
    dc.add_handlers();
    client
        .sync_once(SyncSettings::default().timeout(Duration::from_secs(0)))
        .await
        .map_err(|e| format!("first sync: {e}"))?;
    // An application service uploads its cross-signing keys without
    // interactive authentication (MSC4190).
    if let Err(e) = client
        .encryption()
        .bootstrap_cross_signing_if_needed(None)
        .await
    {
        tracing::warn!(error = %e, "cross-signing of Stroma's device");
    }
    if handle.inner.set(dc.clone()).is_err() {
        return Err("the device was started twice".into());
    }
    // Secrets typed on their one-time page: the form goes on in its thread.
    if let Some(mut rx) = dc.processor.links.receiver() {
        let me = dc.clone();
        tokio::spawn(async move {
            while let Some(s) = rx.recv().await {
                let Some((room_id, out)) = me.processor.secret_received(s).await else {
                    continue;
                };
                let Some(room) = OwnedRoomId::try_from(room_id.as_str())
                    .ok()
                    .and_then(|r| me.client.get_room(&r))
                else {
                    continue;
                };
                me.send_all(&room, out).await;
            }
        });
    }
    Ok(dc)
}

impl DeviceClient {
    /// Sends an `m.room.message` from Stroma's device, one message at a time.
    ///
    /// The command rooms rotate their Megolm session at every message
    /// (`rotation_period_msgs = 1`, see `open_for`), and matrix-sdk sends in two
    /// steps (share the room key, then encrypt): two messages sent at once in
    /// the same room (an answer to a request and an approval flow's message)
    /// let the second encrypt with the session the first just used up, and
    /// matrix-sdk-crypto then panics ("Session expired"), which ended the task
    /// that was sending (the approval flows stopped for good). Every message
    /// of the device goes through here.
    async fn send_message(
        &self,
        room: &Room,
        content: Value,
    ) -> Result<OwnedEventId, matrix_sdk::Error> {
        self.send_event(room, "m.room.message", content).await
    }

    /// Any message-like event (a poll), one at a time like the messages.
    async fn send_event(
        &self,
        room: &Room,
        event_type: &str,
        content: Value,
    ) -> Result<OwnedEventId, matrix_sdk::Error> {
        let _one = self.send_lock.lock().await;
        let sent = room.send_raw(event_type, content).await?;
        Ok(sent.response.event_id)
    }

    async fn send_all(&self, room: &Room, out: Vec<Outgoing>) {
        for o in out {
            if let Err(e) = self.send_event(room, &o.event_type, o.content).await {
                tracing::warn!(room = %room.room_id(), error = %e, "cannot send an answer");
            }
        }
    }

    fn room_lock(&self, room: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .room_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.entry(room.to_owned()).or_default().clone()
    }

    fn add_handlers(self: &Arc<Self>) {
        let me = self.clone();
        self.client.add_event_handler(
            move |ev: OriginalSyncRoomMessageEvent,
                  room: Room,
                  raw: RawEvent,
                  info: Option<EncryptionInfo>| {
                let me = me.clone();
                async move { me.on_message(ev, room, raw, info).await }
            },
        );
        // Poll responses (MSC3381): a decision or a form's choice.
        let me = self.clone();
        self.client.add_event_handler(
            move |_ev: AnySyncMessageLikeEvent,
                  room: Room,
                  raw: RawEvent,
                  info: Option<EncryptionInfo>| {
                let me = me.clone();
                async move { me.on_poll_response(room, raw, info).await }
            },
        );
        let me = self.clone();
        self.client
            .add_event_handler(move |ev: OriginalSyncRoomEncryptedEvent, room: Room| {
                let me = me.clone();
                async move { me.on_undecrypted(ev, room).await }
            });
        let me = self.clone();
        self.client
            .add_event_handler(move |ev: StrippedRoomMemberEvent, room: Room| {
                let me = me.clone();
                async move { me.on_invite(ev, room).await }
            });
        let me = self.clone();
        self.client
            .add_event_handler(move |ev: ToDeviceKeyVerificationRequestEvent| {
                let me = me.clone();
                async move {
                    let req = me
                        .client
                        .encryption()
                        .get_verification_request(&ev.sender, &ev.content.transaction_id)
                        .await;
                    if let Some(req) = req {
                        tokio::spawn(async move { me.verification(req).await });
                    }
                }
            });
    }

    async fn sync_forever(self: &Arc<Self>) {
        let me = self.clone();
        let settings = SyncSettings::default().timeout(Duration::from_secs(30));
        let res = self
            .client
            .sync_with_callback(settings, move |_| {
                let me = me.clone();
                async move {
                    me.retry_pending(false).await;
                    LoopCtrl::Continue
                }
            })
            .await;
        if let Err(e) = res {
            tracing::warn!(error = %e, "sync of Stroma's device stopped");
        }
    }

    async fn on_invite(self: Arc<Self>, ev: StrippedRoomMemberEvent, room: Room) {
        if ev.state_key != self.me || ev.content.membership != MembershipState::Invite {
            return;
        }
        if room.state() != RoomState::Invited {
            return;
        }
        let Some(person) = to_user(&ev.sender) else {
            return;
        };
        if ev.content.is_direct != Some(true) {
            tracing::info!(room = %room.room_id(), sender = %ev.sender, "not a direct message: Stroma's device declines");
            let _ = room.leave().await;
            return;
        }
        let mut delay = Duration::from_secs(1);
        for _ in 0..5 {
            match room.join().await {
                Ok(()) => break,
                Err(e) => {
                    tracing::warn!(room = %room.room_id(), error = %e, "cannot join yet");
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
            }
        }
        if let Err(e) = self
            .store
            .set_room(room.room_id().as_str(), &person, false)
            .await
        {
            tracing::error!(error = %e, "cannot record a command room");
            return;
        }
        tracing::info!(room = %room.room_id(), user = %person, "encrypted command room joined");
        self.welcome(&room).await;
    }

    async fn welcome(&self, room: &Room) {
        let page = self
            .settings
            .verify_url
            .clone()
            .unwrap_or_else(|| "the Stroma verification page".into());
        let body = format!(
            "This is your command center with Stroma: everything you do in your organisations starts here, as an action. \
             Each request is checked from your device: the server cannot forge it. First verify Stroma: open the member \
             Stroma → Verify → compare the emojis with those shown on {page}. Then write !help for the actions, or a command \
             alone (!create): Stroma asks what it needs in a thread, one question at a time. In Element Web, the Actions \
             widget above is the same form. Approvals and news come in your second room, Impulse."
        );
        let content = json!({ "msgtype": "m.notice", "body": body });
        if let Err(e) = self.send_message(room, content).await {
            tracing::warn!(room = %room.room_id(), error = %e, "cannot send the welcome");
        }
    }

    async fn impulse_welcome(&self, room: &Room) {
        let body = "This is Impulse, your second room with Stroma: the approvals asked of you and the news of your \
                    organisations (a role received, an action done, a request waiting) come here. To decide, reply \
                    approve or reject to the request, or answer its poll, from a device of yours that Stroma verified. \
                    Commands go to your command center.";
        let content = json!({ "msgtype": "m.notice", "body": body });
        if let Err(e) = self.send_message(room, content).await {
            tracing::warn!(room = %room.room_id(), error = %e, "cannot send the Impulse welcome");
        }
    }

    /// The widgets of a command center: the Tree, Actions (the generic form),
    /// the capabilities' and the received actions' own widgets.
    fn center_widgets(&self) -> Vec<(String, Value)> {
        use stroma_matrix::events::{
            ACTIONS_WIDGET_ID, TREE_WIDGET_ID, actions_widget_content, capability_widget_content,
            widget_content,
        };
        let Ok(me) = UserId::parse(self.me.as_str()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(url) = &self.settings.api_url {
            out.push((TREE_WIDGET_ID.to_owned(), widget_content(url, "", &me)));
            out.push((
                ACTIONS_WIDGET_ID.to_owned(),
                actions_widget_content(url, &me),
            ));
        }
        for s in self.processor.ctx.widgets.everywhere() {
            out.push((s.id.clone(), capability_widget_content(&s, &me)));
        }
        if let (Some(origin), Some(api)) = (&self.settings.widgets_origin, &self.settings.api_url) {
            for d in self.processor.pipeline.catalog().list() {
                let (Some(page), false) = (&d.widget, d.socle) else {
                    continue;
                };
                let id = format!("stroma-action-{}", d.name);
                let url = format!(
                    "{}/_stroma/v1/action-widgets/{}/{page}?action={}&stroma_api={}/_stroma/v1&room=$matrix_room_id&user=$matrix_user_id&widgetId=$matrix_widget_id",
                    origin.trim_end_matches('/'),
                    d.name,
                    d.name,
                    api.trim_end_matches('/')
                );
                out.push((
                    id.clone(),
                    json!({ "type": "m.custom", "id": id, "name": d.name, "url": url,
                            "creatorUserId": me.as_str(), "data": { "title": d.summary, "action": d.name } }),
                ));
            }
        }
        out
    }

    /// Writes the command center's widgets once per process (the device must
    /// be able to write state there: rooms it created).
    async fn ensure_widgets(&self, room: &Room) {
        let id = room.room_id().to_string();
        let first = self
            .widgets_done
            .lock()
            .map(|mut d| d.insert(id.clone()))
            .unwrap_or(false);
        if !first || matches!(self.store.is_impulse(&id).await, Ok(true)) {
            return;
        }
        let widgets = self.center_widgets();
        if widgets.is_empty() {
            return;
        }
        for (key, content) in &widgets {
            if let Err(e) = room
                .send_state_event_raw(stroma_matrix::events::WIDGET_TYPE, key, content)
                .await
            {
                tracing::info!(room = %id, error = %e, "command center: widgets not written (a room the person made)");
                return;
            }
        }
        let layout = center_layout(&widgets);
        let _ = room
            .send_state_event_raw(stroma_matrix::events::WIDGET_LAYOUT_TYPE, "", &layout)
            .await;
    }

    /// Gathers the evidence of rule R3 for a message of `sender`.
    async fn evidence(&self, sender: &MxUserId, info: Option<&EncryptionInfo>) -> Evidence {
        let Some(info) = info else {
            return Evidence::default();
        };
        let mut ev = Evidence {
            encrypted: true,
            link: Some(link_of(&info.verification_state)),
            forwarded: info.forwarder.is_some(),
            sender_device: info.sender_device.as_ref().map(ToString::to_string),
            ..Evidence::default()
        };
        if info.sender != *sender {
            ev.link = Some(Link::MismatchedSender);
        }
        // The current identity, asked again of the homeserver: it can hide a
        // change for a while, never forge a signature.
        let identity = match self.client.encryption().request_user_identity(sender).await {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!(user = %sender, error = %e, "cannot refresh an identity");
                self.client
                    .encryption()
                    .get_user_identity(sender)
                    .await
                    .ok()
                    .flatten()
            }
        };
        if let Some(id) = &identity {
            ev.master_key = id.master_key().get_first_key().map(|k| k.to_base64());
            ev.identity_verified = id.is_verified();
            ev.verification_violation = id.has_verification_violation();
        }
        if let Some(d) = &info.sender_device
            && let Ok(Some(device)) = self.client.encryption().get_device(sender, d).await
        {
            ev.device_known = true;
            ev.device_signed_by_owner = device.is_cross_signed_by_owner();
            ev.device_trusted = device.is_verified_with_cross_signing();
        }
        ev
    }

    async fn on_message(
        self: Arc<Self>,
        ev: OriginalSyncRoomMessageEvent,
        room: Room,
        raw: RawEvent,
        info: Option<EncryptionInfo>,
    ) {
        if ev.sender == self.me {
            return;
        }
        if let MessageType::VerificationRequest(_) = &ev.content.msgtype {
            let req = self
                .client
                .encryption()
                .get_verification_request(&ev.sender, &ev.event_id)
                .await;
            if let Some(req) = req {
                let me = self.clone();
                tokio::spawn(async move { me.verification(req).await });
            }
            return;
        }
        let content = serde_json::from_str::<Value>(raw.get())
            .ok()
            .and_then(|v| v.get("content").cloned())
            .unwrap_or(Value::Null);
        // A file in the thread of a form that asks for one: downloaded (decrypted) for it.
        let mut files = Vec::new();
        if let MessageType::File(f) = &ev.content.msgtype
            && let Some(root) = crate::form::thread_of(&content)
            && matches!(
                self.processor.forms.asking(root),
                Some(crate::form::Question::Files { .. })
            )
        {
            let size = f.info.as_ref().and_then(|i| i.size).map_or(0, u64::from);
            if size <= stroma_actions::received::MAX_PACKAGE_BYTES as u64 {
                let req = MediaRequestParameters {
                    source: f.source.clone(),
                    format: MediaFormat::File,
                };
                match self.client.media().get_media_content(&req, false).await {
                    Ok(bytes) => files.push(Attachment {
                        name: f.filename.clone().unwrap_or_else(|| f.body.clone()),
                        bytes,
                    }),
                    Err(e) => tracing::warn!(error = %e, "cannot download a file"),
                }
            }
        }
        // Each message in a task of its own, one at a time per room: a long
        // request never holds the sync of the device.
        tokio::spawn(async move {
            let lock = self.room_lock(room.room_id().as_str());
            let _one = lock.lock().await;
            self.process(
                &room,
                &ev.sender,
                &ev.event_id,
                content,
                info.as_ref(),
                files,
            )
            .await;
        });
    }

    async fn on_poll_response(
        self: Arc<Self>,
        room: Room,
        raw: RawEvent,
        info: Option<EncryptionInfo>,
    ) {
        let Ok(v) = serde_json::from_str::<Value>(raw.get()) else {
            return;
        };
        let t = v.get("type").and_then(Value::as_str).unwrap_or_default();
        if t != crate::form::POLL_RESPONSE && t != "m.poll.response" {
            return;
        }
        let Some(sender) = v
            .get("sender")
            .and_then(Value::as_str)
            .and_then(|s| OwnedUserId::try_from(s).ok())
        else {
            return;
        };
        if sender == self.me {
            return;
        }
        let Some(event_id) = v
            .get("event_id")
            .and_then(Value::as_str)
            .and_then(|s| OwnedEventId::try_from(s).ok())
        else {
            return;
        };
        let content = v.get("content").cloned().unwrap_or(Value::Null);
        tokio::spawn(async move {
            let lock = self.room_lock(room.room_id().as_str());
            let _one = lock.lock().await;
            self.process(
                &room,
                &sender,
                &event_id,
                content,
                info.as_ref(),
                Vec::new(),
            )
            .await;
        });
    }

    async fn process(
        &self,
        room: &Room,
        sender: &MxUserId,
        event_id: &OwnedEventId,
        content: Value,
        info: Option<&EncryptionInfo>,
        files: Vec<Attachment>,
    ) {
        let Some(user) = to_user(sender) else { return };
        let evidence = self.evidence(sender, info).await;
        let incoming = Incoming {
            room_id: room.room_id().to_string(),
            event_id: event_id.to_string(),
            sender: user,
            content,
            files,
        };
        self.ensure_widgets(room).await;
        let out = self.processor.handle_all(&incoming, &evidence).await;
        self.send_all(room, out).await;
    }

    async fn on_undecrypted(self: Arc<Self>, ev: OriginalSyncRoomEncryptedEvent, room: Room) {
        if ev.sender == self.me {
            return;
        }
        if !matches!(
            self.store.room_owner(room.room_id().as_str()).await,
            Ok(Some(_))
        ) {
            return;
        }
        tracing::info!(room = %room.room_id(), event = %ev.event_id, "message not decrypted yet: retried");
        if let Ok(mut p) = self.pending.lock() {
            p.push(Pending {
                room: room.room_id().to_owned(),
                event: ev.event_id.clone(),
                since: Instant::now(),
            });
        }
    }

    /// Tries again the messages that could not be decrypted; refuses those
    /// still undecryptable after a while.
    async fn retry_pending(&self, now: bool) {
        if !now {
            let mut last = match self.last_retry.lock() {
                Ok(l) => l,
                Err(_) => return,
            };
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
                return;
            }
            *last = Some(Instant::now());
        }
        let items: Vec<Pending> = match self.pending.lock() {
            Ok(mut p) => std::mem::take(&mut *p),
            Err(_) => return,
        };
        let mut keep = Vec::new();
        for p in items {
            let Some(room) = self.client.get_room(&p.room) else {
                continue;
            };
            let ev = match room.event(&p.event, None).await {
                Ok(ev) => ev,
                Err(e) => {
                    tracing::warn!(event = %p.event, error = %e, "cannot fetch an event");
                    keep.push(p);
                    continue;
                }
            };
            let json: Value = serde_json::from_str(ev.raw().json().get()).unwrap_or(Value::Null);
            let sender = json["sender"]
                .as_str()
                .and_then(|s| OwnedUserId::try_from(s).ok());
            let Some(sender) = sender else { continue };
            match ev.encryption_info() {
                Some(info) => {
                    let info = info.as_ref().clone();
                    let content = json["content"].clone();
                    self.process(&room, &sender, &p.event, content, Some(&info), Vec::new())
                        .await;
                }
                None if p.since.elapsed() >= UNDECRYPTABLE_AFTER => {
                    // Encrypted, never decrypted: refused (R3 "undecryptable").
                    let Some(user) = to_user(&sender) else {
                        continue;
                    };
                    let evidence = Evidence {
                        encrypted: true,
                        ..Evidence::default()
                    };
                    let incoming = Incoming {
                        room_id: room.room_id().to_string(),
                        event_id: p.event.to_string(),
                        sender: user,
                        content: json!({ "msgtype": "m.text", "body": "(undecryptable request)" }),
                        files: Vec::new(),
                    };
                    if let Some(answer) = self.processor.handle(&incoming, &evidence).await {
                        let _ = self.send_message(&room, answer.content()).await;
                    }
                }
                None => keep.push(p),
            }
        }
        if let Ok(mut p) = self.pending.lock() {
            p.extend(keep);
        }
    }

    fn set_flow(&self, id: &str, f: impl FnOnce(&mut Flow)) {
        if let Ok(mut flows) = self.flows.lock() {
            if let Some(flow) = flows.get_mut(id) {
                f(flow);
            }
            // Old flows go after an hour.
            let cutoff = now_ms() - 3_600_000;
            flows.retain(|_, fl| fl.view.started_ms > cutoff);
        }
    }

    /// A verification request from a person: accepted, then SAS.
    async fn verification(self: Arc<Self>, req: VerificationRequest) {
        if req.we_started() || req.is_self_verification() {
            return;
        }
        let id = req.flow_id().to_owned();
        let user = req.other_user_id().to_string();
        if let Ok(mut flows) = self.flows.lock() {
            flows.insert(
                id.clone(),
                Flow {
                    view: FlowView {
                        id: id.clone(),
                        user: user.clone(),
                        device: String::new(),
                        state: "waiting".into(),
                        emojis: Vec::new(),
                        decimals: None,
                        started_ms: now_ms(),
                    },
                    sas: None,
                },
            );
        }
        tracing::info!(user, flow = %id, "verification requested");
        // A device of the person that Stroma's device does not know yet (it signed
        // in after their command center was made): its keys asked first, so that the
        // encrypted events of the verification reach it.
        let _ = self
            .client
            .encryption()
            .request_user_identity(req.other_user_id())
            .await;
        if let Err(e) = req.accept().await {
            tracing::warn!(flow = %id, error = %e, "cannot accept a verification");
            self.set_flow(&id, |f| f.view.state = "cancelled".into());
            return;
        }
        let mut changes = std::pin::pin!(req.changes());
        let mut state = req.state();
        loop {
            match state {
                VerificationRequestState::Transitioned { verification, .. } => {
                    if let Verification::SasV1(sas) = verification {
                        self.sas(id, sas).await;
                    }
                    return;
                }
                VerificationRequestState::Done | VerificationRequestState::Cancelled(_) => {
                    self.set_flow(&id, |f| {
                        if f.view.state != "done" {
                            f.view.state = "cancelled".into();
                        }
                    });
                    return;
                }
                _ => {}
            }
            match changes.next().await {
                Some(s) => state = s,
                None => return,
            }
        }
    }

    /// A verification Stroma asked (stroma-17): waits for the person to accept, then for the SAS
    /// (Element starts it; after 20 seconds of a ready request, Stroma does), shown on the page.
    async fn verification_we_started(self: Arc<Self>, req: VerificationRequest) {
        let id = req.flow_id().to_owned();
        let user = req.other_user_id().to_string();
        if let Ok(mut flows) = self.flows.lock() {
            flows.insert(
                id.clone(),
                Flow {
                    view: FlowView {
                        id: id.clone(),
                        user,
                        device: String::new(),
                        state: "waiting".into(),
                        emojis: Vec::new(),
                        decimals: None,
                        started_ms: now_ms(),
                    },
                    sas: None,
                },
            );
        }
        let mut changes = std::pin::pin!(req.changes());
        let mut state = req.state();
        let mut ready_since: Option<Instant> = None;
        let begun = Instant::now();
        loop {
            // The person's client may start the SAS itself right after accepting (Element Web does):
            // the crypto machine then holds it, even when the request's state was not seen to change.
            if let Some(Verification::SasV1(sas)) = self
                .client
                .encryption()
                .get_verification(req.other_user_id(), req.flow_id())
                .await
            {
                self.sas(id, sas).await;
                return;
            }
            match state {
                VerificationRequestState::Transitioned { verification, .. } => {
                    if let Verification::SasV1(sas) = verification {
                        self.sas(id, sas).await;
                    }
                    return;
                }
                VerificationRequestState::Ready { .. } => {
                    let since = *ready_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_secs(20) {
                        match req.start_sas().await {
                            Ok(Some(sas)) => {
                                self.sas(id, sas).await;
                                return;
                            }
                            Ok(None) => {}
                            Err(e) => {
                                tracing::warn!(flow = %id, error = %e, "cannot start the SAS");
                                return;
                            }
                        }
                    }
                }
                VerificationRequestState::Done | VerificationRequestState::Cancelled(_) => {
                    self.set_flow(&id, |f| {
                        if f.view.state != "done" {
                            f.view.state = "cancelled".into();
                        }
                    });
                    return;
                }
                _ => {}
            }
            // Looked at every 5 s (a change may not be signalled), for an hour at most.
            if begun.elapsed() >= Duration::from_secs(3600) {
                return;
            }
            let next = match tokio::time::timeout(Duration::from_secs(5), changes.next()).await {
                Ok(n) => n,
                Err(_) => Some(req.state()),
            };
            match next {
                Some(s) => state = s,
                None => return,
            }
        }
    }

    async fn sas(&self, id: String, sas: SasVerification) {
        let device = sas.other_device().device_id().to_string();
        self.set_flow(&id, |f| {
            f.view.device = device.clone();
            f.sas = Some(sas.clone());
        });
        if !sas.we_started()
            && let Err(e) = sas.accept().await
        {
            tracing::warn!(flow = %id, error = %e, "cannot accept the SAS");
        }
        let mut changes = std::pin::pin!(sas.changes());
        let mut state = sas.state();
        loop {
            match &state {
                SasState::KeysExchanged { emojis, decimals } => {
                    let list: Vec<(String, String)> = emojis
                        .as_ref()
                        .map(|e| {
                            e.emojis
                                .iter()
                                .map(|x| (x.symbol.to_owned(), x.description.to_owned()))
                                .collect()
                        })
                        .unwrap_or_default();
                    let d = *decimals;
                    self.set_flow(&id, |f| {
                        if f.view.state == "waiting" {
                            f.view.state = "emojis".into();
                        }
                        f.view.emojis = list;
                        f.view.decimals = Some(d);
                    });
                    tracing::info!(flow = %id, "emojis on the verification page");
                }
                SasState::Done { .. } => {
                    self.set_flow(&id, |f| f.view.state = "done".into());
                    let user = sas.other_user_id().to_owned();
                    self.record_verified(&user).await;
                    tracing::info!(flow = %id, user = %user, "identity verified (emojis)");
                    return;
                }
                SasState::Cancelled(info) => {
                    let reason = info.reason().to_owned();
                    self.set_flow(&id, |f| {
                        if f.view.state != "mismatch" {
                            f.view.state = "cancelled".into();
                        }
                    });
                    tracing::info!(flow = %id, reason, "verification cancelled");
                    return;
                }
                _ => {}
            }
            match changes.next().await {
                Some(s) => state = s,
                None => return,
            }
        }
    }

    async fn record_verified(&self, user: &MxUserId) {
        let Some(u) = to_user(user) else { return };
        let key = match self.client.encryption().get_user_identity(user).await {
            Ok(Some(i)) => i.master_key().get_first_key().map(|k| k.to_base64()),
            _ => None,
        };
        if let Some(master_key) = key {
            let rec = IdentityRecord {
                user: u,
                master_key,
                trust: IdentityTrust::Verified,
                how: "sas".into(),
                by: None,
            };
            if let Err(e) = self.store.set_identity(&rec).await {
                tracing::error!(error = %e, "cannot record an identity");
            }
        }
    }

    /// A room of the person with the device still standing (joined by both).
    async fn alive(&self, room_id: Option<String>, mx: &OwnedUserId) -> Option<String> {
        let room_id = room_id?;
        let rid = OwnedRoomId::try_from(room_id.as_str()).ok()?;
        let room = self.client.get_room(&rid)?;
        if room.state() != RoomState::Joined {
            return None;
        }
        let m = room.get_member_no_sync(mx).await.ok()??;
        matches!(
            m.membership(),
            MembershipState::Join | MembershipState::Invite
        )
        .then_some(room_id)
    }

    /// Creates an encrypted room with the person (the device its creator).
    async fn create_for(
        &self,
        mx: OwnedUserId,
        name: &str,
        widgets: &[(String, Value)],
    ) -> Result<Room, String> {
        let mut enc = RoomEncryptionEventContent::with_recommended_defaults();
        // A new Megolm session for every message: the state stored with a
        // session is never older than the message (spike Q4, 1r).
        enc.rotation_period_msgs = Some(UInt::from(1u32));
        let mut req = CreateRoom::new();
        req.invite = vec![mx];
        req.is_direct = true;
        req.preset = Some(RoomPreset::PrivateChat);
        req.name = Some(name.to_owned());
        req.initial_state = vec![InitialStateEvent::with_empty_state_key(enc).to_raw_any()];
        for (key, content) in widgets {
            let ev = json!({ "type": stroma_matrix::events::WIDGET_TYPE, "state_key": key, "content": content });
            if let Ok(raw) = Raw::from_json_string(ev.to_string()) {
                req.initial_state.push(raw);
            }
        }
        if !widgets.is_empty() {
            let layout = center_layout(widgets);
            let ev = json!({ "type": stroma_matrix::events::WIDGET_LAYOUT_TYPE, "state_key": "", "content": layout });
            if let Ok(raw) = Raw::from_json_string(ev.to_string()) {
                req.initial_state.push(raw);
            }
        }
        self.client
            .create_room(req)
            .await
            .map_err(|e| format!("create room: {e}"))
    }

    /// The person's command center (created, with their Impulse room, when
    /// they have none).
    async fn open_for(&self, user: &UserId) -> Result<String, String> {
        let _guard = self.open_lock.lock().await;
        let mx = OwnedUserId::try_from(user.as_str()).map_err(|e| e.to_string())?;
        let center = match self.alive(self.store.room_of(user).await?, &mx).await {
            Some(r) => {
                // A command center of before stroma-16 gets its widgets (once per process).
                if let Some(room) = OwnedRoomId::try_from(r.as_str())
                    .ok()
                    .and_then(|id| self.client.get_room(&id))
                {
                    self.ensure_widgets(&room).await;
                }
                r
            }
            None => {
                let widgets = self.center_widgets();
                let room = self
                    .create_for(mx.clone(), &self.settings.room_name, &widgets)
                    .await?;
                let room_id = room.room_id().to_string();
                self.store.set_room(&room_id, user, true).await?;
                if let Ok(mut d) = self.widgets_done.lock() {
                    d.insert(room_id.clone());
                }
                tracing::info!(room = %room_id, user = %user, "command center created");
                self.welcome(&room).await;
                room_id
            }
        };
        if self
            .alive(self.store.impulse_of(user).await?, &mx)
            .await
            .is_none()
        {
            let room = self
                .create_for(mx, &self.settings.impulse_name, &[])
                .await?;
            let room_id = room.room_id().to_string();
            self.store.set_impulse(&room_id, user).await?;
            tracing::info!(room = %room_id, user = %user, "Impulse room created");
            self.impulse_welcome(&room).await;
        }
        Ok(center)
    }
}

#[async_trait]
impl SecureRooms for DeviceHandle {
    async fn open_for(&self, user: &UserId) -> Result<String, String> {
        self.get()?.open_for(user).await
    }
}

#[async_trait]
impl IdentityVerifier for DeviceHandle {
    async fn verify_master_key(&self, user: &UserId, master_key: &str) -> Result<(), String> {
        let dc = self.get()?;
        let mx = OwnedUserId::try_from(user.as_str()).map_err(|e| e.to_string())?;
        let identity = dc
            .client
            .encryption()
            .request_user_identity(&mx)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("{user} has no cross-signing identity"))?;
        let current = identity
            .master_key()
            .get_first_key()
            .map(|k| k.to_base64())
            .unwrap_or_default();
        if current.trim_end_matches('=') != master_key.trim_end_matches('=') {
            return Err(format!(
                "the key does not match the one Stroma sees for {user} ({current}): nothing verified"
            ));
        }
        identity.verify().await.map_err(|e| e.to_string())
    }
}

#[async_trait]
impl DeviceOps for DeviceHandle {
    async fn flows(&self) -> Vec<FlowView> {
        let Ok(dc) = self.get() else {
            return Vec::new();
        };
        dc.flows
            .lock()
            .map(|f| f.values().map(|x| x.view.clone()).collect())
            .unwrap_or_default()
    }

    async fn answer(&self, flow: &str, matches: bool) -> Result<(), String> {
        let dc = self.get()?;
        let sas = dc
            .flows
            .lock()
            .map_err(|e| e.to_string())?
            .get(flow)
            .filter(|f| f.view.state == "emojis")
            .and_then(|f| f.sas.clone())
            .ok_or_else(|| "no emojis to compare for this verification".to_owned())?;
        if matches {
            sas.confirm().await.map_err(|e| e.to_string())?;
            dc.set_flow(flow, |f| f.view.state = "confirmed".into());
        } else {
            sas.mismatch().await.map_err(|e| e.to_string())?;
            dc.set_flow(flow, |f| f.view.state = "mismatch".into());
        }
        Ok(())
    }

    async fn import_room_keys(&self, keys: Value) -> Result<Value, String> {
        let dc = self.get()?;
        let keys: Vec<matrix_sdk_crypto::olm::ExportedRoomKey> =
            serde_json::from_value(keys).map_err(|e| format!("not exported room keys: {e}"))?;
        let passphrase = uuid::Uuid::new_v4().simple().to_string();
        let file = dc
            .settings
            .store_path
            .join(format!("import-{}.txt", uuid::Uuid::new_v4().simple()));
        let text = matrix_sdk_crypto::encrypt_room_key_export(&keys, &passphrase, 1000)
            .map_err(|e| e.to_string())?;
        std::fs::write(&file, text).map_err(|e| e.to_string())?;
        let res = dc
            .client
            .encryption()
            .import_room_keys(file.clone(), &passphrase)
            .await;
        let _ = std::fs::remove_file(&file);
        let res = res.map_err(|e| e.to_string())?;
        tracing::info!(
            imported = res.imported_count,
            total = res.total_count,
            "room keys imported"
        );
        dc.retry_pending(true).await;
        Ok(json!({ "imported": res.imported_count, "total": res.total_count }))
    }

    async fn identity(&self, user: &UserId) -> Result<Value, String> {
        let dc = self.get()?;
        let mx = OwnedUserId::try_from(user.as_str()).map_err(|e| e.to_string())?;
        let identity = dc
            .client
            .encryption()
            .request_user_identity(&mx)
            .await
            .map_err(|e| e.to_string())?;
        let record = dc.store.identity(user).await?;
        let devices = dc
            .client
            .encryption()
            .get_user_devices(&mx)
            .await
            .map(|d| {
                d.devices()
                    .map(|x| {
                        json!({ "device_id": x.device_id().to_string(),
                                     "signed_by_owner": x.is_cross_signed_by_owner(),
                                     "trusted": x.is_verified_with_cross_signing() })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok(json!({
            "user": user.as_str(),
            "master_key": identity.as_ref().and_then(|i| i.master_key().get_first_key()).map(|k| k.to_base64()),
            "verified": identity.as_ref().is_some_and(|i| i.is_verified()),
            "verification_violation": identity.as_ref().is_some_and(|i| i.has_verification_violation()),
            "devices": devices,
            "record": record.map(|r| json!({ "master_key": r.master_key, "trust": r.trust.as_str(), "how": r.how,
                                              "by": r.by.map(|b| b.to_string()) })),
        }))
    }

    async fn own(&self) -> Value {
        let Ok(dc) = self.get() else {
            return json!({ "ready": false });
        };
        let device = dc.client.encryption().get_own_device().await.ok().flatten();
        let identity = dc
            .client
            .encryption()
            .get_user_identity(&dc.me)
            .await
            .ok()
            .flatten();
        json!({
            "ready": true,
            "user_id": dc.me.to_string(),
            "device_id": dc.client.device_id().map(ToString::to_string),
            "ed25519": device.and_then(|d| d.ed25519_key()).map(|k| k.to_base64()),
            "master_key": identity.and_then(|i| i.master_key().get_first_key()).map(|k| k.to_base64()),
        })
    }
}
