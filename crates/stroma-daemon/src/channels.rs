// SPDX-License-Identifier: AGPL-3.0-or-later
//! `[channels]`: the connector's accounts (a bot, a number: configuration, never an assumption of the
//! code) and how the trunk behaves; built into `stroma_channels::Channels` by the daemon.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use stroma_channels::adapters::discord::{DiscordAdapter, DiscordConfig, SlashScope};
use stroma_channels::adapters::fake::FakeAdapter;
use stroma_channels::adapters::signal::{SignalAdapter, SignalConfig};
use stroma_channels::{Account, Caps};

use crate::config::{ConfigError, Env, Secret, secret_of};

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawChannels {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    agent_name: Option<String>,
    #[serde(default)]
    agent_commands: Vec<String>,
    #[serde(default)]
    prefix: Option<String>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    private_kind: Option<String>,
    #[serde(default)]
    link_page: Option<String>,
    #[serde(default)]
    connect_page: Option<String>,
    #[serde(default)]
    done_page: Option<String>,
    #[serde(default)]
    unlinked: Option<String>,
    #[serde(default)]
    guest_role: Option<String>,
    #[serde(default)]
    manager_roles: Option<Vec<String>>,
    #[serde(default)]
    manage_permission: Option<String>,
    #[serde(default)]
    link_private_only: Option<bool>,
    #[serde(default)]
    app_name: Option<String>,
    #[serde(default)]
    language_account_data: Option<String>,
    #[serde(default)]
    language_key: Option<String>,
    #[serde(default)]
    private_space: Option<RawPrivateSpace>,
    #[serde(default)]
    texts: BTreeMap<String, String>,
    #[serde(default)]
    typing: Option<bool>,
    #[serde(default)]
    typing_max_secs: Option<u64>,
    #[serde(default)]
    read_receipts: Option<bool>,
    #[serde(default)]
    private_mirror: Option<bool>,
    #[serde(default)]
    asks: Option<bool>,
    #[serde(default)]
    approvals_page: Option<String>,
    #[serde(default)]
    answer_window_secs: Option<u64>,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    #[serde(default)]
    held_pointers: Option<Vec<String>>,
    secrets_key: Option<Secret>,
    secrets_key_file: Option<PathBuf>,
    #[serde(default)]
    accounts: Vec<RawAccount>,
}

/// `[channels.private_space]`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPrivateSpace {
    #[serde(default)]
    parent_kind: Option<String>,
    #[serde(default)]
    parent_name: BTreeMap<String, String>,
    #[serde(default)]
    agent_role: Option<String>,
    #[serde(default)]
    agent_permission: Option<String>,
    #[serde(default)]
    backfill: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAccount {
    id: String,
    adapter: String,
    #[serde(default)]
    name: Option<String>,
    /// The kind of a person's own space for this account (else `[channels] private_kind`).
    #[serde(default)]
    private_kind: Option<String>,
    /// Words of the sentences (`identity.fr`, `place.en`…).
    #[serde(default)]
    words: BTreeMap<String, String>,
    // fake
    /// The service a fake account plays (default `fake`).
    platform: Option<String>,
    token: Option<Secret>,
    token_file: Option<PathBuf>,
    #[serde(default)]
    caps: Option<Caps>,
    /// Hosts where the operator installed the connector himself (attached without an installation).
    #[serde(default)]
    hosts: Vec<String>,
    /// How people reach the account in private (`{ number = "…", url = "…" }`), told to applications.
    #[serde(default)]
    contact: Option<std::collections::BTreeMap<String, String>>,
    // discord
    app_id: Option<String>,
    bot_token: Option<Secret>,
    bot_token_file: Option<PathBuf>,
    client_secret: Option<Secret>,
    client_secret_file: Option<PathBuf>,
    api_url: Option<String>,
    category: Option<String>,
    slash_commands: Option<String>,
    test_person_prefix: Option<String>,
    // signal
    number: Option<String>,
    rpc: Option<String>,
}

/// One account, its secrets read.
#[derive(Debug, Clone)]
pub enum AccountKind {
    Fake {
        token: Secret,
        caps: Caps,
        platform: Option<String>,
    },
    Discord {
        app_id: String,
        bot_token: Secret,
        client_secret: Option<Secret>,
        api_url: String,
        category: Option<String>,
        slash: SlashScope,
        test_person_prefix: Option<String>,
    },
    Signal {
        number: String,
        rpc: String,
    },
}

