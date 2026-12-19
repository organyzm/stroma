// SPDX-License-Identifier: AGPL-3.0-or-later
//! Wiring: the one place that chooses an implementation for each port
//! (store, kinds, transport, Authorizer, Gate, impacts…) and builds the HTTP
//! router. Replacing an implementation changes this file only (test
//! `tests/wiring.rs`): the Authorizer is the model of stroma-authz
//! ([`authorizer`]), which also gives the access port (tree filtered by
//! `view`, room audiences), the impacts of previews and the `role.*` actions.
//! With requests from devices enabled (stroma-requests), the encrypted command
//! rooms are a second Matrix entry of the same write path, `member.vouch` is
//! in the catalog and `/_stroma/verify` is served; whatever the
//! configuration, the Gate keeps the model's `device:` actions for callers
//! checked from a device. Inside it, the approval Gate (stroma-approval)
//! holds the actions of the model's `approvals:`; the core checks decisions
//! with the model (access port) and the runner plays the approval flows,
//! writing through Stroma's device. Capabilities (stroma-capabilities), when
//! configured, add their actions to the same catalog with the HTTP executor, the
//! capability Gate around the others (enabled here or above, `reads`), the
//! `secrets` impacts, their manifests' approvals as rules (the model's rule wins
//! for an action both name), their routes and the webhooks relay.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use stroma_approval::{ApprovalGate, By, Flows, Notifier, Policy, Rule, Rules, Runner, When};
use stroma_authz::model::{ApprovalWhen, Model};
use stroma_graph::UserId;

use axum::{Router, routing::get};
use sqlx::PgPool;
use stroma_actions::{Authorizer, Catalog, Clock, ExecutorRef, Gate, Pipeline, SystemClock};
use stroma_api::{ApiState, OpenIdVerifier, Sessions};
use stroma_authz::Authz;
use stroma_authz::executor::{AuthzExecutor, EXECUTOR};
use stroma_authz::invitations::{
    InvitationStore, InvitationsExecutor, InviteSettings, Mailer, MemInvitations,
};
use stroma_authz::rooms::Rooms;
use stroma_capabilities::executor::Callback;
use stroma_capabilities::{CapStore, Registry, Sealer};
use stroma_graph::ports::impacts::ImpactProvider;
use stroma_graph::ports::kinds::KindSource;
use stroma_graph::ports::store::{ChangeFeed, GraphStore};
use stroma_matrix::inbound::Inbound;
use stroma_matrix::projection::Projection;
use stroma_matrix::state::MatrixState;
use stroma_matrix::transport::appservice::{self, HsToken};
use stroma_matrix::{MatrixApi, MatrixCtx};
use stroma_requests::{DeviceGate, DeviceHandle, IdentityMode, Processor, RequestStore};
use tokio::sync::Notify;

use crate::{config::Config, inbox::PgInbox};

/// Shared state of the health and application-service routes.
/// How long a person has to confirm, from their own device, a device-only
/// action asked from a session (a widget, the API): one hour.
pub const CONFIRM_TTL_MS: i64 = 3_600_000;

#[derive(Debug, Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    /// Postgres, the source of truth (connected lazily).
    pub db: PgPool,
}

/// The implementations the daemon runs with.
#[derive(Debug, Clone)]
pub struct Components {
    /// `PgStore` serves both the store and the change feed.
    pub store: Arc<dyn GraphStore>,
    pub feed: Arc<dyn ChangeFeed>,
    pub kinds: Arc<dyn KindSource>,
    pub matrix: Arc<dyn MatrixApi>,
    pub state: Arc<dyn MatrixState>,
    pub verifier: Arc<dyn OpenIdVerifier>,
    pub public_url: Option<String>,
    pub session_ttl: Duration,
    /// The authorization model (roles in Postgres, tuples in OpenFGA).
    pub authz: Arc<Authz>,
    /// Requests from devices (stroma-requests); `None`: not enabled.
    pub requests: Option<RequestsWiring>,
    /// Approvals (stroma-approval); `None`: the model's rules with the
    /// default flow and no agents.
    pub approval: Option<ApprovalWiring>,
    /// Capabilities (stroma-capabilities); `None`: none loaded.
    pub capabilities: Option<CapabilitiesWiring>,
    /// Origins allowed to call the API from a browser besides the widgets of
    /// capabilities (`[api] cors_origins`).
    pub cors_origins: Vec<String>,
    /// Agents, delegations and the MCP server (stroma-mcp); `None`: the
    /// configuration's `[agents] users` only, no delegation, no MCP.
    pub mcp: Option<McpWiring>,
    /// Invitations by e-mail; `None`: kept in memory and refused (not configured).
    pub invitations: Option<InvitationsWiring>,
    /// Packages of received actions (`action.create`); `None`: no action is received.
    pub packages: Option<Arc<dyn stroma_graph::ports::packages::PackageStore>>,
    /// The origin the widgets of received actions are served from (`[widgets] origin`).
    pub widgets_origin: Option<String>,
    /// The installation by actions (stroma-17): the owners named at installation, the instance's
    /// settings, the flows of actions; `None`: none of it (tests of other parts).
    pub instance: Option<InstanceWiring>,
    /// Channels (stroma-20): the connector of outside chat services; `None`: no account configured.
    pub channels: Option<ChannelsWiring>,
}

