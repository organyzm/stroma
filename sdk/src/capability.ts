// SPDX-License-Identifier: Apache-2.0
// capability(): a capability defined in TypeScript, from which the SDK writes its manifest (capability.toml, the file
// Stroma's configuration names) and serves its actions (serve.ts).

import type { Stroma } from "./client.ts";
import { toToml } from "./toml.ts";

/** Short input types of a manifest; `?` makes a field optional. */
export type ShortType = "string" | "integer" | "number" | "boolean" | "object" | "array" | "email";
export type ShortSpec = ShortType | `${ShortType}?`;
/** A JSON Schema for the input (`type: "object"`, `properties`, `required`). */
export interface InputSchema {
  type: "object";
  properties: Record<string, unknown>;
  required?: string[];
  additionalProperties?: boolean;
  [k: string]: unknown;
}
export type InputDecl = Record<string, ShortSpec> | InputSchema;

type TypeOf<S> = S extends "string" | "email" ? string
  : S extends "integer" | "number" ? number
  : S extends "boolean" ? boolean
  : S extends "object" ? Record<string, unknown>
  : S extends "array" ? unknown[]
  : unknown;
type Base<S> = S extends `${infer B}?` ? B : S;

/** The input a capability's action receives: its fields, plus `node` (the space) and `instance`. */
export type ActionInput<D> = D extends InputSchema
  ? Record<string, unknown> & { node: string; instance?: string }
  : D extends Record<string, ShortSpec>
    ? { [K in keyof D as D[K] extends `${string}?` ? never : K]: TypeOf<D[K]> } & {
        [K in keyof D as D[K] extends `${string}?` ? K : never]?: TypeOf<Base<D[K]>>;
      } & { node: string; instance?: string }
    : { node: string; instance?: string };

/** Who must approve before a call runs (`by`: a permission, or `self`). */
export interface ApprovalDecl {
  by: string;
  when?: "always" | "agent";
  flow?: string;
  params?: Record<string, string>;
}

/** What a call of Stroma carries (the body of `POST <url>/actions/<action>`). */
export interface CallBody {
  v: number;
  call_id: string;
  action: string;
  capability: string;
  instance: string;
  node: { id: string; key: string; name: string; kind: string };
  actor: { user: string; kind: "person" | "agent" };
  input: Record<string, unknown>;
  settings: Record<string, unknown> | null;
  account: Record<string, string> | null;
  api: { url: string; token: string; expires_in: number; calls: string[] } | null;
  at_ms: number;
}

/** What an action's `run` gets. */
export interface CallContext<I> {
  input: I;
  /** The account Stroma sends with this call (the space's, or the person's own): its secrets. */
  account: Record<string, string> | null;
  settings: Record<string, unknown>;
  actor: CallBody["actor"];
  node: CallBody["node"];
  callId: string;
  instance: string;
  /** A client bound to the call's bounded token: the person, only the manifest's `calls`, a few minutes. */
  api: Stroma | null;
  call: CallBody;
}

export interface ActionDef<D = InputDecl | undefined> {
  summary?: string;
  /** Its name for people, in Stroma's messages and widgets: `Send an e-mail`. */
  label?: string;
  /** What Stroma says once it is done, `{field}` told in words: `An e-mail went to {to}.` */
  done?: string;
  /** The permission asked on the space the call names (default in Stroma: `contribute`). */
  requires?: string;
  approval?: ApprovalDecl;
  /** Offered only in spaces of these kinds. */
  kinds?: string[];
  /** `false` for an action that only reads. */
  mutates?: boolean;
  version?: number;
  input?: D;
  run(ctx: CallContext<ActionInput<D>>): unknown | Promise<unknown>;
}

/** A change of the graph Stroma relays (`subscribe`), at least once. */
export interface ChangeEvent {
  v: number;
  capability: string;
  seq: number;
  change: Record<string, any>;
}

