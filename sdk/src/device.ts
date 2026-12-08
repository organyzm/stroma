// SPDX-License-Identifier: Apache-2.0
// Requests from the person's own device: what the model keeps for devices (approvals, `device:` actions) cannot be
// done by an API session (rule R3: the homeserver could forge it). The request is a structured, end-to-end encrypted
// message in the person's command room with Stroma (docs/requests.md); the answer is Stroma's notice.
//
// The SDK does not hold Matrix keys itself: give it the Matrix client your app already runs (matrix-js-sdk with its
// crypto, cross-signed and with Stroma verified), through the small `MatrixRoomClient` below.

import { StromaError } from "@matrix-stroma/widget-sdk";
import type { CallDone, CallHeld } from "./generated.ts";

/** Sends a request from the person's device and resolves with Stroma's answer. */
export interface DeviceChannel {
  request(action: string, input: Record<string, unknown>): Promise<CallDone | CallHeld>;
}

/** What the channel needs of a Matrix client (matrix-js-sdk fits through `fromMatrixJs`). */
export interface MatrixRoomClient {
  /** Sends `content` as an `m.room.message` in `roomId`, encrypted by the client. */
  send(roomId: string, content: Record<string, unknown>): Promise<unknown>;
  /** Calls `handler` with every decrypted message of `roomId` from now on; returns a function that stops. */
  listen(roomId: string, handler: (ev: { sender: string; content: Record<string, any> }) => void): () => void;
}

/** The answer Stroma gives a structured request (`<ns>.response.v1`). */
export interface DeviceAnswer {
  request_id: string;
  status: string;
  code?: string;
  reason?: string;
  call_id?: string;
  node?: string;
  output?: unknown;
  replay?: boolean;
}

/**
 * A channel through the person's encrypted command room. `ns`: Stroma's event namespace (`GET /version` →
 * `event_ns`); `stroma`: the sender of its answers (its device's account, e.g. `@stroma_device:acme.example`).
 */
export function commandRoom(opts: {
  client: MatrixRoomClient; room: string; ns: string; stroma: string; timeoutMs?: number; newId?: () => string;
}): DeviceChannel {
  const newId = opts.newId ?? (() => crypto.randomUUID());
  return {
    request(action, input) {
      const id = newId();
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          stop();
          reject(new StromaError(`no answer from Stroma to ${action}`, { code: "timeout" }));
        }, opts.timeoutMs ?? 120_000);
        const stop = opts.client.listen(opts.room, (ev) => {
          const a = ev.content?.[`${opts.ns}.response.v1`] as DeviceAnswer | undefined;
          if (ev.sender !== opts.stroma || !a || a.request_id !== id) return;
          clearTimeout(timer);
          stop();
          if (a.status === "done") resolve({ status: "done", call_id: a.call_id ?? "", node: a.node ?? null, changes: [], output: a.output });
          else if (a.status === "held") resolve({ status: "held", call_id: a.call_id ?? "", reason: a.reason ?? "" });
          else reject(new StromaError(a.reason || a.status, { code: a.code || a.status, body: a }));
        });
        const text = `!${action} ${Object.entries(input).map(([k, v]) => `${k}=${JSON.stringify(v)}`).join(" ")}`.trim();
        opts.client
          .send(opts.room, { msgtype: "m.text", body: text, [`${opts.ns}.request.v1`]: { id, action, input } })
          .catch((e: unknown) => {
            clearTimeout(timer);
            stop();
            reject(e);
          });
      });
    },
  };
}

/** A `MatrixRoomClient` over a matrix-js-sdk `MatrixClient` (duck-typed: the SDK does not depend on it). */
export function fromMatrixJs(client: {
  sendMessage(roomId: string, content: any): Promise<unknown>;
  on(event: string, f: (...args: any[]) => void): unknown;
  off?(event: string, f: (...args: any[]) => void): unknown;
  removeListener?(event: string, f: (...args: any[]) => void): unknown;
}): MatrixRoomClient {
  return {
    send: (roomId, content) => client.sendMessage(roomId, content),
    listen(roomId, handler) {
      // A message arrives on the timeline, encrypted; it is decrypted later (Event.decrypted) or already is.
      const seen = new Set<string>();
      const f = (event: any, room?: any) => {
        const rid = event?.getRoomId?.() ?? room?.roomId;
        if (rid !== roomId || event?.getType?.() !== "m.room.message" || event?.isDecryptionFailure?.()) return;
        const id = event.getId?.() ?? "";
        if (id && seen.has(id)) return;
        seen.add(id);
        handler({ sender: event.getSender(), content: event.getContent() });
      };
      const events = ["Room.timeline", "Event.decrypted"];
      for (const e of events) client.on(e, f);
      return () => {
        for (const e of events) {
          if (client.off) client.off(e, f);
          else client.removeListener?.(e, f);
        }
      };
    },
  };
}
