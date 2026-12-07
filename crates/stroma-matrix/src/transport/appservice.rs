// SPDX-License-Identifier: AGPL-3.0-or-later
//! Application-service API served to the homeserver (Matrix spec, "Application
//! Service API" v1).
//!
//! - `PUT /_matrix/app/v1/transactions/{txnId}`: the homeserver pushes events.
//!   Stroma answers 200 **only once the transaction is recorded** by a
//!   [`TransactionSink`] (Postgres in the daemon), and does nothing slow before
//!   that: processing is asynchronous, from the recorded inbox. A failed
//!   answer makes the homeserver send the *same* transaction again (same
//!   `txnId`, same events, in order, also after its own restart), so the sink
//!   is idempotent by transaction ID, with the event ID as a second net.
//! - `POST /_matrix/app/v1/ping`: answers `{}` (the homeserver's link check).
//! - `GET /_matrix/app/v1/users/{userId}` and `/rooms/{alias}`: 404 for now (Stroma
//!   creates its accounts and rooms itself).
//!
//! Every request must carry the homeserver token (`Authorization: Bearer`):
//! missing → 401 `M_UNAUTHORIZED`, wrong → 403 `M_FORBIDDEN`.
//!
//! Each transaction and each event is logged as one structured line (IDs,
//! type, sender; never the content). Nothing here reads message contents:
//! rooms may be end-to-end encrypted.

use std::{fmt, future::Future, sync::Arc, time::Instant};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde_json::{Value, json};

/// Largest transaction body accepted (Synapse sends at most 100 events).
pub const MAX_TRANSACTION_BYTES: usize = 32 * 1024 * 1024;

/// Longest transaction ID accepted.
pub const MAX_TXN_ID_LEN: usize = 255;

/// One event of a transaction, with the fields Stroma indexes. `raw` is the
/// event as received.
#[derive(Debug, Clone, PartialEq)]
pub struct InboundEvent {
    pub event_id: String,
    pub room_id: Option<String>,
    pub event_type: Option<String>,
    pub sender: Option<String>,
    pub state_key: Option<String>,
    pub raw: Value,
}

impl InboundEvent {
    /// Reads the indexed fields; `None` when the event has no string `event_id`.
    pub fn from_json(raw: Value) -> Option<Self> {
        let text = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
        let event_id = text("event_id").filter(|id| !id.is_empty())?;
        Some(Self {
            event_id,
            room_id: text("room_id"),
            event_type: text("type"),
            sender: text("sender"),
            state_key: text("state_key"),
            raw,
        })
    }
}

/// A transaction pushed by the homeserver.
#[derive(Debug, Clone, PartialEq)]
pub struct Transaction {
    pub txn_id: String,
    pub events: Vec<InboundEvent>,
    /// Events dropped because they had no `event_id` (logged, never recorded).
    pub skipped: usize,
}

impl Transaction {
    /// Parses a transaction body (`{"events": [...]}`; ephemeral data is ignored).
    pub fn parse(txn_id: &str, body: &[u8]) -> Result<Self, String> {
        let value: Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
        let Some(object) = value.as_object() else {
            return Err("the body is not a JSON object".to_owned());
        };
        let events = match object.get("events") {
            None => Vec::new(),
            Some(Value::Array(events)) => events.clone(),
            Some(_) => return Err("events is not an array".to_owned()),
        };
        let total = events.len();
        let events: Vec<InboundEvent> = events
            .into_iter()
            .filter_map(InboundEvent::from_json)
            .collect();
        Ok(Self {
            txn_id: txn_id.to_owned(),
            skipped: total - events.len(),
            events,
        })
    }
}

/// What recording a transaction did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recorded {
    /// The transaction ID was already recorded: nothing was written.
    pub duplicate_txn: bool,
    /// Events written now.
    pub new_events: usize,
    /// Events already recorded (by an earlier transaction, or this one replayed).
    pub duplicate_events: usize,
}

/// Recording failed: the homeserver gets a 500 and sends the transaction again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkError(pub String);

impl fmt::Display for SinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SinkError {}

