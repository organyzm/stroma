// SPDX-License-Identifier: AGPL-3.0-or-later
//! The form of an action, as a thread of the command center (stroma-16).
//!
//! A command that misses required fields (`!create`, `!create project`) is not
//! answered "usage: …": Stroma opens a thread on it and asks what is missing,
//! **one question per message**, in the order of the action's schema:
//!
//! - a choice (`enum`, a boolean) is a **poll** (MSC3381, encrypted like every
//!   message of the room), and may also be written;
//! - a space is written by its name or its id;
//! - a **secret** (`writeOnly`) is never asked in a message: Stroma sends a
//!   one-time link to a page of its own ([`crate::secret`]);
//! - a **package** (`upload` of `action.create` / `action.update`) is a zip, or
//!   files sent one by one then `done`;
//! - then a **recap**, confirmed by a reply (`yes`, `oui`…) or the poll.
//!
//! Every answer is a message of the person's device, checked by rule R3 like
//! a request (the processor does it before handing it here); the confirmation
//! is the request that runs, through the single write path. `cancel` (or
//! `annuler`) drops the form; a form unanswered for [`FORM_TTL_MS`] is
//! forgotten. Forms live in memory: a restart of the daemon drops those in
//! progress (the person starts again).
//!
//! The thread is the reference form (Element X and every client); the generic
//! widget (`widgets/action/`) is the same form on a page, for Element Web.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Map, Value, json};
use stroma_actions::ActionDescriptor;
use stroma_graph::UserId;
use stroma_matrix::dm_commands::value_for;

/// A form unanswered this long is forgotten.
pub const FORM_TTL_MS: i64 = 30 * 60_000;

/// The answers of a form's polls: `form|<thread root>|<value>`.
pub const POLL_FORM: &str = "form|";
/// The answers of an approval poll: `approve|<call>` and `reject|<call>`.
pub const POLL_APPROVE: &str = "approve|";
pub const POLL_REJECT: &str = "reject|";

/// The field of `action.create` / `action.update` that is a package.
pub const UPLOAD_FIELD: &str = "upload";

const CONFIRM: &str = "!confirm";
const CANCEL: &str = "!cancel";

const YES: [&str; 9] = [
    "yes",
    "y",
    "oui",
    "ok",
    "confirm",
    "confirmer",
    "go",
    "valide",
    "valider",
];
const NO: [&str; 7] = ["no", "n", "non", "cancel", "annuler", "stop", "abandon"];
const DONE: [&str; 5] = ["done", "fini", "terminé", "termine", "ok"];

/// What Stroma asks next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    /// A text answer, a reply in the thread.
    Text { field: String, prompt: String },
    /// A choice: a poll, or one of its values written.
    Choice {
        field: String,
        prompt: String,
        options: Vec<String>,
        /// What the poll shows for each option (the schema's `x-labels`, else the option).
        labels: Vec<String>,
        /// The poll's question (the schema's `title`, else the field).
        title: String,
    },
    /// A secret: never in a message; a one-time link.
    Secret { field: String, prompt: String },
    /// A package: a zip, or files then `done`.
    Files { field: String, prompt: String },
    /// The recap, to confirm.
    Confirm { recap: String },
}

/// What a step of the form leads to.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Ask this (the answer before was taken).
    Ask(Question),
    /// The answer was not taken: why, and the question again.
    Again(String, Question),
    /// A file was received for a package (how many so far).
    Received(usize),
    /// The files of a package, to store as an upload; then [`Forms::set`].
    Upload {
        field: String,
        files: Vec<(String, Vec<u8>)>,
    },
    /// Confirmed: run this call.
    Run { action: String, input: Value },
    /// Dropped by the person.
    Cancelled,
}

