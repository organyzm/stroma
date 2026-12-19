// SPDX-License-Identifier: AGPL-3.0-or-later
//! Daemon configuration (TOML file, secrets from files or environment).
//!
//! Federation-ready by design: nothing here assumes the homeserver, the users or
//! the rooms are local. `homeserver_url` (where to reach the homeserver) and
//! `server_name` (the domain in Matrix IDs) are both required and never derived
//! from each other, and there is no default host. People from other servers
//! are identified by their full Matrix ID; see `stroma-api` for OpenID checks
//! against each person's own homeserver.
//!
//! Secrets (`as_token`, `hs_token`, database URL, OpenFGA token) can be given
//! inline, as `*_file`, or by environment (`STROMA_AS_TOKEN`,
//! `STROMA_HS_TOKEN`, `STROMA_DATABASE_URL`, `STROMA_OPENFGA_TOKEN`), in that
//! order of precedence: environment, then file, then inline. They are never
//! printed: [`Secret`] hides its value from `Debug`.

use std::{collections::BTreeMap, fmt, path::Path, path::PathBuf};

use serde::Deserialize;

/// A value that must never appear in logs or `Debug` output.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret value. Only for the code that sends it (HTTP header, DB driver).
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// Configuration error, with the offending key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn err<T>(msg: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(msg.into()))
}

/// Raw file layout (before secrets are resolved).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    http: HttpConfig,
    matrix: RawMatrix,
    database: RawDatabase,
    openfga: Option<RawOpenFga>,
    #[serde(default)]
    api: ApiConfig,
    #[serde(default)]
    openid: OpenIdConfig,
    #[serde(default)]
    graph: GraphConfig,
    #[serde(default)]
    authz: AuthzConfig,
    #[serde(default)]
    requests: RawRequests,
    #[serde(default)]
    approval: ApprovalConfig,
    #[serde(default)]
    agents: AgentsConfig,
    #[serde(default)]
    capabilities: RawCapabilities,
    #[serde(default)]
    mcp: RawMcp,
    #[serde(default)]
    invitations: InvitationsConfig,
    #[serde(default)]
    widgets: WidgetsConfig,
    #[serde(default)]
    transfer: RawTransfer,
    #[serde(default)]
    remote: RawRemote,
    #[serde(default)]
    setup: SetupConfig,
    #[serde(default)]
    log: LogConfig,
    #[serde(default)]
    channels: crate::channels::RawChannels,
}

/// The installation (stroma-17): the owners the administrator names (`stroma init --owner`). At the
/// first start, each one gets the setup's questionnaire in Impulse; one of them approves it. They
/// also decide the instance's own settings (`by: owners`). Empty: no setup (an instance of before).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupConfig {
    #[serde(default)]
    pub owners: Vec<String>,
}

/// The widgets of received actions (`action.create`, stroma-15).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetsConfig {
    /// The origin they are served from (`https://widgets.acme.example`): another host than the
    /// API's, pointed at this daemon (a received widget never runs where the API's sessions
    /// live). Unset: they are not served.
    #[serde(default)]
    pub origin: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTransfer {
    signing_key: Option<Secret>,
    signing_key_file: Option<PathBuf>,
    #[serde(default)]
    trusted_keys: Vec<String>,
    retention_days: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRemote {
    refresh_secs: Option<u64>,
    stale_after_secs: Option<u64>,
    timeout_secs: Option<u64>,
}

/// Transfers of a branch to another Stroma (stroma-13, docs/transfer.md).
#[derive(Debug, Clone)]
pub struct TransferConfig {
    /// The seed of this Stroma's Ed25519 key (64 hexadecimal characters):
    /// signs its packages and receipts. Unset: no export, no receipt.
    pub signing_key: Option<Secret>,
    /// Public keys (hexadecimal) of the Stroma whose packages and receipts are
    /// accepted, besides the ones given on the command line (`--trust`).
    pub trusted_keys: Vec<String>,
    /// How long a closed transfer can be rolled back, and the source kept
    /// before it may be purged (default 30 days).
    pub retention_days: u32,
}

impl Default for TransferConfig {
    fn default() -> Self {
        Self {
            signing_key: None,
            trusted_keys: Vec::new(),
            retention_days: 30,
        }
    }
}

/// Invitations by e-mail (`member.invite`, oz-stroma-02b): the capability action that
/// sends the link and the application's page the link opens.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvitationsConfig {
    /// The capability action that sends the e-mail, called as the person who invites
    /// with `{node, to, subject, text}` (e.g. `mail.send`). Unset: invitations are refused.
    pub send: Option<String>,
    /// Which installation of that capability (default: the one that holds there).
    pub instance: Option<String>,
    /// The link, with `{token}` where the token goes: the application's page,
    /// which calls `member.accept` for the person signed in.
    pub link: Option<String>,
    /// How long a link works (default 14 days).
    pub ttl_days: Option<u32>,
}

impl InvitationsConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        match (&self.send, &self.link) {
            (None, None) => Ok(()),
            (Some(_), Some(l)) if l.contains("{token}") => validate_url("invitations.link", l),
            (Some(_), Some(_)) => Err(ConfigError("invitations.link must contain {token}".into())),
            _ => Err(ConfigError("invitations: send and link go together".into())),
        }?;
        if self.ttl_days == Some(0) {
            return Err(ConfigError(
                "invitations.ttl_days must be at least 1".into(),
            ));
        }
        Ok(())
    }

    /// How long a link works, in milliseconds.
    pub fn ttl_ms(&self) -> i64 {
        i64::from(self.ttl_days.unwrap_or(14)) * 86_400_000
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMcp {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    allowed_origins: Vec<String>,
    #[serde(default = "default_mcp_access_ttl")]
    access_ttl_secs: u64,
    #[serde(default = "default_mcp_refresh_days")]
    refresh_ttl_days: u64,
    #[serde(default = "default_true")]
    matrix_sso: bool,
    #[serde(default)]
    client_urls: std::collections::BTreeMap<String, String>,
    mas: Option<RawMas>,
    #[serde(default)]
    resources: Vec<RawResource>,
}

/// `[[mcp.resources]]`: a document served to every MCP client.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResource {
    uri: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "default_resource_mime")]
    mime_type: String,
    path: PathBuf,
}

fn default_resource_mime() -> String {
    "text/markdown".into()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMas {
    issuer: String,
    #[serde(default)]
    internal_url: Option<String>,
    client_id: String,
    client_secret: Option<Secret>,
    client_secret_file: Option<PathBuf>,
}

impl Default for RawMcp {
    fn default() -> Self {
        Self {
            enabled: true,
            allowed_origins: Vec::new(),
            access_ttl_secs: default_mcp_access_ttl(),
            refresh_ttl_days: default_mcp_refresh_days(),
            matrix_sso: true,
            client_urls: std::collections::BTreeMap::new(),
            mas: None,
            resources: Vec::new(),
        }
    }
}

fn default_mcp_access_ttl() -> u64 {
    3600
}
fn default_mcp_refresh_days() -> u64 {
    30
}

/// The MCP server (stroma-mcp) on `/_stroma/mcp` and its OAuth 2.1 sign-in;
/// served when `[api] public_url` is set (the metadata names it).
#[derive(Debug, Clone)]
pub struct McpConfig {
    pub enabled: bool,
    /// Browser origins allowed to call `/_stroma/mcp` (besides `[api] public_url`).
    pub allowed_origins: Vec<String>,
    pub access_ttl_secs: u64,
    pub refresh_ttl_days: u64,
    /// Sign-in of accounts of any homeserver by its SSO and an OpenID check.
    pub matrix_sso: bool,
    /// Client-server URLs of homeservers, instead of their `.well-known/matrix/client`.
    pub client_urls: std::collections::BTreeMap<String, String>,
    /// Sign-in of local accounts by MAS (Stroma a client of MAS).
    pub mas: Option<MasClientConfig>,
    /// `[[mcp.resources]]`: documents served to every MCP client (`resources/read`).
    pub resources: Vec<stroma_mcp::Resource>,
}

#[derive(Debug, Clone)]
pub struct MasClientConfig {
    pub issuer: String,
    /// Where the daemon reaches MAS when not at its issuer (a private network).
    pub internal_url: Option<String>,
    pub client_id: String,
    pub client_secret: Secret,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allowed_origins: Vec::new(),
            access_ttl_secs: default_mcp_access_ttl(),
            refresh_ttl_days: default_mcp_refresh_days(),
            matrix_sso: true,
            resources: Vec::new(),
            client_urls: std::collections::BTreeMap::new(),
            mas: None,
        }
    }
}