/// Durable inbox of transactions. Implementations write the transaction ID
/// and its events atomically (one SQL transaction) and must be idempotent:
/// the same `txn_id` recorded twice writes nothing the second time, and an
/// event ID already recorded is never written again.
pub trait TransactionSink: Clone + Send + Sync + 'static {
    fn record(&self, txn: &Transaction)
    -> impl Future<Output = Result<Recorded, SinkError>> + Send;
}

/// The homeserver token (hidden from `Debug`).
#[derive(Clone)]
pub struct HsToken(Arc<str>);

impl HsToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self(Arc::from(token.into()))
    }

    /// Constant-time comparison.
    fn matches(&self, candidate: &str) -> bool {
        let (a, b) = (self.0.as_bytes(), candidate.as_bytes());
        let mut diff = a.len() ^ b.len();
        for (i, byte) in b.iter().enumerate() {
            diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ byte);
        }
        diff == 0
    }
}

impl fmt::Debug for HsToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HsToken(***)")
    }
}

#[derive(Debug, Clone)]
struct AppserviceState<S> {
    sink: S,
    hs_token: HsToken,
}

/// Routes of the application-service API, to merge into the daemon's router.
pub fn router<S: TransactionSink + fmt::Debug>(sink: S, hs_token: HsToken) -> Router {
    Router::new()
        .route(
            "/_matrix/app/v1/transactions/{txn_id}",
            put(transaction::<S>),
        )
        .route("/_matrix/app/v1/ping", post(ping::<S>))
        .route("/_matrix/app/v1/users/{user_id}", get(not_found::<S>))
        .route("/_matrix/app/v1/rooms/{alias}", get(not_found::<S>))
        .layer(DefaultBodyLimit::max(MAX_TRANSACTION_BYTES))
        .with_state(AppserviceState { sink, hs_token })
}

fn error(status: StatusCode, errcode: &str, message: &str) -> Response {
    (status, Json(json!({"errcode": errcode, "error": message}))).into_response()
}

fn check_token(headers: &HeaderMap, token: &HsToken) -> Result<(), Response> {
    let provided = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    match provided {
        None => Err(error(
            StatusCode::UNAUTHORIZED,
            "M_UNAUTHORIZED",
            "missing homeserver token",
        )),
        Some(t) if token.matches(t.trim()) => Ok(()),
        Some(_) => Err(error(
            StatusCode::FORBIDDEN,
            "M_FORBIDDEN",
            "wrong homeserver token",
        )),
    }
}

