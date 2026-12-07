// SPDX-License-Identifier: AGPL-3.0-or-later
// Pure helpers of the Tree widget (tested with node --test): kinds, drop rules, change descriptions.

/** Kinds allowed under a node of kind `parentKind` (all kinds for "*"); roots when parentKind is null. */
export function allowedKinds(kindSet, parentKind) {
  const kinds = kindSet?.kinds ?? {};
  if (parentKind == null) return Object.keys(kinds).filter((k) => kinds[k].root);
  const children = kinds[parentKind]?.children ?? [];
  return children.includes("*") ? Object.keys(kinds) : children.filter((k) => k in kinds);
}

/** Label of a kind. */
export function kindLabel(kindSet, kind) {
  return kindSet?.kinds?.[kind]?.label ?? kind;
}

/** Whether a node of this kind can get a room (hydrate is not "never"). */
export function canOpen(kindSet, kind) {
  const def = kindSet?.kinds?.[kind];
  return !!def && def.hydrate !== "never";
}

/** Keys of the rows shown below the row at `index` (its subtree in the flat, depth-first list). */
export function subtreeKeys(rows, index) {
  const out = new Set();
  const depth = rows[index].depth;
  for (let i = index + 1; i < rows.length && rows[i].depth > depth; i++) out.add(rows[i].key);
  return out;
}

/**
 * Whether the row at `from` may be dropped on the row at `to`: not on itself, not under its own subtree,
 * not on its current parent, and only where its kind is allowed. The server checks again (cycles, locks).
 */
export function canDrop(rows, from, to, kindSet) {
  if (from === to || from < 0 || to < 0) return false;
  const a = rows[from];
  const b = rows[to];
  if (subtreeKeys(rows, from).has(b.key)) return false;
  if (a.parent && a.parent === b.id) return false;
  return allowedKinds(kindSet, b.kind).includes(a.kind);
}

/** One sentence per change of a preview. */
export function describeChange(change, names) {
  const n = (k) => (k == null ? "the top level" : names.get(k) ?? k);
  switch (change.type) {
    case "node.moved": {
      const more = change.subtree ? ` with ${change.subtree} space(s) below` : "";
      return `${n(change.key)} moves from ${n(change.from)} to ${n(change.to)}${more}; rooms keep their IDs`;
    }
    case "node.created":
      return `${change.node.name} is created`;
    case "node.archived":
      return `${n(change.key)} is archived${change.subtree.length ? ` with ${change.subtree.length} below` : ""}`;
    case "node.restored":
      return `${n(change.key)} is restored`;
    case "node.kind_changed":
      return `${n(change.key)} becomes a ${change.to}`;
    case "node.hydration_requested":
      return `${n(change.key)} gets a room`;
    case "node.parent_added":
      return `${n(change.key)} is also shown under ${n(change.parent)}`;
    case "node.parent_removed":
      return `${n(change.key)} leaves ${n(change.parent)}`;
    case "node.renamed":
      return `${change.old_name} is renamed ${change.name}`;
    default:
      return change.type;
  }
}

/** Query parameters of the widget URL. */
export function widgetParams(search) {
  const q = new URLSearchParams(search);
  const node = q.get("node") || null;
  return {
    node: node && !node.startsWith("$") ? node : null,
    widgetId: q.get("widgetId"),
    parentUrl: q.get("parentUrl"),
    userId: q.get("user"),
  };
}
