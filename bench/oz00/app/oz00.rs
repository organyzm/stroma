//! oz-stroma-00 (throwaway, never merged): the app's own matrix-sdk build (0.19.1, wasm, IndexedDB, e2e-encryption)
//! driven step by step from a test page against the Organyzm-on-Stroma bench: cross-signing under MAS, the encrypted
//! command room of Stroma's device, a structured request (rule R3), emoji verification.
//! One exported function, oz00(json) -> json, one step per call; the state stays in this tab (single-threaded wasm).
#![cfg(target_family = "wasm")]

use std::cell::RefCell;
use std::time::Duration;

use matrix_sdk::config::SyncSettings;
use matrix_sdk::encryption::verification::{SasVerification, VerificationRequest};
use matrix_sdk::event_handler::RawEvent;
use matrix_sdk::room::Room;
use matrix_sdk::ruma::api::client::room::create_room::v3::{Request as CreateRoom, RoomPreset};
use matrix_sdk::ruma::events::room::message::SyncRoomMessageEvent;
use matrix_sdk::ruma::{OwnedRoomId, UserId};
use matrix_sdk::Client;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

#[derive(Default)]
struct St {
    client: Option<Client>,
    msgs: Vec<Value>,
    req: Option<VerificationRequest>,
    sas: Option<SasVerification>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

async fn sleep_ms(ms: u64) {
    matrix_sdk_common::sleep::sleep(Duration::from_millis(ms)).await;
}

fn client() -> Result<Client, String> {
    ST.with(|s| s.borrow().client.clone()).ok_or_else(|| "not signed in".to_owned())
}

fn s<E: std::fmt::Debug>(e: E) -> String {
    format!("{e:?}")
}

fn get<'a>(v: &'a Value, k: &str) -> Result<&'a str, String> {
    v.get(k).and_then(Value::as_str).ok_or_else(|| format!("missing {k}"))
}

fn room(id: &str) -> Result<Room, String> {
    let id = OwnedRoomId::try_from(id).map_err(s)?;
    client()?.get_room(&id).ok_or_else(|| format!("unknown room {id}"))
}

async fn login(v: &Value) -> Result<Value, String> {
    let c = Client::builder()
        .homeserver_url(get(v, "hs")?)
        .indexeddb_store(get(v, "store")?, None)
        .build()
        .await
        .map_err(s)?;
    c.matrix_auth()
        .login_username(get(v, "user")?, get(v, "password")?)
        .initial_device_display_name("oz-stroma-00 app (wasm)")
        .await
        .map_err(s)?;
    c.add_event_handler(|_ev: SyncRoomMessageEvent, room: Room, raw: RawEvent| async move {
        if let Ok(mut e) = serde_json::from_str::<Value>(raw.get()) {
            e["room_id"] = json!(room.room_id().as_str());
            ST.with(|s| s.borrow_mut().msgs.push(e));
        }
    });
    let sc = c.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let _ = sc.sync(SyncSettings::default().timeout(Duration::from_secs(5))).await;
    });
    c.encryption().wait_for_e2ee_initialization_tasks().await;
    let out = json!({
        "user_id": c.user_id().map(|u| u.to_string()),
        "device_id": c.device_id().map(|d| d.to_string()),
    });
    ST.with(|s| s.borrow_mut().client = Some(c));
    Ok(out)
}

async fn xs_status() -> Result<Value, String> {
    let c = client()?;
    let st = c.encryption().cross_signing_status().await;
    let me = c.user_id().ok_or("no user")?.to_owned();
    let dev = c.encryption().get_own_device().await.map_err(s)?;
    Ok(json!({
        "status": s(st),
        "own_device_cross_signed": dev.as_ref().map(|d| d.is_cross_signed_by_owner()),
        "own_device_verified": dev.as_ref().map(|d| d.is_verified()),
        "user": me.to_string(),
    }))
}