async fn transaction<S: TransactionSink>(
    State(state): State<AppserviceState<S>>,
    Path(txn_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(denied) = check_token(&headers, &state.hs_token) {
        tracing::warn!(txn_id = %txn_id, "appservice transaction refused: bad homeserver token");
        return denied;
    }
    if txn_id.is_empty() || txn_id.len() > MAX_TXN_ID_LEN {
        return error(
            StatusCode::BAD_REQUEST,
            "M_INVALID_PARAM",
            "bad transaction ID",
        );
    }
    let txn = match Transaction::parse(&txn_id, &body) {
        Ok(txn) => txn,
        Err(reason) => {
            tracing::warn!(txn_id = %txn_id, reason = %reason, "appservice transaction refused: not JSON");
            return error(
                StatusCode::BAD_REQUEST,
                "M_NOT_JSON",
                "the body is not a transaction",
            );
        }
    };
    let started = Instant::now();
    match state.sink.record(&txn).await {
        Ok(recorded) => {
            log_transaction(&txn, recorded, started);
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(err) => {
            tracing::error!(
                txn_id = %txn.txn_id,
                events = txn.events.len(),
                error = %err,
                "appservice transaction not recorded; the homeserver will send it again"
            );
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "M_UNKNOWN",
                "transaction not recorded",
            )
        }
    }
}

fn log_transaction(txn: &Transaction, recorded: Recorded, started: Instant) {
    tracing::info!(
        txn_id = %txn.txn_id,
        events = txn.events.len(),
        new_events = recorded.new_events,
        duplicate_events = recorded.duplicate_events,
        duplicate_txn = recorded.duplicate_txn,
        skipped = txn.skipped,
        record_ms = started.elapsed().as_millis() as u64,
        "appservice transaction recorded"
    );
    if recorded.duplicate_txn {
        return;
    }
    for event in &txn.events {
        tracing::info!(
            txn_id = %txn.txn_id,
            event_id = %event.event_id,
            room_id = event.room_id.as_deref().unwrap_or(""),
            event_type = event.event_type.as_deref().unwrap_or(""),
            sender = event.sender.as_deref().unwrap_or(""),
            state_key = event.state_key.as_deref().unwrap_or(""),
            "appservice event"
        );
    }
}

async fn ping<S: TransactionSink>(
    State(state): State<AppserviceState<S>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(denied) = check_token(&headers, &state.hs_token) {
        return denied;
    }
    let ping_id = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| {
            v.get("transaction_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    tracing::info!(ping_id = %ping_id, "appservice ping from the homeserver");
    (StatusCode::OK, Json(json!({}))).into_response()
}

async fn not_found<S: TransactionSink>(
    State(state): State<AppserviceState<S>>,
    headers: HeaderMap,
) -> Response {
    if let Err(denied) = check_token(&headers, &state.hs_token) {
        return denied;
    }
    error(
        StatusCode::NOT_FOUND,
        "M_NOT_FOUND",
        "Stroma creates its users and rooms itself",
    )
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{HashMap, HashSet},
        sync::Mutex,
    };

    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    /// In-memory sink with the same idempotence contract as the Postgres one.
    #[derive(Debug, Clone, Default)]
    struct MemorySink {
        inner: Arc<Mutex<Memory>>,
        fail: bool,
    }

    #[derive(Debug, Default)]
    struct Memory {
        txns: HashSet<String>,
        events: HashMap<String, String>,
    }

    impl TransactionSink for MemorySink {
        async fn record(&self, txn: &Transaction) -> Result<Recorded, SinkError> {
            if self.fail {
                return Err(SinkError("database down".into()));
            }
            let mut m = self.inner.lock().unwrap();
            if !m.txns.insert(txn.txn_id.clone()) {
                return Ok(Recorded {
                    duplicate_txn: true,
                    new_events: 0,
                    duplicate_events: txn.events.len(),
                });
            }
            let mut r = Recorded::default();
            for e in &txn.events {
                if m.events.contains_key(&e.event_id) {
                    r.duplicate_events += 1;
                } else {
                    m.events.insert(e.event_id.clone(), txn.txn_id.clone());
                    r.new_events += 1;
                }
            }
            Ok(r)
        }
    }

    const TOKEN: &str = "hs-secret";

    fn body(ids: &[&str]) -> String {
        let events: Vec<Value> = ids
            .iter()
            .map(|id| {
                json!({"event_id": id, "room_id": "!r:example.org", "type": "m.room.member",
                       "sender": "@alice:example.org", "state_key": "@stroma:example.org",
                       "content": {"membership": "invite"}})
            })
            .collect();
        json!({ "events": events }).to_string()
    }

    async fn send(
        sink: &MemorySink,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: String,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header(AUTHORIZATION, format!("Bearer {t}"));
        }
        let res = router(sink.clone(), HsToken::new(TOKEN))
            .oneshot(req.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    const TXN: &str = "/_matrix/app/v1/transactions/";

    #[tokio::test]
    async fn a_transaction_is_recorded_then_acknowledged() {
        let sink = MemorySink::default();
        let (status, json) = send(
            &sink,
            "PUT",
            &format!("{TXN}1"),
            Some(TOKEN),
            body(&["$a", "$b"]),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json, json!({}));
        let m = sink.inner.lock().unwrap();
        assert!(m.txns.contains("1"));
        assert_eq!(m.events.len(), 2);
    }

    #[tokio::test]
    async fn a_replayed_transaction_writes_nothing_and_is_acknowledged() {
        let sink = MemorySink::default();
        for _ in 0..3 {
            let (status, _) =
                send(&sink, "PUT", &format!("{TXN}7"), Some(TOKEN), body(&["$a"])).await;
            assert_eq!(status, StatusCode::OK);
        }
        assert_eq!(sink.inner.lock().unwrap().events.len(), 1);
    }

    #[tokio::test]
    async fn an_event_seen_in_another_transaction_is_not_written_twice() {
        let sink = MemorySink::default();
        send(&sink, "PUT", &format!("{TXN}1"), Some(TOKEN), body(&["$a"])).await;
        let (status, _) = send(
            &sink,
            "PUT",
            &format!("{TXN}2"),
            Some(TOKEN),
            body(&["$a", "$b"]),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let m = sink.inner.lock().unwrap();
        assert_eq!(m.events.len(), 2);
        assert_eq!(m.events["$a"], "1");
    }

    #[tokio::test]
    async fn the_homeserver_token_is_required() {
        let sink = MemorySink::default();
        let (status, json) = send(&sink, "PUT", &format!("{TXN}1"), None, body(&["$a"])).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(json["errcode"], "M_UNAUTHORIZED");
        let (status, json) = send(
            &sink,
            "PUT",
            &format!("{TXN}1"),
            Some("hs-secreT"),
            body(&["$a"]),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(json["errcode"], "M_FORBIDDEN");
        let (status, _) = send(
            &sink,
            "PUT",
            &format!("{TXN}1"),
            Some("hs-secret-longer"),
            body(&["$a"]),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(sink.inner.lock().unwrap().txns.is_empty());
    }

    #[tokio::test]
    async fn a_failed_record_answers_500_so_the_homeserver_retries() {
        let sink = MemorySink {
            fail: true,
            ..MemorySink::default()
        };
        let (status, json) =
            send(&sink, "PUT", &format!("{TXN}1"), Some(TOKEN), body(&["$a"])).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(json["errcode"], "M_UNKNOWN");
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_transaction_is_refused() {
        let sink = MemorySink::default();
        let (status, json) =
            send(&sink, "PUT", &format!("{TXN}1"), Some(TOKEN), "nope".into()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["errcode"], "M_NOT_JSON");
        let (status, _) = send(
            &sink,
            "PUT",
            &format!("{TXN}1"),
            Some(TOKEN),
            r#"{"events": 3}"#.into(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn events_without_an_id_are_skipped_not_fatal() {
        let sink = MemorySink::default();
        let body = json!({"events": [{"type": "m.room.message"}, {"event_id": "$ok", "type": "m.room.name"}],
                          "ephemeral": [{"type": "m.typing"}]})
        .to_string();
        let (status, _) = send(&sink, "PUT", &format!("{TXN}1"), Some(TOKEN), body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(sink.inner.lock().unwrap().events.len(), 1);
    }

    #[tokio::test]
    async fn ping_and_queries_need_the_token() {
        let sink = MemorySink::default();
        let (status, _) = send(
            &sink,
            "POST",
            "/_matrix/app/v1/ping",
            Some(TOKEN),
            r#"{"transaction_id":"p1"}"#.into(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = send(&sink, "POST", "/_matrix/app/v1/ping", None, "{}".into()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, json) = send(
            &sink,
            "GET",
            "/_matrix/app/v1/users/@stroma_x:example.org",
            Some(TOKEN),
            String::new(),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["errcode"], "M_NOT_FOUND");
    }

    #[test]
    fn parsing_keeps_full_ids_from_any_server() {
        // Federation-ready: senders and rooms of other servers are kept as they are.
        let txn = Transaction::parse(
            "9",
            json!({"events": [{"event_id": "$x", "room_id": "!r:other.example", "sender": "@bob:other.example", "type": "m.room.member"}]})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(txn.events[0].sender.as_deref(), Some("@bob:other.example"));
        assert_eq!(txn.events[0].room_id.as_deref(), Some("!r:other.example"));
        assert_eq!(txn.skipped, 0);
    }

    #[test]
    fn the_token_never_appears_in_debug_output() {
        assert_eq!(format!("{:?}", HsToken::new("hs-secret")), "HsToken(***)");
    }
}