/// The trunk of channels and where the inbox's events go for it.
#[derive(Debug, Clone)]
pub struct ChannelsWiring {
    pub channels: Arc<stroma_channels::Channels>,
    pub events: tokio::sync::mpsc::Sender<serde_json::Value>,
}

/// The inbox's handled events, queued for the connector (never blocking the inbox).
#[derive(Debug)]
struct ChannelEvents(tokio::sync::mpsc::Sender<serde_json::Value>);

impl stroma_matrix::inbound::Observer for ChannelEvents {
    fn seen(&self, ev: &serde_json::Value) {
        let t = ev
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if (matches!(
            t,
            "m.room.message" | "m.reaction" | "m.room.redaction" | "m.room.member"
        ) || stroma_channels::asks::POLL_STARTS.contains(&t))
            && self.0.try_send(ev.clone()).is_err()
        {
            tracing::warn!("channels: the connector's queue is full, an event is not copied");
        }
    }
}

/// The parts of the installation by actions chosen by the daemon (stroma-17).
#[derive(Debug, Clone)]
pub struct InstanceWiring {
    /// `None`: no Postgres (tests): the settings' actions fail.
    pub settings: Option<crate::instance::Settings>,
    /// The owners named at installation (`[setup] owners`).
    pub owners: Vec<UserId>,
    /// Stroma itself (`@stroma`), the actor of the flows.
    pub stroma: UserId,
    pub registry: Arc<crate::flows::FlowRegistry>,
    pub kinds: Arc<crate::instance::SwitchKinds>,
    /// The model defines its own kinds (`kinds.set` refused).
    pub model_kinds: bool,
    /// The approval flows known (they cannot be stopped).
    pub approval_flows: Vec<String>,
}

/// Invitations by e-mail (`member.invite`): where they are kept and how they are sent.
#[derive(Debug, Clone)]
pub struct InvitationsWiring {
    pub store: Arc<dyn InvitationStore>,
    /// `None`: not configured (`[invitations]`), `member.invite` is refused.
    pub settings: Option<InviteSettings>,
    /// The capability action that sends the link, and its instance.
    pub send: Option<(String, Option<String>)>,
}

/// Sends an invitation's link with a capability action, through the write path, as the
/// person who invites (their rights, the capability's installation, its approvals).
#[derive(Debug)]
struct PipelineMailer {
    pipeline: std::sync::Weak<Pipeline>,
    action: String,
    instance: Option<String>,
}

#[async_trait]
impl Mailer for PipelineMailer {
    async fn send(
        &self,
        inviter: &stroma_graph::Actor,
        node: &stroma_graph::Node,
        to: &str,
        subject: &str,
        text: &str,
    ) -> Result<Value, String> {
        let p = self
            .pipeline
            .upgrade()
            .ok_or_else(|| "the write path is gone".to_owned())?;
        let mut input = serde_json::json!({
            "node": node.id().to_string(), "to": to, "subject": subject, "text": text,
        });
        if let Some(i) = &self.instance {
            input["instance"] = Value::String(i.clone());
        }
        let req = stroma_actions::CallRequest {
            actor: inviter.clone(),
            action: self.action.clone(),
            input,
        };
        match p.call(req).await {
            Ok(stroma_actions::CallOutcome::Done { call_id, .. }) => Ok(serde_json::json!({
                "action": self.action, "call_id": call_id, "status": "done",
            })),
            Ok(stroma_actions::CallOutcome::Held { call_id, reason }) => Ok(serde_json::json!({
                "action": self.action, "call_id": call_id, "status": "held", "reason": reason,
            })),
            Err(f) => Err(format!("{} ({}): {}", self.action, f.call_id, f.error)),
        }
    }
}

/// The parts of stroma-mcp chosen by the daemon.
#[derive(Debug, Clone)]
pub struct McpWiring {
    pub store: Arc<dyn stroma_mcp::McpStore>,
    /// The application service's namespace prefix and Stroma's server name:
    /// `@<prefix>agent_*:<server>` are agents.
    pub user_prefix: String,
    pub server_name: String,
    /// The MCP server and its OAuth (`None`: delegations only, no
    /// `/_stroma/mcp`: no `[api] public_url`, or `[mcp] enabled = false`).
    pub oauth: Option<stroma_mcp::OAuthConfig>,
    pub allowed_origins: Vec<String>,
    /// `[agents] present_acts`: what an agent present by its own role runs
    /// for a person without her delegation (empty: nothing).
    pub present_acts: Vec<String>,
    /// `[[mcp.resources]]`: documents served to every MCP client.
    pub resources: Vec<stroma_mcp::Resource>,
    /// `[agents.mandate]` and `[agents] node_agent`: the account mandate (`None`: none).
    pub mandate: Option<stroma_mcp::MandateConfig>,
    pub node_agent: Option<String>,
}

