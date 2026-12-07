// SPDX-License-Identifier: AGPL-3.0-or-later
// Minimal Matrix widget API (MSC2762) for the Tree widget: answer the client's capability request, ask for an
// OpenID token (the person's identity, checked by Stroma against their homeserver), and navigate to a room.

// No capability asked: the identity check needs none, and rooms open through matrix.to links (no extra prompt).
export const CAPABILITIES = [];

export class WidgetApi {
  /** @param {{widgetId: string, origin?: string, target?: any, source?: any}} opts */
  constructor({ widgetId, origin = "*", target = globalThis.parent, source = globalThis }) {
    this.widgetId = widgetId;
    this.origin = origin;
    this.target = target;
    this.source = source;
    this.pending = new Map();
    this.openidWaiters = new Map();
    this.counter = 0;
    this.ready = new Promise((resolve) => (this.markReady = resolve));
    this.onMessage = this.onMessage.bind(this);
  }

  start() {
    this.source.addEventListener("message", this.onMessage);
    return this;
  }

  stop() {
    this.source.removeEventListener("message", this.onMessage);
  }

  post(message) {
    this.target.postMessage(message, this.origin);
  }

  onMessage(event) {
    const data = event?.data;
    if (!data || typeof data !== "object" || data.widgetId !== this.widgetId) return;
    if (this.origin !== "*" && event.origin && event.origin !== this.origin) return;
    if (data.api === "fromWidget" && data.response !== undefined) {
      const resolve = this.pending.get(data.requestId);
      if (resolve) {
        this.pending.delete(data.requestId);
        resolve(data.response);
      }
      return;
    }
    if (data.api !== "toWidget" || data.response !== undefined) return;
    let response = {};
    switch (data.action) {
      case "capabilities":
        response = { capabilities: CAPABILITIES };
        break;
      case "notify_capabilities":
        this.markReady();
        break;
      case "openid_credentials": {
        const waiter = this.openidWaiters.get(data.data?.original_request_id);
        if (waiter) {
          this.openidWaiters.delete(data.data.original_request_id);
          waiter(data.data);
        }
        break;
      }
      default:
        break;
    }
    this.post({ ...data, response });
  }

  request(action, payload = {}) {
    const requestId = `stroma-${++this.counter}-${Date.now()}`;
    return new Promise((resolve) => {
      this.pending.set(requestId, resolve);
      this.post({ api: "fromWidget", widgetId: this.widgetId, requestId, action, data: payload });
    });
  }

  /** An OpenID token of the person using the client: {access_token, matrix_server_name, expires_in, token_type}. */
  async getOpenId() {
    const requestId = `stroma-${++this.counter}-${Date.now()}`;
    const later = new Promise((resolve) => this.openidWaiters.set(requestId, resolve));
    const first = await new Promise((resolve) => {
      this.pending.set(requestId, resolve);
      this.post({ api: "fromWidget", widgetId: this.widgetId, requestId, action: "get_openid", data: {} });
    });
    if (first?.error) throw new Error(`the client answered: ${first.error.message || "error"}`);
    const answer = first?.state === "request" ? await later : first;
    if (answer?.state !== "allowed" || !answer.access_token) throw new Error("identity check refused in the client");
    return answer;
  }

  navigate(uri) {
    return this.request("org.matrix.msc2931.navigate", { uri });
  }
}
