// SPDX-License-Identifier: AGPL-3.0-or-later
//! Actions received as packages (decision 8): `action.create`, `action.update`,
//! `action.revoke` add, replace and remove an action of the catalog from a zip of
//! its folder (`action.toml`, its input schema, a static widget).
//!
//! No code runs from a package (decision 14): a received action is served by a
//! capability the daemon already knows (`executor = "http"`, `service` names it,
//! its id starts with `<service>.`) or made of other actions (`executor = "actions"`,
//! each step checked for who launched it). Anything else in the zip is refused:
//! no executable file, no path outside the folder, nothing but the manifest, JSON
//! files and the widget's static files. Its dependencies must exist and never loop.
//! Stroma's own actions (the socle) are neither replaced nor removed. Removing an
//! action marks the actions that depend on it unavailable (the preview lists them);
//! adding it back makes them available again.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Cursor, Read};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};
use stroma_graph::NodeRef;
use stroma_graph::ports::packages::{PackageStore, ReceivedPackage};
use stroma_graph::ports::store::{GraphStore, JournalEntry, StoreError};

use crate::catalog::{Catalog, CatalogError};
use crate::descriptor::{ActionDescriptor, ExecutorRef};
use crate::executor::{ExecCall, ExecError, ExecMode, ExecOutput, Executor};
use crate::journal;
use crate::manifest::{self, ActionManifest, ExecutorKind, SOCLE_NAMESPACE};

/// Name of this executor.
pub const RECEIVED_EXECUTOR: &str = "received";
/// The executor of composed actions (run by the pipeline itself).
pub const COMPOSED_EXECUTOR: &str = "actions";
pub const ACTION_CREATE: &str = "action.create";
pub const ACTION_UPDATE: &str = "action.update";
pub const ACTION_REVOKE: &str = "action.revoke";
pub const NAMES: [&str; 3] = [ACTION_CREATE, ACTION_UPDATE, ACTION_REVOKE];

/// Limits of a package.
pub const MAX_PACKAGE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_FILES: usize = 200;
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 20 * 1024 * 1024;

/// Extensions of the static files a widget may carry (served from the widgets'
/// origin, never run by Stroma).
pub const STATIC_EXTENSIONS: [&str; 18] = [
    "html", "htm", "css", "js", "mjs", "json", "svg", "png", "jpg", "jpeg", "gif", "webp", "ico",
    "woff", "woff2", "ttf", "txt", "map",
];

/// Names a received action's namespace may not take: Stroma's own and the capabilities' reserved ones.
pub const RESERVED_NAMESPACES: [&str; 17] = [
    SOCLE_NAMESPACE,
    "space",
    "role",
    "member",
    "message",
    "approval",
    "access",
    "action",
    "account",
    "agent",
    "delegation",
    "capability",
    "delegate",
    "builtin",
    "core",
    "authz",
    "requests",
];

/// Adds `action.create`, `action.update` and `action.revoke` to a catalog.
pub fn register(catalog: &Catalog) -> Result<(), CatalogError> {
    for name in NAMES {
        catalog.register_socle(name, ExecutorRef(RECEIVED_EXECUTOR.to_owned()))?;
    }
    Ok(())
}

/// A package, read and checked.
#[derive(Debug, Clone)]
pub struct Package {
    pub manifest: ActionManifest,
    /// Its files (path in the folder → content), `action.toml` included.
    pub files: BTreeMap<String, Vec<u8>>,
}

fn allowed_file(path: &str) -> bool {
    if path == "action.toml" || path == "README.md" {
        return true;
    }
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    if !path.contains('/') {
        return ext.as_deref() == Some("json");
    }
    path.starts_with("widget/") && ext.is_some_and(|e| STATIC_EXTENSIONS.contains(&e.as_str()))
}

