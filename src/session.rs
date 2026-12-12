//! Native session recovery. Journals are evidence; recovery never executes tools.
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const JOURNAL_LIMIT: u64 = 32 * 1024 * 1024;
const SIDECAR_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub provider: String,
    pub system: String,
    pub tools: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<String>,
    pub guidance: Option<String>,
}
impl Signature {
    pub fn current(provider: &crate::provider::Provider, workspace: &Path) -> Self {
        let registry = crate::mcp::Registry::load(None).unwrap_or_default();
        Self::with_mcp(provider, workspace, &registry)
    }
    pub fn with_mcp(
        provider: &crate::provider::Provider,
        workspace: &Path,
        registry: &crate::mcp::Registry,
    ) -> Self {
        let mut schemas = crate::tools::schemas();
        if registry.enabled() {
            schemas.extend(crate::mcp::schemas());
        }
        let hashes = crate::context::layer_hashes(&schemas, &crate::context::system());
        Self {
            provider: provider.resume_fingerprint(),
            system: hashes.static_prefix,
            tools: hashes.tool_schema,
            mcp: registry.signature(),
            guidance: crate::charter::project_guidance(workspace)
                .map(|g| crate::context::sha256_hex(g.as_bytes())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Header {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<crate::reasoning::Effort>,
    pub format: u32,
    pub workspace: PathBuf,
    pub profile: Option<String>,
    pub model: String,
    pub session_id: String,
    pub agent_id: String,
    pub signature: Signature,
}

/// An advisory process-lifetime lock. The OS releases it even after a crash.
/// Every native writer holds it; recovery refuses an active writer.
pub struct SessionLock {
    _file: File,
    #[cfg(unix)]
    owner: u32,
}
impl SessionLock {
    /// Check the live writer without creating files or changing permissions.
    #[cfg(unix)]
    fn locked(dir: &Path, name: &str) -> Result<bool> {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
        let f = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(name))?;
        anyhow::ensure!(f.metadata()?.is_file(), "invalid Mission lock");
        // SAFETY: flock takes an owned, open fd. Closing releases our probe.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0 {
            return Ok(false);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            Ok(true)
        } else {
            Err(error.into())
        }
    }

    #[cfg(not(unix))]
    fn locked(_: &Path, _: &str) -> Result<bool> {
        bail!("Mission status requires Unix")
    }

    pub fn is_active(dir: &Path) -> Result<bool> {
        Self::locked(dir, "session.lock")
    }

    // Recovery reads a stopped session. It must not make the old ID
    // look like a live writer or redirect a stop to a different run.
    pub(crate) fn is_resuming(dir: &Path) -> Result<bool> {
        if !dir.join("resume.lock").try_exists()? {
            return Ok(false);
        }
        Self::locked(dir, "resume.lock")
    }

    pub(crate) fn reserve_resume(dir: &Path) -> Result<Self> {
        let lock = Self::acquire_named(dir, "resume.lock")?;
        anyhow::ensure!(!Self::is_active(dir)?, "Mission is still active");
        Ok(lock)
    }

    pub fn acquire(dir: &Path) -> Result<Self> {
        Self::acquire_named(dir, "session.lock")
    }

    fn acquire_named(dir: &Path, name: &str) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let mut opts = OpenOptions::new();
        opts.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let f = opts.open(dir.join(name))?;
        anyhow::ensure!(f.metadata()?.is_file(), "invalid session lock");
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: fd is owned and live, and flock takes no pointers.
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                bail!("session is still open in another process; close it before resuming");
            }
        }
        #[cfg(not(unix))]
        bail!("session recovery requires Unix process locks");
        #[cfg(unix)]
        Ok(Self {
            _file: f,
            owner: std::process::id(),
        })
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.owner == std::process::id() {
            use std::os::fd::AsRawFd;
            // A concurrently forked child can briefly retain this open file
            // description before exec closes it. End ownership explicitly;
            // inherited handles must not keep a finished session locked.
            unsafe { libc::flock(self._file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn finished_session_releases_lock_even_with_an_inherited_file_description() {
    let root = std::env::temp_dir().join(format!("sui-lock-{:032x}", rand::random::<u128>()));
    let lock = SessionLock::acquire(&root).unwrap();
    let inherited = lock._file.try_clone().unwrap();
    assert!(SessionLock::acquire(&root).is_err());
    drop(lock);
    let reopened = SessionLock::acquire(&root).unwrap();
    drop(inherited);
    assert!(SessionLock::acquire(&root).is_err());
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

pub fn runs_root() -> PathBuf {
    std::env::home_dir()
        .unwrap_or_default()
        .join(".local/share/sui/runs")
}

pub fn new_run_dir() -> Result<PathBuf> {
    let id = format!(
        "session-{}-{:032x}",
        std::process::id(),
        rand::random::<u128>()
    );
    let dir = runs_root().join(id);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[derive(Debug, Clone)]
pub struct Summary {
    pub id: String,
    pub conversation_id: String,
    pub profile: Option<String>,
    pub label: String,
}

/// Bounded previews, scoped strictly to the current workspace. Older journals
/// remain visible but need the recorded wire signature before they can resume.
pub fn recent(root: &Path, workspace: &Path, exclude: Option<&Path>) -> Result<Vec<Summary>> {
    recent_limit(root, workspace, exclude, 30)
}

pub fn recent_limit(
    root: &Path,
    workspace: &Path,
    exclude: Option<&Path>,
    limit: usize,
) -> Result<Vec<Summary>> {
    if !root.exists() {
        return Ok(vec![]);
    }
    let want = workspace.canonicalize()?;
    let mut dirs = Vec::new();
    for (n, entry) in std::fs::read_dir(root)?.enumerate() {
        if n >= 10_000 {
            bail!("session listing exceeds 10000 entries; select an exact run ID");
        }
        let entry = entry?;
        if entry.file_type()?.is_dir() && exclude != Some(entry.path().as_path()) {
            let Some(journal) = native_journal(&entry.path()) else {
                continue;
            };
            let modified = std::fs::metadata(journal)?
                .modified()
                .unwrap_or(std::time::UNIX_EPOCH);
            dirs.push((modified, entry.path()));
        }
    }
    dirs.sort_by_key(|v| std::cmp::Reverse(v.0));
    let mut rows = Vec::new();
    for (_, dir) in dirs {
        let Some(path) = native_journal(&dir) else {
            continue;
        };
        let Ok(events) = preview(&path) else { continue };
        let matches = events.iter().any(|v| {
            v["type"] == crate::journal::ev::SESSION
                && v["data"]["workspace"].as_str().is_some_and(|p| {
                    Path::new(p)
                        .canonicalize()
                        .is_ok_and(|recorded| recorded == want)
                })
        });
        if !matches {
            continue;
        }
        if !events.iter().any(|v| {
            matches!(
                v["type"].as_str(),
                Some("task" | "user" | "conversation_handoff")
            )
        }) {
            continue;
        }
        let header = events.iter().find(|v| v["type"] == "resume_header");
        let model = header
            .and_then(|v| v["data"]["model"].as_str())
            .unwrap_or("model unknown");
        let task = events
            .iter()
            .find(|v| v["type"] == "task")
            .and_then(|v| v["data"]["task"].as_str())
            .or_else(|| {
                events
                    .iter()
                    .find(|v| v["type"] == "user")
                    .and_then(|v| v["data"]["content"].as_str())
            })
            .or_else(|| {
                events
                    .iter()
                    .find(|v| v["type"] == "conversation_handoff")
                    .and_then(|v| v["data"]["handoff"]["entries"][0]["content"].as_str())
            })
            .unwrap_or("recorded session");
        let id = dir
            .file_name()
            .context("session ID unavailable")?
            .to_string_lossy()
            .into_owned();
        let title: String = task
            .chars()
            .take(80)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let suffix = if header.is_none() {
            " · older journal (resume unavailable)"
        } else {
            ""
        };
        rows.push(Summary {
            conversation_id: header
                .and_then(|v| v["data"]["session_id"].as_str())
                .unwrap_or(&id)
                .to_string(),
            profile: header
                .and_then(|v| v["data"]["profile"].as_str())
                .map(String::from),
            label: format!("{model} · {title}{suffix}"),
            id,
        });
        if rows.len() == limit.clamp(1, 200) {
            break;
        }
    }
    Ok(rows)
}

fn native_journal(dir: &Path) -> Option<PathBuf> {
    ["solo.jsonl", "headless.jsonl"]
        .into_iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
}

fn open_read(path: &Path) -> Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path)?;
    if !file.metadata()?.is_file() {
        bail!("session journal is not a regular file");
    }
    Ok(file)
}

fn preview(path: &Path) -> Result<Vec<Value>> {
    let mut reader = BufReader::new(open_read(path)?.take(64 * 1024));
    let mut events = Vec::new();
    for _ in 0..10 {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if let Ok(v) = serde_json::from_str(&line) {
            events.push(v);
        }
    }
    Ok(events)
}

pub struct SavedSession {
    pub id: String,
    pub recovered: bool,
    pub header: Header,
    pub history: Vec<crate::types::Message>,
    pub events: Vec<Value>,
    pub next_request: u64,
    pub epoch: u64,
    raw: Vec<u8>,
    sidecars: BTreeMap<String, Vec<u8>>,
    _lock: SessionLock,
}

impl SavedSession {
    pub fn load(root: &Path, id: &str, workspace: &Path) -> Result<Self> {
        Self::load_inner(root, id, workspace, false)
    }
    /// Desktop recovery never executes recorded calls. Unknown outcomes become
    /// explicit interruption results in the fork; original evidence is untouched.
    pub fn load_desktop(root: &Path, id: &str, workspace: &Path) -> Result<Self> {
        Self::load_inner(root, id, workspace, true)
    }
    fn load_inner(root: &Path, id: &str, workspace: &Path, recover: bool) -> Result<Self> {
        let id = if id == "latest" {
            recent(root, workspace, None)?
                .into_iter()
                .next()
                .context("no native sessions for this workspace")?
                .id
        } else {
            id.to_string()
        };
        if id.is_empty()
            || id.len() > 160
            || id.contains("..")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            bail!("invalid session ID");
        }
        let root = root.canonicalize().context("no recorded sessions")?;
        let dir = root.join(&id).canonicalize().context("session not found")?;
        if dir.parent() != Some(root.as_path()) {
            bail!("session escapes the runs directory");
        }
        let lock = SessionLock::acquire(&dir)?;
        let path = native_journal(&dir).context("only native Solo/headless sessions can resume")?;
        let file = open_read(&path)?;
        if file.metadata()?.len() > JOURNAL_LIMIT {
            bail!("session journal exceeds 32 MiB recovery limit");
        }
        let mut raw = Vec::new();
        file.take(JOURNAL_LIMIT + 1).read_to_end(&mut raw)?;
        if raw.len() as u64 > JOURNAL_LIMIT || !raw.ends_with(b"\n") {
            bail!("session journal is oversized or ends in an incomplete event");
        }
        let mut events: Vec<Value> = raw[..raw.len() - 1]
            .split(|b| *b == b'\n')
            .map(serde_json::from_slice)
            .collect::<std::result::Result<_, _>>()
            .context("damaged session journal")?;
        if events.len() > 50_000 {
            bail!("session exceeds 50000 recovery events");
        }
        let headers: Vec<_> = events
            .iter()
            .filter(|v| v["type"] == "resume_header")
            .collect();
        if headers.len() != 1 {
            bail!("journal has no unique resume header; older sessions remain exportable");
        }
        let header: Header =
            serde_json::from_value(headers[0]["data"].clone()).context("invalid resume header")?;
        if header.format != 1 {
            bail!("unsupported session format");
        }
        if header.workspace.canonicalize()? != workspace.canonicalize()? {
            bail!("session belongs to another workspace");
        }
        let mut turn_open = false;
        let mut ended = false;
        let mut pending = BTreeSet::new();
        let mut next_request = 0;
        let mut epoch = 0;
        let mut sidecars = BTreeMap::new();
        let mut sidecar_bytes: usize = 0;
        for event in &events {
            let d = &event["data"];
            for key in ["content_ref", "messages_ref"] {
                if let Some(reference) = d.get(key) {
                    let (name, bytes) = crate::journal::read_attachment(&dir, reference)?;
                    if let std::collections::btree_map::Entry::Vacant(entry) = sidecars.entry(name)
                    {
                        sidecar_bytes = sidecar_bytes
                            .checked_add(bytes.len())
                            .context("replay state exceeds bounds")?;
                        if sidecar_bytes > SIDECAR_LIMIT {
                            bail!("replay state exceeds 64 MiB");
                        }
                        entry.insert(bytes);
                    }
                }
            }
            match event["type"].as_str() {
                Some("conversation_handoff") => {
                    if turn_open || !pending.is_empty() {
                        bail!("continuation inside an unfinished turn");
                    }
                    let _: crate::continuation::Continuation =
                        serde_json::from_value(d["handoff"].clone())?;
                    ended = true;
                }
                Some("turn_start") => {
                    if turn_open {
                        bail!("session has an unfinished turn; old commands will not be replayed");
                    }
                    turn_open = true;
                }
                Some("turn_end") => {
                    if !turn_open {
                        bail!("session has an unmatched turn end");
                    }
                    if !pending.is_empty() {
                        bail!("turn ended with unresolved tool calls");
                    }
                    turn_open = false;
                    ended = true;
                }
                Some("assistant") => {
                    if !pending.is_empty() {
                        bail!("session has unresolved tool calls");
                    }
                    if let Some(calls) = d["tool_calls"].as_array() {
                        for call in calls {
                            let id = call["id"].as_str().context("invalid tool call")?;
                            if !pending.insert(id.to_string()) {
                                bail!("duplicate pending tool call");
                            }
                        }
                    }
                    if let Some(reference) = d.get("response_items_ref").filter(|v| !v.is_null()) {
                        let hash = reference["sha256"]
                            .as_str()
                            .context("missing replay hash")?;
                        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                            bail!("invalid replay hash");
                        }
                        let name = format!("replay-{hash}.json");
                        if reference["file"].as_str() != Some(&name) {
                            bail!("invalid replay sidecar path");
                        }
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            sidecars.entry(name)
                        {
                            let bytes = crate::journal::read_replay_file(&dir.join(entry.key()))?;
                            if crate::context::sha256_hex(&bytes) != hash {
                                bail!("opaque replay state failed integrity check");
                            }
                            sidecar_bytes = sidecar_bytes
                                .checked_add(bytes.len())
                                .context("replay state exceeds bounds")?;
                            if sidecar_bytes > SIDECAR_LIMIT {
                                bail!("opaque replay state exceeds 64 MiB recovery limit");
                            }
                            entry.insert(bytes);
                        }
                    }
                }
                Some("tool") => {
                    let id = d["tool_call_id"].as_str().context("invalid tool result")?;
                    if !pending.remove(id) {
                        bail!("unmatched recorded tool result");
                    }
                }
                Some("user" | "runtime_observation" | "context_checkpoint")
                    if !pending.is_empty() =>
                {
                    bail!("session has unresolved tool calls")
                }
                Some("context_checkpoint") => {
                    epoch = d["epoch"].as_u64().context("invalid context epoch")?;
                }
                Some("request") => {
                    let id = d["request_id"].as_u64().context("invalid request ID")?;
                    next_request =
                        next_request.max(id.checked_add(1).context("request ID overflow")?);
                }
                _ => {}
            }
        }
        let recovered = turn_open || !pending.is_empty();
        if recovered && recover && turn_open {
            let mut appended = Vec::new();
            for id in &pending {
                appended.push(json_event("tool", serde_json::json!({"tool_call_id":id,"status":"interrupted","result":"status: interrupted\nerror: the previous process ended before recording this tool's result. Its effects are unknown. No recorded command was rerun; inspect the workspace before retrying."})));
            }
            appended.push(json_event("runtime_observation", serde_json::json!({"content":"The previous turn was interrupted. Pending tools were not rerun and their effects may be unknown. Inspect existing changes before continuing; this is not completion evidence."})));
            appended.push(json_event(
                "turn_end",
                serde_json::json!({"outcome":"interrupted","recovered":true}),
            ));
            for event in appended {
                raw.extend(serde_json::to_vec(&event)?);
                raw.push(b'\n');
                events.push(event);
            }
            if raw.len() as u64 > JOURNAL_LIMIT {
                bail!("recovered journal exceeds 32 MiB");
            }
        } else if turn_open || !ended || !pending.is_empty() {
            bail!("session has an unfinished turn or tool call; inspect/export it instead of rerunning old commands");
        }
        let history = crate::journal::replay_events(&path, events.iter())?;
        if history.is_empty() {
            bail!("session has no recoverable conversation");
        }
        Ok(Self {
            id,
            recovered,
            header,
            history,
            events,
            next_request,
            epoch,
            raw,
            sidecars,
            _lock: lock,
        })
    }

    /// Copy the evidence into a fresh private run. The source remains intact.
    pub fn fork(&self, dir: &Path, journal_name: &str) -> Result<()> {
        let _lock = SessionLock::acquire(dir)?;
        write_private(&dir.join(format!("{journal_name}.jsonl")), &self.raw)?;
        for (name, bytes) in &self.sidecars {
            write_private(&dir.join(name), bytes)?;
        }
        Ok(())
    }
}

fn json_event(kind: &str, data: Value) -> Value {
    serde_json::json!({"type":kind,"data":data,"ts_unix":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis()})
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
