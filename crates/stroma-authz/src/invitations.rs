// SPDX-License-Identifier: AGPL-3.0-or-later
//! Invitations by e-mail (oz-stroma-02b): `member.invite {node, email, role}` keeps
//! a pending invitation (a fingerprint of the address, never the address; the
//! hash of a one-time link; an expiry) and sends the link with the capability
//! action the configuration names (`[invitations] send`, e.g. `mail.send`), called
//! through the write path as the person who invites; `member.accept {token, email}`,
//! by the person signed in, gives them the role; `member.invite_resend` sends a new
//! link (the old one stops working), `member.invite_revoke` withdraws it.
//!
//! The rules of roles hold at both ends: who invites holds the permission the
//! model asks (`grant` in `stroma/default`) and the role (nobody gives a role they do
//! not hold), checked again when the invitation is accepted; an agent never
//! accepts one; a space whose kind is never shared (`share: false`) invites nobody.

use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use sqlx::Row;
use stroma_actions::{
    Catalog, CatalogError, ExecCall, ExecError, ExecMode, ExecOutput, Executor, ExecutorRef,
};
use stroma_graph::ports::store::{JournalEntry, StoreError};
use stroma_graph::{Actor, Node, NodeKey, NodeRef, UserId};

use crate::Authz;
use crate::store::{AuthzError, Write, WriteCtx};

pub const MEMBER_INVITE: &str = "member.invite";
pub const MEMBER_ACCEPT: &str = "member.accept";
pub const INVITE_RESEND: &str = "member.invite_resend";
pub const INVITE_REVOKE: &str = "member.invite_revoke";
/// Name of the executor in the catalog.
pub const EXECUTOR: &str = "invitations";

/// Schemas of the invitations' actions, embedded at build time.
pub const SCHEMAS: [(&str, &str); 4] = [
    (
        MEMBER_INVITE,
        include_str!("../../../schemas/actions/member.invite.json"),
    ),
    (
        MEMBER_ACCEPT,
        include_str!("../../../schemas/actions/member.accept.json"),
    ),
    (
        INVITE_RESEND,
        include_str!("../../../schemas/actions/member.invite_resend.json"),
    ),
    (
        INVITE_REVOKE,
        include_str!("../../../schemas/actions/member.invite_revoke.json"),
    ),
];

/// Adds the invitations' actions to a catalog.
pub fn register(catalog: &mut Catalog) -> Result<(), CatalogError> {
    for (name, text) in SCHEMAS {
        let schema: Value = serde_json::from_str(text).map_err(|e| CatalogError::Schema {
            action: name.to_owned(),
            message: e.to_string(),
        })?;
        catalog.register(schema, ExecutorRef(EXECUTOR.to_owned()))?;
    }
    Ok(())
}

/// Where an invitation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteState {
    Pending,
    Accepted,
    Revoked,
}

impl InviteState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "accepted" => Some(Self::Accepted),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

/// An invitation (the address only as a fingerprint and a hint).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub id: String,
    pub node: NodeKey,
    pub role: String,
    /// [`email_hash`] of the address.
    pub email_hash: String,
    /// What a person may read of the address (`d***@example.com`).
    pub email_hint: String,
    pub invited_by: UserId,
    pub state: InviteState,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub accepted_by: Option<UserId>,
    /// Links sent (the first and each resend).
    pub sent: i32,
}

impl Invitation {
    pub fn describe(&self) -> Value {
        json!({
            "invitation": self.id, "node": self.node.as_str(), "role": self.role,
            "email": self.email_hint, "invited_by": self.invited_by.as_str(),
            "state": self.state.as_str(), "expires_at_ms": self.expires_at_ms,
            "accepted_by": self.accepted_by.as_ref().map(UserId::as_str), "sent": self.sent,
        })
    }
}

/// The address as compared: trimmed, lower case.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// The fingerprint of an address (SHA-256 of the normalised address).
pub fn email_hash(email: &str) -> String {
    let d = digest::digest(
        &digest::SHA256,
        format!("stroma-invitation:{}", normalize_email(email)).as_bytes(),
    );
    hex::encode(d.as_ref())
}

