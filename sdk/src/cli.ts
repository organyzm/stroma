#!/usr/bin/env node
// SPDX-License-Identifier: Apache-2.0
// stroma-sdk manifest <module> [--out <dir>]   writes capability.toml of each capability the module exports
// stroma-sdk types --api <url> [--homeserver <url>] [--out <file>]
//                                              the inputs of every action of a running Stroma (capabilities included),
//                                              as a module augmenting @matrix-stroma/sdk; signs in with STROMA_MATRIX_TOKEN
//                                              (a Matrix access token) or uses STROMA_SESSION (a Stroma session token)

import { mkdirSync, realpathSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { manifest } from "./capability.ts";
import type { Capability } from "./capability.ts";
import { Stroma, signInWithMatrix } from "./client.ts";
import { catalogModule } from "./schema-ts.ts";

const USAGE = `usage: stroma-sdk manifest <module> [--out <dir>]
       stroma-sdk types --api <url> [--homeserver <url>] [--out <file>]
         (STROMA_MATRIX_TOKEN with --homeserver, or STROMA_SESSION)`;

function opt(args: string[], name: string): string | undefined {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : undefined;
}

function isCapability(x: unknown): x is Capability {
  return typeof x === "object" && x !== null && (x as Capability).kind === "stroma.capability";
}

export async function main(args: string[]): Promise<number> {
  const [cmd, target] = args;
  if (cmd === "manifest" && target) {
    const mod = await import(pathToFileURL(resolve(target)).href);
    const found: Capability[] = [];
    for (const v of Object.values(mod)) {
      for (const c of Array.isArray(v) ? v : [v]) if (isCapability(c) && !found.includes(c)) found.push(c);
    }
    if (!found.length) {
      console.error(`${target}: no capability exported (capability({...}))`);
      return 1;
    }
    const out = opt(args, "--out");
    for (const c of found) {
      const text = manifest(c);
      if (out) {
        mkdirSync(out, { recursive: true });
        const file = join(out, found.length === 1 ? "capability.toml" : `${c.name}.toml`);
        writeFileSync(file, text);
        console.error(`wrote ${file}`);
      } else {
        process.stdout.write(text);
      }
    }
    return 0;
  }
  if (cmd === "types") {
    const api = opt(args, "--api");
    if (!api) {
      console.error(USAGE);
      return 2;
    }
    const hs = opt(args, "--homeserver");
    let s: Stroma;
    if (hs && process.env.STROMA_MATRIX_TOKEN) {
      s = await signInWithMatrix({ api, homeserver: hs, accessToken: process.env.STROMA_MATRIX_TOKEN });
    } else if (process.env.STROMA_SESSION) {
      s = new Stroma({ api, token: process.env.STROMA_SESSION, userId: "" });
    } else {
      console.error(USAGE);
      return 2;
    }
    const text = catalogModule(await s.actions(), api);
    const out = opt(args, "--out");
    if (out) writeFileSync(out, text);
    else process.stdout.write(text);
    return 0;
  }
  console.error(USAGE);
  return 2;
}

/** Whether this module is the program Node runs, also through a symbolic link (`node_modules/.bin/stroma-sdk`, or a
 * dependency installed from a path, as npm links them). */
export function isMain(argv1: string | undefined, moduleUrl: string = import.meta.url): boolean {
  if (!argv1) return false;
  const real = (p: string) => {
    try { return realpathSync(p); } catch { return resolve(p); }
  };
  return real(argv1) === real(fileURLToPath(moduleUrl));
}

if (isMain(process.argv[1])) {
  main(process.argv.slice(2)).then((code) => process.exit(code), (e) => {
    console.error(`stroma-sdk: ${e?.message ?? e}`);
    process.exit(1);
  });
}
