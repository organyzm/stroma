// SPDX-License-Identifier: Apache-2.0
// @matrix-stroma/sdk: build on Stroma from TypeScript.
//  - sign in: signInWithPassword (local accounts, MAS), signInWithMatrix / signInWithOpenId (any homeserver),
//    signInWithDeviceCode (MAS device grant);
//  - Stroma: typed calls of /_stroma/v1 and of every action (spaces, roles, capabilities, accounts, approvals, calls);
//  - capability() + serve(): a capability in TypeScript, its manifest written for you, its calls checked and run once.

export * from "./client.ts";
export * from "./capability.ts";
export * from "./serve.ts";
export * from "./signature.ts";
export * from "./device.ts";
export { toTs, actionInputs, catalogModule } from "./schema-ts.ts";
export type { CatalogAction } from "./schema-ts.ts";
export { toToml } from "./toml.ts";
export type * from "./generated.ts";
export { API_PREFIX, API_VERSION, OPERATIONS } from "./generated.ts";