impl RawMcp {
    fn resolve(self, env: &dyn Env) -> Result<McpConfig, ConfigError> {
        for o in &self.allowed_origins {
            validate_url("mcp.allowed_origins", o)?;
        }
        for (name, url) in &self.client_urls {
            validate_server_name(name)?;
            validate_url(&format!("mcp.client_urls.{name}"), url)?;
        }
        if self.access_ttl_secs == 0 || self.refresh_ttl_days == 0 {
            return err("mcp.access_ttl_secs and mcp.refresh_ttl_days must be at least 1");
        }
        let mut resources = Vec::new();
        for r in self.resources {
            if !r.uri.contains("://") || r.name.trim().is_empty() {
                return Err(ConfigError(format!(
                    "mcp.resources: {} needs a URI (scheme://...) and a name",
                    r.uri
                )));
            }
            if resources
                .iter()
                .any(|x: &stroma_mcp::Resource| x.uri == r.uri)
            {
                return Err(ConfigError(format!("mcp.resources: {} twice", r.uri)));
            }
            resources.push(stroma_mcp::Resource {
                uri: r.uri,
                name: r.name,
                description: r.description,
                mime_type: r.mime_type,
                path: r.path,
            });
        }
        let mas = match self.mas {
            None => None,
            Some(m) => {
                validate_url("mcp.mas.issuer", &m.issuer)?;
                if let Some(u) = &m.internal_url {
                    validate_url("mcp.mas.internal_url", u)?;
                }
                let client_secret = secret(
                    env,
                    "STROMA_MCP_MAS_CLIENT_SECRET",
                    "mcp.mas.client_secret",
                    m.client_secret,
                    m.client_secret_file,
                )?
                .ok_or_else(|| ConfigError("mcp.mas.client_secret is required".into()))?;
                Some(MasClientConfig {
                    issuer: m.issuer,
                    internal_url: m.internal_url,
                    client_id: m.client_id,
                    client_secret,
                })
            }
        };
        Ok(McpConfig {
            enabled: self.enabled,
            allowed_origins: self
                .allowed_origins
                .into_iter()
                .map(|o| o.trim_end_matches('/').to_owned())
                .collect(),
            access_ttl_secs: self.access_ttl_secs,
            refresh_ttl_days: self.refresh_ttl_days,
            matrix_sso: self.matrix_sso,
            client_urls: self.client_urls,
            mas,
            resources,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCapabilities {
    secrets_key: Option<Secret>,
    secrets_key_file: Option<PathBuf>,
    api_url: Option<String>,
    #[serde(default = "default_token_ttl")]
    token_ttl_secs: u64,
    #[serde(default = "default_relay_tick")]
    relay_tick_secs: u64,
    #[serde(default)]
    reads_in_encrypted: Vec<String>,
    #[serde(default)]
    services: Vec<RawCapService>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCapService {
    manifest: PathBuf,
    url: String,
    signing_secret: Option<Secret>,
    signing_secret_file: Option<PathBuf>,
    /// Where browsers reach the service's public files (its widget).
    public_url: Option<String>,
    oauth: Option<RawOAuth>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOAuth {
    authorize_url: String,
    token_url: String,
    client_id: String,
    client_secret: Option<Secret>,
    client_secret_file: Option<PathBuf>,
}

impl Default for RawCapabilities {
    fn default() -> Self {
        Self {
            secrets_key: None,
            secrets_key_file: None,
            api_url: None,
            token_ttl_secs: default_token_ttl(),
            relay_tick_secs: default_relay_tick(),
            reads_in_encrypted: Vec::new(),
            services: Vec::new(),
        }
    }
}

fn default_token_ttl() -> u64 {
    300
}
fn default_relay_tick() -> u64 {
    5
}

/// Capabilities (stroma-capabilities): the HTTP services the daemon calls, the
/// key that seals their accounts, how they call the API back.
#[derive(Debug, Clone, Default)]
pub struct CapabilitiesConfig {
    /// 64 hexadecimal characters (or `STROMA_CAPABILITIES_KEY`); required as soon
    /// as a capability uses an account.
    pub secrets_key: Option<Secret>,
    /// The API as capabilities reach it (default: `[api] public_url` + `/_stroma/v1`).
    pub api_url: Option<String>,
    /// Lifetime of the bounded token a capability gets to call the API back.
    pub token_ttl_secs: u64,
    /// Seconds between two passes of the webhooks relay.
    pub relay_tick_secs: u64,
    /// Capabilities allowed to read messages in encrypted rooms (none by default).
    pub reads_in_encrypted: Vec<String>,
    pub services: Vec<CapServiceConfig>,
}

#[derive(Debug, Clone)]
pub struct CapServiceConfig {
    pub manifest_path: PathBuf,
    pub manifest: stroma_capabilities::Manifest,
    /// Base URL: Stroma calls `<url>/actions/<action>` and `<url>/events`.
    pub url: String,
    /// Shared with the capability, which checks `Stroma-Signature` with it.
    pub signing_secret: Secret,
    /// Where browsers reach the service's public files: a relative `[widget] url`
    /// of its manifest is resolved against it (stroma-08).
    pub public_url: Option<String>,
    pub oauth: Option<CapOAuthConfig>,
}

#[derive(Debug, Clone)]
pub struct CapOAuthConfig {
    pub authorize_url: String,
    pub token_url: String,
    pub client_id: String,
    pub client_secret: Secret,
}

impl RawCapabilities {
    fn resolve(self, env: &dyn Env) -> Result<CapabilitiesConfig, ConfigError> {
        let secrets_key = secret(
            env,
            "STROMA_CAPABILITIES_KEY",
            "capabilities.secrets_key",
            self.secrets_key,
            self.secrets_key_file,
        )?;
        if let Some(k) = &secrets_key {
            stroma_capabilities::Sealer::from_hex(k.expose())
                .map_err(|e| ConfigError(format!("capabilities.secrets_key: {e}")))?;
        }
        if let Some(u) = &self.api_url {
            validate_url("capabilities.api_url", u)?;
        }
        if self.token_ttl_secs == 0 || self.relay_tick_secs == 0 {
            return err("capabilities.token_ttl_secs and relay_tick_secs must be at least 1");
        }
        let mut services = Vec::new();
        let mut names = std::collections::BTreeSet::new();
        for (i, s) in self.services.into_iter().enumerate() {
            let key = format!("capabilities.services[{i}]");
            let text = std::fs::read_to_string(&s.manifest).map_err(|e| {
                ConfigError(format!(
                    "{key}.manifest: cannot read {}: {e}",
                    s.manifest.display()
                ))
            })?;
            let manifest = stroma_capabilities::Manifest::from_toml(&text)
                .map_err(|e| ConfigError(format!("{key}.manifest: {e}")))?;
            if !names.insert(manifest.name.clone()) {
                return err(format!(
                    "{key}: capability {} is loaded twice",
                    manifest.name
                ));
            }
            validate_url(&format!("{key}.url"), &s.url)?;
            if let Some(u) = &s.public_url {
                validate_url(&format!("{key}.public_url"), u)?;
            }
            let signing_secret = secret(
                env,
                "",
                &format!("{key}.signing_secret"),
                s.signing_secret,
                s.signing_secret_file,
            )?
            .ok_or_else(|| ConfigError(format!("{key}.signing_secret is required")))?;
            if signing_secret.expose().len() < 32 {
                return err(format!(
                    "{key}.signing_secret must be at least 32 characters"
                ));
            }
            if manifest.account != stroma_capabilities::AccountKind::None && secrets_key.is_none() {
                return err(format!(
                    "capability {} uses accounts: capabilities.secrets_key is required",
                    manifest.name
                ));
            }
            let oauth = match (s.oauth, manifest.oauth_scopes.is_some()) {
                (None, false) => None,
                // A capability whose accounts connect by OAuth, loaded before its provider's
                // application exists: its actions run, POST /accounts/{name}/connect answers
                // oauth_not_configured until an [oauth] is set (the daemon warns at start).
                (None, true) => None,
                (Some(_), false) => {
                    return err(format!(
                        "{key}.oauth: capability {} declares no [oauth]",
                        manifest.name
                    ));
                }
                (Some(o), true) => {
                    validate_url(&format!("{key}.oauth.authorize_url"), &o.authorize_url)?;
                    validate_url(&format!("{key}.oauth.token_url"), &o.token_url)?;
                    Some(CapOAuthConfig {
                        authorize_url: o.authorize_url,
                        token_url: o.token_url,
                        client_id: o.client_id,
                        client_secret: secret(
                            env,
                            "",
                            &format!("{key}.oauth.client_secret"),
                            o.client_secret,
                            o.client_secret_file,
                        )?
                        .ok_or_else(|| {
                            ConfigError(format!("{key}.oauth.client_secret is required"))
                        })?,
                    })
                }
            };
            services.push(CapServiceConfig {
                manifest_path: s.manifest,
                manifest,
                url: s.url.trim_end_matches('/').to_owned(),
                signing_secret,
                public_url: s.public_url.map(|u| u.trim_end_matches('/').to_owned()),
                oauth,
            });
        }
        Ok(CapabilitiesConfig {
            secrets_key,
            api_url: self.api_url.map(|u| u.trim_end_matches('/').to_owned()),
            token_ttl_secs: self.token_ttl_secs,
            relay_tick_secs: self.relay_tick_secs,
            reads_in_encrypted: self.reads_in_encrypted,
            services,
        })
    }
}

/// Human approval (stroma-approval): flows and their delays.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalConfig {
    /// Flow files (`stroma.flow.v1`) besides `stroma/default/approval`;
    /// approval rules of the model name them.
    #[serde(default)]
    pub flows: Vec<std::path::PathBuf>,
    /// Flow parameters for every flow (`remind_after = "48h"`,
    /// `expire_after = "7d"`); an approval rule's own `params` win.
    #[serde(default)]
    pub params: std::collections::BTreeMap<String, String>,
    /// Seconds between two passes over the held calls (asks, reminders,
    /// expiry).
    #[serde(default = "default_approval_tick")]
    pub tick_secs: u64,
    /// The least identity a decision on a held call comes from: `verified`
    /// (default: emojis on Stroma's page, or a vouch) or `tofu` (pinned on the
    /// person's first encrypted request; a vouch still needs `verified`).
    #[serde(default = "default_decision_identity")]
    pub identity: String,
    /// Kinds of a person's own spaces (made for her: her account, her space of a channel…) where the
    /// node's own agent (`[agents] node_agent`) is let in with `agent_role` without her device: the
    /// agreement that made the space is enough (oz-confirmations). Empty: always her device.
    #[serde(default)]
    pub agent_enters: Vec<String>,
    /// The role the node's own agent is given there.
    #[serde(default = "default_agent_role")]
    pub agent_role: String,
}

fn default_agent_role() -> String {
    "agent".into()
}

fn default_decision_identity() -> String {
    "verified".into()
}

fn default_approval_tick() -> u64 {
    15
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self {
            flows: Vec::new(),
            params: std::collections::BTreeMap::new(),
            tick_secs: default_approval_tick(),
            identity: default_decision_identity(),
            agent_enters: Vec::new(),
            agent_role: default_agent_role(),
        }
    }
}

impl ApprovalConfig {
    /// `identity`, parsed.
    pub fn decision_identity(&self) -> Result<stroma_graph::IdentityTrust, ConfigError> {
        match self.identity.as_str() {
            "verified" => Ok(stroma_graph::IdentityTrust::Verified),
            "tofu" => Ok(stroma_graph::IdentityTrust::Tofu),
            other => Err(ConfigError(format!(
                "approval.identity must be verified or tofu, not {other:?}"
            ))),
        }
    }

    /// The default flow and the configured ones.
    pub fn load_flows(&self) -> Result<stroma_approval::Flows, ConfigError> {
        let mut flows = stroma_approval::Flows::with_default();
        for p in &self.flows {
            let text = std::fs::read_to_string(p).map_err(|e| {
                ConfigError(format!("approval.flows: cannot read {}: {e}", p.display()))
            })?;
            let f = stroma_approval::Flow::from_yaml(&text)
                .map_err(|e| ConfigError(format!("approval.flows: {}: {e}", p.display())))?;
            flows
                .add(f)
                .map_err(|e| ConfigError(format!("approval.flows: {e}")))?;
        }
        Ok(flows)
    }
}

/// Accounts that are agents (until stroma-mcp registers them with their
/// delegations): their calls carry the kind `agent`, they never approve and
/// are never asked to.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentsConfig {
    /// Full Matrix IDs, from any homeserver.
    #[serde(default)]
    pub users: Vec<String>,
    /// The account of each node's own agent, `{key}` standing for the node's
    /// key (e.g. `@glia-{key}:example.org`): it may be given a role on a node
    /// of a kind never shared (`share: false`), a person's own space.
    #[serde(default)]
    pub node_agent: Option<String>,
    /// Actions (names or `prefix.*`) an agent present in a space by a role
    /// of its own there runs for a person without her delegation, within both
    /// their rights (the delegation Gate of stroma-mcp); anything else waits
    /// for the person. Empty (the default): every call of an agent needs a
    /// delegation.
    #[serde(default)]
    pub present_acts: Vec<String>,
    /// `[agents.mandate]`: called from a private place of a person's own root
    /// (`root_kind`, its places `places`, she alone there), the node's own agent
    /// acts for her with all her rights everywhere, without asking her agreement
    /// (stroma-mcp's account mandate); on by default (`default_on`), switched by
    /// her (`agent.mandate`). Needs `node_agent`. Unset: no mandate.
    #[serde(default)]
    pub mandate: Option<MandateSection>,
}

/// `[agents.mandate]`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MandateSection {
    pub root_kind: String,
    #[serde(default)]
    pub places: Vec<String>,
    #[serde(default = "default_true")]
    pub default_on: bool,
}

impl MandateSection {
    pub fn to_mcp(&self) -> stroma_mcp::MandateConfig {
        let mut places = self.places.clone();
        if places.is_empty() {
            places.push(self.root_kind.clone());
        }
        stroma_mcp::MandateConfig {
            root_kind: self.root_kind.clone(),
            places,
            default_on: self.default_on,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRequests {
    #[serde(default)]
    enabled: bool,
    #[serde(default = "default_device_localpart")]
    device_localpart: String,
    #[serde(default = "default_device_name")]
    display_name: String,
    #[serde(default = "default_requests_store")]
    store_path: PathBuf,
    store_passphrase: Option<Secret>,
    store_passphrase_file: Option<PathBuf>,
    #[serde(default = "default_identity")]
    identity: String,
    verify_code: Option<Secret>,
    verify_code_file: Option<PathBuf>,
    #[serde(default = "default_room_name")]
    room_name: String,
    #[serde(default = "default_impulse_name")]
    impulse_name: String,
}

impl Default for RawRequests {
    fn default() -> Self {
        Self {
            enabled: false,
            device_localpart: default_device_localpart(),
            display_name: default_device_name(),
            store_path: default_requests_store(),
            store_passphrase: None,
            store_passphrase_file: None,
            identity: default_identity(),
            verify_code: None,
            verify_code_file: None,
            room_name: default_room_name(),
            impulse_name: default_impulse_name(),
        }
    }
}

fn default_device_localpart() -> String {
    "stroma_device".into()
}
fn default_device_name() -> String {
    "Stroma".into()
}
fn default_requests_store() -> PathBuf {
    PathBuf::from("/var/lib/stroma/requests")
}
fn default_identity() -> String {
    "verified".into()
}
fn default_room_name() -> String {
    "Command center".into()
}
fn default_impulse_name() -> String {
    "Impulse".into()
}

/// Requests from devices (stroma-requests): each person's command center and
/// Impulse room with Stroma's device, rule R3, the verification page.
#[derive(Debug, Clone)]
pub struct RequestsConfig {
    /// `@<device_localpart>:<server_name>`, in the exclusive namespace.
    pub device_localpart: String,
    pub display_name: String,
    /// Crypto store (SQLite) and device ID of Stroma's device: keep it.
    pub store_path: PathBuf,
    pub store_passphrase: Option<Secret>,
    /// `verified` (default) or `tofu`.
    pub identity: stroma_requests::IdentityMode,
    /// Sign-in code of `/_stroma/verify` (or `STROMA_VERIFY_CODE`).
    pub verify_code: Secret,
    /// Name of the command centers (default "Command center").
    pub room_name: String,
    /// Name of the Impulse rooms (default "Impulse").
    pub impulse_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMatrix {
    homeserver_url: String,
    server_name: String,
    #[serde(default = "default_sender_localpart")]
    sender_localpart: String,
    #[serde(default = "default_user_prefix")]
    user_prefix: String,
    as_token: Option<Secret>,
    as_token_file: Option<PathBuf>,
    hs_token: Option<Secret>,
    hs_token_file: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDatabase {
    url: Option<Secret>,
    url_file: Option<PathBuf>,
    #[serde(default = "default_max_connections")]
    max_connections: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOpenFga {
    api_url: String,
    store_id: String,
    authorization_model_id: Option<String>,
    api_token: Option<Secret>,
    api_token_file: Option<PathBuf>,
}

/// Resolved, validated configuration.
#[derive(Debug, Clone)]
pub struct Config {
    pub http: HttpConfig,
    pub matrix: MatrixConfig,
    pub database: DatabaseConfig,
    /// Optional: without it, permissions are evaluated from Postgres only.
    pub openfga: Option<OpenFgaConfig>,
    pub api: ApiConfig,
    pub openid: OpenIdConfig,
    pub graph: GraphConfig,
    pub authz: AuthzConfig,
    /// `None`: requests from devices are not enabled (`[requests] enabled`).
    pub requests: Option<RequestsConfig>,
    pub approval: ApprovalConfig,
    pub agents: AgentsConfig,
    pub capabilities: CapabilitiesConfig,
    pub mcp: McpConfig,
    pub invitations: InvitationsConfig,
    pub widgets: WidgetsConfig,
    pub transfer: TransferConfig,
    /// Remote nodes (stroma-13 part B, docs/remote.md): how often a child asks
    /// its remote parent for the roles, and when they are withdrawn.
    pub remote: crate::remote::RemoteSettings,
    pub setup: SetupConfig,
    pub log: LogConfig,
    /// Channels (stroma-20): the connector's accounts; `enabled` false without any.
    pub channels: crate::channels::ChannelsSettings,
}

/// The authorization model (stroma-authz).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthzConfig {
    /// `stroma/default` (shipped) or the path of a model file
    /// (`models/*.yaml` format, usually `extends: stroma/default`).
    #[serde(default = "default_model")]
    pub model: String,
    /// Rebuild and compare the OpenFGA tuples every night (with OpenFGA only).
    #[serde(default = "default_true")]
    pub compare_nightly: bool,
    /// Hour (UTC) of the nightly comparison.
    #[serde(default = "default_compare_hour")]
    pub compare_hour_utc: u32,
    /// Write what the nightly comparison finds missing or extra (`--fix`).
    #[serde(default = "default_true")]
    pub compare_fix: bool,
    /// Import the v0 power levels as roles once, at start-up (graphs made
    /// before stroma-authz).
    #[serde(default = "default_true")]
    pub import_v0_levels: bool,
}

fn default_model() -> String {
    "stroma/default".to_owned()
}

fn default_compare_hour() -> u32 {
    2
}

fn default_true() -> bool {
    true
}

impl Default for AuthzConfig {
    fn default() -> Self {
        Self {
            model: default_model(),
            compare_nightly: true,
            compare_hour_utc: default_compare_hour(),
            compare_fix: true,
            import_v0_levels: true,
        }
    }
}

impl AuthzConfig {
    /// The YAML of the configured model.
    pub fn model_yaml(&self) -> Result<String, ConfigError> {
        if self.model == "stroma/default" {
            return Ok(stroma_authz::model::DEFAULT_MODEL_YAML.to_owned());
        }
        std::fs::read_to_string(&self.model)
            .map_err(|e| ConfigError(format!("authz.model: cannot read {}: {e}", self.model)))
    }
}

/// The HTTP API (`/_stroma/v0`) and the widgets.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiConfig {
    /// Where browsers reach the daemon (widgets, API), e.g.
    /// `https://stroma.example.org`. Without it, no widget is added to rooms.
    #[serde(default)]
    pub public_url: Option<String>,
    /// Lifetime of a session obtained with an OpenID token, in seconds.
    #[serde(default = "default_session_ttl")]
    pub session_ttl_secs: u64,
    /// Origins (`https://host[:port]`) allowed to call the API from a browser,
    /// besides the widgets of the capabilities (added from their manifests).
    #[serde(default)]
    pub cors_origins: Vec<String>,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            public_url: None,
            session_ttl_secs: default_session_ttl(),
            cors_origins: Vec::new(),
        }
    }
}

/// How OpenID tokens are checked: against the homeserver of each person,
/// found like federation does (`.well-known/matrix/server`, port 8448).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenIdConfig {
    /// Server name -> base URL serving `/_matrix/federation/v1/openid/userinfo`,
    /// for servers not reachable by discovery (e.g. the local one on a private
    /// network).
    #[serde(default)]
    pub servers: BTreeMap<String, String>,
}

/// The graph: kinds and reconciliation.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphConfig {
    /// A kind set shipped with Stroma (`organyzm`, `simple`) or the path of a
    /// YAML file (`kinds/*.yaml` format).
    #[serde(default = "default_kinds")]
    pub kinds: String,
    /// Seconds between two full reconciliations of the rooms with the graph.
    #[serde(default = "default_reconcile_interval")]
    pub reconcile_interval_secs: u64,
}

impl Default for GraphConfig {
    fn default() -> Self {
        Self {
            kinds: default_kinds(),
            reconcile_interval_secs: default_reconcile_interval(),
        }
    }
}

/// Kind sets shipped with Stroma.
pub const BUILTIN_KINDS: [(&str, &str); 2] = [
    ("organyzm", include_str!("../../../kinds/organyzm.yaml")),
    ("simple", include_str!("../../../kinds/simple.yaml")),
];

impl GraphConfig {
    /// The YAML of the configured kind set.
    pub fn kinds_yaml(&self) -> Result<String, ConfigError> {
        if let Some((_, yaml)) = BUILTIN_KINDS.iter().find(|(n, _)| *n == self.kinds) {
            return Ok((*yaml).to_owned());
        }
        std::fs::read_to_string(&self.kinds).map_err(|e| {
            ConfigError(format!(
                "graph.kinds: {:?} is neither a shipped kind set nor a readable file: {e}",
                self.kinds
            ))
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    /// Address the daemon listens on (application-service transactions and API).
    #[serde(default = "default_bind")]
    pub bind: String,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MatrixConfig {
    /// Client-server API base URL of the homeserver, e.g. `https://matrix.example.org`.
    pub homeserver_url: String,
    /// Server name used in Matrix IDs, e.g. `example.org` (may differ from the URL host).
    pub server_name: String,
    /// Localpart of the application-service account (`@stroma`).
    pub sender_localpart: String,
    /// Prefix of the exclusive user namespace (`@stroma_*`).
    pub user_prefix: String,
    /// Token Stroma sends to the homeserver.
    pub as_token: Secret,
    /// Token the homeserver sends to Stroma.
    pub hs_token: Secret,
}

impl MatrixConfig {
    /// Full user ID of the application-service account, e.g. `@stroma:example.org`.
    pub fn sender_user_id(&self) -> String {
        format!("@{}:{}", self.sender_localpart, self.server_name)
    }
}

#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    pub url: Secret,
    pub max_connections: u32,
}

#[derive(Debug, Clone)]
pub struct OpenFgaConfig {
    pub api_url: String,
    pub store_id: String,
    pub authorization_model_id: Option<String>,
    pub api_token: Option<Secret>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogConfig {
    #[serde(default)]
    pub format: LogFormat,
    /// `tracing` filter, e.g. `info,stroma_matrix=debug`.
    #[serde(default = "default_log_filter")]
    pub filter: String,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            format: LogFormat::default(),
            filter: default_log_filter(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Json,
    Pretty,
}

fn default_bind() -> String {
    "0.0.0.0:8009".to_owned()
}
fn default_sender_localpart() -> String {
    "stroma".to_owned()
}
fn default_user_prefix() -> String {
    "stroma_".to_owned()
}
fn default_max_connections() -> u32 {
    10
}
fn default_log_filter() -> String {
    "info".to_owned()
}
fn default_session_ttl() -> u64 {
    12 * 3600
}
fn default_kinds() -> String {
    "organyzm".to_owned()
}
fn default_reconcile_interval() -> u64 {
    600
}

/// Source of environment variables (injectable for tests).
pub trait Env {
    fn var(&self, name: &str) -> Option<String>;
}

/// The process environment.
#[derive(Debug, Clone, Copy)]
pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }
}

impl Config {
    /// Reads and validates the file at `path`, with secrets from the process environment.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| ConfigError(format!("cannot read {}: {e}", path.display())))?;
        Self::parse(&text, &ProcessEnv)
    }

    /// Parses and validates a TOML document.
    pub fn parse(text: &str, env: &dyn Env) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|e| ConfigError(e.to_string()))?;
        let m = raw.matrix;
        validate_url("matrix.homeserver_url", &m.homeserver_url)?;
        validate_server_name(&m.server_name)?;
        validate_localpart("matrix.sender_localpart", &m.sender_localpart)?;
        validate_localpart("matrix.user_prefix", &m.user_prefix)?;
        let matrix = MatrixConfig {
            as_token: secret(
                env,
                "STROMA_AS_TOKEN",
                "matrix.as_token",
                m.as_token,
                m.as_token_file,
            )?
            .ok_or_else(|| ConfigError("matrix.as_token is required".into()))?,
            hs_token: secret(
                env,
                "STROMA_HS_TOKEN",
                "matrix.hs_token",
                m.hs_token,
                m.hs_token_file,
            )?
            .ok_or_else(|| ConfigError("matrix.hs_token is required".into()))?,
            homeserver_url: m.homeserver_url.trim_end_matches('/').to_owned(),
            server_name: m.server_name,
            sender_localpart: m.sender_localpart,
            user_prefix: m.user_prefix,
        };
        let db_url = secret(
            env,
            "STROMA_DATABASE_URL",
            "database.url",
            raw.database.url,
            raw.database.url_file,
        )?
        .ok_or_else(|| ConfigError("database.url is required".into()))?;
        if !(db_url.expose().starts_with("postgres://")
            || db_url.expose().starts_with("postgresql://"))
        {
            return err("database.url must be a postgres:// or postgresql:// URL");
        }
        if raw.database.max_connections == 0 {
            return err("database.max_connections must be at least 1");
        }
        let openfga = match raw.openfga {
            None => None,
            Some(o) => {
                validate_url("openfga.api_url", &o.api_url)?;
                if o.store_id.trim().is_empty() {
                    return err("openfga.store_id must not be empty");
                }
                Some(OpenFgaConfig {
                    api_url: o.api_url.trim_end_matches('/').to_owned(),
                    store_id: o.store_id,
                    authorization_model_id: o.authorization_model_id,
                    api_token: secret(
                        env,
                        "STROMA_OPENFGA_TOKEN",
                        "openfga.api_token",
                        o.api_token,
                        o.api_token_file,
                    )?,
                })
            }
        };
        if raw.http.bind.trim().is_empty() {
            return err("http.bind must not be empty");
        }
        let mut api = raw.api;
        if let Some(url) = &api.public_url {
            validate_url("api.public_url", url)?;
            api.public_url = Some(url.trim_end_matches('/').to_owned());
        }
        for o in &mut api.cors_origins {
            validate_url("api.cors_origins", o)?;
            let trimmed = o.trim_end_matches('/').to_owned();
            if trimmed.matches('/').count() > 2 {
                return err(format!(
                    "api.cors_origins: {o:?} is not an origin (scheme://host[:port])"
                ));
            }
            *o = trimmed;
        }
        if api.session_ttl_secs == 0 {
            return err("api.session_ttl_secs must be at least 1");
        }
        for (name, url) in &raw.openid.servers {
            validate_server_name(name)?;
            validate_url(&format!("openid.servers.{name}"), url)?;
        }
        if raw.graph.reconcile_interval_secs == 0 {
            return err("graph.reconcile_interval_secs must be at least 1");
        }
        stroma_graph::KindSet::from_yaml(&raw.graph.kinds_yaml()?)
            .map_err(|e| ConfigError(format!("graph.kinds: {e}")))?;
        stroma_authz::Model::from_yaml(&raw.authz.model_yaml()?)
            .map_err(|e| ConfigError(format!("authz.model: {e}")))?;
        if raw.authz.compare_hour_utc > 23 {
            return err("authz.compare_hour_utc must be 0 to 23");
        }
        if raw.approval.tick_secs == 0 {
            return err("approval.tick_secs must be at least 1");
        }
        raw.approval.load_flows()?;
        raw.approval.decision_identity()?;
        for v in raw.approval.params.values() {
            stroma_approval::flow::parse_duration(v)
                .map_err(|e| ConfigError(format!("approval.params: {e}")))?;
        }
        for u in &raw.agents.users {
            stroma_graph::UserId::parse(u)
                .map_err(|e| ConfigError(format!("agents.users: {e}")))?;
        }
        if let Some(t) = &raw.agents.node_agent {
            if !t.contains("{key}") {
                return Err(ConfigError(
                    "agents.node_agent: names the node's key with {key}".into(),
                ));
            }
            stroma_graph::UserId::parse(&t.replace("{key}", "k"))
                .map_err(|e| ConfigError(format!("agents.node_agent: {e}")))?;
        }
        if let Some(m) = &raw.agents.mandate {
            if raw.agents.node_agent.is_none() {
                return err("agents.mandate needs agents.node_agent (the node's own agent acts)");
            }
            if m.root_kind.trim().is_empty() || m.places.iter().any(|k| k.trim().is_empty()) {
                return err("agents.mandate: root_kind and places name kinds");
            }
        }
        for a in &raw.agents.present_acts {
            let name = a.strip_suffix(".*").unwrap_or(a);
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            {
                return Err(ConfigError(format!(
                    "agents.present_acts: {a} is not an action name nor prefix.* (never \"*\")"
                )));
            }
        }
        let capabilities = raw.capabilities.resolve(env)?;
        let mcp = raw.mcp.resolve(env)?;
        let channels = raw.channels.resolve(env)?;
        if channels.enabled && api.public_url.is_none() {
            return err("channels need api.public_url (the pages of linking and choice)");
        }
        let r = raw.requests;
        let requests = if r.enabled {
            validate_localpart("requests.device_localpart", &r.device_localpart)?;
            if !r.device_localpart.starts_with(&matrix.user_prefix)
                || r.device_localpart == matrix.sender_localpart
            {
                return err(format!(
                    "requests.device_localpart must be in the namespace (start with {:?}) and differ from the sender",
                    matrix.user_prefix
                ));
            }
            let identity = stroma_requests::IdentityMode::parse(&r.identity)
                .ok_or_else(|| ConfigError("requests.identity must be verified or tofu".into()))?;
            let verify_code = secret(
                env,
                "STROMA_VERIFY_CODE",
                "requests.verify_code",
                r.verify_code,
                r.verify_code_file,
            )?
            .ok_or_else(|| {
                ConfigError("requests.verify_code is required when requests are enabled".into())
            })?;
            if verify_code.expose().len() < 12 {
                return err("requests.verify_code must be at least 12 characters");
            }
            Some(RequestsConfig {
                device_localpart: r.device_localpart,
                display_name: r.display_name,
                store_path: r.store_path,
                store_passphrase: secret(
                    env,
                    "STROMA_REQUESTS_STORE_PASSPHRASE",
                    "requests.store_passphrase",
                    r.store_passphrase,
                    r.store_passphrase_file,
                )?,
                identity,
                verify_code,
                room_name: r.room_name,
                impulse_name: r.impulse_name,
            })
        } else {
            None
        };
        let widgets = {
            if let Some(o) = &raw.widgets.origin {
                validate_url("widgets.origin", o)?;
                let host = |u: &str| {
                    u.split_once("://")
                        .map(|(_, r)| r.split('/').next().unwrap_or_default().to_owned())
                };
                if api.public_url.as_deref().and_then(host) == host(o) {
                    return err(
                        "widgets.origin must be another host than api.public_url (received widgets never share the API's origin)",
                    );
                }
            }
            raw.widgets
        };
        Ok(Self {
            channels,
            http: raw.http,
            matrix,
            database: DatabaseConfig {
                url: db_url,
                max_connections: raw.database.max_connections,
            },
            openfga,
            api,
            openid: raw.openid,
            graph: raw.graph,
            authz: raw.authz,
            setup: {
                for o in &raw.setup.owners {
                    stroma_graph::UserId::parse(o)
                        .map_err(|e| ConfigError(format!("setup.owners: {o:?}: {e}")))?;
                }
                if !raw.setup.owners.is_empty() && requests.is_none() {
                    return err(
                        "setup.owners needs [requests] (the questionnaire and the approval come from Stroma's device)",
                    );
                }
                raw.setup
            },
            requests,
            approval: raw.approval,
            agents: raw.agents,
            capabilities,
            mcp,
            invitations: {
                raw.invitations.validate()?;
                raw.invitations
            },
            widgets,
            transfer: {
                let t = raw.transfer;
                for k in &t.trusted_keys {
                    if k.len() != 64 || !k.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return err("transfer.trusted_keys: each key is 64 hexadecimal characters");
                    }
                }
                TransferConfig {
                    signing_key: secret(
                        env,
                        "STROMA_TRANSFER_SIGNING_KEY",
                        "transfer.signing_key",
                        t.signing_key,
                        t.signing_key_file,
                    )?,
                    trusted_keys: t
                        .trusted_keys
                        .iter()
                        .map(|k| k.to_ascii_lowercase())
                        .collect(),
                    retention_days: t.retention_days.unwrap_or(30),
                }
            },
            remote: {
                let r = raw.remote;
                let d = crate::remote::RemoteSettings::default();
                let s = crate::remote::RemoteSettings {
                    refresh_secs: r.refresh_secs.unwrap_or(d.refresh_secs),
                    stale_after_secs: r.stale_after_secs.unwrap_or(d.stale_after_secs),
                    timeout_secs: r.timeout_secs.unwrap_or(d.timeout_secs),
                };
                if s.refresh_secs == 0 || s.timeout_secs == 0 {
                    return err("remote.refresh_secs and remote.timeout_secs are at least 1");
                }
                if s.stale_after_secs <= s.refresh_secs {
                    return err("remote.stale_after_secs must be longer than remote.refresh_secs");
                }
                s
            },
            log: raw.log,
        })
    }
}

/// Environment, then file, then inline value.
/// A secret from the environment, a file or inline (for the other modules of the daemon).
pub(crate) fn secret_of(
    env: &dyn Env,
    var: &str,
    key: &str,
    inline: Option<Secret>,
    file: Option<PathBuf>,
) -> Result<Option<Secret>, ConfigError> {
    secret(env, var, key, inline, file)
}

fn secret(
    env: &dyn Env,
    var: &str,
    key: &str,
    inline: Option<Secret>,
    file: Option<PathBuf>,
) -> Result<Option<Secret>, ConfigError> {
    if let Some(value) = (!var.is_empty()).then(|| env.var(var)).flatten() {
        return Ok(Some(Secret(value)));
    }
    if let Some(path) = file {
        let value = std::fs::read_to_string(&path)
            .map_err(|e| ConfigError(format!("{key}_file: cannot read {}: {e}", path.display())))?;
        let value = value.trim();
        if value.is_empty() {
            return err(format!("{key}_file: {} is empty", path.display()));
        }
        return Ok(Some(Secret(value.to_owned())));
    }
    match inline {
        Some(s) if s.0.trim().is_empty() => err(format!("{key} must not be empty")),
        other => Ok(other),
    }
}

fn validate_url(key: &str, url: &str) -> Result<(), ConfigError> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    match rest {
        Some(rest) if !rest.is_empty() && !rest.starts_with('/') => Ok(()),
        _ => err(format!(
            "{key} must be an absolute http(s) URL, got {url:?}"
        )),
    }
}