#[derive(Debug, Clone)]
struct Form {
    user: UserId,
    room: String,
    action: ActionDescriptor,
    input: Map<String, Value>,
    queue: VecDeque<String>,
    asking: Option<Question>,
    /// Sealed at once (the key lives in this process only).
    secrets: BTreeMap<String, Vec<u8>>,
    files: Vec<(String, Vec<u8>)>,
    at_ms: i64,
    /// Ends with a recap to confirm (`false`: the last answer runs it, e.g. a call that waits for an
    /// approval anyway, whose request is the recap: the setup).
    confirm: bool,
    /// Forgotten after this long without an answer.
    ttl_ms: i64,
}

/// The forms in progress, by thread root (the event of the command).
pub struct Forms {
    inner: Mutex<BTreeMap<String, Form>>,
    key: LessSafeKey,
    rng: SystemRandom,
}

impl std::fmt::Debug for Forms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Forms").finish_non_exhaustive()
    }
}

impl Default for Forms {
    fn default() -> Self {
        Self::new()
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The JSON schema of a field.
fn prop<'a>(d: &'a ActionDescriptor, f: &str) -> Option<&'a Value> {
    d.input_schema.get("properties").and_then(|p| p.get(f))
}

fn types_of(s: &Value) -> Vec<String> {
    let mut out = match s.get("type") {
        Some(Value::String(t)) => vec![t.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    for k in ["anyOf", "oneOf"] {
        for alt in s.get(k).and_then(Value::as_array).into_iter().flatten() {
            out.extend(types_of(alt));
        }
    }
    out
}

/// Whether a field is a secret (`writeOnly`).
pub fn is_secret(d: &ActionDescriptor, f: &str) -> bool {
    prop(d, f).is_some_and(|s| s.get("writeOnly") == Some(&Value::Bool(true)))
}

/// The question for field `f` of `d`.
pub fn question(d: &ActionDescriptor, f: &str) -> Question {
    let schema = prop(d, f).cloned().unwrap_or(Value::Null);
    let about = schema
        .get("description")
        .or_else(|| schema.get("title"))
        .and_then(Value::as_str)
        .map(|s| format!(" — {s}"))
        .unwrap_or_default();
    let field = f.to_owned();
    if is_secret(d, f) {
        return Question::Secret {
            prompt: format!("🔑 {f}{about}"),
            field,
        };
    }
    if f == UPLOAD_FIELD && d.name.starts_with("action.") {
        return Question::Files {
            prompt: format!(
                "📦 {f}: send the action's folder as a zip in this thread, or its files one by one (action.toml, input.schema.json, the widget's files), then write done."
            ),
            field,
        };
    }
    // `x-hidden`: values the schema accepts but the poll does not offer (filled by Stroma).
    let hidden: Vec<&str> = schema
        .get("x-hidden")
        .and_then(Value::as_array)
        .map(|h| h.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let options: Vec<String> = match schema.get("enum").and_then(Value::as_array) {
        Some(e) => e
            .iter()
            .filter_map(Value::as_str)
            .filter(|o| !hidden.contains(o))
            .map(str::to_owned)
            .collect(),
        None if types_of(&schema).iter().any(|t| t == "boolean") => {
            vec!["yes".into(), "no".into()]
        }
        None => Vec::new(),
    };
    if !options.is_empty() {
        let labels = options
            .iter()
            .map(|o| {
                schema
                    .get("x-labels")
                    .and_then(|l| l.get(o))
                    .and_then(Value::as_str)
                    .map_or_else(|| o.clone(), str::to_owned)
            })
            .collect();
        let title = schema
            .get("title")
            .and_then(Value::as_str)
            .map_or_else(|| f.to_owned(), str::to_owned);
        return Question::Choice {
            prompt: format!("❓ {f}{about}: choose in the poll, or write it."),
            field,
            options,
            labels,
            title,
        };
    }
    let target = d.targets.iter().any(|t| t.field == f);
    let how = if target {
        "which space? Write its name, or its id (e.g. clients~k3x9z2)."
    } else {
        "reply in this thread."
    };
    Question::Text {
        prompt: format!("❓ {f}{about}: {how}"),
        field,
    }
}

fn recap(form: &Form) -> String {
    // Plain words (stroma-18): the action's label, each field by its title, the values as answered
    // (a space by the name typed, resolved when it runs), a secret never.
    let props = form
        .action
        .input_schema
        .get("properties")
        .and_then(Value::as_object);
    let title = |k: &str| {
        props
            .and_then(|p| p.get(k))
            .and_then(|s| s.get("title"))
            .and_then(Value::as_str)
            .map_or_else(|| k.replace('_', " "), str::to_lowercase)
    };
    let mut parts: Vec<String> = form
        .input
        .iter()
        .map(|(k, v)| match v {
            Value::String(s) => format!("{}: {s}", title(k)),
            Value::Null => format!("{}: the top level", title(k)),
            Value::Bool(b) => format!("{}: {}", title(k), if *b { "yes" } else { "no" }),
            v => format!("{}: {v}", title(k)),
        })
        .collect();
    parts.extend(
        form.secrets
            .keys()
            .map(|k| format!("{}: ••• (received)", title(k))),
    );
    format!(
        "📝 {}: {}. Confirm? Reply yes (or oui) in this thread, or answer the poll; no or cancel drops it.",
        stroma_actions::say::label(&form.action),
        if parts.is_empty() {
            "nothing to fill".to_owned()
        } else {
            parts.join(", ")
        }
    )
}

fn word(text: &str) -> String {
    text.trim()
        .trim_start_matches('!')
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

impl Forms {
    pub fn new() -> Self {
        let rng = SystemRandom::new();
        let mut k = [0u8; 32];
        rng.fill(&mut k).expect("random key");
        let key =
            LessSafeKey::new(UnboundKey::new(&aead::CHACHA20_POLY1305, &k).expect("chacha20 key"));
        Self {
            inner: Mutex::new(BTreeMap::new()),
            key,
            rng,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Form>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn seal(&self, value: &str) -> Vec<u8> {
        let mut nonce = [0u8; 12];
        self.rng.fill(&mut nonce).expect("random nonce");
        let mut buf = value.as_bytes().to_vec();
        self.key
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut buf)
            .expect("seal");
        let mut out = nonce.to_vec();
        out.extend(buf);
        out
    }

    fn open(&self, sealed: &[u8]) -> Option<String> {
        if sealed.len() < 12 {
            return None;
        }
        let (nonce, rest) = sealed.split_at(12);
        let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let mut buf = rest.to_vec();
        let plain = self.key.open_in_place(nonce, Aad::empty(), &mut buf).ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }

    /// Opens a form on the command `root` for the fields `missing` of `d`.
    pub fn start(
        &self,
        root: &str,
        user: &UserId,
        room: &str,
        d: &ActionDescriptor,
        input: Value,
        missing: Vec<String>,
    ) -> Step {
        self.start_with(root, user, room, d, input, missing, true, FORM_TTL_MS)
    }

    /// [`Forms::start`], with or without the recap to confirm, kept `ttl_ms` without an answer.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with(
        &self,
        root: &str,
        user: &UserId,
        room: &str,
        d: &ActionDescriptor,
        input: Value,
        missing: Vec<String>,
        confirm: bool,
        ttl_ms: i64,
    ) -> Step {
        let now = now_ms();
        let mut all = self.lock();
        all.retain(|_, f| f.at_ms + f.ttl_ms > now);
        let form = Form {
            user: user.clone(),
            room: room.to_owned(),
            action: d.clone(),
            input: input.as_object().cloned().unwrap_or_default(),
            queue: missing.into(),
            asking: None,
            secrets: BTreeMap::new(),
            files: Vec::new(),
            at_ms: now,
            confirm,
            ttl_ms,
        };
        let form = all.entry(root.to_owned()).or_insert(form);
        let step = self.next(form);
        if matches!(step, Step::Run { .. }) {
            all.remove(root);
        }
        step
    }

    fn next(&self, form: &mut Form) -> Step {
        let q = match form.queue.pop_front() {
            Some(f) => question(&form.action, &f),
            None if !form.confirm => return self.run(form),
            None => Question::Confirm { recap: recap(form) },
        };
        form.asking = Some(q.clone());
        Step::Ask(q)
    }

    /// The person and the room of a form in progress.
    pub fn owner(&self, root: &str) -> Option<(UserId, String)> {
        let now = now_ms();
        self.lock()
            .get(root)
            .filter(|f| f.at_ms + f.ttl_ms > now)
            .map(|f| (f.user.clone(), f.room.clone()))
    }

    /// The action of a form in progress.
    pub fn action_of(&self, root: &str) -> Option<String> {
        self.lock().get(root).map(|f| f.action.name.clone())
    }

    /// What the form asks now.
    pub fn asking(&self, root: &str) -> Option<Question> {
        self.lock().get(root).and_then(|f| f.asking.clone())
    }

    fn with<T>(&self, root: &str, user: &UserId, f: impl FnOnce(&mut Form) -> T) -> Option<T> {
        let now = now_ms();
        let mut all = self.lock();
        let form = all
            .get_mut(root)
            .filter(|x| &x.user == user && x.at_ms + x.ttl_ms > now)?;
        form.at_ms = now;
        Some(f(form))
    }

    fn settle(&self, root: &str, step: Option<Step>) -> Option<Step> {
        if matches!(step, Some(Step::Cancelled | Step::Run { .. })) {
            self.lock().remove(root);
        }
        step
    }

    /// A written answer. `None`: no such form for this person.
    pub fn text(&self, root: &str, user: &UserId, text: &str) -> Option<Step> {
        let w = word(text);
        let step = self.with(root, user, |form| {
            if ["cancel", "annuler", "stop", "abandon"].contains(&w.as_str()) {
                return Step::Cancelled;
            }
            let Some(q) = form.asking.clone() else {
                return self.next(form);
            };
            match &q {
                Question::Confirm { .. } if YES.contains(&w.as_str()) => self.run(form),
                Question::Confirm { .. } if NO.contains(&w.as_str()) => Step::Cancelled,
                Question::Confirm { .. } => {
                    Step::Again("reply yes to run it, or no to drop it".into(), q)
                }
                Question::Secret { .. } => Step::Again(
                    "a secret is never written in a message (it would stay in the room): open the link"
                        .into(),
                    q,
                ),
                Question::Files { field, .. } if DONE.contains(&w.as_str()) => {
                    if form.files.is_empty() {
                        Step::Again("no file received yet".into(), q.clone())
                    } else {
                        Step::Upload {
                            field: field.clone(),
                            files: std::mem::take(&mut form.files),
                        }
                    }
                }
                Question::Files { .. } => Step::Again(
                    "send the files (or a zip), then write done".into(),
                    q.clone(),
                ),
                Question::Choice { field, options, .. } => {
                    let t = text.trim().to_lowercase();
                    match options.iter().find(|o| o.to_lowercase() == t) {
                        Some(o) => {
                            let (f, o) = (field.clone(), o.clone());
                            self.take(form, &f, &o)
                        }
                        None => Step::Again(format!("one of: {}", options.join(", ")), q.clone()),
                    }
                }
                Question::Text { field, .. } => {
                    let f = field.clone();
                    self.take(form, &f, text.trim())
                }
            }
        });
        self.settle(root, step)
    }

    /// An answer chosen in a poll (`form|<root>|<value>`).
    pub fn choice(&self, root: &str, user: &UserId, value: &str) -> Option<Step> {
        let step = self.with(root, user, |form| match form.asking.clone() {
            Some(Question::Confirm { .. }) if value == CONFIRM => self.run(form),
            Some(Question::Confirm { .. }) if value == CANCEL => Step::Cancelled,
            Some(Question::Choice { field, options, .. }) if options.iter().any(|o| o == value) => {
                self.take(form, &field, value)
            }
            Some(q) => Step::Again("that poll is not the question asked now".into(), q),
            None => self.next(form),
        });
        self.settle(root, step)
    }

    /// A file sent in the thread for a package.
    pub fn file(&self, root: &str, user: &UserId, name: &str, bytes: Vec<u8>) -> Option<Step> {
        self.with(root, user, |form| match form.asking.clone() {
            Some(Question::Files { field, .. }) if name.to_lowercase().ends_with(".zip") => {
                Step::Upload {
                    field,
                    files: vec![(name.to_owned(), bytes)],
                }
            }
            Some(Question::Files { .. }) => {
                form.files.push((name.to_owned(), bytes));
                Step::Received(form.files.len())
            }
            Some(q) => Step::Again("no file is asked now".into(), q),
            None => self.next(form),
        })
    }

    /// A secret typed on its one-time page: sealed at once, then the next question.
    pub fn secret(&self, root: &str, user: &UserId, field: &str, value: &str) -> Option<Step> {
        let sealed = self.seal(value);
        let step = self.with(root, user, |form| {
            form.secrets.insert(field.to_owned(), sealed);
            if matches!(&form.asking, Some(Question::Secret { field: f, .. }) if f == field) {
                self.next(form)
            } else {
                Step::Received(0)
            }
        });
        self.settle(root, step)
    }

    /// Sets a field from outside (an upload stored), then the next question.
    pub fn set(&self, root: &str, user: &UserId, field: &str, value: Value) -> Option<Step> {
        let step = self.with(root, user, |form| {
            form.input.insert(field.to_owned(), value);
            self.next(form)
        });
        self.settle(root, step)
    }

    /// Drops a form.
    pub fn drop_form(&self, root: &str) {
        self.lock().remove(root);
    }

    fn take(&self, form: &mut Form, field: &str, text: &str) -> Step {
        let boolean = types_of(prop(&form.action, field).unwrap_or(&Value::Null))
            .iter()
            .any(|t| t == "boolean");
        let mut v = if boolean && YES.contains(&word(text).as_str()) {
            Value::Bool(true)
        } else if boolean && NO.contains(&word(text).as_str()) {
            Value::Bool(false)
        } else {
            value_for(&form.action, field, text)
        };
        // An array or an object is written as JSON.
        if let Value::String(s) = &v
            && let Ok(parsed @ (Value::Array(_) | Value::Object(_))) = serde_json::from_str(s)
        {
            v = parsed;
        }
        form.input.insert(field.to_owned(), v);
        self.next(form)
    }

    fn run(&self, form: &mut Form) -> Step {
        let mut input = form.input.clone();
        for (k, sealed) in &form.secrets {
            if let Some(v) = self.open(sealed) {
                // A secret that is an object (an account's fields) is typed as JSON.
                let wants_json = types_of(prop(&form.action, k).unwrap_or(&Value::Null))
                    .iter()
                    .any(|t| t == "object" || t == "array");
                let value = match serde_json::from_str::<Value>(&v) {
                    Ok(j @ (Value::Object(_) | Value::Array(_))) if wants_json => j,
                    _ => json!(v),
                };
                input.insert(k.clone(), value);
            }
        }
        Step::Run {
            action: form.action.name.clone(),
            input: Value::Object(input),
        }
    }
}

/// The content of a message in the thread of `root` (`m.thread`, falling back
/// to a reply for clients without threads).
pub fn in_thread(mut content: Value, root: &str) -> Value {
    content["m.relates_to"] = json!({
        "rel_type": "m.thread", "event_id": root, "is_falling_back": true,
        "m.in_reply_to": { "event_id": root },
    });
    content
}

/// The thread a message belongs to, if any.
pub fn thread_of(content: &Value) -> Option<&str> {
    let r = content.get("m.relates_to")?;
    if r.get("rel_type").and_then(Value::as_str) == Some("m.thread") {
        return r.get("event_id").and_then(Value::as_str);
    }
    None
}

/// The unstable (MSC3381) types of a poll: what Element Web and Element X send and show.
pub const POLL_START: &str = "org.matrix.msc3381.poll.start";
pub const POLL_RESPONSE: &str = "org.matrix.msc3381.poll.response";

/// A poll: `(event type, content)`. `answers`: (id, label).
pub fn poll(question: &str, answers: &[(String, String)]) -> (String, Value) {
    let list: Vec<Value> = answers
        .iter()
        .map(|(id, label)| json!({ "id": id, "org.matrix.msc1767.text": label }))
        .collect();
    let fallback = std::iter::once(question.to_owned())
        .chain(
            answers
                .iter()
                .enumerate()
                .map(|(i, (_, l))| format!("{}. {l}", i + 1)),
        )
        .collect::<Vec<_>>()
        .join("\n");
    (
        POLL_START.to_owned(),
        json!({
            POLL_START: {
                "kind": "org.matrix.msc3381.poll.disclosed",
                "max_selections": 1,
                "question": { "org.matrix.msc1767.text": question, "body": question, "msgtype": "m.text" },
                "answers": list,
            },
            "org.matrix.msc1767.text": fallback,
        }),
    )
}

/// The answer chosen in a poll response (unstable or stable MSC3381), and the poll it answers.
pub fn poll_answer(content: &Value) -> Option<(String, String)> {
    let poll = content
        .pointer("/m.relates_to/event_id")
        .and_then(Value::as_str)?
        .to_owned();
    let answer = content
        .get(POLL_RESPONSE)
        .and_then(|r| r.get("answers"))
        .or_else(|| content.get("m.selections"))
        .or_else(|| {
            content
                .get("m.poll.response")
                .and_then(|r| r.get("answers"))
        })
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)?
        .to_owned();
    Some((poll, answer))
}

/// The poll of a form's question, its answers `form|<root>|<value>`.
pub fn form_poll(root: &str, q: &Question) -> Option<(String, Value)> {
    let (text, answers): (String, Vec<(String, String)>) = match q {
        Question::Choice {
            options,
            labels,
            title,
            ..
        } => (
            title.clone(),
            options
                .iter()
                .zip(labels)
                .map(|(o, l)| (format!("{POLL_FORM}{root}|{o}"), l.clone()))
                .collect(),
        ),
        Question::Confirm { .. } => (
            "Run it?".to_owned(),
            vec![
                (
                    format!("{POLL_FORM}{root}|{CONFIRM}"),
                    "✅ Confirm".to_owned(),
                ),
                (format!("{POLL_FORM}{root}|{CANCEL}"), "✖ Cancel".to_owned()),
            ],
        ),
        _ => return None,
    };
    let (t, c) = poll(&text, &answers);
    Some((t, in_thread(c, root)))
}

/// `form|<root>|<value>` split.
pub fn parse_form_answer(answer: &str) -> Option<(&str, &str)> {
    answer.strip_prefix(POLL_FORM)?.rsplit_once('|')
}

#[cfg(test)]
mod tests {
    use super::*;
    use stroma_actions::Catalog;

    fn catalog() -> Catalog {
        let c = Catalog::builtin().unwrap();
        c.register(
            json!({"title": "acct.set", "type": "object", "required": ["node", "mood", "key"],
                   "properties": {"node": {"type": "string"}, "mood": {"enum": ["good", "bad"]},
                                  "key": {"type": "string", "writeOnly": true}},
                   "x-stroma": {"version": 1, "targets": [{"role": "node", "field": "node", "permission": "manage"}]}}),
            stroma_actions::ExecutorRef("x".into()),
        )
        .unwrap();
        c
    }

    fn alice() -> UserId {
        UserId::parse("@alice:example.org").unwrap()
    }

    #[test]
    fn a_command_without_its_fields_asks_them_one_by_one() {
        let c = catalog();
        let d = c.get("space.create").unwrap();
        let forms = Forms::new();
        let s = forms.start(
            "$root",
            &alice(),
            "!c",
            &d,
            json!({}),
            vec!["kind".into(), "name".into()],
        );
        assert!(
            matches!(s, Step::Ask(Question::Text { ref field, .. }) if field == "kind"),
            "{s:?}"
        );
        let s = forms.text("$root", &alice(), "project").unwrap();
        assert!(matches!(s, Step::Ask(Question::Text { ref field, .. }) if field == "name"));
        // Somebody else in the thread: not their form.
        let eve = UserId::parse("@eve:example.org").unwrap();
        assert!(forms.text("$root", &eve, "x").is_none());
        let s = forms.text("$root", &alice(), "Homepage").unwrap();
        let Step::Ask(Question::Confirm { recap }) = s else {
            panic!("{s:?}")
        };
        assert!(
            recap.contains("kind: project") && recap.contains("name: Homepage"),
            "{recap}"
        );
        let s = forms.text("$root", &alice(), "oui").unwrap();
        assert_eq!(
            s,
            Step::Run {
                action: "space.create".into(),
                input: json!({"kind": "project", "name": "Homepage"})
            }
        );
        assert!(forms.owner("$root").is_none(), "a form runs once");
    }

    #[test]
    fn choices_are_polls_and_secrets_are_never_typed_in_the_thread() {
        let c = catalog();
        let d = c.get("acct.set").unwrap();
        let forms = Forms::new();
        let s = forms.start(
            "$r",
            &alice(),
            "!c",
            &d,
            json!({"node": "acme~ab12cd"}),
            vec!["mood".into(), "key".into()],
        );
        let Step::Ask(q) = s else { panic!() };
        let (t, poll) = form_poll("$r", &q).unwrap();
        assert_eq!(t, POLL_START);
        assert_eq!(poll[POLL_START]["answers"][0]["id"], "form|$r|good");
        assert_eq!(thread_of(&poll), Some("$r"));
        let response = json!({POLL_RESPONSE: {"answers": ["form|$r|bad"]},
                              "m.relates_to": {"rel_type": "m.reference", "event_id": "$poll"}});
        let (_, a) = poll_answer(&response).unwrap();
        let (root, v) = parse_form_answer(&a).unwrap();
        let s = forms.choice(root, &alice(), v).unwrap();
        assert!(
            matches!(s, Step::Ask(Question::Secret { ref field, .. }) if field == "key"),
            "{s:?}"
        );
        let s = forms.text("$r", &alice(), "hunter2").unwrap();
        assert!(matches!(s, Step::Again(ref why, _) if why.contains("never written")));
        let s = forms.secret("$r", &alice(), "key", "hunter2").unwrap();
        let Step::Ask(Question::Confirm { recap }) = s else {
            panic!()
        };
        assert!(
            !recap.contains("hunter2") && recap.contains("key: •••"),
            "{recap}"
        );
        let s = forms.choice("$r", &alice(), CONFIRM).unwrap();
        assert_eq!(
            s,
            Step::Run {
                action: "acct.set".into(),
                input: json!({"node": "acme~ab12cd", "mood": "bad", "key": "hunter2"})
            }
        );
    }

    #[test]
    fn a_package_is_a_zip_or_files_then_done_and_cancel_drops_it() {
        let c = Catalog::builtin().unwrap();
        c.register_socle("action.create", stroma_actions::ExecutorRef("x".into()))
            .unwrap();
        let d = c.get("action.create").unwrap();
        let forms = Forms::new();
        let s = forms.start(
            "$p",
            &alice(),
            "!c",
            &d,
            json!({"node": "acme~ab12cd"}),
            vec!["upload".into()],
        );
        assert!(matches!(s, Step::Ask(Question::Files { .. })), "{s:?}");
        assert_eq!(
            forms.file("$p", &alice(), "action.toml", b"id".to_vec()),
            Some(Step::Received(1))
        );
        assert_eq!(
            forms.file("$p", &alice(), "input.schema.json", b"{}".to_vec()),
            Some(Step::Received(2))
        );
        let Some(Step::Upload { files, .. }) = forms.text("$p", &alice(), "done") else {
            panic!()
        };
        assert_eq!(files.len(), 2);
        let s = forms.set("$p", &alice(), "upload", json!("up_x")).unwrap();
        assert!(matches!(s, Step::Ask(Question::Confirm { .. })));
        assert_eq!(forms.text("$p", &alice(), "annuler"), Some(Step::Cancelled));
        assert!(forms.owner("$p").is_none());
    }
}
