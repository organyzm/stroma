// SPDX-License-Identifier: AGPL-3.0-or-later
// The Acme Studio organisation of the README's Quickstart, built on the Stroma test bench with @matrix-stroma/sdk, as
// Lea (owner). Kinds are the bench model's (organization, folder, project, deliverable, task): the bench runs one
// model for every series (bench/config/model.yaml), which has no "client" kind: Dupont Bakery is a project there. A
// folder (Clients) has no room of its own in that model (hydrate: never): in Element its children hang under the
// nearest space, Acme Studio; the Tree widget and !tree show it.
import { signInWithPassword } from "@matrix-stroma/sdk";

export async function signIn(env, user) {
  return signInWithPassword({ api: env.api, homeserver: env.homeserver, user, password: env.secrets[user],
                              deviceName: "site captures (setup)" });
}

/** Builds the tree, the roles and the capabilities; returns the stable IDs. */
export async function buildAcme(env) {
  const lea = await signIn(env, "lea");
  try {
    const acme = await lea.spaces.create({ name: "Acme Studio", kind: "organization" });
    await lea.spaces.setVisibility(acme, "internal");
    const clients = await lea.spaces.create({ name: "Clients", kind: "folder", parent: acme.id });
    const bakery = await lea.spaces.create({ name: "Dupont Bakery", kind: "project", parent: clients.id });
    const redesign = await lea.spaces.create({ name: "Website redesign", kind: "project", parent: bakery.id });
    const homepage = await lea.spaces.create({ name: "Homepage", kind: "deliverable", parent: redesign.id });
    const copy = await lea.spaces.create({ name: "Write copy", kind: "task", parent: homepage.id });
    const shop = await lea.spaces.create({ name: "Online shop", kind: "project", parent: bakery.id });
    for (const n of [homepage, copy]) await lea.call("space.hydrate", { node: n.id });
    await lea.roles.grant(redesign, env.user("tom"), "member");
    await lea.roles.grant(homepage, env.user("dupont"), "guest");
    await lea.capabilities.enable(acme, "mail", { settings: { from: "studio@" + env.domain },
                                                  account: { smtp_url: env.smtp } });
    await lea.capabilities.enable(bakery, "tickets");
    const ids = { acme, clients, bakery, redesign, homepage, copy, shop };
    return Object.fromEntries(Object.entries(ids).map(([k, v]) => [k, v.id]));
  } finally {
    await lea.close();
  }
}
