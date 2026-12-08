// SPDX-License-Identifier: Apache-2.0
// Stroma-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256(secret, "<t>." + body)> (docs/capabilities.md).

import { createHmac, timingSafeEqual } from "node:crypto";

/** How old a signature may be, in seconds. */
export const TOLERANCE_SECS = 300;

/** The `Stroma-Signature` header of `body` at `t` (unix seconds; default now). */
export function sign(secret: string | Uint8Array, body: string | Uint8Array, t = Math.floor(Date.now() / 1000)): string {
  const mac = createHmac("sha256", secret).update(`${t}.`).update(body).digest("hex");
  return `t=${t},v1=${mac}`;
}

/** `null` when `header` signs `body` with `secret` within the window, else why not. */
export function verify(
  secret: string | Uint8Array,
  header: string | null | undefined,
  body: string | Uint8Array,
  { tolerance = TOLERANCE_SECS, now = Math.floor(Date.now() / 1000) } = {},
): string | null {
  if (!header) return "no signature";
  const parts = new Map<string, string>();
  for (const p of header.split(",")) {
    const i = p.indexOf("=");
    if (i > 0) parts.set(p.slice(0, i).trim(), p.slice(i + 1).trim());
  }
  const t = Number(parts.get("t"));
  if (!Number.isInteger(t)) return "malformed signature";
  if (Math.abs(now - t) > tolerance) return "signature too old";
  const expected = Buffer.from(sign(secret, body, t).split("v1=")[1], "hex");
  const given = Buffer.from(parts.get("v1") ?? "", "hex");
  if (given.length !== expected.length || !timingSafeEqual(given, expected)) return "signature does not match";
  return null;
}