/// What may be shown of an address: its first character and its domain.
pub fn email_hint(email: &str) -> String {
    let e = normalize_email(email);
    match e.split_once('@') {
        Some((local, domain)) => {
            let first: String = local.chars().take(1).collect();
            format!("{first}***@{domain}")
        }
        None => "***".into(),
    }
}

fn token_hash(token: &str) -> String {
    hex::encode(digest::digest(&digest::SHA256, token.as_bytes()).as_ref())
}

/// A new link token: `<invitation id>.<64 hex characters>` (only its hash is kept).
fn new_token(id: &str) -> Result<String, ExecError> {
    let mut secret = [0u8; 32];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| ExecError::Failed("no randomness for the invitation link".into()))?;
    Ok(format!("{id}.{}", hex::encode(secret)))
}

/// Where invitations are kept: Postgres in the daemon, memory in tests.
#[async_trait]
pub trait InvitationStore: Send + Sync + fmt::Debug {
    async fn insert(&self, inv: &Invitation, token_hash: &str) -> Result<(), StoreError>;
    /// The invitation and the hash of its current link.
    async fn get(&self, id: &str) -> Result<Option<(Invitation, String)>, StoreError>;
    /// The pending invitation of an address on a node, if any.
    async fn pending(
        &self,
        node: &NodeKey,
        email_hash: &str,
    ) -> Result<Option<Invitation>, StoreError>;
    /// A new link (and expiry): one more sent.
    async fn renew(&self, id: &str, token_hash: &str, expires_at_ms: i64)
    -> Result<(), StoreError>;
    /// Moves a pending invitation to `to`; false when it was not pending.
    async fn settle(
        &self,
        id: &str,
        to: InviteState,
        by: &UserId,
        at_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Back to pending (an acceptance whose role could not be written).
    async fn reopen(&self, id: &str) -> Result<(), StoreError>;
}

/// Invitations in memory (tests).
#[derive(Debug, Default)]
pub struct MemInvitations(Mutex<Vec<(Invitation, String)>>);

#[async_trait]
impl InvitationStore for MemInvitations {
    async fn insert(&self, inv: &Invitation, token_hash: &str) -> Result<(), StoreError> {
        let mut v = self
            .0
            .lock()
            .map_err(|_| StoreError::Backend("poisoned".into()))?;
        v.push((inv.clone(), token_hash.to_owned()));
        Ok(())
    }

    async fn get(&self, id: &str) -> Result<Option<(Invitation, String)>, StoreError> {
        let v = self
            .0
            .lock()
            .map_err(|_| StoreError::Backend("poisoned".into()))?;
        Ok(v.iter().find(|(i, _)| i.id == id).cloned())
    }

    async fn pending(
        &self,
        node: &NodeKey,
        email_hash: &str,
    ) -> Result<Option<Invitation>, StoreError> {
        let v = self
            .0
            .lock()
            .map_err(|_| StoreError::Backend("poisoned".into()))?;
        Ok(v.iter()
            .find(|(i, _)| {
                &i.node == node && i.email_hash == email_hash && i.state == InviteState::Pending
            })
            .map(|(i, _)| i.clone()))
    }

    async fn renew(
        &self,
        id: &str,
        token_hash: &str,
        expires_at_ms: i64,
    ) -> Result<(), StoreError> {
        let mut v = self
            .0
            .lock()
            .map_err(|_| StoreError::Backend("poisoned".into()))?;
        if let Some((i, h)) = v.iter_mut().find(|(i, _)| i.id == id) {
            *h = token_hash.to_owned();
            i.expires_at_ms = expires_at_ms;
            i.sent += 1;
        }
        Ok(())
    }

