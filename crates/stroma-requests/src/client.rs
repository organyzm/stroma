// SPDX-License-Identifier: AGPL-3.0-or-later
//! Stroma's device (matrix-sdk, crypto store in SQLite): the only member of
//! Stroma that receives keys, and only in the encrypted command rooms.
//!
//! - invited to a direct message by a person: joins, the room becomes their
//!   command room; [`DeviceHandle::open_for`] creates one (Megolm session
//!   rotated after every message, `rotation_period_msgs: 1`) and invites them;
//! - a message there: the evidence of rule R3 is gathered (the message's
//!   verification state from matrix-sdk-crypto, then the *current* device and
//!   identity, fetched again from the homeserver) and handed to the
//!   [`Processor`]; the answer is sent back encrypted;
//! - a message it could not decrypt is retried for a while (keys arrive late,
//!   or are imported), then refused;
//! - a verification request (in the room or to-device): accepted; the SAS
//!   emojis go to the verification page, where a human confirms. Done: the
//!   person's identity is verified (signed with Stroma's user-signing key).

use std::collections::BTreeMap;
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
use matrix_sdk::ruma::api::client::room::create_room::v3::{Request as CreateRoom, RoomPreset};
use matrix_sdk::ruma::events::InitialStateEvent;
use matrix_sdk::ruma::events::key::verification::request::ToDeviceKeyVerificationRequestEvent;
use matrix_sdk::ruma::events::room::encrypted::OriginalSyncRoomEncryptedEvent;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::member::{MembershipState, StrippedRoomMemberEvent};
use matrix_sdk::ruma::events::room::message::{MessageType, OriginalSyncRoomMessageEvent};
use matrix_sdk::ruma::{OwnedEventId, OwnedRoomId, OwnedUserId, UInt, UserId as MxUserId};
use matrix_sdk::{Client, LoopCtrl, Room, RoomState, SessionMeta, SessionTokens};
use serde_json::{Value, json};
use stroma_graph::{IdentityTrust, UserId};
use stroma_matrix::inbound::SecureRooms;

use crate::device::{DeviceAccount, Proxy, device_id_for};
use crate::request::{Incoming, Processor};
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
    /// Name of the command rooms Stroma creates.
    pub room_name: String,
    /// The verification page, for the welcome message.
    pub verify_url: Option<String>,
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
    /// encrypted command room (opened if needed), from Stroma's device: the
    /// way approvers are asked (stroma-approval). Returns the room and the
    /// event ID.
    pub async fn send_to(&self, user: &UserId, content: Value) -> Result<(String, String), String> {
        let dc = self.get()?;
        let room_id = dc.open_for(user).await?;
        let rid = OwnedRoomId::try_from(room_id.as_str()).map_err(|e| e.to_string())?;
        let room = dc
            .client
            .get_room(&rid)
            .ok_or_else(|| format!("Stroma's device does not know the room {room_id} yet"))?;
        let event_id = dc
            .send_message(&room, content)
            .await
            .map_err(|e| format!("send to {user}: {e}"))?;
        Ok((room_id, event_id.to_string()))
    }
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
        let _one = self.send_lock.lock().await;
        let sent = room.send_raw("m.room.message", content).await?;
        Ok(sent.response.event_id)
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
            "This is your encrypted command room with Stroma. Requests you send here are checked from your device: \
             the server cannot forge them. First verify Stroma: open the member Stroma → Verify → compare the emojis \
             with those shown on {page}. Then write for instance: create project Homepage under \"Website\". \
             help lists the actions."
        );
        let content = json!({ "msgtype": "m.notice", "body": body });
        if let Err(e) = self.send_message(room, content).await {
            tracing::warn!(room = %room.room_id(), error = %e, "cannot send the welcome");
        }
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
        self.process(&room, &ev.sender, &ev.event_id, content, info.as_ref())
            .await;
    }

    async fn process(
        &self,
        room: &Room,
        sender: &MxUserId,
        event_id: &OwnedEventId,
        content: Value,
        info: Option<&EncryptionInfo>,
    ) {
        let Some(user) = to_user(sender) else { return };
        let evidence = self.evidence(sender, info).await;
        let incoming = Incoming {
            room_id: room.room_id().to_string(),
            event_id: event_id.to_string(),
            sender: user,
            content,
        };
        if let Some(answer) = self.processor.handle(&incoming, &evidence).await
            && let Err(e) = self.send_message(room, answer.content()).await
        {
            tracing::warn!(room = %room.room_id(), error = %e, "cannot send an answer");
        }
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
                    self.process(&room, &sender, &p.event, content, Some(&info))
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

    async fn open_for(&self, user: &UserId) -> Result<String, String> {
        let _guard = self.open_lock.lock().await;
        let mx = OwnedUserId::try_from(user.as_str()).map_err(|e| e.to_string())?;
        if let Some(room_id) = self.store.room_of(user).await?
            && let Ok(rid) = OwnedRoomId::try_from(room_id.as_str())
            && let Some(room) = self.client.get_room(&rid)
            && room.state() == RoomState::Joined
            && let Ok(Some(m)) = room.get_member_no_sync(&mx).await
            && matches!(
                m.membership(),
                MembershipState::Join | MembershipState::Invite
            )
        {
            return Ok(room_id);
        }
        let mut enc = RoomEncryptionEventContent::with_recommended_defaults();
        // A new Megolm session for every message: the state stored with a
        // session is never older than the message (spike Q4, 1r).
        enc.rotation_period_msgs = Some(UInt::from(1u32));
        let mut req = CreateRoom::new();
        req.invite = vec![mx];
        req.is_direct = true;
        req.preset = Some(RoomPreset::PrivateChat);
        req.name = Some(self.settings.room_name.clone());
        req.initial_state = vec![InitialStateEvent::with_empty_state_key(enc).to_raw_any()];
        let room = self
            .client
            .create_room(req)
            .await
            .map_err(|e| format!("create room: {e}"))?;
        let room_id = room.room_id().to_string();
        self.store.set_room(&room_id, user, true).await?;
        tracing::info!(room = %room_id, user = %user, "encrypted command room created");
        self.welcome(&room).await;
        Ok(room_id)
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
