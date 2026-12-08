// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rule R3 (spike 2026-12-04, Q1 and Q4): may a request from a device run?
//!
//! Two sources, both required, because each alone is fooled:
//! - **the message**: its Megolm key reached Stroma's device directly by Olm
//!   from the sending device (not imported, forwarded or restored: the link
//!   between the message and the device is authentic);
//! - **the current state**: the sending device is signed by its owner's
//!   master key *now*, and that master key is the one Stroma trusts (verified
//!   by emojis or a vouch, or pinned on first use in `tofu`), unchanged.
//!
//! The state stored with a Megolm session is frozen at its first message (it
//! is never promoted after a verification, and never demoted after an
//! identity reset): the current state is what protects, the message only
//! proves which device sent it. This module is pure: the device client
//! gathers an [`Evidence`] from matrix-sdk-crypto and asks [`decide`].

use serde::{Deserialize, Serialize};
use stroma_graph::IdentityTrust;

/// How a person's master key is trusted the first time (`[requests] identity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityMode {
    /// The first key seen is pinned; protects from the second request on.
    Tofu,
    /// Emojis on the verification page, or the vouch of a verified owner:
    /// protects from the start.
    #[default]
    Verified,
}

impl IdentityMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tofu" => Some(Self::Tofu),
            "verified" => Some(Self::Verified),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Tofu => "tofu",
            Self::Verified => "verified",
        }
    }
}

/// What the message says about its link to a device (the verification
/// level matrix-sdk-crypto computed when the Megolm key was received).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    /// Key received by Olm from a device signed by its owner (the identity
    /// may or may not have been verified at the time).
    Authentic,
    /// The device was not signed by its owner.
    UnsignedDevice,
    /// The owner's identity was verified once and changed since.
    VerificationViolation,
    /// The device was unknown when the message was decrypted.
    MissingDevice,
    /// The key was imported, forwarded or restored from a backup.
    InsecureSource,
    /// The sender of the event is not the owner of the device.
    MismatchedSender,
}

/// Everything R3 looks at, gathered by the device client.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Evidence {
    /// The event was end-to-end encrypted (Megolm).
    pub encrypted: bool,
    /// `None` when the event could not be decrypted.
    pub link: Option<Link>,
    /// The key came in a key bundle forwarded by someone else (MSC4268).
    pub forwarded: bool,
    pub sender_device: Option<String>,
    /// Current state of the sending device.
    pub device_known: bool,
    pub device_signed_by_owner: bool,
    /// Signed by an owner identity Stroma verified (`is_cross_signing_trusted`).
    pub device_trusted: bool,
    /// Current master key of the sender (base64), if they have one.
    pub master_key: Option<String>,
    /// Stroma verified the current master key (signed it with its own
    /// user-signing key, after emojis or a vouch).
    pub identity_verified: bool,
    /// The identity was verified once and is not any more (reset).
    pub verification_violation: bool,
}

/// Why a request is refused: a stable code and a sentence for people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub code: String,
    pub reason: String,
}

/// The decision of R3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The request may go on, as this device and identity.
    Accept {
        device: String,
        identity: IdentityTrust,
        master_key: String,
        /// `tofu`: the key is seen for the first time and must be pinned.
        pin: bool,
    },
    Refuse(Refusal),
}

fn refuse(code: &str, reason: &str) -> Verdict {
    Verdict::Refuse(Refusal {
        code: code.to_owned(),
        reason: reason.to_owned(),
    })
}

const UNSIGNED: &str = "this device is not verified by you (not signed by your identity): verify it from another of your sessions; if you just did, send the request again";
const CHANGED: &str = "your identity changed since Stroma verified it: verify Stroma again (emojis, on the Stroma verification page)";

