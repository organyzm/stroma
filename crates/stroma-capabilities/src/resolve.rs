// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which installation of a capability holds for a node: the nearest row on the
//! node or above decides, per instance (a lower row may disable what a higher
//! one enabled). A call naming no instance takes `default` when a row of it
//! holds there (enabled or disabled: a disabled default is not replaced by
//! another instance), else the only instance enabled there.

use std::collections::BTreeMap;

use crate::DEFAULT_INSTANCE;
use crate::store::Install;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("{capability} is not enabled on this space or above (capability.enable)")]
    NotEnabled { capability: String },
    #[error("{capability} instance {instance} is not enabled on this space or above")]
    InstanceNotEnabled {
        capability: String,
        instance: String,
    },
    #[error(
        "several instances of {capability} are enabled here ({instances}): name one (instance=…)"
    )]
    Ambiguous {
        capability: String,
        instances: String,
    },
}

/// The effective installation of each instance: `installs` are the rows of
/// one capability on the node and above, nearest first.
pub fn effective<'a>(installs: &'a [Install], capability: &str) -> BTreeMap<&'a str, &'a Install> {
    let mut out: BTreeMap<&str, &Install> = BTreeMap::new();
    for i in installs.iter().filter(|i| i.capability == capability) {
        out.entry(i.instance.as_str()).or_insert(i);
    }
    out
}

/// The installation a call uses.
pub fn choose<'a>(
    installs: &'a [Install],
    capability: &str,
    instance: Option<&str>,
) -> Result<&'a Install, ResolveError> {
    let eff = effective(installs, capability);
    match instance {
        Some(name) => eff.get(name).filter(|i| i.enabled).copied().ok_or_else(|| {
            ResolveError::InstanceNotEnabled {
                capability: capability.to_owned(),
                instance: name.to_owned(),
            }
        }),
        None => {
            if let Some(i) = eff.get(DEFAULT_INSTANCE) {
                return if i.enabled {
                    Ok(i)
                } else {
                    Err(ResolveError::NotEnabled {
                        capability: capability.to_owned(),
                    })
                };
            }
            let on: Vec<&&Install> = eff.values().filter(|i| i.enabled).collect();
            match on.as_slice() {
                [] => Err(ResolveError::NotEnabled {
                    capability: capability.to_owned(),
                }),
                [one] => Ok(one),
                many => Err(ResolveError::Ambiguous {
                    capability: capability.to_owned(),
                    instances: many
                        .iter()
                        .map(|i| i.instance.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use stroma_graph::NodeKey;

    fn row(node: &str, instance: &str, enabled: bool) -> Install {
        Install {
            node: NodeKey::parse(node).unwrap(),
            capability: "mail".into(),
            instance: instance.into(),
            enabled,
            settings: json!({}),
            by: None,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn the_nearest_row_decides() {
        // nearest first: a disable on the task wins over the enable on the client.
        let rows = vec![
            row("t4sk22", "default", false),
            row("k3x9a2", "default", true),
        ];
        assert_eq!(
            choose(&rows, "mail", None),
            Err(ResolveError::NotEnabled {
                capability: "mail".into()
            })
        );
        let rows = vec![row("k3x9a2", "default", true)];
        assert_eq!(choose(&rows, "mail", None).unwrap().node.as_str(), "k3x9a2");
        assert!(choose(&[], "mail", None).is_err());
    }

    #[test]
    fn instances() {
        let rows = vec![row("p7d2q0", "support", true), row("k3x9a2", "sales", true)];
        assert!(matches!(
            choose(&rows, "mail", None),
            Err(ResolveError::Ambiguous { .. })
        ));
        assert_eq!(
            choose(&rows, "mail", Some("sales")).unwrap().instance,
            "sales"
        );
        assert!(choose(&rows, "mail", Some("other")).is_err());
        let rows = vec![
            row("p7d2q0", "support", true),
            row("k3x9a2", "default", true),
        ];
        assert_eq!(choose(&rows, "mail", None).unwrap().instance, "default");
        assert_eq!(
            choose(&rows, "mail", Some("support"))
                .unwrap()
                .node
                .as_str(),
            "p7d2q0"
        );
        let rows = vec![row("p7d2q0", "support", true)];
        assert_eq!(choose(&rows, "mail", None).unwrap().instance, "support");
        // A default disabled below is not replaced by another instance.
        let rows = vec![
            row("t4sk22", "default", false),
            row("p7d2q0", "support", true),
            row("k3x9a2", "default", true),
        ];
        assert!(choose(&rows, "mail", None).is_err());
        assert_eq!(
            choose(&rows, "mail", Some("support")).unwrap().instance,
            "support"
        );
    }
}
