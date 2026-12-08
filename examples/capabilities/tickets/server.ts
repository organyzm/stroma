// SPDX-License-Identifier: Apache-2.0
// The tickets capability over HTTP. Environment: PORT (8090), STROMA_SIGNING_SECRET or STROMA_SIGNING_SECRET_FILE
// (the secret shared with Stroma), STATE_DIR (keeps the answers of done calls: a replay answers the first result).
//   node server.ts            (Node 22.18 or later runs TypeScript as it is)
import { serve } from "@matrix-stroma/sdk";
import tickets from "./capability.ts";

const srv = await serve(tickets);
console.error(`tickets listening on :${srv.port}`);