/// Rule R3. `pinned`: the master key Stroma pinned for this person in `tofu`
/// mode (in `verified` mode only a verification counts).
pub fn decide(mode: IdentityMode, ev: &Evidence, pinned: Option<&str>) -> Verdict {
    if !ev.encrypted {
        return refuse(
            "not_encrypted",
            "requests are only accepted end-to-end encrypted, in your command room with Stroma",
        );
    }
    let Some(link) = ev.link else {
        return refuse(
            "undecryptable",
            "Stroma could not decrypt this message: its key was not sent to Stroma's device",
        );
    };
    if ev.forwarded {
        return refuse(
            "key_forwarded",
            "the key of this message was forwarded by someone else: it does not prove which device sent it",
        );
    }
    match link {
        Link::Authentic => {}
        Link::InsecureSource => {
            return refuse(
                "key_imported",
                "the key of this message was imported, forwarded or restored, not received from your device: it does not prove which device sent it",
            );
        }
        Link::UnsignedDevice => return refuse("device_unsigned", UNSIGNED),
        Link::VerificationViolation => return refuse("identity_changed", CHANGED),
        Link::MissingDevice => {
            return refuse(
                "device_unknown",
                "Stroma did not know this device yet: send the request again",
            );
        }
        Link::MismatchedSender => {
            return refuse(
                "sender_mismatch",
                "the sender of this message is not the owner of the device that encrypted it",
            );
        }
    }
    let Some(device) = ev.sender_device.clone().filter(|_| ev.device_known) else {
        return refuse(
            "device_unknown",
            "Stroma does not know this device: send the request again",
        );
    };
    if ev.verification_violation {
        return refuse("identity_changed", CHANGED);
    }
    if !ev.device_signed_by_owner {
        return refuse("device_unsigned", UNSIGNED);
    }
    let Some(master_key) = ev.master_key.clone() else {
        return refuse(
            "no_identity",
            "you have no cross-signing identity: set up secure messaging (recovery) in your client",
        );
    };
    if ev.identity_verified && ev.device_trusted {
        return Verdict::Accept {
            device,
            identity: IdentityTrust::Verified,
            master_key,
            pin: false,
        };
    }
    match mode {
        IdentityMode::Verified => refuse(
            "identity_unverified",
            "Stroma has not verified your identity: verify Stroma (emojis, on the Stroma verification page), or ask a verified owner to vouch for you",
        ),
        IdentityMode::Tofu => match pinned {
            Some(p) if p != master_key => refuse(
                "identity_changed",
                "your identity changed since Stroma first saw it: verify Stroma (emojis), or ask a verified owner to vouch for you",
            ),
            other => Verdict::Accept {
                device,
                identity: IdentityTrust::Tofu,
                master_key,
                pin: other.is_none(),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Evidence {
        Evidence {
            encrypted: true,
            link: Some(Link::Authentic),
            forwarded: false,
            sender_device: Some("DEVICEA".into()),
            device_known: true,
            device_signed_by_owner: true,
            device_trusted: true,
            master_key: Some("mk1".into()),
            identity_verified: true,
            verification_violation: false,
        }
    }

    fn code(v: Verdict) -> String {
        match v {
            Verdict::Refuse(r) => r.code,
            Verdict::Accept { .. } => "accept".into(),
        }
    }

    fn unverified() -> Evidence {
        Evidence {
            identity_verified: false,
            device_trusted: false,
            ..good()
        }
    }

    #[test]
    fn verified_device_of_a_verified_identity_is_accepted() {
        for mode in [IdentityMode::Verified, IdentityMode::Tofu] {
            assert_eq!(
                decide(mode, &good(), None),
                Verdict::Accept {
                    device: "DEVICEA".into(),
                    identity: IdentityTrust::Verified,
                    master_key: "mk1".into(),
                    pin: false
                }
            );
        }
    }

    #[test]
    fn spike_cases_are_refused() {
        let m = IdentityMode::Verified;
        let with = |f: &dyn Fn(&mut Evidence)| {
            let mut e = good();
            f(&mut e);
            code(decide(m, &e, None))
        };
        // Case 2: a device the person did not sign, now or when the key came.
        assert_eq!(
            with(&|e| {
                e.device_signed_by_owner = false;
                e.device_trusted = false;
            }),
            "device_unsigned"
        );
        assert_eq!(
            with(&|e| e.link = Some(Link::UnsignedDevice)),
            "device_unsigned"
        );
        // Case 4: an imported or forwarded key, even from a good device.
        assert_eq!(
            with(&|e| e.link = Some(Link::InsecureSource)),
            "key_imported"
        );
        assert_eq!(with(&|e| e.forwarded = true), "key_forwarded");
        // Case 3a: identity reset after verification; the session still says
        // "authentic" (frozen state), the current state refuses.
        assert_eq!(
            with(&|e| {
                e.identity_verified = false;
                e.device_trusted = false;
                e.verification_violation = true;
                e.master_key = Some("mk2".into());
            }),
            "identity_changed"
        );
        assert_eq!(
            with(&|e| e.link = Some(Link::VerificationViolation)),
            "identity_changed"
        );
        // Case 1a / 2b: first contact, or emojis confirmed only through Matrix.
        assert_eq!(code(decide(m, &unverified(), None)), "identity_unverified");
        // Not encrypted, not decrypted, mismatched sender, unknown device, no identity.
        assert_eq!(with(&|e| e.encrypted = false), "not_encrypted");
        assert_eq!(with(&|e| e.link = None), "undecryptable");
        assert_eq!(
            with(&|e| e.link = Some(Link::MismatchedSender)),
            "sender_mismatch"
        );
        assert_eq!(
            with(&|e| e.link = Some(Link::MissingDevice)),
            "device_unknown"
        );
        assert_eq!(with(&|e| e.device_known = false), "device_unknown");
        assert_eq!(with(&|e| e.master_key = None), "no_identity");
    }

    #[test]
    fn tofu_pins_the_first_key_and_refuses_another() {
        let e = unverified();
        assert_eq!(
            decide(IdentityMode::Tofu, &e, None),
            Verdict::Accept {
                device: "DEVICEA".into(),
                identity: IdentityTrust::Tofu,
                master_key: "mk1".into(),
                pin: true
            }
        );
        assert!(matches!(
            decide(IdentityMode::Tofu, &e, Some("mk1")),
            Verdict::Accept { pin: false, .. }
        ));
        assert_eq!(
            code(decide(IdentityMode::Tofu, &e, Some("mk0"))),
            "identity_changed"
        );
        // Tofu never accepts an unsigned device, nor a key it did not receive.
        let mut u = unverified();
        u.device_signed_by_owner = false;
        assert_eq!(
            code(decide(IdentityMode::Tofu, &u, Some("mk1"))),
            "device_unsigned"
        );
        let mut i = unverified();
        i.link = Some(Link::InsecureSource);
        assert_eq!(
            code(decide(IdentityMode::Tofu, &i, Some("mk1"))),
            "key_imported"
        );
    }
}
