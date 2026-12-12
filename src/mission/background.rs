//! Launch a Desktop Mission on its workspace host. The child is the same
//! binary as the bridge. It receives a private, bounded request over a pipe,
//! re-resolves credentials on the host and inherits no interactive grants.
use super::{persistence, Budget, MissionCfg, Options};
use crate::{config, mcp::Registry, provider::Provider, reasoning::Effort, session};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

const MAX_INPUT: u64 = 2 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Role {
    name: String,
    model: String,
    effort: Option<Effort>,
    images: bool,
    signature: String,
}

impl Role {
    fn capture(profile: &config::Profile) -> Self {
        Self {
            name: profile.name.clone(),
            model: profile.model.clone(),
            effort: profile.reasoning_effort,
            images: profile.image_input,
            signature: Provider::from_profile(profile).resume_fingerprint(),
        }
    }

    fn resolve(self) -> Result<config::Profile> {
        let mut profile = config::resolve_profile(&self.name, None)?;
        if profile.transport == config::Transport::Chatgpt {
            profile.model = self.model;
            profile.image_input = self.images;
        }
        profile.reasoning_effort = self.effort;
        ensure!(
            Provider::from_profile(&profile).resume_fingerprint() == self.signature,
            "Mission profile changed during launch"
        );
        Ok(profile)
    }
}

#[derive(Serialize, Deserialize)]
struct Job {
    workspace: PathBuf,
    id: String,
    base: String,
    control: Role,
    worker: Role,
    auditor: Role,
    objective: String,
    budget: Budget,
    max_workers: usize,
    acceptance: Vec<String>,
    resume: Option<String>,
    mcp: Option<String>,
    paused: Vec<String>,
    web: Option<String>,
}

fn id_for(path: &std::path::Path) -> Result<String> {
    let root = session::runs_root();
    let id = path
        .strip_prefix(root)?
        .to_str()
        .context("invalid job path")?;
    Ok(id.to_owned())
}

#[cfg(unix)]
pub(crate) async fn launch(cfg: &MissionCfg) -> Result<()> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let services = cfg.options.mcp.as_ref().context("missing MCP registry")?;
    let job = Job {
        workspace: cfg.repo.clone(),
        id: id_for(&cfg.run_dir)?,
        base: cfg
            .options
            .expected_base
            .clone()
            .context("missing project base")?,
        control: Role::capture(&cfg.control),
        worker: Role::capture(&cfg.worker),
        auditor: Role::capture(cfg.auditor.as_ref().unwrap_or(&cfg.control)),
        objective: cfg.objective.clone(),
        budget: cfg
            .options
            .persistent
            .context("choose a persistent budget")?,
        max_workers: cfg.max_workers,
        acceptance: cfg.options.acceptance.clone(),
        resume: cfg.options.resume.as_deref().map(id_for).transpose()?,
        mcp: services.signature(),
        paused: services
            .inventory()
            .iter()
            .filter(|s| s["paused"] == true)
            .filter_map(|s| s["name"].as_str().map(str::to_owned))
            .collect(),
        web: cfg.web.as_ref().map(|service| service.destination()),
    };
    let data = serde_json::to_vec(&job)?;
    ensure!(
        data.len() <= MAX_INPUT as usize,
        "Mission launch request exceeds 2 MiB"
    );
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .args(["--desktop-protocol", "7", "desktop-mission"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe. The job must survive SSH hangup.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let mut input = child.stdin.take().context("missing launch pipe")?;
    tokio::time::timeout(Duration::from_secs(5), input.write_all(&data)).await??;
    drop(input);
    // Once dispatched, an unconfirmed launch must remain inspectable.
    for _ in 0..200 {
        if cfg.run_dir.join("mission-checkpoint.json").is_file() {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            if cfg.run_dir.join("mission-checkpoint.json").is_file() {
                return Ok(());
            }
            anyhow::bail!("Background launch failed ({status}). Check the host profiles, Git base and permissions.");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    anyhow::bail!(
        "Launch not confirmed. Check Mission {} on the host before retrying.",
        job.id
    )
}

#[cfg(not(unix))]
pub(crate) async fn launch(_: &MissionCfg) -> Result<()> {
    anyhow::bail!("Background Missions require a Unix host")
}

pub async fn run_from_pipe() -> Result<()> {
    use std::io::Read;
    let job: Job = serde_json::from_reader(std::io::stdin().lock().take(MAX_INPUT + 1))
        .context("invalid Desktop Mission")?;
    ensure!(
        (1..=super::MAX_WORKERS).contains(&job.max_workers),
        "invalid worker count"
    );
    let root = session::runs_root();
    let (parent, name) = job.id.split_once('/').context("missing conversation")?;
    let suffix = name.strip_prefix("desktop-").context("invalid job ID")?;
    ensure!(
        parent.starts_with("session-")
            && suffix.len() == 32
            && suffix.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid job ID"
    );
    let run_dir = persistence::resolve(&root, parent)?.join(name);
    let repo = job.workspace.canonicalize()?;
    ensure!(
        super::worktree::preflight(&repo).await? == job.base,
        "project HEAD changed"
    );
    let mut mcp = Registry::load(None)?;
    ensure!(mcp.signature() == job.mcp, "MCP destinations changed");
    for name in &job.paused {
        mcp.pause(name, true)?;
    }
    let web = crate::web::WebService::new(crate::web::load_cfg(None));
    ensure!(
        job.web.as_deref() == Some(web.destination().as_str()),
        "web destination changed"
    );
    let resume = job
        .resume
        .as_deref()
        .map(|id| persistence::resolve(&root, id))
        .transpose()?;
    let limits = config::agent_limits(&repo);
    let cfg = MissionCfg {
        control: job.control.resolve()?,
        worker: job.worker.resolve()?,
        auditor: Some(job.auditor.resolve()?),
        options: Options {
            persistent: Some(Budget::new(job.budget.seconds, job.budget.requests)?),
            acceptance: job.acceptance,
            resume,
            mcp: Some(mcp),
            expected_base: Some(job.base),
            ..Default::default()
        },
        objective: job.objective,
        max_workers: job.max_workers,
        session: name.to_string(),
        repo,
        run_dir: run_dir.clone(),
        keep_worktrees: false,
        request_timeout: Duration::from_millis(limits.request_timeout_ms),
        task_timeout: Duration::from_secs(job.budget.seconds),
        context_budget: limits.context_token_budget,
        context_reserve: limits.context_reserve_tokens,
        control_max_turns: limits.max_turns,
        worker_max_turns: limits.max_turns,
        events: None,
        cancel: None,
        session_approve: None,
        web: Some(web),
        run: 1,
    };
    std::fs::create_dir(&run_dir)?;
    super::run(cfg).await?;
    Ok(())
}