async fn bootstrap(reset: bool) -> Result<Value, String> {
    let c = client()?;
    let r = if reset {
        c.encryption().bootstrap_cross_signing(None).await
    } else {
        c.encryption().bootstrap_cross_signing_if_needed(None).await
    };
    let err = r.as_ref().err().map(|e| {
        let uia = e.as_uiaa_response().map(|u| format!("{u:?}"));
        json!({ "error": e.to_string(), "uiaa": uia })
    });
    Ok(json!({ "ok": r.is_ok(), "err": err, "after": xs_status().await? }))
}

async fn wait_msg(room_id: &str, from: &str, after: usize, key: Option<&str>, secs: u64) -> Option<Value> {
    for _ in 0..(secs * 4) {
        let hit = ST.with(|st| {
            st.borrow().msgs.iter().skip(after).find(|e| {
                e["room_id"] == json!(room_id)
                    && e["sender"].as_str().is_some_and(|x| x.starts_with(from))
                    && key.is_none_or(|k| e["content"].get(k).is_some())
            }).cloned()
        });
        if hit.is_some() {
            return hit;
        }
        sleep_ms(250).await;
    }
    None
}

fn n_msgs() -> usize {
    ST.with(|s| s.borrow().msgs.len())
}

/// A plain direct message with "to" (created once, unencrypted, like Element's DM to a bot).
async fn dm(v: &Value) -> Result<Value, String> {
    let c = client()?;
    let to = UserId::parse(get(v, "to")?).map_err(s)?;
    let rid = match v.get("room").and_then(Value::as_str) {
        Some(r) => r.to_owned(),
        None => {
            let mut req = CreateRoom::new();
            req.invite = vec![to.clone()];
            req.is_direct = true;
            req.preset = Some(RoomPreset::TrustedPrivateChat);
            req.name = Some("Stroma".to_owned());
            let r = c.create_room(req).await.map_err(s)?;
            for _ in 0..120 {
                if r.joined_members_count() >= 2 {
                    break;
                }
                sleep_ms(250).await;
            }
            r.room_id().to_string()
        }
    };
    let r = room(&rid)?;
    let after = n_msgs();
    let content = v.get("content").cloned().unwrap_or_else(|| json!({"msgtype": "m.text", "body": v["text"]}));
    r.send_raw("m.room.message", content).await.map_err(s)?;
    let from = v.get("from").and_then(Value::as_str).unwrap_or(to.as_str()).to_owned();
    let answer = wait_msg(&rid, &from, after, None, v["secs"].as_u64().unwrap_or(60)).await;
    Ok(json!({ "room": rid, "joined": r.joined_members_count(), "answer": answer }))
}

async fn accept_invites(v: &Value) -> Result<Value, String> {
    let c = client()?;
    let secs = v["secs"].as_u64().unwrap_or(60);
    for _ in 0..(secs * 4) {
        let inv = c.invited_rooms();
        if !inv.is_empty() {
            let mut out = Vec::new();
            for r in inv {
                let res = r.join().await.map_err(s);
                sleep_ms(1500).await;
                let enc = r.latest_encryption_state().await.map(|e| s(e)).unwrap_or_else(s);
                out.push(json!({ "room": r.room_id().to_string(), "join": res.is_ok(), "encryption": enc, "name": r.name() }));
            }
            return Ok(json!({ "joined": out }));
        }
        sleep_ms(250).await;
    }
    Err("no invitation".into())
}

/// Sends a message (any content) in a room and waits for the answer of "from" that holds "key".
async fn send(v: &Value) -> Result<Value, String> {
    let rid = get(v, "room")?;
    let r = room(rid)?;
    let enc = r.latest_encryption_state().await.map(|e| s(e)).unwrap_or_else(s);
    let after = n_msgs();
    let res = r.send_raw("m.room.message", v["content"].clone()).await.map_err(s)?;
    let answer = match v.get("from").and_then(Value::as_str) {
        Some(from) => wait_msg(rid, from, after, v.get("key").and_then(Value::as_str), v["secs"].as_u64().unwrap_or(60)).await,
        None => None,
    };
    Ok(json!({ "event_id": res.response.event_id.to_string(), "room_encryption": enc, "answer": answer }))
}