    async fn settle(
        &self,
        id: &str,
        to: InviteState,
        by: &UserId,
        _at_ms: i64,
    ) -> Result<bool, StoreError> {
        let mut v = self
            .0
            .lock()
            .map_err(|_| StoreError::Backend("poisoned".into()))?;
        match v.iter_mut().find(|(i, _)| i.id == id) {
            Some((i, _)) if i.state == InviteState::Pending => {
                i.state = to;
                if to == InviteState::Accepted {
                    i.accepted_by = Some(by.clone());
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn reopen(&self, id: &str) -> Result<(), StoreError> {
        let mut v = self
            .0
            .lock()
            .map_err(|_| StoreError::Backend("poisoned".into()))?;
        if let Some((i, _)) = v.iter_mut().find(|(i, _)| i.id == id) {
            i.state = InviteState::Pending;
            i.accepted_by = None;
        }
        Ok(())
    }
}

/// Invitations in Postgres (table `invitations`, migration `0018_invitations`).
#[derive(Debug, Clone)]
pub struct PgInvitations(pub stroma_store::PgStore);

fn db(e: sqlx::Error) -> StoreError {
    StoreError::Backend(e.to_string())
}

fn row_of(r: &sqlx::postgres::PgRow) -> Result<(Invitation, String), StoreError> {
    let bad = |what: &str| StoreError::Backend(format!("invitation: bad {what}"));
    let node: String = r.try_get("node").map_err(db)?;
    let by: String = r.try_get("invited_by").map_err(db)?;
    let state: String = r.try_get("state").map_err(db)?;
    let accepted_by: Option<String> = r.try_get("accepted_by").map_err(db)?;
    Ok((
        Invitation {
            id: r.try_get("id").map_err(db)?,
            node: NodeKey::parse(&node).map_err(|_| bad("node"))?,
            role: r.try_get("role").map_err(db)?,
            email_hash: r.try_get("email_hash").map_err(db)?,
            email_hint: r.try_get("email_hint").map_err(db)?,
            invited_by: UserId::parse(&by).map_err(|_| bad("invited_by"))?,
            state: InviteState::parse(&state).ok_or_else(|| bad("state"))?,
            created_at_ms: r.try_get("created_at_ms").map_err(db)?,
            expires_at_ms: r.try_get("expires_at_ms").map_err(db)?,
            accepted_by: match accepted_by {
                Some(u) => Some(UserId::parse(&u).map_err(|_| bad("accepted_by"))?),
                None => None,
            },
            sent: r.try_get("sent").map_err(db)?,
        },
        r.try_get("token_hash").map_err(db)?,
    ))
}

#[async_trait]
impl InvitationStore for PgInvitations {
    async fn insert(&self, inv: &Invitation, token_hash: &str) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO invitations (id, node, role, email_hash, email_hint, token_hash, invited_by, state,
               created_at_ms, expires_at_ms, sent) VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8, $9, $10)",
        )
        .bind(&inv.id)
        .bind(inv.node.as_str())
        .bind(&inv.role)
        .bind(&inv.email_hash)
        .bind(&inv.email_hint)
        .bind(token_hash)
        .bind(inv.invited_by.as_str())
        .bind(inv.created_at_ms)
        .bind(inv.expires_at_ms)
        .bind(inv.sent)
        .execute(self.0.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn get(&self, id: &str) -> Result<Option<(Invitation, String)>, StoreError> {
        let r = sqlx::query("SELECT * FROM invitations WHERE id = $1")
            .bind(id)
            .fetch_optional(self.0.pool())
            .await
            .map_err(db)?;
        r.as_ref().map(row_of).transpose()
    }

    async fn pending(
        &self,
        node: &NodeKey,
        email_hash: &str,
    ) -> Result<Option<Invitation>, StoreError> {
        let r = sqlx::query(
            "SELECT * FROM invitations WHERE node = $1 AND email_hash = $2 AND state = 'pending'
              ORDER BY created_at_ms DESC LIMIT 1",
        )
        .bind(node.as_str())
        .bind(email_hash)
        .fetch_optional(self.0.pool())
        .await
        .map_err(db)?;
        Ok(r.as_ref().map(row_of).transpose()?.map(|(i, _)| i))
    }

    async fn renew(
        &self,
        id: &str,
        token_hash: &str,
        expires_at_ms: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE invitations SET token_hash = $2, expires_at_ms = $3, sent = sent + 1 WHERE id = $1",
        )
        .bind(id)
        .bind(token_hash)
        .bind(expires_at_ms)
        .execute(self.0.pool())
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn settle(
        &self,
        id: &str,
        to: InviteState,
        by: &UserId,
        at_ms: i64,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query(
            "UPDATE invitations SET state = $2, settled_by = $3, settled_at_ms = $4,
                    accepted_by = CASE WHEN $2 = 'accepted' THEN $3 ELSE accepted_by END
              WHERE id = $1 AND state = 'pending'",
        )
        .bind(id)
        .bind(to.as_str())
        .bind(by.as_str())
        .bind(at_ms)
        .execute(self.0.pool())
        .await
        .map_err(db)?;
        Ok(done.rows_affected() == 1)
    }

    async fn reopen(&self, id: &str) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE invitations SET state = 'pending', accepted_by = NULL, settled_by = NULL,
                    settled_at_ms = NULL WHERE id = $1",
        )
        .bind(id)
        .execute(self.0.pool())
        .await
        .map_err(db)?;
        Ok(())
    }
}

/// Sends the link: the capability action of `[invitations] send`, called through
/// the write path as `inviter` (the daemon's implementation).
#[async_trait]
pub trait Mailer: Send + Sync + fmt::Debug {
    /// The answer of the call (its `call_id` and `status`: done or held), or why it failed.
    async fn send(
        &self,
        inviter: &Actor,
        node: &Node,
        to: &str,
        subject: &str,
        text: &str,
    ) -> Result<Value, String>;
}

/// How invitations are sent.
#[derive(Debug, Clone)]
pub struct InviteSettings {
    /// The link, with `{token}` where the token goes (the application's page,
    /// which calls `member.accept` for the person signed in).
    pub link: String,
    /// How long a link works.
    pub ttl_ms: i64,
}

/// The `invitations` executor.
#[derive(Debug, Clone)]
pub struct InvitationsExecutor {
    authz: Arc<Authz>,
    store: Arc<dyn InvitationStore>,
    settings: Option<InviteSettings>,
    /// Set once the write path exists (it sends through it).
    mailer: Arc<OnceLock<Arc<dyn Mailer>>>,
}

fn field<'a>(input: &'a Value, name: &str) -> Result<&'a str, ExecError> {
    input
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ExecError::Invalid(format!("{name} is required")))
}

