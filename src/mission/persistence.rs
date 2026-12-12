//! Mission-level supervision. A checkpoint contains contracts and immutable
//! *committed* worker results. Never deserialize commands from a tool log,
//! transplant an agent's history, or reuse a live worktree on recovery.
use super::{plan, worktree, MissionCfg};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MAX_WORKERS: usize = 4;
pub const MAX_SECONDS: u64 = 86_400;
pub const DEFAULT_REQUESTS: usize = 500;
const LIMIT: u64 = 2 * 1024 * 1024;
const FILE: &str = "mission-checkpoint.json";

#[derive(Debug)]
pub(super) struct Exhausted(usize);
impl std::fmt::Display for Exhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "persistent request budget exhausted ({} attempts)",
            self.0
        )
    }
}
impl std::error::Error for Exhausted {}

#[derive(Clone, Default)]
pub struct Options {
    /// Start a separate host process from an interactive Desktop request.
    pub background: bool,
    /// Bind the launch to the exact commit checked by its parent.
    pub expected_base: Option<String>,
    pub persistent: Option<Budget>,
    /// Extra gates supplied by the operator, outside the model's plan.
    pub acceptance: Vec<String>,
    /// Files to restore from the original base in a separate verification tree.
    pub trusted_paths: Vec<String>,
    /// A prior, stopped run. The new mission uses its own fresh run directory.
    pub resume: Option<PathBuf>,
    /// Trusted config explicitly chosen by the CLI, never by the workspace.
    pub config_path: Option<PathBuf>,
    /// Per-connection snapshot with any paused servers. Never serialized.
    pub mcp: Option<crate::mcp::Registry>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Budget {
    pub seconds: u64,
    pub requests: usize,
}
impl Budget {
    pub fn new(seconds: u64, requests: usize) -> Result<Self> {
        ensure!(
            (1..=MAX_SECONDS).contains(&seconds),
            "persistent duration must be 1–86400 seconds"
        );
        ensure!(
            (1..=10_000).contains(&requests),
            "request limit must be 1–10000"
        );
        Ok(Self { seconds, requests })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Finished {
    pub id: String,
    pub base: String,
    pub sha: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Checkpoint {
    format: u32,
    workspace: PathBuf,
    base: String,
    objective: String,
    acceptance: Vec<String>,
    trusted_paths: Vec<String>,
    budget: Budget,
    started: u64,
    requests: usize,
    stage: String,
    plan: Option<plan::MissionPlan>,
    finished: Vec<Finished>,
    // Persist object IDs only. Check logs can contain arbitrary process
    // output and do not belong in the recovery contract.
    #[serde(default)]
    rejected_trees: std::collections::BTreeSet<String>,
    repairs: usize,
    escalations: usize,
    #[serde(default)]
    result: Option<serde_json::Value>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Checkpoint {
    fn save(&self, dir: &Path) -> Result<()> {
        let data = serde_json::to_vec(self)?;
        ensure!(
            data.len() as u64 <= LIMIT,
            "Mission checkpoint exceeds 2 MiB"
        );
        let temp = dir.join(format!(".checkpoint-{:032x}", rand::random::<u128>()));
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.open(&temp)?;
        let mut save = || -> Result<()> {
            f.write_all(&data)?;
            f.sync_all()?;
            fs::rename(&temp, dir.join(FILE))?;
            #[cfg(unix)]
            fs::File::open(dir)?.sync_all()?;
            Ok(())
        };
        if let Err(error) = save() {
            let _ = fs::remove_file(temp);
            return Err(error);
        }
        Ok(())
    }

    fn read(dir: &Path, workspace: &Path) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options
            .open(dir.join(FILE))
            .context("no persistent Mission checkpoint here")?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= LIMIT,
            "invalid Mission checkpoint"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                meta.mode() & 0o077 == 0 && meta.uid() == rustix::process::geteuid().as_raw(),
                "checkpoint must be private and owned by this user"
            );
        }
        let saved: Self =
            serde_json::from_reader(file.take(LIMIT + 1)).context("invalid Mission checkpoint")?;
        ensure!(
            saved.format == 1 && saved.workspace == workspace.canonicalize()?,
            "checkpoint belongs to another workspace or version"
        );
        Budget::new(saved.budget.seconds, saved.budget.requests)?;
        plan::validate_commands(&saved.acceptance)?;
        plan::validate_trusted(&saved.trusted_paths)?;
        ensure!(
            saved.rejected_trees.len() <= 1024
                && saved
                    .rejected_trees
                    .iter()
                    .all(|id| matches!(id.len(), 40 | 64)
                        && id.bytes().all(|b| b.is_ascii_hexdigit())),
            "invalid rejected tree list"
        );
        if let Some(plan) = &saved.plan {
            plan::validate_shape(plan)?;
            ensure!(
                plan.base_commit == saved.base,
                "checkpoint plan base mismatch"
            );
            let mut completed = std::collections::HashSet::new();
            for t in &saved.finished {
                let contract = plan
                    .tasks
                    .iter()
                    .find(|c| c.id == t.id)
                    .context("unknown checkpoint task")?;
                ensure!(
                    contract.depends_on.iter().all(|id| completed.contains(id))
                        && completed.insert(t.id.clone()),
                    "checkpoint tasks out of order"
                );
                ensure!(
                    [&t.base, &t.sha]
                        .into_iter()
                        .all(|s| matches!(s.len(), 40 | 64)
                            && s.bytes().all(|b| b.is_ascii_hexdigit())),
                    "invalid checkpoint commit"
                );
            }
        } else {
            ensure!(saved.finished.is_empty(), "missing checkpoint plan");
        }
        Ok(saved)
    }
}

fn valid_id_part(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Resolve only a direct CLI run or a conversation's child mission. Reject
/// aliases through symlinks instead of accepting arbitrary JSON filenames.
pub fn resolve(root: &Path, id: &str) -> Result<PathBuf> {
    let parts = id.split('/').collect::<Vec<_>>();
    ensure!(
        (1..=2).contains(&parts.len()) && parts.into_iter().all(valid_id_part),
        "choose a Mission run ID or conversation/Mission ID"
    );
    let path = root.canonicalize()?.join(id);
    ensure!(
        path.is_dir() && path.canonicalize()? == path,
        "invalid Mission directory"
    );
    Ok(path)
}

pub fn request_stop(dir: &Path) -> Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(dir.join("stop-requested")) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Resolve HEAD once for a group of checkpoints. A deleted Git base never
/// hides a running process from --stop, but prevents an unsafe restart.
pub async fn status(dir: &Path, workspace: &Path) -> Result<serde_json::Value> {
    let head = worktree::head(workspace).await.ok();
    status_at(dir, workspace, head.as_deref())
}

pub(crate) fn status_at(
    dir: &Path,
    workspace: &Path,
    head: Option<&str>,
) -> Result<serde_json::Value> {
    describe(dir, Checkpoint::read(dir, workspace)?, head)
}

fn describe(dir: &Path, s: Checkpoint, head: Option<&str>) -> Result<serde_json::Value> {
    let active = crate::session::SessionLock::is_active(dir)?;
    // The runner may have published its terminal result between reading the
    // snapshot and checking its lock. Never offer to resume that stale copy.
    let s = if !active && s.result.is_none() {
        Checkpoint::read(dir, &s.workspace)?
    } else {
        s
    };
    let resuming = crate::session::SessionLock::is_resuming(dir)?;
    let base_matches = Some(s.base.as_str()) == head;
    let resumable = !active && !resuming && s.stage != "Accepted" && base_matches;
    Ok(serde_json::json!({
        "stage":s.stage, "active":active, "stop_requested":dir.join("stop-requested").exists(),
        "resumable":resumable, "resuming":resuming, "base_matches":base_matches,
        "seconds":s.budget.seconds,"elapsed_seconds":s.result.as_ref().and_then(|r|r["elapsed_ms"].as_u64()).map_or_else(|| now().saturating_sub(s.started),|v|v/1000),"requests":s.requests,"max_requests":s.budget.requests,
        "repairs":s.repairs, "escalations":s.escalations,
        "completed":s.finished.iter().map(|t| &t.id).collect::<Vec<_>>(),
        "result":s.result,"total":s.plan.map(|p|p.tasks.len()), "base":s.base, "started":s.started
    }))
}

pub struct RunEntry {
    pub id: String,
    pub title: String,
    pub status: serde_json::Value,
}

pub struct Recent {
    pub runs: Vec<RunEntry>,
    pub omitted: usize,
    pub scan_truncated: bool,
}

/// Only look at run directories and the direct mission children of chat
/// sessions. Never descend into worktrees, projects or symbolic links.
pub async fn recent(root: &Path, workspace: &Path) -> Result<Recent> {
    let head = worktree::head(workspace).await.ok();
    let root = root.to_path_buf();
    let workspace = workspace.to_path_buf();
    tokio::task::spawn_blocking(move || scan(&root, &workspace, head.as_deref())).await?
}

fn scan(root: &Path, workspace: &Path, head: Option<&str>) -> Result<Recent> {
    // Bound both discovery work and memory even on a long-lived host.
    let mut kept = std::collections::BTreeMap::new();
    let mut dirs = vec![];
    if root.try_exists()? {
        dirs.push((root.canonicalize()?, None::<String>));
    }
    let mut scanned = 0;
    let mut scan_truncated = false;
    let mut omitted = 0;
    'scan: while let Some((parent, session)) = dirs.pop() {
        for entry in fs::read_dir(&parent)? {
            if scanned == 50_000 {
                scan_truncated = true;
                break 'scan;
            }
            scanned += 1;
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !valid_id_part(&name) {
                continue;
            }
            let id = match &session {
                Some(session) if name.starts_with("desktop-") || name.starts_with("mission-") => {
                    format!("{session}/{name}")
                }
                None if name.starts_with("m-") => name,
                None if name.starts_with("session-") || name.starts_with("tui-") => {
                    dirs.push((entry.path(), Some(name)));
                    continue;
                }
                _ => continue,
            };
            let dir = entry.path();
            let Ok(saved) = Checkpoint::read(&dir, workspace) else {
                continue;
            };
            let started = saved.started;
            let title = saved
                .objective
                .trim_start_matches("USER MISSION OBJECTIVE:\n")
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(120)
                .collect();
            let Ok(mut status) = describe(&dir, saved, head) else {
                continue;
            };
            status["id"] = id.clone().into();
            // The detailed result stays behind --status. Do not print
            // objectives, operator commands or logs in the CLI run index.
            status.as_object_mut().unwrap().remove("result");
            kept.insert((started, id.clone()), RunEntry { id, title, status });
            if kept.len() > 100 {
                kept.pop_first();
                omitted += 1;
            }
        }
    }
    Ok(Recent {
        runs: kept.into_values().rev().collect(),
        omitted,
        scan_truncated,
    })
}

/// All roles reserve from the same allowance before each provider attempt,
/// including a retry. Concurrent workers cannot overspend the last slot.
pub(crate) struct Supervisor {
    dir: PathBuf,
    data: Mutex<Checkpoint>,
    _writer: crate::session::SessionLock,
    _source: Option<crate::session::SessionLock>,
    events: Option<crate::events::Sink>,
    run: u64,
}

impl Supervisor {
    pub(super) async fn start(cfg: &mut MissionCfg) -> Result<Option<Arc<Self>>> {
        let Some(budget) = cfg.options.persistent else {
            ensure!(
                cfg.options.resume.is_none(),
                "resuming requires a new persistent budget"
            );
            return Ok(None);
        };
        Budget::new(budget.seconds, budget.requests)?;
        let writer = crate::session::SessionLock::acquire(&cfg.run_dir)?;
        ensure!(
            !cfg.run_dir.join(FILE).exists(),
            "choose a fresh Mission directory"
        );
        let base = worktree::preflight(&cfg.repo).await?;
        ensure!(
            cfg.options
                .expected_base
                .as_ref()
                .is_none_or(|expected| expected == &base),
            "HEAD changed during Mission launch"
        );
        let mut data = Checkpoint {
            format: 1,
            workspace: cfg.repo.canonicalize()?,
            base,
            objective: cfg.objective.clone(),
            budget,
            acceptance: cfg.options.acceptance.clone(),
            trusted_paths: cfg.options.trusted_paths.clone(),
            started: now(),
            stage: "Starting".into(),
            requests: 0,
            plan: None,
            finished: vec![],
            rejected_trees: Default::default(),
            repairs: 0,
            escalations: 0,
            result: None,
        };
        let mut source = None;
        if let Some(dir) = &cfg.options.resume {
            source = Some(crate::session::SessionLock::reserve_resume(dir)?);
            let prior = Checkpoint::read(dir, &cfg.repo)?;
            ensure!(prior.stage != "Accepted", "Mission already accepted");
            ensure!(
                prior.base == data.base,
                "HEAD changed since checkpoint; start a fresh Mission"
            );
            ensure!(
                cfg.options.acceptance.is_empty() || cfg.options.acceptance == prior.acceptance,
                "resume keeps original operator checks"
            );
            data.objective = prior.objective;
            ensure!(
                cfg.options.trusted_paths.is_empty(),
                "resume keeps original trusted paths"
            );
            data.trusted_paths = prior.trusted_paths;
            cfg.options.trusted_paths.clone_from(&data.trusted_paths);
            data.acceptance = prior.acceptance;
            data.plan = prior.plan;
            data.finished = prior.finished;
            data.rejected_trees = prior.rejected_trees;
            cfg.objective.clone_from(&data.objective);
            cfg.options.acceptance.clone_from(&data.acceptance);
        }
        cfg.task_timeout = Duration::from_secs(budget.seconds);
        data.save(&cfg.run_dir)?;
        Ok(Some(Arc::new(Self {
            dir: cfg.run_dir.clone(),
            data: Mutex::new(data),
            _writer: writer,
            _source: source,
            events: cfg.events.clone(),
            run: cfg.run,
        })))
    }