/// The parts of stroma-capabilities chosen by the daemon.
#[derive(Debug, Clone)]
pub struct CapabilitiesWiring {
    pub registry: Arc<Registry>,
    pub store: Arc<dyn CapStore>,
    pub sealer: Option<Arc<Sealer>>,
    /// The API as capabilities reach it, for their bounded tokens (`None`: no call back).
    pub api_url: Option<String>,
    pub token_ttl: Duration,
    pub reads_in_encrypted: Vec<String>,
}

/// The loaded capabilities of a configuration (manifests, endpoints, signing
/// secrets, OAuth providers).
pub fn registry(config: &crate::config::CapabilitiesConfig) -> Result<Registry, String> {
    let mut r = Registry::new();
    for s in &config.services {
        if s.manifest.oauth_scopes.is_some() && s.oauth.is_none() {
            tracing::warn!(
                capability = %s.manifest.name,
                "connects accounts by OAuth but has no [oauth]: account connection answers oauth_not_configured"
            );
        }
        r.add(stroma_capabilities::Service {
            manifest: s.manifest.clone(),
            url: s.url.clone(),
            signer: stroma_capabilities::Signer::new(s.signing_secret.expose().as_bytes()),
            oauth: s.oauth.as_ref().map(|o| {
                Arc::new(stroma_capabilities::HttpOAuth::new(
                    stroma_capabilities::OAuthClient {
                        authorize_url: o.authorize_url.clone(),
                        token_url: o.token_url.clone(),
                        client_id: o.client_id.clone(),
                        client_secret: o.client_secret.expose().to_owned(),
                        scopes: s.manifest.oauth_scopes.clone().unwrap_or_default(),
                    },
                )) as Arc<dyn stroma_capabilities::OAuthProvider>
            }),
        })?;
        if let Some(u) = &s.public_url {
            r.set_public_url(&s.manifest.name, u);
        }
    }
    Ok(r)
}

/// The parts of stroma-approval chosen by the daemon.
#[derive(Debug, Clone)]
pub struct ApprovalWiring {
    pub policy: Arc<Policy>,
    /// Accounts that are agents (`[agents] users`).
    pub agents: BTreeSet<UserId>,
    /// The least identity a decision comes from (`[approval] identity`).
    pub decision_identity: stroma_graph::IdentityTrust,
    /// Agreements given for good ("always allow here"); `None`: kept in memory.
    pub standings: Option<Arc<dyn stroma_actions::Standings>>,
    /// The kinds of a person's own spaces the node's own agent enters without her device
    /// (`[approval] agent_enters`), with the role it is given there (`[approval] agent_role`).
    pub agent_enters: Vec<String>,
    pub agent_role: String,
}

/// What lifts the device requirement without weakening it (oz-confirmations): a decision on a call
/// of level `server`; the node's own agent let into a person's own space of `agent_enters`.
#[derive(Debug)]
pub struct Relief {
    pub store: Arc<dyn GraphStore>,
    pub authz: Arc<Authz>,
    pub agent_enters: Vec<String>,
    pub agent_role: String,
}

#[async_trait]
impl stroma_requests::gate::DeviceRelief for Relief {
    async fn server_decision(&self, call_id: &str) -> bool {
        let Ok(mut tx) = self.store.begin().await else {
            return false;
        };
        let h = tx.held(call_id).await.ok().flatten();
        let _ = tx.rollback().await;
        h.is_some_and(|h| {
            h.level == stroma_graph::ports::held::Level::Server
                && h.state == stroma_graph::ports::held::HeldState::Pending
        })
    }

    async fn own_agent_in(&self, r: &stroma_actions::GateRequest) -> bool {
        if r.action != "role.grant" || self.agent_enters.is_empty() {
            return false;
        }
        let s = |k: &str| r.input.get(k).and_then(serde_json::Value::as_str);
        if s("role") != Some(self.agent_role.as_str()) {
            return false;
        }
        let (Some(user), Some(node)) = (s("user"), s("node")) else {
            return false;
        };
        let Ok(mut tx) = self.store.begin().await else {
            return false;
        };
        let found = stroma_graph::ports::store::resolve_text(tx.as_mut(), node)
            .await
            .ok()
            .flatten();
        let n = match found {
            Some(f) => tx.node(&f.key).await.ok().flatten(),
            None => None,
        };
        let _ = tx.rollback().await;
        let Some(n) = n else { return false };
        self.agent_enters.iter().any(|k| k == n.kind.as_str())
            && self.authz.node_agent(&n.key).as_deref() == Some(user)
    }
}

/// The approval policy of a model: its `approvals:`, with the flows known
/// and the delays of the configuration.
pub fn approval_policy(
    model: &Model,
    flows: Flows,
    params: BTreeMap<String, String>,
) -> Result<Policy, String> {
    approval_policy_with(model, &[], flows, params)
}

