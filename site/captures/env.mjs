// SPDX-License-Identifier: AGPL-3.0-or-later
// Where the bench is and the demo accounts' secrets (site/captures/accounts.sh writes them, never committed).
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

export function loadEnv() {
  const conf = Object.fromEntries(fs.readFileSync(path.join(ROOT, "bench/bench.conf"), "utf8").split("\n")
    .filter((l) => /^[A-Z_]+=/.test(l)).map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1)]));
  const domain = conf.STROMA_BENCH_DOMAIN;
  const secretsFile = process.env.STROMA_SITE_SECRETS || path.join(process.env.HOME, ".config/stroma-site/bench.json");
  return {
    root: ROOT, conf, domain,
    secrets: JSON.parse(fs.readFileSync(secretsFile, "utf8")),
    api: "https://stroma." + domain, homeserver: "https://matrix." + domain,
    element: "https://element." + domain, verify: "https://stroma." + domain + "/_stroma/verify",
    smtp: "smtp://" + conf.STROMA_BENCH_NAME + "-mailpit:1025",
    user: (u) => "@" + u + ":" + domain,
    state: process.env.STROMA_SITE_STATE || "/tmp/stroma-site-state.json",
  };
}