/// Matrix server name: `host[:port]`, host = DNS name, IPv4 or `[IPv6]`.
fn validate_server_name(name: &str) -> Result<(), ConfigError> {
    let bad = || {
        err(format!(
            "matrix.server_name is not a valid Matrix server name: {name:?}"
        ))
    };
    let (host, port) = if let Some(rest) = name.strip_prefix('[') {
        let Some((v6, after)) = rest.split_once(']') else {
            return bad();
        };
        if v6.is_empty()
            || !v6
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return bad();
        }
        let port = if after.is_empty() {
            None
        } else if let Some(port) = after.strip_prefix(':') {
            Some(port)
        } else {
            return bad();
        };
        (None, port)
    } else {
        match name.rsplit_once(':') {
            Some((h, p)) => (Some(h), Some(p)),
            None => (Some(name), None),
        }
    };
    if let Some(host) = host
        && (host.is_empty()
            || host.len() > 255
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.'))
    {
        return bad();
    }
    if let Some(port) = port
        && (port.is_empty() || port.len() > 5 || !port.chars().all(|c| c.is_ascii_digit()))
    {
        return bad();
    }
    Ok(())
}

/// Matrix user localpart characters: `a-z 0-9 . _ = - / +`.
fn validate_localpart(key: &str, value: &str) -> Result<(), ConfigError> {
    if value.is_empty()
        || !value
            .chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '=' | '-' | '/' | '+'))
    {
        return err(format!("{key} is not a valid Matrix localpart: {value:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct FakeEnv(HashMap<&'static str, &'static str>);

    impl Env for FakeEnv {
        fn var(&self, name: &str) -> Option<String> {
            self.0.get(name).map(|v| (*v).to_owned())
        }
    }

    const MINIMAL: &str = r#"
        [matrix]
        homeserver_url = "https://matrix.example.org/"
        server_name = "example.org"
        as_token = "as-secret-value"
        hs_token = "hs-secret-value"

        [database]
        url = "postgres://stroma@db/stroma"
    "#;

    fn parse(text: &str) -> Result<Config, ConfigError> {
        Config::parse(text, &FakeEnv::default())
    }

    #[test]
    fn minimal_config_parses_with_defaults() {
        let c = parse(MINIMAL).unwrap();
        assert_eq!(c.matrix.homeserver_url, "https://matrix.example.org");
        assert_eq!(c.matrix.sender_user_id(), "@stroma:example.org");
        assert_eq!(c.matrix.user_prefix, "stroma_");
        assert_eq!(c.log.format, LogFormat::Json);
        assert!(c.openfga.is_none());
    }

    #[test]
    fn example_file_in_deploy_is_valid() {
        let text = include_str!("../../../deploy/stroma.example.toml");
        let env = FakeEnv(HashMap::from([
            ("STROMA_AS_TOKEN", "a"),
            ("STROMA_HS_TOKEN", "h"),
            ("STROMA_DATABASE_URL", "postgres://stroma@db/stroma"),
        ]));
        let c = Config::parse(text, &env).unwrap();
        assert!(c.openfga.is_some());
    }

    #[test]
    fn capabilities_section() {
        let c = parse(MINIMAL).unwrap();
        assert!(c.capabilities.services.is_empty() && c.capabilities.token_ttl_secs == 300);
        let dir = std::env::temp_dir().join(format!("stroma-caps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let m = dir.join("mail.toml");
        std::fs::write(
            &m,
            include_str!("../../../examples/capabilities/send-email/capability.toml"),
        )
        .unwrap();
        let signing = "s".repeat(40);
        let svc = format!(
            "[[capabilities.services]]\nmanifest = {m:?}\nurl = \"http://send-email:8090\"\nsigning_secret = \"{signing}\"\n"
        );
        // A capability with an account needs the key that seals accounts.
        let e = parse(&format!("{MINIMAL}\n{svc}")).unwrap_err();
        assert!(e.0.contains("secrets_key"), "{e}");
        let key = "ab".repeat(32);
        let c = parse(&format!(
            "{MINIMAL}\n[capabilities]\nsecrets_key = \"{key}\"\n{svc}"
        ))
        .unwrap();
        assert_eq!(c.capabilities.services[0].manifest.name, "mail");
        let debug = format!("{c:?}");
        assert!(
            !debug.contains(&key) && !debug.contains(&signing),
            "secrets never in Debug"
        );
        assert!(
            parse(&format!(
                "{MINIMAL}\n[capabilities]\nsecrets_key = \"abcd\"\n{svc}"
            ))
            .is_err()
        );
        let short = svc.replace(&signing, "short");
        assert!(
            parse(&format!(
                "{MINIMAL}\n[capabilities]\nsecrets_key = \"{key}\"\n{short}"
            ))
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oauth_capability_loads_before_its_provider_is_set() {
        let dir = std::env::temp_dir().join(format!("stroma-caps-oauth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let m = dir.join("github.toml");
        std::fs::write(
            &m,
            "name = \"github\"\naccount = \"user\"\n[oauth]\nscopes = [\"repo\"]\n[actions.read]\nrequires = \"contribute\"\n",
        )
        .unwrap();
        let key = "ab".repeat(32);
        let signing = "s".repeat(40);
        let svc = format!(
            "[[capabilities.services]]\nmanifest = {m:?}\nurl = \"http://github:8090\"\nsigning_secret = \"{signing}\"\n"
        );
        // No [oauth] yet: loaded, without a provider (connect answers oauth_not_configured).
        let c = parse(&format!(
            "{MINIMAL}\n[capabilities]\nsecrets_key = \"{key}\"\n{svc}"
        ))
        .unwrap();
        assert!(c.capabilities.services[0].oauth.is_none());
        // With one: its URLs are checked and its secret required.
        let with = format!(
            "{svc}[capabilities.services.oauth]\nauthorize_url = \"https://github.com/login/oauth/authorize\"\ntoken_url = \"https://github.com/login/oauth/access_token\"\nclient_id = \"x\"\n"
        );
        let e = parse(&format!(
            "{MINIMAL}\n[capabilities]\nsecrets_key = \"{key}\"\n{with}"
        ))
        .unwrap_err();
        assert!(e.0.contains("client_secret"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approval_and_agents_sections() {
        let c = parse(MINIMAL).unwrap();
        assert_eq!(c.approval.tick_secs, 15);
        assert!(c.approval.params.is_empty() && c.agents.users.is_empty());
        let on = format!(
            "{MINIMAL}\n[approval]\ntick_secs = 5\nparams = {{ remind_after = \"60s\", expire_after = \"5m\" }}\n[agents]\nusers = [\"@eve:other.example\"]\n"
        );
        let c = parse(&on).unwrap();
        assert_eq!(c.approval.params["expire_after"], "5m");
        assert_eq!(c.agents.users, vec!["@eve:other.example".to_owned()]);
        assert!(c.agents.node_agent.is_none() && c.agents.present_acts.is_empty());
        assert!(c.mcp.resources.is_empty());
        let res = format!(
            "{MINIMAL}\n[[mcp.resources]]\nuri = \"acme://guide\"\nname = \"Guide\"\npath = \"/etc/acme/guide.md\"\n"
        );
        let r = &parse(&res).unwrap().mcp.resources[0];
        assert_eq!(
            (r.uri.as_str(), r.mime_type.as_str()),
            ("acme://guide", "text/markdown")
        );
        let inline = format!(
            "{MINIMAL}\n[mcp]\nresources = [{{uri = \"acme://guide\", name = \"G\", path = \"/g.md\"}}]\n"
        );
        assert_eq!(parse(&inline).unwrap().mcp.resources.len(), 1);
        for bad in [
            "uri = \"guide\", name = \"G\", path = \"/g\"",
            "uri = \"a://b\", name = \" \", path = \"/g\"",
        ] {
            assert!(
                parse(&format!("{MINIMAL}\n[mcp]\nresources = [{{{bad}}}]\n")).is_err(),
                "{bad}"
            );
        }
        let present = format!("{MINIMAL}\n[agents]\npresent_acts = [\"memory.write\", \"ai.*\"]\n");
        assert_eq!(
            parse(&present).unwrap().agents.present_acts,
            vec!["memory.write".to_owned(), "ai.*".to_owned()]
        );
        for bad in ["\"*\"", "\"\"", "\"a b\""] {
            let e = parse(&format!("{MINIMAL}\n[agents]\npresent_acts = [{bad}]\n")).unwrap_err();
            assert!(e.0.contains("present_acts"), "{e}");
        }
        let own = format!("{MINIMAL}\n[agents]\nnode_agent = \"@glia-{{key}}:other.example\"\n");
        assert_eq!(
            parse(&own).unwrap().agents.node_agent.as_deref(),
            Some("@glia-{key}:other.example")
        );
        for bad in [
            "[agents]\nnode_agent = \"@glia:other.example\"\n",
            "[agents]\nnode_agent = \"glia-{key}\"\n",
            "[approval]\nparams = { remind_after = \"soon\" }\n",
            "[approval]\ntick_secs = 0\n",
            "[approval]\nflows = [\"/nonexistent/flow.yaml\"]\n",
            "[agents]\nusers = [\"eve\"]\n",
        ] {
            assert!(parse(&format!("{MINIMAL}\n{bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn approval_identity() {
        let c = parse(MINIMAL).unwrap();
        assert_eq!(
            c.approval.decision_identity().unwrap(),
            stroma_graph::IdentityTrust::Verified
        );
        let t = parse(&format!("{MINIMAL}\n[approval]\nidentity = \"tofu\"\n")).unwrap();
        assert_eq!(
            t.approval.decision_identity().unwrap(),
            stroma_graph::IdentityTrust::Tofu
        );
        assert!(parse(&format!("{MINIMAL}\n[approval]\nidentity = \"maybe\"\n")).is_err());
    }

    #[test]
    fn requests_section() {
        assert!(parse(MINIMAL).unwrap().requests.is_none());
        let on = format!(
            "{MINIMAL}\n[requests]\nenabled = true\nverify_code = \"a-long-enough-code\"\n"
        );
        let r = parse(&on).unwrap().requests.unwrap();
        assert_eq!(r.device_localpart, "stroma_device");
        assert_eq!(r.identity, stroma_requests::IdentityMode::Verified);
        assert!(!format!("{r:?}").contains("a-long-enough-code"));
        // The code is required, long enough; the device is in the namespace, not the sender.
        assert!(parse(&format!("{MINIMAL}\n[requests]\nenabled = true\n")).is_err());
        assert!(
            parse(&format!(
                "{MINIMAL}\n[requests]\nenabled = true\nverify_code = \"short\"\n"
            ))
            .is_err()
        );
        assert!(parse(&format!("{on}device_localpart = \"device\"\n")).is_err());
        assert!(parse(&format!("{on}device_localpart = \"stroma\"\n")).is_err());
        assert!(parse(&format!("{on}identity = \"maybe\"\n")).is_err());
        let tofu = parse(&format!("{on}identity = \"tofu\"\n")).unwrap();
        assert_eq!(
            tofu.requests.unwrap().identity,
            stroma_requests::IdentityMode::Tofu
        );
    }

    #[test]
    fn graph_api_and_openid_sections() {
        let c = parse(MINIMAL).unwrap();
        assert_eq!(c.graph.kinds, "organyzm");
        assert!(c.api.public_url.is_none());
        let text = format!(
            "{MINIMAL}\n[api]\npublic_url = \"https://stroma.example.org/\"\n[graph]\nkinds = \"simple\"\n[openid.servers]\n\"other.example\" = \"https://hs.other.example\"\n"
        );
        let c = parse(&text).unwrap();
        assert_eq!(
            c.api.public_url.as_deref(),
            Some("https://stroma.example.org")
        );
        assert!(c.graph.kinds_yaml().unwrap().contains("name: simple"));
        assert_eq!(
            c.openid.servers["other.example"],
            "https://hs.other.example"
        );
        assert!(parse(&format!("{MINIMAL}\n[graph]\nkinds = \"nope\"\n")).is_err());
        assert!(
            parse(&format!("{MINIMAL}\n[api]\nfoo = 1\n")).is_err(),
            "unknown keys refused"
        );
    }

    #[test]
    fn server_name_is_required_and_has_no_default() {
        let text = MINIMAL.replace("server_name = \"example.org\"", "");
        assert!(parse(&text).is_err());
    }

    #[test]
    fn server_name_is_not_derived_from_homeserver_url() {
        // Delegated setups: the homeserver runs on another host than the server name.
        let text = MINIMAL.replace(
            "https://matrix.example.org/",
            "https://hs.provider.net:8448",
        );
        let c = parse(&text).unwrap();
        assert_eq!(c.matrix.server_name, "example.org");
        assert_eq!(c.matrix.sender_user_id(), "@stroma:example.org");
    }

    #[test]
    fn nothing_defaults_to_a_local_server() {
        let c = parse(MINIMAL).unwrap();
        let dump = format!("{c:?}");
        for local in ["localhost", "127.0.0.1", "::1"] {
            assert!(
                !dump.contains(local),
                "config assumes a local server: {local}"
            );
        }
    }

    #[test]
    fn server_names_follow_the_matrix_grammar() {
        for ok in [
            "example.org",
            "example.org:8448",
            "1.2.3.4",
            "[1234:5678::abcd]",
            "[::1]:8448",
        ] {
            assert!(validate_server_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "exa mple.org",
            "example.org:",
            "example.org:http",
            "[::1",
            "@a:b",
            "https://example.org",
        ] {
            assert!(validate_server_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tokens_are_required() {
        let text = MINIMAL.replace("as_token = \"as-secret-value\"", "");
        assert!(parse(&text).is_err());
    }

    #[test]
    fn environment_overrides_inline_secrets() {
        let env = FakeEnv(HashMap::from([("STROMA_HS_TOKEN", "from-env")]));
        let c = Config::parse(MINIMAL, &env).unwrap();
        assert_eq!(c.matrix.hs_token.expose(), "from-env");
        assert_eq!(c.matrix.as_token.expose(), "as-secret-value");
    }

    #[test]
    fn secrets_never_appear_in_debug_output() {
        let c = parse(MINIMAL).unwrap();
        let dump = format!("{c:?}");
        assert!(!dump.contains("as-secret-value"));
        assert!(!dump.contains("hs-secret-value"));
        assert!(!dump.contains("postgres://"));
        assert!(dump.contains("Secret(***)"));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let text = format!("{MINIMAL}\n[surprise]\nkey = 1\n");
        assert!(parse(&text).is_err());
    }

    #[test]
    fn database_url_must_be_postgres() {
        let text = MINIMAL.replace("postgres://stroma@db/stroma", "mysql://db/stroma");
        assert!(parse(&text).is_err());
    }

    #[test]
    fn openfga_is_optional_and_validated() {
        let with = format!(
            "{MINIMAL}\n[openfga]\napi_url = \"https://fga.example.org\"\nstore_id = \"01ABC\"\n"
        );
        let c = parse(&with).unwrap();
        let fga = c.openfga.unwrap();
        assert_eq!(fga.store_id, "01ABC");
        assert!(fga.api_token.is_none());
        let bad = format!("{MINIMAL}\n[openfga]\napi_url = \"fga\"\nstore_id = \"01ABC\"\n");
        assert!(parse(&bad).is_err());
    }
}
