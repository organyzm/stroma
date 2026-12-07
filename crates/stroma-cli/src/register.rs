// SPDX-License-Identifier: AGPL-3.0-or-later
//! `stroma register`: writes the application-service registration file the
//! homeserver loads (Synapse: `app_service_config_files`).
//!
//! The exclusive user namespace is Stroma's own accounts only: the sender
//! (`@stroma`) and the accounts with its prefix (`@stroma_…`), on the configured
//! server. No room or alias namespace: Stroma sees a room only once it is a
//! member or invited, and it can never act as a person (no masquerade of
//! humans). Nothing is derived from where the homeserver runs: the server name
//! is given explicitly.

use std::fmt;

/// Inputs of the registration file.
#[derive(Clone)]
pub struct Registration {
    /// Registration ID (unique on the homeserver), e.g. `stroma`.
    pub id: String,
    /// Where the homeserver reaches stroma-daemon, e.g. `http://stroma:8009`.
    pub url: String,
    /// Server name of the Matrix IDs, e.g. `example.org`.
    pub server_name: String,
    pub sender_localpart: String,
    pub user_prefix: String,
    pub as_token: String,
    pub hs_token: String,
}

impl fmt::Debug for Registration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registration")
            .field("id", &self.id)
            .field("url", &self.url)
            .field("server_name", &self.server_name)
            .field("sender_localpart", &self.sender_localpart)
            .field("user_prefix", &self.user_prefix)
            .field("as_token", &"***")
            .field("hs_token", &"***")
            .finish()
    }
}