fn store_err(e: AuthzError) -> ExecError {
    match e {
        AuthzError::LastOwner { .. } => ExecError::Store(StoreError::Conflict(e.to_string())),
        AuthzError::NotFound(s) => ExecError::NotFound(s),
        AuthzError::Store(s) => ExecError::Store(s),
        AuthzError::Other(s) => ExecError::Store(StoreError::Backend(s)),
    }
}

impl InvitationsExecutor {
    /// `settings` `None`: invitations by e-mail are not configured (refused).
    pub fn new(
        authz: Arc<Authz>,
        store: Arc<dyn InvitationStore>,
        settings: Option<InviteSettings>,
        mailer: Arc<OnceLock<Arc<dyn Mailer>>>,
    ) -> Self {
        Self {
            authz,
            store,
            settings,
            mailer,
        }
    }

    async fn node(&self, input: &Value) -> Result<Node, ExecError> {
        let r =
            NodeRef::parse(field(input, "node")?).map_err(|e| ExecError::Invalid(e.to_string()))?;
        self.node_by(&r).await
    }

    async fn node_by(&self, r: &NodeRef) -> Result<Node, ExecError> {
        let mut tx = self.authz.engine.graph.begin().await?;
        let node = match tx.resolve(r).await? {
            Some(res) => tx.node(&res.key).await?,
            None => None,
        };
        tx.rollback().await?;
        node.ok_or_else(|| ExecError::NotFound(r.to_string()))
    }

    fn settings(&self) -> Result<&InviteSettings, ExecError> {
        self.settings.as_ref().ok_or_else(|| {
            ExecError::Invalid(
                "invitations by e-mail are not configured ([invitations] send and link)".into(),
            )
        })
    }