/// [`approval_policy`] plus the approvals of capability manifests; for an
/// action both name, the model's rule wins (the operator's choice over the
/// developer's).
pub fn approval_policy_with(
    model: &Model,
    capabilities: &[(String, stroma_capabilities::ApprovalDecl)],
    flows: Flows,
    params: BTreeMap<String, String>,
) -> Result<Policy, String> {
    let mut rules = Rules::new();
    for (action, a) in capabilities {
        if model.approvals.contains_key(action) {
            tracing::info!(action, "approval: the model's rule replaces the manifest's");
            continue;
        }
        rules.insert(
            action.clone(),
            Rule {
                by: By::parse(&a.by),
                when: match a.when.as_deref() {
                    Some("agent") => When::Agent,
                    _ => When::Always,
                },
                flow: a.flow.clone(),
                params: a.params.clone(),
                on: None,
                level: if a.confirm.as_deref() == Some("server") {
                    stroma_graph::ports::held::Level::Server
                } else {
                    stroma_graph::ports::held::Level::Device
                },
            },
        );
    }
    for (action, spec) in &model.approvals {
        rules.insert(
            action.clone(),
            Rule {
                by: By::parse(&spec.by),
                when: match spec.when {
                    ApprovalWhen::Always => When::Always,
                    ApprovalWhen::Agent => When::Agent,
                },
                flow: spec.flow.clone(),
                params: spec.params.clone(),
                on: spec.on.clone(),
                level: match spec.confirm {
                    Some(stroma_authz::model::ApprovalConfirm::Server) => {
                        stroma_graph::ports::held::Level::Server
                    }
                    _ => stroma_graph::ports::held::Level::Device,
                },
            },
        );
    }
    Policy::new(rules, flows, params).map_err(|e| e.to_string())
}

/// Stroma's device writes the messages of the approval flows, each in the
/// person's command center.
#[derive(Debug, Clone)]
pub struct DeviceNotifier(pub DeviceHandle);

#[async_trait]
impl Notifier for DeviceNotifier {
    async fn send_to(&self, user: &UserId, content: Value) -> Result<(String, String), String> {
        self.0.send_to(user, content).await
    }
}

/// Without requests from devices: no command center to write to.
#[derive(Debug, Clone, Copy)]
struct NoNotifier;

#[async_trait]
impl Notifier for NoNotifier {
    async fn send_to(&self, _user: &UserId, _content: Value) -> Result<(String, String), String> {
        Err("requests from devices are not enabled: no command center to ask in".into())
    }
}

/// The parts of stroma-requests chosen by the daemon.
#[derive(Debug, Clone)]
pub struct RequestsWiring {
    /// Stroma's device, set once it runs.
    pub handle: DeviceHandle,
    /// The one-time links of secrets (`/_stroma/secret`, stroma-16).
    pub links: Arc<stroma_requests::SecretLinks>,
    pub store: Arc<dyn RequestStore>,
    pub mode: IdentityMode,
    /// Sign-in code of the verification page.
    pub verify_code: String,
}

/// A role given (stroma-16): the person's command center and Impulse opened
/// when they have none, and Impulse tells them (not for the roles one gives
/// oneself, as the creator of a space).
#[derive(Debug)]
pub struct CenterArrivals {
    pub handle: DeviceHandle,
    pub store: Arc<dyn GraphStore>,
}

#[async_trait]
impl stroma_authz::rooms::Arrivals for CenterArrivals {
    async fn granted(
        &self,
        user: &UserId,
        node: &stroma_graph::NodeKey,
        role: &str,
        by: Option<&UserId>,
    ) {
        use stroma_matrix::inbound::SecureRooms as _;
        if let Err(e) = self.handle.open_for(user).await {
            tracing::info!(user = %user, error = %e, "command center not opened yet");
            return;
        }
        let Some(by) = by.filter(|b| *b != user) else {
            return;
        };
        let name = match self.store.begin().await {
            Ok(mut tx) => {
                let n = tx.node(node).await.ok().flatten();
                let _ = tx.rollback().await;
                n.map(|n| format!("\"{}\" ({})", n.name, n.id()))
            }
            Err(_) => None,
        }
        .unwrap_or_else(|| node.to_string());
        let text = format!(
            "🎉 {by} gave you the role {role} in {name}. Your command center is open: write !help there to see what you can do."
        );
        if let Err(e) = self.handle.tell(user, &text).await {
            tracing::info!(user = %user, error = %e, "Impulse: the news was not sent");
        }
    }
}

/// The Authorizer of this daemon: the model of stroma-authz.
pub fn authorizer(c: &Components) -> Arc<dyn Authorizer> {
    c.authz.clone()
}

