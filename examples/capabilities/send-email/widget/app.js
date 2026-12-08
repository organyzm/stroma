// SPDX-License-Identifier: Apache-2.0
// The widget of send-email: send an e-mail from a space's mailbox, inside Element. It never does more than the
// person: it signs in with their OpenID token (the widget SDK, served by Stroma) and calls Stroma's API, which checks
// every call again (the model, the capability enabled here, the approval of the manifest). The mailbox's account is
// set through the API (account.set), never in a Matrix message.
//   write: the form is active          read: read-only, with "Request access"          none: nothing of the space
const $ = (id) => document.getElementById(id);
const API = document.querySelector('meta[name="stroma-api"]').content.replace(/\/$/, "");
const CAPABILITY = "mail";
const ACTION = "mail.send";

function status(text, error = false) {
  $("status").textContent = text;
  $("status").classList.toggle("error", error);
}

function show(state, extra = {}) {
  document.body.dataset.state = state;
  for (const [k, v] of Object.entries(extra)) document.body.dataset[k] = v;
}

function banner(text, withRequest) {
  $("banner-text").textContent = text;
  $("banner").hidden = false;
  $("request").hidden = !withRequest;
}

function setFormEnabled(on) {
  for (const el of $("send").querySelectorAll("input, textarea, select, button")) el.disabled = !on;
}

async function load(sdk, session, node) {
  const right = await sdk.access(session, { node, action: ACTION });
  $("place").textContent = right.node?.name ?? "";
  if (right.state === "none") {
    $("send").hidden = true;
    $("account").hidden = true;
    banner("You do not have access to this space.", false);
    show("none");
    return;
  }
  const at = await session.capabilitiesAt(node);
  const here = (at.capabilities ?? []).filter((c) => c.capability === CAPABILITY && c.enabled);
  const select = $("instance");
  select.replaceChildren(...here.map((c) => new Option(`${c.instance}${c.settings?.from ? ` — ${c.settings.from}` : ""}`, c.instance)));
  select.hidden = $("instance-label").hidden = here.length < 2;
  $("from").textContent = here[0]?.settings?.from ? `From ${here[0].settings.from}` : "";
  $("send").hidden = false;
  if (!here.length) {
    setFormEnabled(false);
    banner("E-mail is not enabled on this space.", false);
    show("off");
    return;
  }
  if (right.state === "write") {
    setFormEnabled(true);
    $("banner").hidden = true;
  } else {
    setFormEnabled(false);
    banner(`You can see this space but not send from it (${right.reason || `${right.permission} needed`}).`, true);
  }
  // Owners set the mailbox here, through the API (write-only).
  const manage = await session.can("manage", right.node.key).catch(() => ({ allowed: false }));
  $("account").hidden = !manage.allowed;
  const acc = here[0]?.account;
  const where = acc && (acc.set_on === right.node.key ? "on this space" : `above this space (${acc.set_on})`);
  $("account-now").textContent = acc ? `Set ${where}: ${acc.fields.join(", ")}.` : "No mailbox set yet.";
  show(right.state, { permission: right.permission ?? "", manage: String(!!manage.allowed) });
}

async function main() {
  const sdk = await import(`${API}/widgets/sdk/index.js`);
  const params = sdk.widgetParams(location.search);
  if (params.stromaApi && params.stromaApi.replace(/\/$/, "") !== API) {
    throw new Error("this widget is configured for another Stroma");
  }
  status("Signing in…");
  const session = await sdk.connect({ api: API, params });
  $("who").textContent = session.userId;
  document.body.dataset.user = session.userId;
  let node = params.node;
  if (!node) {
    // A command room (direct message with Stroma): pick a space where e-mail is enabled.
    const spaces = await session.where(CAPABILITY);
    $("space").replaceChildren(...spaces.map((s) => new Option(s.name, s.node)));
    $("pick").hidden = false;
    if (!spaces.length) {
      banner("E-mail is enabled on no space you see.", false);
      show("none");
      status("");
      return;
    }
    node = spaces[0].node;
    $("space").addEventListener("change", () => load(sdk, session, $("space").value).catch((e) => status(e.message, true)));
  }
  const current = () => (params.node ? node : $("space").value);

  $("send").addEventListener("submit", async (e) => {
    e.preventDefault();
    const input = { node: current(), to: $("to").value, subject: $("subject").value };
    if ($("text").value) input.text = $("text").value;
    if (!$("instance").hidden && $("instance").value) input.instance = $("instance").value;
    $("submit").disabled = true;
    try {
      status("Sending…");
      const out = await session.call(ACTION, input);
      if (out.status === "held") {
        status(`Waiting: ${out.reason}`);
        show(document.body.dataset.state, { last: "held", call: out.call_id });
      } else {
        status(`Sent to ${input.to}.`);
        show(document.body.dataset.state, { last: "done", call: out.call_id });
      }
      $("subject").value = "";
      $("text").value = "";
    } catch (err) {
      status(err.message, true);
      show(document.body.dataset.state, { last: err.code ?? "error" });
    } finally {
      $("submit").disabled = false;
    }
  });

  $("request").addEventListener("click", async () => {
    $("request").disabled = true;
    try {
      const out = await session.requestAccess(current(), document.body.dataset.permission || undefined, "from the E-mail widget");
      const asked = out.output?.asked ?? [];
      status(asked.length ? `Asked: ${asked.join(", ")}.` : "Nobody can give roles there yet.");
      show(document.body.dataset.state, { last: "asked", asked: asked.join(",") });
    } catch (err) {
      status(err.message, true);
      $("request").disabled = false;
    }
  });

  $("account").addEventListener("submit", async (e) => {
    e.preventDefault();
    const smtp = $("smtp").value;
    $("smtp").value = "";
    try {
      const out = await session.call("account.set", { node: current(), capability: CAPABILITY, account: { smtp_url: smtp } });
      status(`Mailbox set (${(out.output?.account_fields ?? []).join(", ")}).`);
      show(document.body.dataset.state, { last: "account_set" });
      await load(sdk, session, current());
    } catch (err) {
      status(err.message, true);
      show(document.body.dataset.state, { last: err.code ?? "error" });
    }
  });

  await load(sdk, session, node);
  status("");
}

main().catch((e) => {
  show("error", { code: e.code ?? "" });
  status(e.message, true);
});