    /// Whether `inviter` may still give `role` on `node` (the permission of
    /// member.invite and the role itself), and the space may be shared.
    async fn may_give(&self, inviter: &UserId, role: &str, node: &NodeKey) -> Result<(), String> {
        let model = self.authz.model();
        let permission = model
            .permission_for(MEMBER_INVITE, "node")
            .unwrap_or("grant")
            .to_owned();
        let ex = self
            .authz
            .engine
            .explain(inviter, &permission, node)
            .await
            .map_err(|e| e.to_string())?;
        if !ex.allowed {
            return Err(format!(
                "{inviter}, who invited, no longer holds {permission} there"
            ));
        }
        let mine = self
            .authz
            .engine
            .role_of(inviter, node)
            .await
            .map_err(|e| e.to_string())?;
        if !mine.as_deref().is_some_and(|m| model.includes(m, role)) {
            return Err(format!(
                "{inviter}, who invited, no longer holds {role} there"
            ));
        }
        if let Some(n) = self
            .authz
            .engine
            .unshared(node)
            .await
            .map_err(|e| e.to_string())?
        {
            return Err(format!("{} is never shared (share: false)", n.name));
        }
        Ok(())
    }

    async fn send(
        &self,
        inviter: &Actor,
        node: &Node,
        inv: &Invitation,
        email: &str,
        token: &str,
    ) -> Value {
        let Ok(s) = self.settings() else {
            return json!({ "sent": false, "reason": "not configured" });
        };
        let Some(mailer) = self.mailer.get() else {
            return json!({ "sent": false, "reason": "no mailer" });
        };
        let link = s.link.replace("{token}", token);
        let days = (inv.expires_at_ms - inv.created_at_ms.min(inv.expires_at_ms)) / 86_400_000;
        let subject = format!("Invitation to {}", node.name);
        let text = format!(
            "{} invites you to {} as {}.\n\nOpen this link, signed in with your Matrix account, to accept:\n{link}\n\nThe link works for {} days. If you did not expect this invitation, ignore this e-mail.\n",
            inviter.user,
            node.name,
            inv.role,
            days.max(1)
        );
        match mailer.send(inviter, node, email, &subject, &text).await {
            Ok(v) => json!({ "sent": true, "mail": v }),
            Err(e) => {
                tracing::warn!(invitation = %inv.id, error = %e, "invitation not sent");
                json!({ "sent": false, "reason": e })
            }
        }
    }

