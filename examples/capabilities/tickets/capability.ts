// SPDX-License-Identifier: Apache-2.0
// tickets: a Stroma capability written with @matrix-stroma/sdk. "Open a ticket" creates a task space under the space it is
// asked in, through Stroma's API, as the person who asked (the call's bounded token): Stroma checks that call again.
import { capability, fail } from "@matrix-stroma/sdk";

let opened = 0;
const archived: string[] = [];

export default capability({
  name: "tickets",
  summary: "Open tickets: each one a task space under the space it is asked in, created as the person who asks.",
  // The actions it may call back through the API, for the person (ctx.api).
  calls: ["space.create"],
  // Changes of the graph Stroma relays to onEvent, signed.
  subscribe: ["node.archived"],
  actions: {
    open: {
      summary: "Open a ticket: a task under this space, created as you.",
      requires: "contribute",
      input: { title: "string", body: "string?" },
      async run({ input, node, api, actor }) {
        if (!api) fail('Stroma sent no API token: the manifest needs calls = ["space.create"]');
        const r = await api.call("space.create", { name: input.title, kind: "task", parent: node.id });
        if (r.status !== "done") fail(`the ticket is ${r.status}: ${r.reason}`);
        opened += 1;
        return { ticket: r.node, title: input.title, opened_by: actor.user, in: node.id };
      },
    },
    stats: {
      summary: "How many tickets this service opened since it started, and the archives it was told about.",
      requires: "view",
      mutates: false,
      run: () => ({ opened, archived: archived.length, last_archived: archived.at(-1) ?? null }),
    },
  },
  onEvent(e) {
    const ev = e.change?.event;
    if (ev?.type === "node.archived") archived.push(String(ev.key ?? ev.node ?? e.seq));
  },
});
