// SPDX-License-Identifier: Apache-2.0
// Types of @matrix-stroma/widget-sdk (index.js).

export declare const CAPABILITIES: string[];

export interface OpenIDCredentials {
  access_token: string;
  matrix_server_name: string;
  expires_in?: number;
  token_type?: string;
  state?: string;
}

export declare class WidgetApi {
  constructor(opts: { widgetId: string; origin?: string; target?: unknown; source?: unknown });
  readonly widgetId: string;
  readonly ready: Promise<void>;
  start(): this;
  stop(): void;
  request(action: string, payload?: object): Promise<unknown>;
  getOpenIDCredentials(): Promise<OpenIDCredentials>;
  /** @deprecated use getOpenIDCredentials */
  getOpenId(): Promise<OpenIDCredentials>;
  navigate(uri: string): Promise<unknown>;
}

export interface WidgetParams {
  widgetId: string | null;
  parentUrl: string | null;
  user: string | null;
  room: string | null;
  node: string | null;
  capability: string | null;
  stromaApi: string | null;
}

export declare function widgetParams(search: string): WidgetParams;

export declare class StromaError extends Error {
  constructor(message: string, opts?: { code?: string; status?: number; body?: unknown });
  code?: string;
  status?: number;
  body?: unknown;
}

export interface Done {
  status: "done";
  call_id: string;
  node?: string | null;
  changes: unknown[];
  output: unknown;
}

export interface Held {
  status: "held";
  call_id: string;
  reason: string;
}

export interface Space {
  id: string;
  key: string;
  slug: string;
  name: string;
  kind: string;
  [field: string]: unknown;
}

export declare class Session {
  constructor(opts: { api: string; token: string; userId: string; fetch?: typeof fetch });
  readonly api: string;
  readonly userId: string;
  widget?: WidgetApi;
  request<T = unknown>(method: string, path: string, body?: unknown): Promise<T>;
  call(action: string, input: object): Promise<Done | Held>;
  preview(action: string, input: object): Promise<{ structure: unknown; impacts: unknown[]; gate?: unknown }>;
  node(ref: string): Promise<Space>;
  can(permission: string, node: string, user?: string): Promise<{ allowed: boolean; reason: string; path: string[] }>;
  actions(): Promise<Array<{ name: string; summary: string; input_schema: any }>>;
  requires(action: string): Promise<string | null>;
  capabilitiesAt(node: string): Promise<{ node: string; capabilities: any[] }>;
  where(capability: string): Promise<Array<{ node: string; id: string; name: string; kind: string; instance: string }>>;
  requestAccess(node: string, permission?: string, reason?: string): Promise<Done | Held>;
}

export declare function signIn(opts: { api: string; openid: OpenIDCredentials; user?: string | null; fetch?: typeof fetch }): Promise<Session>;

export declare function connect(opts: { api: string; params?: WidgetParams; readyMs?: number; fetch?: typeof fetch }): Promise<Session>;

export interface Access {
  state: "write" | "read" | "none";
  permission?: string;
  reason: string;
  node?: Space;
}

export declare function access(session: Session, opts: { node: string | null; permission?: string; action?: string }): Promise<Access>;