    async fn invite(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let s = self.settings()?.clone();
        let node = self.node(&call.input).await?;
        let role = field(&call.input, "role")?;
        if !self.authz.model().has_role(role) {
            return Err(ExecError::Invalid(format!("unknown role {role}")));
        }
        let email = normalize_email(field(&call.input, "email")?);
        let hash = email_hash(&email);
        let now = call.now_ms;
        let existing = self.store.pending(&node.key, &hash).await?;
        let mut inv = match &existing {
            Some(i) => i.clone(),
            None => Invitation {
                id: uuid::Uuid::now_v7().simple().to_string(),
                node: node.key.clone(),
                role: role.to_owned(),
                email_hash: hash,
                email_hint: email_hint(&email),
                invited_by: call.actor.user.clone(),
                state: InviteState::Pending,
                created_at_ms: now,
                expires_at_ms: now + s.ttl_ms,
                accepted_by: None,
                sent: 1,
            },
        };
        if existing.is_some() && inv.role != role {
            return Err(ExecError::Invalid(format!(
                "{} is already invited there as {}: withdraw it first (member.invite_revoke {})",
                inv.email_hint, inv.role, inv.id
            )));
        }
        let mut output = inv.describe();
        output["again"] = json!(existing.is_some());
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: Some(node.id()),
                changes: Vec::new(),
                output,
            });
        }
        let token = new_token(&inv.id)?;
        if existing.is_some() {
            inv.expires_at_ms = now + s.ttl_ms;
            inv.sent += 1;
            self.store
                .renew(&inv.id, &token_hash(&token), inv.expires_at_ms)
                .await?;
        } else {
            self.store.insert(&inv, &token_hash(&token)).await?;
        }
        let sent = self.send(&call.actor, &node, &inv, &email, &token).await;
        output = inv.describe();
        output["again"] = json!(existing.is_some());
        output["delivery"] = sent;
        self.record(journal, &output).await?;
        Ok(ExecOutput {
            node: Some(node.id()),
            changes: Vec::new(),
            output,
        })
    }

    async fn record(&self, journal: &JournalEntry, output: &Value) -> Result<(), ExecError> {
        let mut entry = journal.clone();
        entry.output = Some(output.clone());
        stroma_actions::journal::record(self.authz.engine.graph.as_ref(), &entry).await?;
        Ok(())
    }

    /// The pending invitation named on the node named (resend, revoke).
    async fn named(&self, input: &Value, node: &Node) -> Result<Invitation, ExecError> {
        let id = field(input, "invitation")?;
        let Some((inv, _)) = self.store.get(id).await? else {
            return Err(ExecError::NotFound(format!("invitation {id}")));
        };
        if inv.node != node.key {
            return Err(ExecError::NotFound(format!(
                "invitation {id} on {}",
                node.name
            )));
        }
        if inv.state != InviteState::Pending {
            return Err(ExecError::Invalid(format!(
                "invitation {id} is {}",
                inv.state.as_str()
            )));
        }
        Ok(inv)
    }

    async fn resend_or_revoke(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let node = self.node(&call.input).await?;
        let mut inv = self.named(&call.input, &node).await?;
        let mut output = inv.describe();
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: Some(node.id()),
                changes: Vec::new(),
                output,
            });
        }
        if call.action == INVITE_REVOKE {
            if !self
                .store
                .settle(&inv.id, InviteState::Revoked, &call.actor.user, call.now_ms)
                .await?
            {
                return Err(ExecError::Invalid(format!(
                    "invitation {} is no longer pending",
                    inv.id
                )));
            }
            inv.state = InviteState::Revoked;
            output = inv.describe();
        } else {
            let s = self.settings()?.clone();
            let email = normalize_email(field(&call.input, "email")?);
            if email_hash(&email) != inv.email_hash {
                return Err(ExecError::Invalid(format!(
                    "invitation {} was sent to {}, not to this address",
                    inv.id, inv.email_hint
                )));
            }
            let token = new_token(&inv.id)?;
            inv.expires_at_ms = call.now_ms + s.ttl_ms;
            inv.sent += 1;
            self.store
                .renew(&inv.id, &token_hash(&token), inv.expires_at_ms)
                .await?;
            let sent = self.send(&call.actor, &node, &inv, &email, &token).await;
            output = inv.describe();
            output["delivery"] = sent;
        }
        self.record(journal, &output).await?;
        Ok(ExecOutput {
            node: Some(node.id()),
            changes: Vec::new(),
            output,
        })
    }

    async fn accept(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        // The person who accepts is who called (the journal's caller).
        let user = journal.actor.user.clone();
        if journal.actor.is_agent() {
            return Err(ExecError::Invalid(format!(
                "{user} is an agent: an agent never accepts an invitation"
            )));
        }
        let token = field(&call.input, "token")?;
        let id = token.split_once('.').map_or("", |(i, _)| i);
        let unknown = || ExecError::Invalid("this invitation link is not valid".into());
        let Some((mut inv, hash)) = self.store.get(id).await? else {
            return Err(unknown());
        };
        if hash != token_hash(token) {
            return Err(ExecError::Invalid(
                "this invitation link is not valid (a newer one may have been sent)".into(),
            ));
        }
        match inv.state {
            InviteState::Pending => {}
            InviteState::Accepted => {
                return Err(ExecError::Invalid(
                    "this invitation was accepted already".into(),
                ));
            }
            InviteState::Revoked => {
                return Err(ExecError::Invalid("this invitation was withdrawn".into()));
            }
        }
        if call.now_ms > inv.expires_at_ms {
            return Err(ExecError::Invalid(
                "this invitation has expired: ask for a new one".into(),
            ));
        }
        let email = field(&call.input, "email")?;
        if email_hash(email) != inv.email_hash {
            return Err(ExecError::Invalid(format!(
                "this invitation was sent to another address ({}), not to {}",
                inv.email_hint,
                email_hint(email)
            )));
        }
        let node = self.node_by(&NodeRef::Key(inv.node.clone())).await?;
        if let Err(why) = self.may_give(&inv.invited_by, &inv.role, &node.key).await {
            return Err(ExecError::Invalid(format!(
                "this invitation no longer holds: {why}"
            )));
        }
        let current = self
            .authz
            .engine
            .role_of(&user, &node.key)
            .await
            .map_err(|e| ExecError::Failed(e.to_string()))?;
        let already = current
            .as_deref()
            .is_some_and(|c| self.authz.model().includes(c, &inv.role));
        let mut output = inv.describe();
        output["user"] = json!(user.as_str());
        output["node"] = json!(node.id().to_string());
        if mode == ExecMode::DryRun {
            return Ok(ExecOutput {
                node: Some(node.id()),
                changes: Vec::new(),
                output,
            });
        }
        if !self
            .store
            .settle(&inv.id, InviteState::Accepted, &user, call.now_ms)
            .await?
        {
            return Err(ExecError::Invalid(
                "this invitation is no longer pending".into(),
            ));
        }
        inv.state = InviteState::Accepted;
        inv.accepted_by = Some(user.clone());
        output = inv.describe();
        output["user"] = json!(user.as_str());
        output["node"] = json!(node.id().to_string());
        output["changed"] = json!(!already);
        let mut entry = journal.clone();
        entry.output = Some(output.clone());
        if already {
            output["held"] = json!(current);
            entry.output = Some(output.clone());
            stroma_actions::journal::record(self.authz.engine.graph.as_ref(), &entry).await?;
        } else {
            let w = Write::Grant {
                node: node.key.clone(),
                user: user.clone(),
                role: inv.role.clone(),
            };
            let ctx = WriteCtx {
                by: Some(inv.invited_by.clone()),
                call_id: Some(call.call_id.clone()),
                journal: Some(entry),
                only_if_none: false,
            };
            match self.authz.store().write(&w, &ctx).await {
                Ok(change) => {
                    if change.is_some() {
                        self.authz.bump();
                        self.authz.wake.notify_waiters();
                    }
                }
                Err(e) => {
                    let _ = self.store.reopen(&inv.id).await;
                    return Err(store_err(e));
                }
            }
        }
        Ok(ExecOutput {
            node: Some(node.id()),
            changes: Vec::new(),
            output,
        })
    }
}