/// Everything built from the components.
#[derive(Debug, Clone)]
pub struct Assembled {
    pub pipeline: Arc<Pipeline>,
    pub ctx: MatrixCtx,
    pub projection: Projection,
    pub inbound: Inbound,
    /// Room membership from roles (stroma-authz).
    pub rooms: Rooms,
    /// Requests of the command centers (stroma-requests), if enabled.
    pub processor: Option<Arc<Processor>>,
    /// The approval flows (stroma-approval), one pass per tick.
    pub runner: Runner,
    /// Webhooks to subscribed capabilities (stroma-capabilities), if any subscribes.
    pub relay: Option<stroma_capabilities::Relay>,
    /// Capabilities of the kinds (\`capabilities:\`), enabled on new nodes.
    pub kind_capabilities: Option<Arc<stroma_capabilities::KindCapabilities>>,
    /// `/_stroma/v0`.
    pub api: Router,
    /// Received actions (`action.create`), loaded at start; `None`: none taken.
    pub received: Option<Arc<stroma_actions::received::ReceivedActions>>,
    /// The flows of actions (stroma-17), ticked by a worker; `None`: the reconciliation worker of before.
    pub flows: Option<Arc<crate::flows::FlowRunner>>,
}

/// Builds the write path (catalog with the actions of roles, the given
/// Authorizer, Gate (device-only actions around approvals), the impacts of the model), the projection,
/// the inbound handler, the room membership worker and the API.
pub fn assemble(c: &Components, authorizer: Arc<dyn Authorizer>) -> Result<Assembled, String> {
    let catalog = Arc::new(Catalog::builtin().map_err(|e| e.to_string())?);
    stroma_authz::executor::register(&catalog).map_err(|e| e.to_string())?;
    stroma_authz::invitations::register(&catalog).map_err(|e| e.to_string())?;
    if c.requests.is_some() {
        stroma_requests::vouch::register(&catalog).map_err(|e| e.to_string())?;
    }
    stroma_approval::access::register(&catalog).map_err(|e| e.to_string())?;
    if c.mcp.is_some() {
        stroma_mcp::delegation::register(&catalog).map_err(|e| e.to_string())?;
    }
    if c.packages.is_some() {
        stroma_actions::received::register(&catalog).map_err(|e| e.to_string())?;
    }
    if c.instance.is_some() {
        crate::instance::register(&catalog).map_err(|e| e.to_string())?;
    }
    if c.channels.is_some() {
        stroma_channels::register(&catalog).map_err(|e| e.to_string())?;
    }
    // Messages to people (approvals, access requests): from Stroma's device.
    let notifier: Arc<dyn Notifier> = match &c.requests {
        Some(r) => Arc::new(DeviceNotifier(r.handle.clone())),
        None => Arc::new(NoNotifier),
    };
    if let Some(cw) = &c.capabilities {
        stroma_capabilities::mgmt::register(&catalog).map_err(|e| e.to_string())?;
        cw.registry.register(&catalog).map_err(|e| e.to_string())?;
    }
    let approval = match &c.approval {
        Some(a) => a.clone(),
        None => ApprovalWiring {
            policy: Arc::new(approval_policy_with(
                c.authz.model(),
                &c.capabilities
                    .as_ref()
                    .map(|cw| cw.registry.approvals())
                    .unwrap_or_default(),
                Flows::with_default(),
                BTreeMap::new(),
            )?),
            agents: BTreeSet::new(),
            decision_identity: stroma_graph::IdentityTrust::Verified,
            standings: None,
            agent_enters: Vec::new(),
            agent_role: "agent".into(),
        },
    };
    let standings: Arc<dyn stroma_actions::Standings> = approval
        .standings
        .clone()
        .unwrap_or_else(|| Arc::new(stroma_actions::MemStandings::default()));
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let sessions = Sessions::new(c.session_ttl);
    // Which accounts are agents: stroma-mcp's directory (namespace, registered, and the
    // configuration's list as a fallback), else that list alone.
    let agents: Arc<dyn stroma_actions::Agents> = match &c.mcp {
        Some(m) => Arc::new(stroma_mcp::AgentDirectory::new(
            &m.user_prefix,
            &m.server_name,
            approval.agents.clone(),
            m.store.clone(),
        )),
        None => Arc::new(approval.agents.clone()),
    };
    // How messages name spaces and people (stroma-18): the graph, the display names.
    let names: Arc<dyn stroma_actions::Names> = Arc::new(stroma_matrix::names::MatrixNames::new(
        c.store.clone(),
        c.matrix.clone(),
    ));
    // The policy's rules (the model's approvals: first), then the manifests' own (action.create…).
    let approval_gate = ApprovalGate::new(approval.policy.clone(), c.authz.clone(), clock.clone())
        .with_catalog(catalog.clone())
        .with_names(names.clone());
    // Device-only actions: the model's, and those whose manifest says `device = true`.
    let mut device = c.authz.model().device.clone();
    for d in catalog.list().filter(|d| d.device) {
        if !device.contains(&d.name) {
            device.push(d.name.clone());
        }
    }
    let mut device_gate =
        DeviceGate::new(Arc::new(approval_gate), device).with_relief(Arc::new(Relief {
            store: c.store.clone(),
            authz: c.authz.clone(),
            agent_enters: approval.agent_enters.clone(),
            agent_role: approval.agent_role.clone(),
        }));
    if c.requests.is_some() {
        // Device-only actions asked from a session (a widget, the API): held until the
        // person confirms from their own verified device (stroma-08).
        device_gate = device_gate.confirm_with(stroma_requests::gate::Confirm {
            flow: stroma_approval::flow::DEFAULT_FLOW.to_owned(),
            ttl_ms: CONFIRM_TTL_MS,
            clock: clock.clone(),
        });
    }
    let mut gate: Arc<dyn Gate> = Arc::new(device_gate);
    let mut impacts: Arc<dyn ImpactProvider> = c.authz.clone();
    let mut kind_capabilities = None;
    if let Some(cw) = &c.capabilities {
        let kc = Arc::new(stroma_capabilities::KindCapabilities::new(
            cw.registry.clone(),
            cw.store.clone(),
            c.feed.clone(),
            c.kinds.clone(),
        ));
        let mut cg = stroma_capabilities::CapabilityGate::new(
            gate,
            cw.registry.clone(),
            cw.store.clone(),
            c.kinds.clone(),
        )
        .allow_reads_in_encrypted(cw.reads_in_encrypted.clone());
        if kc.is_needed() {
            cg = cg.with_kind_capabilities(kc.clone());
            kind_capabilities = Some(kc);
        }
        gate = Arc::new(cg);
        impacts = Arc::new(stroma_capabilities::SecretsImpacts::new(
            impacts,
            cw.registry.clone(),
            cw.store.clone(),
        ));
    }
    // The account mandate (stroma-mcp, `[agents.mandate]`): shared by the Gate, the tools and agent.mandate.
    let mandate: Option<Arc<stroma_mcp::Mandate>> = c.mcp.as_ref().and_then(|m| {
        let (cfg, t) = (m.mandate.clone()?, m.node_agent.clone()?);
        stroma_mcp::Mandate::new(
            cfg,
            &t,
            m.store.clone(),
            c.store.clone(),
            c.authz.clone(),
            agents.clone(),
        )
        .map(Arc::new)
    });
    // Outermost: an agent acting for a person stays within what that person delegated
    // (stroma-mcp); outside it, the call waits for the person, as the default flow asks.
    let mut delegation_executor = None;
    if let Some(m) = &c.mcp {
        let flow = approval.policy.flow(None);
        let hold_ms = flow
            .deadline_ms(&approval.policy.params(flow, None))
            .unwrap_or(7 * 86_400_000);
        gate = Arc::new(
            stroma_mcp::DelegationGate::new(
                gate,
                m.store.clone(),
                c.store.clone(),
                stroma_mcp::with_secrets(&catalog),
                clock.clone(),
                flow.name.clone(),
                hold_ms,
            )
            .with_presence(m.present_acts.clone(), authorizer.clone())
            .with_mandate(mandate.clone()),
        );
        delegation_executor = Some(Arc::new(
            stroma_mcp::DelegationExecutor::new(
                m.store.clone(),
                c.store.clone(),
                agents.clone(),
                &catalog,
            )
            .with_mandate(mandate.clone()),
        ));
    }
    // Agreements given for good (oz-confirmations): a wait of level server for the person her agent asks for, on a
    // space she allowed that action on for good, runs at once (whatever held it: the model, a delegation's edge).
    gate = Arc::new(stroma_approval::StandingGate::new(
        gate,
        standings.clone(),
        c.authz.clone(),
    ));
    // First of all: Stroma's limited role, the actions of the owners named at installation (stroma-17).
    if let Some(i) = &c.instance {
        gate = Arc::new(crate::instance::InstanceGate::new(
            gate,
            i.owners.clone(),
            i.stroma.clone(),
            i.settings.clone(),
        ));
    }
    let mut builder = Pipeline::builder(catalog, c.store.clone(), c.kinds.clone())
        .authorizer(authorizer)
        .gate(gate)
        .access(c.authz.clone())
        .names(names.clone())
        .clock(clock.clone())
        .decision_identity(approval.decision_identity)
        .standings(standings.clone())
        .executor(
            ExecutorRef(EXECUTOR.to_owned()),
            Arc::new(AuthzExecutor::new(c.authz.clone())),
        )
        .executor(
            ExecutorRef(stroma_approval::access::EXECUTOR.to_owned()),
            Arc::new(stroma_approval::AccessRequestExecutor::new(
                c.authz.clone(),
                c.store.clone(),
                notifier.clone(),
            )),
        )
        .impacts(impacts);
    let mailer: Arc<std::sync::OnceLock<Arc<dyn Mailer>>> = Arc::new(std::sync::OnceLock::new());
    let (inv_store, inv_settings, inv_send): (Arc<dyn InvitationStore>, _, _) = match &c.invitations
    {
        Some(w) => (w.store.clone(), w.settings.clone(), w.send.clone()),
        None => (Arc::new(MemInvitations::default()), None, None),
    };
    builder = builder.executor(
        ExecutorRef(stroma_authz::invitations::EXECUTOR.to_owned()),
        Arc::new(InvitationsExecutor::new(
            c.authz.clone(),
            inv_store,
            inv_settings,
            mailer.clone(),
        )),
    );
    if let Some(cw) = &c.capabilities {
        let callback = cw.api_url.as_ref().map(|u| Callback {
            sessions: sessions.clone(),
            api_url: u.clone(),
            ttl: cw.token_ttl,
        });
        let http: Arc<dyn stroma_actions::Executor> =
            Arc::new(stroma_capabilities::HttpExecutor::new(
                cw.registry.clone(),
                cw.store.clone(),
                c.store.clone(),
                cw.sealer.clone(),
                callback,
            ));
        for s in cw.registry.services() {
            builder = builder.executor(ExecutorRef(s.manifest.name.clone()), http.clone());
        }
        builder = builder.executor(
            ExecutorRef(stroma_capabilities::MGMT_EXECUTOR.to_owned()),
            Arc::new(stroma_capabilities::CapabilitiesExecutor::new(
                cw.registry.clone(),
                cw.store.clone(),
                c.store.clone(),
                cw.sealer.clone(),
            )),
        );
    }
    if let Some(r) = &c.requests {
        builder = builder.executor(
            ExecutorRef(stroma_requests::vouch::EXECUTOR.to_owned()),
            Arc::new(stroma_requests::RequestsExecutor::new(
                c.store.clone(),
                r.store.clone(),
                Arc::new(r.handle.clone()),
            )),
        );
    }
    if let Some(cw) = &c.channels {
        builder = builder.executor(
            ExecutorRef(stroma_channels::EXECUTOR.to_owned()),
            Arc::new(stroma_channels::ChannelExecutor::new(cw.channels.clone())),
        );
    }
    if let Some(ex) = delegation_executor {
        builder = builder.executor(ExecutorRef(stroma_mcp::delegation::EXECUTOR.to_owned()), ex);
    }
    let instance_executor = c.instance.as_ref().map(|i| {
        Arc::new(crate::instance::InstanceExecutor {
            store: c.store.clone(),
            settings: i.settings.clone(),
            kinds: i.kinds.clone(),
            model_kinds: i.model_kinds,
            model: Arc::new(c.authz.model().clone()),
            registry: i.registry.clone(),
            approval_flows: i.approval_flows.clone(),
            late: std::sync::OnceLock::new(),
        })
    });
    if let Some(ex) = &instance_executor {
        builder = builder.executor(
            ExecutorRef(crate::instance::INSTANCE_EXECUTOR.to_owned()),
            ex.clone(),
        );
    }
    // Received actions (action.create): served by a capability, or made of other actions.
    let received = c.packages.as_ref().map(|p| {
        let hosts: Arc<dyn stroma_actions::received::ActionHosts> = match &c.capabilities {
            Some(cw) => cw.registry.clone(),
            None => Arc::new(stroma_actions::received::NoHosts),
        };
        Arc::new(stroma_actions::received::ReceivedActions::new(
            builder.catalog_handle(),
            p.clone(),
            c.store.clone(),
            hosts,
        ))
    });
    if let Some(r) = &received {
        builder = builder.executor(
            ExecutorRef(stroma_actions::received::RECEIVED_EXECUTOR.to_owned()),
            r.clone(),
        );
    }
    let pipeline = Arc::new(builder.build().map_err(|e| e.to_string())?);
    pipeline.catalog().check_all().map_err(|e| e.to_string())?;
    if let Some((action, instance)) = inv_send {
        let _ = mailer.set(Arc::new(PipelineMailer {
            pipeline: Arc::downgrade(&pipeline),
            action,
            instance,
        }));
    }
    let ctx = MatrixCtx {
        store: c.store.clone(),
        matrix: c.matrix.clone(),
        kinds: c.kinds.clone(),
        state: c.state.clone(),
        public_url: c.public_url.clone(),
        access: c.authz.clone(),
        widgets: match (&c.capabilities, &c.public_url) {
            (Some(cw), Some(url)) => Arc::new(stroma_capabilities::CapabilityWidgets::new(
                cw.registry.clone(),
                cw.store.clone(),
                // The widgets' URLs (in the rooms) stay on the first version's prefix.
                format!("{}{}", url.trim_end_matches('/'), stroma_api::API_V0),
            )),
            _ => Arc::new(stroma_actions::NoWidgets),
        },
    };
    let api_state = ApiState {
        pipeline: pipeline.clone(),
        store: c.store.clone(),
        kinds: c.kinds.clone(),
        sessions: sessions.clone(),
        verifier: c.verifier.clone(),
        via: c.matrix.via().to_owned(),
        access: c.authz.clone(),
        agents: agents.clone(),
        packages: c.packages.clone(),
        widgets_origin: c.widgets_origin.clone(),
    };
    let mut api = stroma_api::router(api_state.clone());
    let mut relay = None;
    if let Some(cw) = &c.capabilities {
        api = api.merge(stroma_capabilities::api::router(
            stroma_capabilities::api::CapApi {
                api: api_state,
                registry: cw.registry.clone(),
                store: cw.store.clone(),
                public_url: c.public_url.clone(),
            },
        ));
        let r =
            stroma_capabilities::Relay::new(cw.registry.clone(), cw.store.clone(), c.feed.clone());
        if r.is_needed() {
            relay = Some(r);
        }
    }
    let mut inbound = Inbound::new(ctx.clone(), pipeline.clone());
    if let Some(cw) = &c.channels {
        cw.channels.set_pipeline(&pipeline);
        inbound = inbound.with_observer(Arc::new(ChannelEvents(cw.events.clone())));
        api = api.merge(stroma_channels::web::router(
            cw.channels.clone(),
            sessions.clone(),
        ));
    }
    let mut processor = None;
    let mut rooms = Rooms::new(c.authz.clone(), c.matrix.clone());
    // The flows of actions (stroma-17): Stroma's own work, as Stroma, through the write path.
    let flows = c.instance.as_ref().map(|i| {
        Arc::new(crate::flows::FlowRunner::new(
            i.registry.clone(),
            pipeline.clone(),
            i.stroma.clone(),
        ))
    });
    if let Some(f) = &flows {
        inbound = inbound.with_triggers(f.clone());
    }
    if let Some(ex) = &instance_executor {
        let _ = ex.late.set(crate::instance::Late {
            pipeline: Arc::downgrade(&pipeline),
            ctx: ctx.clone(),
            device: c.requests.as_ref().map(|r| r.handle.clone()),
        });
    }
    if let Some(r) = &c.requests {
        inbound = inbound.with_secure_rooms(Arc::new(r.handle.clone()));
        processor = Some(Arc::new(Processor {
            ctx: ctx.clone(),
            pipeline: pipeline.clone(),
            store: r.store.clone(),
            mode: r.mode,
            agents: agents.clone(),
            forms: Arc::new(stroma_requests::Forms::new()),
            links: r.links.clone(),
            packages: c.packages.clone(),
            names: names.clone(),
        }));
        api = api.merge(stroma_requests::verify::router(
            Arc::new(r.handle.clone()),
            r.verify_code.clone(),
        ));
        api = api.merge(stroma_requests::secret::router(r.links.clone()));
        // A role received: the news flow (stroma/default/news) opens the command center and tells
        // the person; without the flows, as before.
        rooms = match &flows {
            Some(f) => rooms.with_arrivals(f.clone()),
            None => rooms.with_arrivals(Arc::new(CenterArrivals {
                handle: r.handle.clone(),
                store: c.store.clone(),
            })),
        };
    }
    // The delegations an account gave and received (stroma-12), with an API session.
    if let Some(m) = &c.mcp {
        api = api.merge(stroma_mcp::routes::router(
            m.store.clone(),
            sessions.clone(),
        ));
    }
    // Cross-origin calls from the widgets of capabilities (their origins) and the configured ones.
    let mut origins = c.cors_origins.clone();
    if let Some(cw) = &c.capabilities {
        origins.extend(cw.registry.widget_origins());
    }
    origins.sort();
    origins.dedup();
    // The MCP server calls the API in-process, as the person its agent acts for.
    let internal = api.clone();
    let mut api = stroma_api::cors::with_cors(api, origins);
    if let Some(m) = &c.mcp
        && let Some(oc) = &m.oauth
    {
        let oauth = stroma_mcp::OAuth::new(oc.clone(), m.store.clone(), c.verifier.clone())?;
        let tools = stroma_mcp::Tools::new(
            oauth,
            m.store.clone(),
            pipeline.clone(),
            c.store.clone(),
            sessions.clone(),
            internal,
            stroma_api::openapi::document(),
        )
        .with_presence(m.present_acts.clone())
        .with_presence_reads(c.authz.clone())
        .with_resources(m.resources.clone())
        .with_mandate(mandate.clone());
        api = api.merge(stroma_mcp::router(stroma_mcp::McpServer::new(
            tools,
            m.allowed_origins.clone(),
        )));
    }
    let runner = Runner::new(
        pipeline.clone(),
        c.store.clone(),
        approval.policy.clone(),
        notifier,
        clock,
    )
    .with_feed(c.feed.clone())
    .with_agents(agents)
    .with_names(names);
    Ok(Assembled {
        runner,
        relay,
        kind_capabilities,
        projection: Projection::new(ctx.clone(), c.feed.clone()),
        inbound,
        processor,
        rooms,
        pipeline,
        ctx,
        api,
        received,
        flows,
    })
}

/// Health, readiness and the application-service API (transactions recorded
/// in the Postgres inbox).
pub fn router(state: AppState) -> Router {
    router_with(state, None, Router::new())
}

/// [`router`] plus the API, the inbox waking its worker.
pub fn router_with(state: AppState, wake: Option<Arc<Notify>>, api: Router) -> Router {
    let mut inbox = PgInbox::new(state.db.clone());
    if let Some(w) = wake {
        inbox = inbox.waking(w);
    }
    let appservice = appservice::router(inbox, HsToken::new(state.config.matrix.hs_token.expose()));
    Router::new()
        .route("/healthz", get(crate::health::healthz))
        .route("/readyz", get(crate::health::readyz))
        .with_state(state)
        .merge(appservice)
        .merge(api)
}