/// Escapes a literal for a regular expression (Python `re` and Rust `regex` syntax).
pub fn regex_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl Registration {
    /// The exclusive user namespace: `^@(sender|prefix.*):server$`.
    pub fn user_regex(&self) -> String {
        format!(
            "^@({}|{}.*):{}$",
            regex_escape(&self.sender_localpart),
            regex_escape(&self.user_prefix),
            regex_escape(&self.server_name)
        )
    }

    fn validate(&self) -> Result<(), String> {
        let localpart = |key: &str, v: &str| {
            if v.is_empty()
                || !v
                    .chars()
                    .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '=' | '-' | '/' | '+'))
            {
                Err(format!("{key} is not a valid Matrix localpart: {v:?}"))
            } else {
                Ok(())
            }
        };
        localpart("--sender-localpart", &self.sender_localpart)?;
        localpart("--user-prefix", &self.user_prefix)?;
        if self.user_prefix == self.sender_localpart {
            return Err("--user-prefix must differ from --sender-localpart".into());
        }
        if self.id.is_empty()
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            return Err(format!(
                "--id is not a valid registration ID: {:?}",
                self.id
            ));
        }
        let name_ok = !self.server_name.is_empty()
            && self.server_name.len() <= 255
            && self
                .server_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-.:[]".contains(c))
            && !self.server_name.ends_with(':');
        if !name_ok {
            return Err(format!(
                "--server-name is not a Matrix server name: {:?}",
                self.server_name
            ));
        }
        let rest = self
            .url
            .strip_prefix("http://")
            .or_else(|| self.url.strip_prefix("https://"));
        if !matches!(rest, Some(r) if !r.is_empty() && !r.starts_with('/')) {
            return Err(format!(
                "--url must be an absolute http(s) URL: {:?}",
                self.url
            ));
        }
        for (key, token) in [("as_token", &self.as_token), ("hs_token", &self.hs_token)] {
            if token.len() < 16 || token.chars().any(char::is_whitespace) {
                return Err(format!(
                    "{key} must be at least 16 characters, without spaces"
                ));
            }
        }
        if self.as_token == self.hs_token {
            return Err("as_token and hs_token must differ".into());
        }
        Ok(())
    }

    /// The registration file (YAML; strings are written as JSON strings, which YAML reads as is).
    pub fn to_yaml(&self) -> Result<String, String> {
        self.validate()?;
        let q = |s: &str| serde_json::Value::String(s.to_owned()).to_string();
        Ok(format!(
            "# Application-service registration of Stroma, written by `stroma register`.\n\
             # Exclusive namespace: Stroma's own accounts only; no rooms, no aliases, no person.\n\
             id: {id}\n\
             url: {url}\n\
             as_token: {as_token}\n\
             hs_token: {hs_token}\n\
             sender_localpart: {sender}\n\
             rate_limited: false\n\
             receive_ephemeral: false\n\
             # MSC4190: Stroma creates its own device (stroma-requests) without logging in.\n\
             io.element.msc4190: true\n\
             namespaces:\n  \
               users:\n    \
                 - exclusive: true\n      \
                   regex: {regex}\n  \
               aliases: []\n  \
               rooms: []\n",
            id = q(&self.id),
            url = q(&self.url),
            as_token = q(&self.as_token),
            hs_token = q(&self.hs_token),
            sender = q(&self.sender_localpart),
            regex = q(&self.user_regex()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(server: &str) -> Registration {
        Registration {
            id: "stroma".into(),
            url: "http://stroma:8009".into(),
            server_name: server.into(),
            sender_localpart: "stroma".into(),
            user_prefix: "stroma_".into(),
            as_token: "a".repeat(32),
            hs_token: "h".repeat(32),
        }
    }

    /// A tiny matcher for the only shape we emit: ^@(A|B.*):S$ with escaped literals.
    fn matches(r: &Registration, user: &str) -> bool {
        let Some(rest) = user.strip_prefix('@') else {
            return false;
        };
        let Some((local, server)) = rest.rsplit_once(':') else {
            return false;
        };
        server == r.server_name
            && (local == r.sender_localpart || local.starts_with(&r.user_prefix))
    }

    #[test]
    fn namespace_is_stroma_accounts_only() {
        let r = reg("stroma.example.org");
        assert_eq!(
            r.user_regex(),
            r"^@(stroma|stroma_.*):stroma\.example\.org$"
        );
        for ok in [
            "@stroma:stroma.example.org",
            "@stroma_bot:stroma.example.org",
        ] {
            assert!(matches(&r, ok), "{ok}");
        }
        for human in [
            "@alice:stroma.example.org",
            "@stromae:stroma.example.org",
            "@stroma:other.example",
            "@stroma_x:other.example",
        ] {
            assert!(!matches(&r, human), "{human}");
        }
    }

    #[test]
    fn yaml_has_an_exclusive_user_namespace_and_nothing_else() {
        let yaml = reg("example.org").to_yaml().unwrap();
        assert!(
            yaml.contains(
                "    - exclusive: true\n      regex: \"^@(stroma|stroma_.*):example\\\\.org$\"\n"
            ),
            "{yaml}"
        );
        assert!(yaml.contains("  aliases: []\n  rooms: []\n"));
        assert!(yaml.contains("sender_localpart: \"stroma\"\n"));
        assert!(yaml.contains("url: \"http://stroma:8009\"\n"));
        assert!(!yaml.contains("exclusive: false"));
        assert!(yaml.contains("io.element.msc4190: true\n"));
    }

    #[test]
    fn server_name_comes_from_the_argument_only() {
        // Federation-ready: no default host, the server name is never derived from the URL.
        let yaml = reg("acme.example:8448").to_yaml().unwrap();
        assert!(yaml.contains(r#"):acme\\.example:8448$""#), "{yaml}");
        for local in ["localhost", "127.0.0.1"] {
            assert!(!yaml.contains(local));
        }
    }

    #[test]
    fn invalid_inputs_are_refused() {
        let mut r = reg("example.org");
        r.server_name = "https://example.org".into();
        assert!(r.to_yaml().is_err());
        let mut r = reg("example.org");
        r.hs_token = r.as_token.clone();
        assert!(r.to_yaml().is_err());
        let mut r = reg("example.org");
        r.as_token = "short".into();
        assert!(r.to_yaml().is_err());
        let mut r = reg("example.org");
        r.user_prefix = "Stroma_".into();
        assert!(r.to_yaml().is_err());
        let mut r = reg("example.org");
        r.url = "stroma:8009".into();
        assert!(r.to_yaml().is_err());
    }

    #[test]
    fn tokens_never_appear_in_debug_output() {
        let dump = format!("{:?}", reg("example.org"));
        assert!(!dump.contains(&"a".repeat(32)));
        assert!(!dump.contains(&"h".repeat(32)));
    }
}