#[async_trait]
impl Executor for InvitationsExecutor {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        journal: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        match call.action.as_str() {
            MEMBER_INVITE => self.invite(call, mode, journal).await,
            MEMBER_ACCEPT => self.accept(call, mode, journal).await,
            INVITE_RESEND | INVITE_REVOKE => self.resend_or_revoke(call, mode, journal).await,
            other => Err(ExecError::Unsupported(other.to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_kept_as_fingerprints() {
        assert_eq!(
            email_hash(" Dan@Example.COM "),
            email_hash("dan@example.com")
        );
        assert_ne!(
            email_hash("dan@example.com"),
            email_hash("carla@example.com")
        );
        assert_eq!(email_hash("dan@example.com").len(), 64);
        assert_eq!(email_hint("Dan@Example.com"), "d***@example.com");
        assert_eq!(email_hint("nope"), "***");
    }

    #[test]
    fn tokens_are_long_random_and_kept_as_hashes() {
        let a = new_token("abc").unwrap();
        let b = new_token("abc").unwrap();
        assert!(a.starts_with("abc.") && a.len() == 4 + 64);
        assert_ne!(a, b);
        assert_ne!(token_hash(&a), token_hash(&b));
        assert_eq!(token_hash(&a), token_hash(&a.clone()));
    }

    #[test]
    fn states() {
        for s in [
            InviteState::Pending,
            InviteState::Accepted,
            InviteState::Revoked,
        ] {
            assert_eq!(InviteState::parse(s.as_str()), Some(s));
        }
        assert!(InviteState::parse("lost").is_none());
    }
}