export interface CapabilityDef<A extends Record<string, ActionDef<any>> = Record<string, ActionDef<any>>> {
  /** Prefix of its actions (`mail` → `mail.send`): a lowercase letter, then letters, digits or `_`. */
  name: string;
  summary?: string;
  version?: number;
  /** `none`, `space` (set on a space, inherited below) or `user` (each person's own). */
  account?: "none" | "space" | "user";
  /** The account's fields, with a description: write-only, sent at call time, never readable back. */
  secrets?: Record<string, string>;
  reads?: Array<"messages">;
  /** Changes of the graph relayed to `onEvent`. */
  subscribe?: string[];
  /** Actions it may call back through `ctx.api`, for the person. */
  calls?: string[];
  oauth?: { scopes: string[] };
  /** Its screen in the rooms where it is enabled; `dir`: the files `serve()` publishes at `url`'s directory. */
  widget?: { url: string; name?: string; dir?: string };
  actions: A;
  onEvent?(event: ChangeEvent): void | Promise<void>;
}

export interface Capability<A extends Record<string, ActionDef<any>> = Record<string, ActionDef<any>>> extends CapabilityDef<A> {
  readonly kind: "stroma.capability";
}

const NAME = /^[a-z][a-z0-9_]{0,39}$/;
const ACTION = /^[a-zA-Z][a-zA-Z0-9_]{0,63}$/;
const SHORT = /^(string|integer|number|boolean|object|array|email)\??$/;

/**
 * Defines a capability. Its manifest comes from `manifest()` (or `stroma-sdk manifest`); `serve()` answers Stroma's
 * signed calls with each action's `run`.
 */
export function capability<const I extends Record<string, unknown>>(
  def: Omit<CapabilityDef, "actions"> & { actions: { [K in keyof I]: ActionDef<I[K]> } },
): Capability<{ [K in keyof I]: ActionDef<I[K]> }> {
  if (!NAME.test(def.name)) throw new Error(`capability name ${JSON.stringify(def.name)}: a lowercase letter, then [a-z0-9_]`);
  for (const [a, spec] of Object.entries<ActionDef<unknown>>(def.actions)) {
    if (!ACTION.test(a)) throw new Error(`action ${def.name}.${a}: letters, digits and _ only`);
    const input = spec.input as Record<string, unknown> | undefined;
    if (input && input.type !== "object") {
      for (const [field, t] of Object.entries(input)) {
        if (typeof t !== "string" || !SHORT.test(t)) {
          throw new Error(`${def.name}.${a} input.${field}: string, integer, number, boolean, object, array or email (? = optional), or a JSON Schema`);
        }
      }
    }
  }
  return Object.freeze({ ...def, kind: "stroma.capability" as const });
}

/** The manifest (`capability.toml`) of a capability: the file Stroma's configuration names. */
export function manifest(cap: CapabilityDef): string {
  const actions: Record<string, any> = {};
  for (const [name, a] of Object.entries(cap.actions)) {
    actions[name] = {
      summary: a.summary,
      label: a.label,
      done: a.done,
      requires: a.requires,
      approval: a.approval && { by: a.approval.by, when: a.approval.when, flow: a.approval.flow, params: a.approval.params },
      kinds: a.kinds,
      mutates: a.mutates === false ? false : undefined,
      version: a.version,
      input: a.input && Object.keys(a.input).length ? a.input : undefined,
    };
  }
  return toToml(
    {
      name: cap.name,
      version: cap.version,
      summary: cap.summary,
      account: cap.account,
      reads: cap.reads?.length ? cap.reads : undefined,
      subscribe: cap.subscribe?.length ? cap.subscribe : undefined,
      calls: cap.calls?.length ? cap.calls : undefined,
      widget: cap.widget && { url: cap.widget.url, name: cap.widget.name },
      secrets: cap.secrets && Object.keys(cap.secrets).length ? cap.secrets : undefined,
      oauth: cap.oauth && { scopes: cap.oauth.scopes },
      actions,
    } as any,
    [
      "SPDX-License-Identifier: Apache-2.0",
      `Manifest of the capability ${cap.name}, written by @matrix-stroma/sdk from its definition: do not edit, regenerate it`,
      "(stroma-sdk manifest <module>). Stroma reads this file; the service answers POST <url>/actions/<action>, signed.",
    ],
  );
}