/// A package made of files sent one by one (stroma-16: files in a thread of the
/// command center, from a client that sends no zip): `action.toml` and the
/// JSON files at the top, every other file under `widget/`. Stored, not
/// compressed; [`read_package`] checks it as any package.
pub fn package_from_files(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    use std::io::Write as _;
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o644);
    let mut seen = std::collections::BTreeSet::new();
    for (name, bytes) in files {
        let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
        if base.is_empty() || base.starts_with('.') {
            return Err(format!("{name}: not a file name"));
        }
        let top = base == "action.toml" || base.to_lowercase().ends_with(".json");
        let path = if top {
            base.to_owned()
        } else {
            format!("widget/{base}")
        };
        if !seen.insert(path.clone()) {
            return Err(format!("{base}: sent twice"));
        }
        out.start_file(path.as_str(), opts)
            .map_err(|e| e.to_string())?;
        out.write_all(bytes).map_err(|e| e.to_string())?;
    }
    Ok(out.finish().map_err(|e| e.to_string())?.into_inner())
}

/// Reads a zip of an action's folder (its files at the top, or in one folder).
pub fn read_package(bytes: &[u8]) -> Result<Package, String> {
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err(format!("the package is over {MAX_PACKAGE_BYTES} bytes"));
    }
    let mut zip =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("not a zip: {e}"))?;
    if zip.len() > MAX_FILES {
        return Err(format!("more than {MAX_FILES} files"));
    }
    let mut raw: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        let name = f.name().map_err(|e| e.to_string())?.into_owned();
        if f.enclosed_name().is_none() || name.starts_with('/') || name.contains('\\') {
            return Err(format!("{name}: a path outside the folder"));
        }
        if f.is_symlink() {
            return Err(format!("{name}: a link"));
        }
        if f.unix_mode().is_some_and(|m| m & 0o111 != 0) {
            return Err(format!(
                "{name}: an executable file (no code runs from a package)"
            ));
        }
        if f.size() > MAX_FILE_BYTES {
            return Err(format!("{name}: over {MAX_FILE_BYTES} bytes"));
        }
        total += f.size();
        if total > MAX_TOTAL_BYTES {
            return Err(format!("more than {MAX_TOTAL_BYTES} bytes once unpacked"));
        }
        let mut buf = Vec::new();
        f.by_ref()
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("{name}: {e}"))?;
        if buf.len() as u64 > MAX_FILE_BYTES {
            return Err(format!("{name}: over {MAX_FILE_BYTES} bytes"));
        }
        raw.push((name, buf));
    }
    // One folder at the top (the action's folder zipped as is): its files.
    let prefix = match raw.first().and_then(|(n, _)| n.split_once('/')) {
        Some((dir, _))
            if raw.iter().all(|(n, _)| n.starts_with(&format!("{dir}/")))
                && !raw.iter().any(|(n, _)| n == "action.toml") =>
        {
            format!("{dir}/")
        }
        _ => String::new(),
    };
    let mut files = BTreeMap::new();
    for (name, buf) in raw {
        let path = name[prefix.len()..].to_owned();
        if path.is_empty() || path.contains("__MACOSX") || path.ends_with(".DS_Store") {
            continue;
        }
        if !allowed_file(&path) {
            return Err(format!(
                "{path}: not allowed in a package (action.toml, JSON files, widget/ with static files only: no code runs from a package)"
            ));
        }
        files.insert(path, buf);
    }
    let text = files
        .get("action.toml")
        .ok_or("no action.toml at the top of the package")?;
    let text = std::str::from_utf8(text).map_err(|_| "action.toml is not UTF-8")?;
    let read = |p: &str| files.get(p).and_then(|b| String::from_utf8(b.clone()).ok());
    let manifest = ActionManifest::parse(text, &read).map_err(|e| e.to_string())?;
    if let Some(w) = &manifest.widget
        && !files.contains_key(w)
    {
        return Err(format!("widget {w} is not in the package"));
    }
    Ok(Package { manifest, files })
}

/// The capabilities that may serve received `http` actions (stroma-capabilities).
pub trait ActionHosts: Send + Sync + fmt::Debug {
    /// Whether capability `service` is loaded.
    fn serves(&self, service: &str) -> bool;
    /// Starts serving a received action (its descriptor) on its capability.
    fn host(&self, action: &ActionDescriptor) -> Result<(), String>;
    fn unhost(&self, id: &str);
}

