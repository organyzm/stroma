// SPDX-License-Identifier: Apache-2.0
// A small TOML writer for manifests: scalars and arrays first, then tables with dotted headers; objects inside arrays
// as inline tables.

type V = string | number | boolean | null | undefined | V[] | { [k: string]: V };

const BARE = /^[A-Za-z0-9_-]+$/;

function key(k: string): string {
  return BARE.test(k) ? k : JSON.stringify(k);
}

function isTable(v: V): v is { [k: string]: V } {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function inline(v: V): string {
  if (typeof v === "string") return JSON.stringify(v);
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  if (Array.isArray(v)) return `[${v.filter((x) => x !== undefined && x !== null).map(inline).join(", ")}]`;
  if (isTable(v)) {
    const items = Object.entries(v).filter(([, x]) => x !== undefined && x !== null);
    return items.length ? `{ ${items.map(([k, x]) => `${key(k)} = ${inline(x)}`).join(", ")} }` : "{}";
  }
  return '""';
}

/** `value` (a table) as TOML; `comments`: lines written first. */
export function toToml(value: { [k: string]: V }, comments: string[] = []): string {
  const out: string[] = comments.map((c) => `# ${c}`);
  const table = (path: string[], t: { [k: string]: V }, header: boolean) => {
    const entries = Object.entries(t).filter(([, x]) => x !== undefined && x !== null);
    const plain = entries.filter(([, x]) => !isTable(x));
    const subs = entries.filter(([, x]) => isTable(x)) as Array<[string, { [k: string]: V }]>;
    if (header && (plain.length || !subs.length)) {
      if (out.length) out.push("");
      out.push(`[${path.map(key).join(".")}]`);
    }
    for (const [k, x] of plain) out.push(`${key(k)} = ${inline(x)}`);
    for (const [k, x] of subs) table([...path, k], x, true);
  };
  table([], value, false);
  return out.join("\n") + "\n";
}