#[derive(Debug, Clone)]
pub struct AccountSettings {
    pub id: String,
    pub name: String,
    pub kind: AccountKind,
    pub hosts: Vec<String>,
    pub contact: Option<std::collections::BTreeMap<String, String>>,
    pub private_kind: Option<String>,
    pub words: BTreeMap<String, String>,
}

/// `[channels]`.
#[derive(Debug, Clone, Default)]
pub struct ChannelsSettings {
    pub enabled: bool,
    pub agent: Option<String>,
    pub agent_name: String,
    pub agent_commands: Vec<String>,
    pub prefix: String,
    pub language: String,
    pub private_kind: Option<String>,
    pub link_page: Option<String>,
    pub connect_page: Option<String>,
    pub done_page: Option<String>,
    pub refuse_unlinked: bool,
    pub guest_role: String,
    pub manager_roles: Vec<String>,
    pub manage_permission: String,
    pub link_private_only: bool,
    pub app_name: String,
    pub language_account_data: Option<String>,
    pub language_key: String,
    pub private_space: Option<stroma_channels::PrivateSpace>,
    pub texts: BTreeMap<String, String>,
    pub typing: bool,
    pub typing_max_secs: u64,
    pub read_receipts: bool,
    pub private_mirror: bool,
    /// Questions in the outside service (oz-confirmations).
    pub asks: stroma_channels::Ask,
    /// The vault's key (else the capabilities' one, a key derived from it).
    pub secrets_key: Option<Secret>,
    pub accounts: Vec<AccountSettings>,
}