/// No capability: received actions are composed ones only.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHosts;

impl ActionHosts for NoHosts {
    fn serves(&self, _service: &str) -> bool {
        false
    }
    fn host(&self, action: &ActionDescriptor) -> Result<(), String> {
        Err(format!("{}: no capability serves it", action.name))
    }
    fn unhost(&self, _id: &str) {}
}

/// The executor of `action.create`, `action.update`, `action.revoke`, and what
/// loads the received actions at start.
#[derive(Debug, Clone)]
pub struct ReceivedActions {
    catalog: Arc<Catalog>,
    packages: Arc<dyn PackageStore>,
    graph: Arc<dyn GraphStore>,
    hosts: Arc<dyn ActionHosts>,
}

fn executor_of(m: &ActionManifest) -> ExecutorRef {
    match m.executor {
        ExecutorKind::Http => ExecutorRef(m.service.clone().unwrap_or_default()),
        ExecutorKind::Actions => ExecutorRef(COMPOSED_EXECUTOR.to_owned()),
        ExecutorKind::Builtin => ExecutorRef::builtin(),
    }
}

impl ReceivedActions {
    pub fn new(
        catalog: Arc<Catalog>,
        packages: Arc<dyn PackageStore>,
        graph: Arc<dyn GraphStore>,
        hosts: Arc<dyn ActionHosts>,
    ) -> Self {
        Self {
            catalog,
            packages,
            graph,
            hosts,
        }
    }

    /// Adds every received action to the catalog (at start). An action that can
    /// no longer be added (its capability is gone, a command now taken) is
    /// skipped and said; one whose dependencies are missing is unavailable.
    pub async fn load(&self) -> Result<Vec<String>, StoreError> {
        let mut warnings = Vec::new();
        for p in self.packages.list().await? {
            let added = read_package(&p.package)
                .and_then(|pkg| self.check(&pkg.manifest, false, true).map(|()| pkg))
                .and_then(|pkg| self.install(&pkg.manifest, false));
            if let Err(e) = added {
                warnings.push(format!("received action {}: {e}", p.id));
            }
        }
        self.refresh();
        Ok(warnings)
    }

    /// Whether manifest `m` may be added (`replacing`: as a new version of an
    /// action added before; `loading`: at start, dependencies checked later).
    fn check(&self, m: &ActionManifest, replacing: bool, loading: bool) -> Result<(), String> {
        let ns = m.id.split('.').next().unwrap_or_default();
        if !m.id.contains('.') {
            return Err(format!("{}: an id names its namespace (ns.name)", m.id));
        }
        if RESERVED_NAMESPACES.contains(&ns) {
            return Err(format!(
                "{}: the namespace {ns} is Stroma's own (its actions are neither added nor changed)",
                m.id
            ));
        }
        match m.executor {
            ExecutorKind::Builtin => {
                return Err(format!(
                    "{}: no code runs from a package: executor http (a capability) or actions (other actions)",
                    m.id
                ));
            }
            ExecutorKind::Http => {
                let service = m.service.as_deref().unwrap_or_default();
                if ns != service {
                    return Err(format!(
                        "{}: an action served by {service} is named {service}.<name>",
                        m.id
                    ));
                }
                if !self.hosts.serves(service) {
                    return Err(format!(
                        "{}: no capability {service} on this Stroma ([[capabilities.services]])",
                        m.id
                    ));
                }
            }
            ExecutorKind::Actions => {
                if self.hosts.serves(ns) {
                    return Err(format!(
                        "{}: {ns} is a capability's namespace (its actions are served by it)",
                        m.id
                    ));
                }
            }
        }
        if let Some(d) = self.catalog.get(&m.id) {
            if d.socle {
                return Err(format!(
                    "{} is one of Stroma's own actions: neither replaced nor removed",
                    m.id
                ));
            }
            if !replacing && !loading {
                return Err(format!("{} exists: replace it with action.update", m.id));
            }
        } else if replacing {
            return Err(format!(
                "no action {} to replace: add it with action.create",
                m.id
            ));
        }
        if !loading {
            self.catalog.check_dependencies(&m.id, &m.depends_on)?;
        }
        Ok(())
    }