async fn verify_start(v: &Value) -> Result<Value, String> {
    let c = client()?;
    let user = UserId::parse(get(v, "user")?).map_err(s)?;
    let _ = c.encryption().request_user_identity(&user).await;
    let devices = c.encryption().get_user_devices(&user).await.map_err(s)?;
    let dev = devices.devices().next().ok_or("no device")?;
    let req = dev.request_verification().await.map_err(s)?;
    let mut ready = false;
    for _ in 0..240 {
        if req.is_ready() {
            ready = true;
            break;
        }
        if req.is_cancelled() {
            return Err(format!("cancelled: {:?}", req.cancel_info()));
        }
        sleep_ms(250).await;
    }
    if !ready {
        return Err("verification not accepted".into());
    }
    let sas = req.start_sas().await.map_err(s)?.ok_or("no SAS")?;
    for _ in 0..240 {
        if sas.can_be_presented() || sas.is_cancelled() {
            break;
        }
        sleep_ms(250).await;
    }
    let emojis: Vec<String> = sas
        .emoji()
        .map(|e| e.iter().map(|x| format!("{} {}", x.symbol, x.description)).collect())
        .unwrap_or_default();
    ST.with(|st| {
        let mut st = st.borrow_mut();
        st.req = Some(req);
        st.sas = Some(sas);
    });
    Ok(json!({ "device": dev.device_id().to_string(), "emojis": emojis }))
}

async fn verify_finish() -> Result<Value, String> {
    let sas = ST.with(|st| st.borrow().sas.clone()).ok_or("no SAS")?;
    sas.confirm().await.map_err(s)?;
    for _ in 0..240 {
        if sas.is_done() || sas.is_cancelled() {
            break;
        }
        sleep_ms(250).await;
    }
    Ok(json!({ "done": sas.is_done(), "cancelled": sas.cancel_info().map(|c| s(c)) }))
}

async fn identity_of(v: &Value) -> Result<Value, String> {
    let c = client()?;
    let user = UserId::parse(get(v, "user")?).map_err(s)?;
    let id = c.encryption().request_user_identity(&user).await.map_err(s)?;
    let devs = c.encryption().get_user_devices(&user).await.map_err(s)?;
    let d: Vec<Value> = devs
        .devices()
        .map(|d| json!({"id": d.device_id().to_string(), "verified": d.is_verified(), "cross_signed": d.is_cross_signed_by_owner()}))
        .collect();
    Ok(json!({ "identity": id.map(|i| json!({"verified": i.is_verified()})), "devices": d }))
}

async fn step(v: Value) -> Result<Value, String> {
    match get(&v, "op")? {
        "login" => login(&v).await,
        "xs_status" => xs_status().await,
        "bootstrap" => bootstrap(false).await,
        "reset" => bootstrap(true).await,
        "dm" => dm(&v).await,
        "accept_invites" => accept_invites(&v).await,
        "send" => send(&v).await,
        "verify_start" => verify_start(&v).await,
        "verify_finish" => verify_finish().await,
        "identity" => identity_of(&v).await,
        "messages" => Ok(json!(ST.with(|s| s.borrow().msgs.clone()))),
        op => Err(format!("unknown op {op}")),
    }
}

/// One step: {"op": ...} in, {"ok": ..., "value"|"error": ...} out.
#[wasm_bindgen]
pub async fn oz00(input: String) -> String {
    let v: Value = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "error": e.to_string()}).to_string(),
    };
    match step(v).await {
        Ok(value) => json!({"ok": true, "value": value}).to_string(),
        Err(error) => json!({"ok": false, "error": error}).to_string(),
    }
}