impl RawChannels {
    pub(crate) fn resolve(self, env: &dyn Env) -> Result<ChannelsSettings, ConfigError> {
        let mut accounts = Vec::new();
        for a in self.accounts {
            if a.id.is_empty()
                || a.id.len() > 63
                || !a
                    .id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
            {
                return Err(ConfigError(format!(
                    "channels.accounts: id {:?}: lower case letters, digits, - and _",
                    a.id
                )));
            }
            if accounts.iter().any(|x: &AccountSettings| x.id == a.id) {
                return Err(ConfigError(format!(
                    "channels.accounts: id {:?} twice",
                    a.id
                )));
            }
            let key = format!("channels.accounts.{}", a.id);
            let kind = match a.adapter.as_str() {
                "fake" => AccountKind::Fake {
                    token: secret_of(env, "", &format!("{key}.token"), a.token, a.token_file)?
                        .ok_or_else(|| {
                            ConfigError(format!(
                                "{key}.token is required (the fake channel's routes)"
                            ))
                        })?,
                    caps: a.caps.unwrap_or_default(),
                    platform: a.platform.filter(|p| !p.trim().is_empty()),
                },
                "discord" => AccountKind::Discord {
                    app_id: a
                        .app_id
                        .ok_or_else(|| ConfigError(format!("{key}.app_id is required")))?,
                    bot_token: secret_of(
                        env,
                        "",
                        &format!("{key}.bot_token"),
                        a.bot_token,
                        a.bot_token_file,
                    )?
                    .ok_or_else(|| ConfigError(format!("{key}.bot_token is required")))?,
                    client_secret: secret_of(
                        env,
                        "",
                        &format!("{key}.client_secret"),
                        a.client_secret,
                        a.client_secret_file,
                    )?,
                    api_url: a
                        .api_url
                        .unwrap_or_else(|| stroma_channels::adapters::discord::API.to_owned()),
                    category: a.category.filter(|c| !c.trim().is_empty()),
                    slash: match a.slash_commands.as_deref() {
                        None => SlashScope::Global,
                        Some(s) => SlashScope::parse(s).ok_or_else(|| {
                            ConfigError(format!("{key}.slash_commands: global, guilds or off"))
                        })?,
                    },
                    test_person_prefix: a.test_person_prefix.filter(|p| !p.trim().is_empty()),
                },
                "signal" => AccountKind::Signal {
                    number: a
                        .number
                        .ok_or_else(|| ConfigError(format!("{key}.number is required")))?,
                    rpc: a.rpc.ok_or_else(|| {
                        ConfigError(format!(
                            "{key}.rpc (signal-cli's JSON-RPC host:port) is required"
                        ))
                    })?,
                },
                other => {
                    return Err(ConfigError(format!(
                        "{key}.adapter: {other:?} (fake, discord or signal)"
                    )));
                }
            };
            let name = a.name.unwrap_or_else(|| match &kind {
                AccountKind::Fake { .. } => "Fake".into(),
                AccountKind::Discord { .. } => "Discord".into(),
                AccountKind::Signal { .. } => "Signal".into(),
            });
            accounts.push(AccountSettings {
                id: a.id,
                name,
                kind,
                hosts: a.hosts,
                contact: a.contact.filter(|c| !c.is_empty()),
                private_kind: a.private_kind.filter(|k| !k.trim().is_empty()),
                words: a.words,
            });
        }
        if let Some(a) = &self.agent {
            stroma_graph::UserId::parse(a)
                .map_err(|e| ConfigError(format!("channels.agent: {e}")))?;
        }
        let unlinked = self.unlinked.unwrap_or_else(|| "guest".into());
        if !matches!(unlinked.as_str(), "guest" | "refuse") {
            return Err(ConfigError("channels.unlinked: guest or refuse".into()));
        }
        for k in self.texts.keys() {
            let known = k.rsplit_once('.').is_some_and(|(name, lang)| {
                matches!(lang, "fr" | "en")
                    && stroma_channels::commands::Say::ALL
                        .iter()
                        .any(|s| s.key() == name)
            });
            if !known {
                return Err(ConfigError(format!(
                    "channels.texts: {k:?} is not <sentence>.<fr|en> (sentences: {})",
                    stroma_channels::commands::Say::ALL
                        .iter()
                        .map(|s| s.key())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        }
        let private_space = self.private_space.map(|p| stroma_channels::PrivateSpace {
            parent_kind: p.parent_kind.filter(|k| !k.trim().is_empty()),
            parent_name: p.parent_name,
            agent_role: p.agent_role.unwrap_or_else(|| "agent".into()),
            agent_permission: p.agent_permission.unwrap_or_else(|| "contribute".into()),
            backfill: p.backfill.unwrap_or(true),
        });
        if private_space.is_some()
            && self.private_kind.is_none()
            && accounts.iter().all(|a| a.private_kind.is_none())
        {
            return Err(ConfigError(
                "channels.private_space needs a private_kind ([channels] or an account's)".into(),
            ));
        }
        Ok(ChannelsSettings {
            enabled: self.enabled.unwrap_or(!accounts.is_empty()),
            agent: self.agent,
            agent_name: self.agent_name.unwrap_or_else(|| "agent".into()),
            agent_commands: self.agent_commands,
            prefix: self.prefix.unwrap_or_else(|| "!".into()),
            language: self.language.unwrap_or_else(|| "en".into()),
            private_kind: self.private_kind,
            link_page: self.link_page,
            connect_page: self.connect_page,
            done_page: self.done_page,
            refuse_unlinked: unlinked == "refuse",
            guest_role: self.guest_role.unwrap_or_else(|| "guest".into()),
            manager_roles: self.manager_roles.unwrap_or_else(|| vec!["owner".into()]),
            manage_permission: self.manage_permission.unwrap_or_else(|| "manage".into()),
            link_private_only: self.link_private_only.unwrap_or(false),
            app_name: self.app_name.unwrap_or_else(|| "Matrix".into()),
            language_account_data: self.language_account_data.filter(|k| !k.trim().is_empty()),
            language_key: self.language_key.unwrap_or_else(|| "language".into()),
            private_space,
            texts: self.texts,
            typing: self.typing.unwrap_or(true),
            typing_max_secs: self.typing_max_secs.unwrap_or(120).clamp(1, 3600),
            read_receipts: self.read_receipts.unwrap_or(true),
            private_mirror: self.private_mirror.unwrap_or(true),
            asks: {
                let d = stroma_channels::Ask::default();
                stroma_channels::Ask {
                    enabled: self.asks.unwrap_or(true),
                    approvals_page: self.approvals_page.filter(|p| !p.trim().is_empty()),
                    window_ms: self.answer_window_secs.map_or(d.window_ms, |s| {
                        i64::try_from(s.clamp(10, 86_400)).unwrap_or(600) * 1000
                    }),
                    labels: self.labels,
                    held_pointers: self.held_pointers.unwrap_or(d.held_pointers),
                }
            },
            secrets_key: secret_of(
                env,
                "STROMA_CHANNELS_KEY",
                "channels.secrets_key",
                self.secrets_key,
                self.secrets_key_file,
            )?,
            accounts,
        })
    }
}

fn contact_of(a: &AccountSettings) -> Option<serde_json::Value> {
    a.contact.as_ref().map(|c| serde_json::json!(c))
}

impl ChannelsSettings {
    /// The accounts with their adapters (`public_url`: where the fake service's sign-in lives).
    pub fn accounts(&self, public_url: &str) -> Result<Vec<Account>, String> {
        let mut out = Vec::new();
        for a in &self.accounts {
            out.push(match &a.kind {
                AccountKind::Fake {
                    token,
                    caps,
                    platform,
                } => {
                    let f = Arc::new(
                        FakeAdapter::new(&a.id, &a.name, public_url, caps.clone())
                            .with_platform(platform.as_deref().unwrap_or_default()),
                    );
                    Account {
                        id: a.id.clone(),
                        adapter: f.clone(),
                        fake: Some((f, token.expose().to_owned())),
                        hosts: a.hosts.clone(),
                        contact: contact_of(a),
                        private_kind: a.private_kind.clone(),
                        words: a.words.clone(),
                    }
                }
                AccountKind::Discord {
                    app_id,
                    bot_token,
                    client_secret,
                    api_url,
                    category,
                    slash,
                    test_person_prefix,
                } => Account {
                    id: a.id.clone(),
                    adapter: Arc::new(DiscordAdapter::new(
                        &a.name,
                        DiscordConfig {
                            app_id: app_id.clone(),
                            bot_token: bot_token.expose().to_owned(),
                            client_secret: client_secret.as_ref().map(|s| s.expose().to_owned()),
                            api: api_url.clone(),
                            category: category.clone(),
                            slash: *slash,
                            test_person_prefix: test_person_prefix.clone(),
                        },
                    )?),
                    fake: None,
                    hosts: a.hosts.clone(),
                    contact: contact_of(a),
                    private_kind: a.private_kind.clone(),
                    words: a.words.clone(),
                },
                AccountKind::Signal { number, rpc } => Account {
                    id: a.id.clone(),
                    adapter: Arc::new(SignalAdapter::new(
                        &a.name,
                        SignalConfig {
                            number: number.clone(),
                            rpc: rpc.clone(),
                        },
                    )),
                    fake: None,
                    hosts: a.hosts.clone(),
                    contact: contact_of(a),
                    private_kind: a.private_kind.clone(),
                    words: a.words.clone(),
                },
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoEnv;
    impl Env for NoEnv {
        fn var(&self, _: &str) -> Option<String> {
            None
        }
    }

    #[test]
    fn accounts_are_configuration() {
        let raw: RawChannels = toml::from_str(
            r#"
agent = "@eve:acme.example"
[[accounts]]
id = "discord"
adapter = "discord"
app_id = "123"
bot_token = "bot-secret"
category = "stroma-test"
slash_commands = "guilds"
hosts = ["42"]
[[accounts]]
id = "signal-acme"
adapter = "signal"
number = "+33100000000"
rpc = "signal-cli:7583"
[[accounts]]
id = "fake"
adapter = "fake"
token = "t0123456789"
caps = { impersonate = true, edit = true }
"#,
        )
        .unwrap();
        let s = raw.resolve(&NoEnv).unwrap();
        assert!(
            s.enabled && s.accounts.len() == 3 && s.agent_name == "agent" && !s.refuse_unlinked
        );
        assert!(!format!("{s:?}").contains("bot-secret"));
        let accounts = s.accounts("https://stroma.acme.example").unwrap();
        assert_eq!(accounts[0].adapter.platform(), "discord");
        assert_eq!(accounts[1].adapter.platform(), "signal");
        assert!(accounts[2].fake.is_some() && accounts[2].adapter.caps().impersonate);
        let bad: RawChannels =
            toml::from_str("[[accounts]]\nid = \"x\"\nadapter = \"irc\"\n").unwrap();
        assert!(bad.resolve(&NoEnv).is_err());
        assert!(
            matches!(&s.accounts[0].kind, AccountKind::Discord { category: Some(c), slash: SlashScope::Guilds, .. } if c == "stroma-test")
        );
        assert_eq!(accounts[0].hosts, vec!["42".to_owned()]);
        let slash: RawChannels = toml::from_str(
            "[[accounts]]\nid = \"d\"\nadapter = \"discord\"\napp_id = \"1\"\nbot_token = \"t\"\nslash_commands = \"everywhere\"\n",
        )
        .unwrap();
        assert!(slash.resolve(&NoEnv).is_err());
        let none = RawChannels::default().resolve(&NoEnv).unwrap();
        assert!(!none.enabled);
    }

    #[test]
    fn private_linking_own_spaces_and_sentences() {
        let raw: RawChannels = toml::from_str(
            r#"
link_private_only = true
app_name = "Acme"
language_account_data = "me.acme.preferences"
[private_space]
parent_kind = "account"
parent_name = { fr = "Mon compte", en = "My account" }
[texts]
"welcome_no_agent.fr" = "Bienvenue dans {space}."
"space_ready_no_agent.fr" = "Ton espace {space} est prêt."
"from_app.en" = "Me (app): {body}"
[[accounts]]
id = "signal"
adapter = "signal"
number = "+33100000000"
rpc = "signal-cli:7583"
private_kind = "signal"
words = { "place.fr" = "groupe" }
"#,
        )
        .unwrap();
        let s = raw.resolve(&NoEnv).unwrap();
        assert!(s.link_private_only && s.app_name == "Acme" && s.language_key == "language");
        let ps = s.private_space.as_ref().unwrap();
        assert_eq!(
            (
                ps.parent_kind.as_deref(),
                ps.agent_role.as_str(),
                ps.agent_permission.as_str()
            ),
            (Some("account"), "agent", "contribute")
        );
        assert_eq!(ps.parent_name["en"], "My account");
        // Presence and the own space kept whole: on by default; people linked before get their space.
        assert!(
            s.typing
                && s.read_receipts
                && s.private_mirror
                && s.typing_max_secs == 120
                && ps.backfill
        );
        assert_eq!(s.texts.len(), 3);
        let accounts = s.accounts("https://stroma.acme.example").unwrap();
        assert_eq!(accounts[0].private_kind.as_deref(), Some("signal"));
        assert_eq!(accounts[0].words["place.fr"], "groupe");
        // An unknown sentence, and an own space without its kind, are refused.
        let bad: RawChannels = toml::from_str("[texts]\n\"welcome.de\" = \"x\"\n").unwrap();
        assert!(bad.resolve(&NoEnv).is_err());
        let bad: RawChannels =
            toml::from_str("[private_space]\nparent_kind = \"account\"\n").unwrap();
        assert!(bad.resolve(&NoEnv).is_err());
        let none = RawChannels::default().resolve(&NoEnv).unwrap();
        assert!(
            !none.link_private_only && none.private_space.is_none() && none.app_name == "Matrix"
        );
    }

    #[test]
    fn contacts_and_the_application_s_end_page() {
        let raw: RawChannels = toml::from_str(
            r#"
done_page = "https://app.acme.example/channels/done"
[[accounts]]
id = "signal"
adapter = "signal"
number = "+33100000000"
rpc = "signal-cli:7583"
[[accounts]]
id = "chat"
adapter = "fake"
platform = "signal"
token = "t0123456789"
contact = { number = "+33100000001", url = "https://chat.example/+33100000001" }
"#,
        )
        .unwrap();
        let s = raw.resolve(&NoEnv).unwrap();
        assert_eq!(
            s.done_page.as_deref(),
            Some("https://app.acme.example/channels/done")
        );
        let accounts = s.accounts("https://stroma.acme.example").unwrap();
        // the adapter's own contact (a Signal number and its link), unless the operator says one
        assert!(accounts[0].contact.is_none());
        assert_eq!(
            accounts[0].adapter.contact().unwrap()["url"],
            "https://signal.me/#p/+33100000000"
        );
        assert_eq!(
            accounts[1].contact.as_ref().unwrap()["number"],
            "+33100000001"
        );
        // a fake account playing a service: its identities and guests are that service's
        assert_eq!(accounts[1].adapter.platform(), "signal");
    }
}
