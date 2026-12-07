// SPDX-License-Identifier: AGPL-3.0-or-later
//! Matrix event namespace.
//!
//! Every Stroma event type, state key prefix and account data type is built
//! from [`EVENT_NS`]. The prefix is written here and nowhere else (checked in
//! CI by `ci/check-ns.sh`), so it can be renamed before publication.

/// Prefix of every Stroma event type, e.g. `me.organyzm.stroma.node`.
pub const EVENT_NS: &str = "me.organyzm.stroma";

/// Full event type for a Stroma event `name`, e.g. `event_type("node")`.
pub fn event_type(name: &str) -> String {
    format!("{EVENT_NS}.{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_type_is_prefixed() {
        assert_eq!(event_type("node"), format!("{EVENT_NS}.node"));
        assert!(event_type("kinds").starts_with(EVENT_NS));
    }

    #[test]
    fn namespace_is_reverse_dns_without_trailing_dot() {
        assert!(!EVENT_NS.ends_with('.'));
        assert!(EVENT_NS.split('.').all(|part| !part.is_empty()));
    }
}