    fn change(&self, update: impl FnOnce(&mut Checkpoint) -> Result<()>) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        update(&mut data)?;
        data.save(&self.dir).context("persist Mission progress")?;
        if let Some(tx) = &self.events {
            let _ = tx.send(crate::events::UiEvent::MissionProgress {
                run: self.run,
                seconds: data.budget.seconds,
                used: data.requests,
                limit: data.budget.requests,
                repairs: data.repairs,
                completed: data.finished.len(),
                total: data.plan.as_ref().map_or(0, |p| p.tasks.len()),
            });
        }
        Ok(())
    }

    pub(super) async fn stop_requested(&self) {
        while !self.dir.join("stop-requested").exists() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    pub(crate) fn reserve(&self) -> Result<()> {
        self.change(|s| {
            if s.requests >= s.budget.requests {
                bail!(Exhausted(s.requests));
            }
            s.requests += 1;
            Ok(())
        })
    }

    pub(super) fn restored(&self) -> (String, Option<plan::MissionPlan>, Vec<Finished>) {
        let data = self.data.lock().unwrap();
        (data.base.clone(), data.plan.clone(), data.finished.clone())
    }

    pub(super) fn rejected(&self) -> std::collections::BTreeSet<String> {
        self.data.lock().unwrap().rejected_trees.clone()
    }

    pub(super) fn reject(&self, tree: &str) -> Result<()> {
        self.change(|data| {
            ensure!(
                data.rejected_trees.len() < 1024,
                "rejection history full, start a new Mission"
            );
            data.rejected_trees.insert(tree.to_owned());
            Ok(())
        })
    }

    pub(super) fn plan(&self, plan: &plan::MissionPlan) -> Result<()> {
        self.change(|s| {
            s.plan = Some(plan.clone());
            Ok(())
        })
    }

    pub(super) fn stage(&self, stage: &str, repairs: usize, escalations: usize) -> Result<()> {
        self.change(|s| {
            s.stage = stage.into();
            s.repairs = repairs;
            s.escalations = escalations;
            Ok(())
        })
    }

    pub(super) fn finish(&self, report: &super::MissionReport, cancelled: bool) -> Result<()> {
        self.change(|s| {
            s.stage = if cancelled {
                "Cancelled"
            } else if report.accepted_sha.is_some() {
                "Accepted"
            } else {
                "Failed"
            }
            .into();
            s.repairs = report.repairs;
            s.escalations = report.escalations;
            s.result = Some(serde_json::json!({
                "outcome": crate::provider::truncate(&report.outcome, 2000),
                "branch": report.branch,
                "accepted_sha": report.accepted_sha,
                "elapsed_ms": report.elapsed_ms
            }));
            Ok(())
        })
    }

    pub(super) fn finished(&self, task: Finished) -> Result<()> {
        if self
            .data
            .lock()
            .unwrap()
            .finished
            .iter()
            .any(|f| f.id == task.id && f.sha == task.sha && f.base == task.base)
        {
            return Ok(());
        }
        self.change(|s| {
            if let Some(saved) = s.finished.iter_mut().find(|t| t.id == task.id) {
                *saved = task;
            } else {
                s.finished.push(task);
            }
            Ok(())
        })
    }
}