    fn install(&self, m: &ActionManifest, replacing: bool) -> Result<(), String> {
        let schema = m.to_schema(false);
        let exec = executor_of(m);
        if replacing {
            self.catalog
                .replace(schema, exec)
                .map_err(|e| e.to_string())?;
        } else {
            self.catalog
                .register(schema, exec)
                .map_err(|e| e.to_string())?;
        }
        if m.executor == ExecutorKind::Http {
            let d = self.catalog.get(&m.id).ok_or("just added")?;
            if let Err(e) = self.hosts.host(&d) {
                self.catalog.remove(&m.id);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Marks unavailable the actions whose dependencies are missing, available the others.
    pub fn refresh(&self) {
        for d in self.catalog.list() {
            if d.depends_on.is_empty() {
                continue;
            }
            let missing: Vec<&String> = d
                .depends_on
                .iter()
                .filter(|a| self.catalog.get(a).is_none() || self.catalog.unavailable(a).is_some())
                .collect();
            let why = (!missing.is_empty()).then(|| {
                format!(
                    "it depends on {}, which is not available",
                    missing
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
            self.catalog.set_unavailable(&d.name, why);
        }
        // Unavailability spreads to the dependents of dependents.
        for _ in 0..manifest::MAX_DEPTH {
            for d in self.catalog.list() {
                if self.catalog.unavailable(&d.name).is_none()
                    && let Some(a) = d
                        .depends_on
                        .iter()
                        .find(|a| self.catalog.unavailable(a).is_some())
                {
                    self.catalog.set_unavailable(
                        &d.name,
                        Some(format!("it depends on {a}, which is not available")),
                    );
                }
            }
        }
    }

    async fn organisation(&self, input: &Value) -> Result<(), ExecError> {
        let text = input
            .get("node")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let r = NodeRef::parse(text).map_err(|e| ExecError::Invalid(e.to_string()))?;
        let mut tx = self.graph.begin().await?;
        let node = match tx.resolve(&r).await? {
            Some(res) => tx.node(&res.key).await?,
            None => None,
        };
        tx.rollback().await?;
        let node = node.ok_or_else(|| ExecError::NotFound(text.to_owned()))?;
        if !node.is_root() {
            return Err(ExecError::Invalid(format!(
                "{} is not an organisation: the catalog is the organisation's, name its top-level space",
                node.name
            )));
        }
        Ok(())
    }

    async fn package_of(&self, input: &Value) -> Result<(Package, Vec<u8>), ExecError> {
        let id = input
            .get("upload")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let up =
            self.packages.upload(id).await?.ok_or_else(|| {
                ExecError::NotFound(format!("upload {id} (send the package first)"))
            })?;
        let pkg = read_package(&up.bytes).map_err(ExecError::Invalid)?;
        Ok((pkg, up.bytes))
    }

    fn describe(m: &ActionManifest, files: &BTreeMap<String, Vec<u8>>) -> Value {
        json!({
            "id": m.id, "version": m.version, "command": m.command, "category": m.category.as_str(),
            "executor": m.executor.as_str(), "service": m.service, "depends_on": m.depends_on,
            "files": files.keys().collect::<Vec<_>>(),
        })
    }

    async fn add_or_replace(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        replacing: bool,
    ) -> Result<Value, ExecError> {
        self.organisation(&call.input).await?;
        let (pkg, bytes) = self.package_of(&call.input).await?;
        self.check(&pkg.manifest, replacing, false)
            .map_err(ExecError::Invalid)?;
        let mut out = Self::describe(&pkg.manifest, &pkg.files);
        if mode == ExecMode::DryRun {
            return Ok(out);
        }
        let previous = self.packages.get(&pkg.manifest.id).await?;
        let user = call.actor.user.to_string();
        let saved = ReceivedPackage {
            id: pkg.manifest.id.clone(),
            version: pkg.manifest.version,
            package: bytes,
            created_by: previous
                .as_ref()
                .map_or_else(|| user.clone(), |p| p.created_by.clone()),
            created_at_ms: previous.as_ref().map_or(call.now_ms, |p| p.created_at_ms),
            updated_by: replacing.then(|| user.clone()),
            updated_at_ms: call.now_ms,
        };
        if replacing
            && let Ok(old) = previous
                .as_ref()
                .ok_or(())
                .and_then(|p| read_package(&p.package).map_err(|_| ()))
            && old.manifest.executor == ExecutorKind::Http
        {
            self.hosts.unhost(&old.manifest.id);
        }
        self.install(&pkg.manifest, replacing)
            .map_err(ExecError::Invalid)?;
        if let Err(e) = self.packages.save(&saved).await {
            // Not kept: not in the catalog either.
            self.catalog.remove(&pkg.manifest.id);
            self.hosts.unhost(&pkg.manifest.id);
            return Err(e.into());
        }
        self.refresh();
        out["added"] = json!(!replacing);
        out["replaced"] = json!(replacing);
        Ok(out)
    }

    async fn revoke(&self, call: &ExecCall, mode: ExecMode) -> Result<Value, ExecError> {
        self.organisation(&call.input).await?;
        let id = call
            .input
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let d = self
            .catalog
            .get(id)
            .ok_or_else(|| ExecError::NotFound(format!("action {id}")))?;
        if d.socle {
            return Err(ExecError::Invalid(format!(
                "{id} is one of Stroma's own actions: neither replaced nor removed (the model decides who may launch it)"
            )));
        }
        if self.packages.get(&d.name).await?.is_none() {
            return Err(ExecError::Invalid(format!(
                "{id} was not added with action.create (a capability's action comes and goes with its capability)"
            )));
        }
        let dependents = self.catalog.dependents(&d.name);
        let warning = (!dependents.is_empty()).then(|| {
            format!(
                "{} depend on it and become unavailable",
                dependents.join(", ")
            )
        });
        let out = json!({ "action": d.name, "dependents": dependents, "warning": warning });
        if mode == ExecMode::DryRun {
            return Ok(out);
        }
        self.packages.remove(&d.name).await?;
        self.catalog.remove(&d.name);
        if d.kind == ExecutorKind::Http {
            self.hosts.unhost(&d.name);
        }
        self.refresh();
        let mut out = out;
        out["revoked"] = json!(true);
        Ok(out)
    }
}

#[async_trait]
impl Executor for ReceivedActions {
    async fn execute(
        &self,
        call: &ExecCall,
        mode: ExecMode,
        entry: &JournalEntry,
    ) -> Result<ExecOutput, ExecError> {
        let output = match call.action.as_str() {
            ACTION_CREATE => self.add_or_replace(call, mode, false).await?,
            ACTION_UPDATE => self.add_or_replace(call, mode, true).await?,
            ACTION_REVOKE => self.revoke(call, mode).await?,
            other => return Err(ExecError::Unsupported(other.to_owned())),
        };
        if mode == ExecMode::Commit {
            let mut e = entry.clone();
            e.output = Some(output.clone());
            journal::record(self.graph.as_ref(), &e).await?;
        }
        Ok(ExecOutput {
            node: None,
            changes: Vec::new(),
            output,
        })
    }
}

/// The names of the received actions' widgets' files, for the widgets' origin.
pub fn widget_file(package: &[u8], path: &str) -> Option<Vec<u8>> {
    let pkg = read_package(package).ok()?;
    if !path.starts_with("widget/") {
        return None;
    }
    pkg.files.get(path).cloned()
}

/// Every name a package may use for its namespace is free of those (`RESERVED_NAMESPACES`).
pub fn reserved() -> BTreeSet<&'static str> {
    RESERVED_NAMESPACES.into_iter().collect()
}
