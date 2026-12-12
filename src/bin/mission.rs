//! sui-mission: interactive and detached multi-agent execution.
//!
//! strong-profile orchestrator → homogeneous cheap-profile workers →
//! deterministic validation → integration → strong-profile audit.
//! Explicitly selected — this is never the default path.
//!
//! --compare runs three strategies (strong-only, cheap-only, mission) in
//! SEPARATE disposable envs cloned from the same committed base, with a
//! fixed external acceptance suite frozen before any strategy runs.
//! Mission-internal checks never define the yardstick.

use anyhow::{Context, Result};
use clap::Parser;
use serde_json::Value;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sui::agent::{Agent, Identity, Limits};
use sui::config::{self, Profile};
use sui::context;
use sui::journal::Journal;
use sui::mission::{self, worktree};
use sui::permission::Gate;
use sui::provider::Provider;
use sui::tools::bash::spawn_bounded;
use sui::tools::ToolContext;

#[derive(Parser)]
#[command(
    name = "sui-mission",
    version,
    about = "Coordinate work in isolated Git worktrees and verify the merged result",
    after_help = "Examples\n  sui-mission --control-profile codex --worker-profile codex --task \"Fix the parser\" --acceptance \"cargo test\"\n  sui-mission --list\n  sui-mission --status RUN_ID\n  sui-mission --persistent --control-profile codex --worker-profile codex --resume RUN_ID --minutes 60\n\nMission commands run as your OS user. Only run trusted projects."
)]
struct Cli {
    /// Strong native model profile (orchestrator + auditor + escalation)
    #[arg(long, required_unless_present_any = ["status", "stop", "list"])]
    control_profile: Option<String>,
    /// Cheap native model profile (homogeneous worker pool)
    #[arg(long, required_unless_present_any = ["status", "stop", "list"])]
    worker_profile: Option<String>,
    /// Native auditor profile (default: follows the control plane)
    #[arg(long)]
    auditor_profile: Option<String>,
    /// Mission objective
    #[arg(long, required_unless_present_any = ["resume", "status", "stop", "list"], conflicts_with_all=["resume","status","stop","list"])]
    task: Option<String>,
    /// Keep repairing and verifying until accepted, blocked, stopped or out of budget
    #[arg(long, conflicts_with = "compare")]
    persistent: bool,
    /// Mission-wide wall-clock budget (1–1440 minutes, default 1440)
    #[arg(long, requires="persistent", value_parser=clap::value_parser!(u64).range(1..=1440))]
    minutes: Option<u64>,
    /// Provider attempt cap shared by all agents and retries (default 500)
    #[arg(long, requires = "persistent")]
    max_requests: Option<usize>,
    /// Start a fresh budget from a stopped checkpoint. Revalidate committed work
    #[arg(long, requires="persistent", conflicts_with_all=["status","stop","acceptance","trusted_path"])]
    resume: Option<String>,
    /// List up to 100 recent persistent Missions for this checkout, including Desktop and TUI
    #[arg(long, conflicts_with_all=["status","stop","persistent","compare","resume"])]
    list: bool,
    /// Show JSON status for a persistent run ID, without contacting a provider
    #[arg(long, conflicts_with_all=["stop","persistent","compare"])]
    status: Option<String>,
    /// Ask an active persistent run on this host to stop (keeps its worktrees)
    #[arg(long, conflicts_with_all=["persistent","compare"])]
    stop: Option<String>,
    /// Run on this host after the terminal closes. Unattended prompts are denied
    #[arg(long, requires = "persistent")]
    detach: bool,
    #[arg(long, hide = true, requires = "detach")]
    detached_id: Option<u128>,
    /// Repository root (original checkout is never modified)
    #[arg(long)]
    workspace: Option<PathBuf>,
    /// Config file containing profiles (else ~/.config/sui/config.toml)
    #[arg(long)]
    config: Option<PathBuf>,
    /// Simultaneous worker cap per independent wave (1–4)
    #[arg(long, default_value = "1")]
    max_workers: usize,
    /// Run the three-strategy comparison in isolated disposable envs
    #[arg(long)]
    compare: bool,
    /// External acceptance command, repeatable — frozen BEFORE any
    /// strategy runs; applied identically to every candidate. Without
    /// this, --compare has no independent yardstick.
    #[arg(long)]
    acceptance: Vec<String>,
    /// Paths restored from the candidate's base commit before external
    /// acceptance runs — a candidate that weakens the tests gains no
    /// advantage. Repeatable. (Tests absent from base should be kept
    /// outside the repo and referenced by absolute path instead.)
    #[arg(long)]
    trusted_path: Vec<String>,
    /// Comparison trials; strategy order rotates per trial
    #[arg(long, default_value = "1")]
    trials: usize,
    /// Keep mission worktrees after acceptance
    #[arg(long)]
    keep_worktrees: bool,
}

#[derive(Clone, Copy)]
enum Strat {
    StrongOnly,
    CheapOnly,
    Mission,
}

#[derive(Default)]
struct TrialRow {
    strategy: String,
    outcome: String,
    candidate_sha: Option<String>,
    external: Vec<String>,
    ext_pass: Option<bool>,
    control: mission::UsageAgg,
    worker: mission::UsageAgg,
    elapsed_ms: u128,
    repairs: usize,
    escalations: usize,
}

/// Fresh disposable env: a real clone at the committed base. Linked
/// worktrees share objects/refs, so strategies never share a repo —
/// neither can inspect another's solution branches or history.
async fn fresh_env(orig: &Path, dir: &Path) -> Result<PathBuf> {
    let out = tokio::process::Command::new("git")
        .arg("clone")
        .arg("--quiet")
        .arg(orig)
        .arg(dir)
        .output()
        .await?;
    if !out.status.success() {
        anyhow::bail!("env clone failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(dir.to_path_buf())
}

struct Services {
    web: sui::web::WebCfg,
    mcp: sui::mcp::Registry,
}

/// Single-agent strategy (strong-only or cheap-only): one agent in its own
/// worktree on the env clone, generic worker contract, no orchestration.
async fn solo(
    env: &Path,
    run_dir: &Path,
    journal_name: &str,
    session: &str,
    prof: &Profile,
    task: &str,
    services: &Services,
) -> Result<TrialRow> {
    let t0 = Instant::now();
    let base = worktree::head(env).await?;
    let wt = worktree::worktrees_dir(run_dir).join(journal_name);
    let branch = format!("sui-{journal_name}-{session}");
    worktree::add(env, &wt, &branch, &base).await?;
    let al = sui::config::agent_limits(env);
    let mut a = Agent::new(
        Provider::from_profile(prof),
        ToolContext {
            workspace: wt.clone(),
            bash_timeout: Duration::from_millis(al.bash_timeout_ms),
            bash_timeout_max: Duration::from_millis(al.bash_timeout_max_ms),
            web: Some(sui::web::WebService::new(services.web.clone())),
            canon_root: std::sync::OnceLock::new(),
            ui: std::sync::OnceLock::new(),
            code_intel: Default::default(),
            code_context: Default::default(),
            tool_outputs: Default::default(),
        },
        Gate::new(true),
        Journal::open_named(run_dir, journal_name)?,
        Limits {
            max_turns: al.max_turns,
            context_budget: al.context_token_budget,
            context_reserve: al.context_reserve_tokens,
            compact_context: al.context_compaction,
            request_timeout: Duration::from_millis(al.request_timeout_ms),
        },
        Identity {
            session_id: session.to_string(),
            agent_id: journal_name.to_string(),
            role: "worker".into(), // it implements; family shown by profile
            base_url: prof.base_url.clone(),
            model: prof.model.clone(),
            cache_key_fingerprint: prof
                .prompt_cache_key
                .as_ref()
                .map(|k| context::sha256_hex(k.as_bytes())),
        },
    )
    .with_mcp(services.mcp.clone());
    a.set_quiet(true);
    a.run_turn(&format!(
        "Implement this objective in this repository worktree:\n{task}\n\
         Make the changes, verify they work, and reply with a one-line summary."
    ))
    .await?;
    // git failures propagate — a failed diff/commit is an infrastructure
    // error, not "the model changed nothing" (same contract as run_turn)
    let changed = worktree::changed_files(&wt, &base)
        .await
        .context("inspect worktree changes")?;
    let sha = worktree::commit_all(&wt, journal_name)
        .await
        .context("commit candidate changes")?;
    let mut usage = mission::UsageAgg::default();
    use std::io::BufRead;
    let file = std::fs::File::open(run_dir.join(format!("{journal_name}.jsonl")))?;
    for line in std::io::BufReader::new(file).lines() {
        let line = line?;
        let e: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if e["type"] != "request" {
            continue;
        }
        usage.add_priced(&e["data"]["usage"], prof);
    }
    let (control, worker) = if journal_name.starts_with("strong-") {
        (usage, mission::UsageAgg::default())
    } else {
        (mission::UsageAgg::default(), usage)
    };
    Ok(TrialRow {
        strategy: journal_name.to_string(),
        outcome: if changed.is_empty() {
            "no_changes".into()
        } else {
            format!("changed {} files", changed.len())
        },
        candidate_sha: Some(sha),
        external: vec![],
        ext_pass: None,
        control,
        worker,
        elapsed_ms: t0.elapsed().as_millis(),
        repairs: 0,
        escalations: 0,
    })
}

/// External acceptance suite — the frozen yardstick. Trusted paths are
/// restored from `base` first (tests frozen with the criteria); identical
/// commands run on every candidate directory.
async fn external_acceptance(
    dir: &Path,
    cmds: &[String],
    trusted: &[String],
    base: &str,
) -> (Vec<String>, Option<bool>) {
    let mut rows = vec![];
    for p in trusted {
        let o = tokio::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["--literal-pathspecs", "checkout", base, "--", p])
            .output()
            .await;
        match o {
            Ok(o) if o.status.success() => {}
            Ok(o) => rows.push(format!(
                "trusted-path {p}: not present at base ({})",
                String::from_utf8_lossy(&o.stderr).trim()
            )),
            Err(e) => rows.push(format!("trusted-path {p}: {e}")),
        }
    }
    let mut all_ok = rows.is_empty();
    for cmd in cmds {
        match spawn_bounded(
            dir,
            cmd,
            Duration::from_secs(120),
            Duration::from_secs(300),
            std::future::pending(),
            None,
        )
        .await
        {
            Ok(o) => {
                if o.code != Some(0) {
                    all_ok = false;
                }
                rows.push(format!("{cmd}: exit {:?}", o.code));
            }
            Err(e) => {
                all_ok = false;
                rows.push(format!("{cmd}: error {e:#}"));
            }
        }
    }
    (rows, if cmds.is_empty() { None } else { Some(all_ok) })
}

fn known_count(tokens: u64, known: u64, requests: u64) -> String {
    if known == 0 {
        "unknown".into()
    } else if known == requests {
        tokens.to_string()
    } else {
        format!("{tokens} ({known}/{requests})")
    }
}

fn rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find(|l| l.starts_with("VmRSS"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .unwrap_or(0)
}

/// Start a separate session without shell parsing or an inherited terminal.
/// The launcher returns only once there is an inspectable checkpoint.
#[cfg(unix)]
async fn detach(root: &Path, id: u128) -> Result<()> {
    use std::process::Stdio;
    let session = format!("m-{id:032x}");
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .arg("--detached-id")
        .arg(id.to_string())
        .args(std::env::args_os().skip(1))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe and accesses no inherited Rust state.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    for _ in 0..200 {
        if root
            .join(&session)
            .join("mission-checkpoint.json")
            .is_file()
        {
            println!("{session}");
            eprintln!("Inspect with sui-mission --status {session} or stop with sui-mission --stop {session}");
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            anyhow::bail!("Mission exited before confirming startup ({status}). Inspect {session} or run in the foreground.");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Startup may be blocked on the filesystem. Always return its ID so an
    // operator can inspect or stop it without accidentally starting it twice.
    anyhow::bail!(
        "Mission startup unconfirmed. Check sui-mission --status {session} before retrying."
    )
}

#[cfg(not(unix))]
async fn detach(_: &Path, _: u128) -> Result<()> {
    anyhow::bail!("detached Mission execution requires Unix")
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    anyhow::ensure!(cli.trials >= 1, "provide at least one trial");
    let repo = cli
        .workspace
        .unwrap_or(std::env::current_dir()?)
        .canonicalize()?;
    let root = sui::session::runs_root();
    if cli.list {
        let recent = mission::persistence::recent(&root, &repo).await?;
        let index = serde_json::json!({
            "runs":recent.runs.into_iter().map(|r|r.status).collect::<Vec<_>>(),
            "omitted":recent.omitted,"scan_truncated":recent.scan_truncated
        });
        println!("{}", serde_json::to_string_pretty(&index)?);
        return Ok(());
    }
    if let Some(id) = cli.status.as_ref().or(cli.stop.as_ref()) {
        let dir = mission::persistence::resolve(&root, id)?;
        let mut info = mission::persistence::status(&dir, &repo).await?;
        if cli.stop.is_some() {
            anyhow::ensure!(info["active"] == true, "Mission is not running");
            mission::persistence::request_stop(&dir)?;
            info["stop_requested"] = true.into();
        }
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    let resume = cli
        .resume
        .as_ref()
        .map(|id| mission::persistence::resolve(&root, id))
        .transpose()?;
    let task = cli
        .task
        .unwrap_or_else(|| format!("Resume {}", cli.resume.as_deref().unwrap_or_default()));
    anyhow::ensure!(
        !task.trim().is_empty() && task.len() <= 128 * 1024,
        "provide an objective up to 128 KiB"
    );
    let persistent = cli
        .persistent
        .then(|| {
            mission::Budget::new(
                cli.minutes.unwrap_or(1440) * 60,
                cli.max_requests
                    .unwrap_or(mission::persistence::DEFAULT_REQUESTS),
            )
        })
        .transpose()?;
    anyhow::ensure!(
        (1..=mission::MAX_WORKERS).contains(&cli.max_workers),
        "choose 1–4 workers"
    );
    mission::plan::validate_trusted(&cli.trusted_path)?;
    anyhow::ensure!(
        cli.trusted_path.is_empty() || !cli.acceptance.is_empty(),
        "--trusted-path requires --acceptance"
    );
    mission::plan::validate_commands(&cli.acceptance)?;
    config::validate_native_config(cli.config.as_deref(), &repo)?;
    let control = config::resolve_profile(
        cli.control_profile
            .as_deref()
            .context("--control-profile required")?,
        cli.config.as_deref(),
    )?;
    let worker = config::resolve_profile(
        cli.worker_profile
            .as_deref()
            .context("--worker-profile required")?,
        cli.config.as_deref(),
    )?;
    let auditor = cli
        .auditor_profile
        .as_deref()
        .map(|name| config::resolve_profile(name, cli.config.as_deref()))
        .transpose()?;
    let services = Services {
        mcp: sui::mcp::Registry::load(cli.config.as_deref())?,
        web: sui::web::load_cfg(cli.config.as_deref()),
    };
    if !cli.trusted_path.is_empty() {
        worktree::verify_trusted(&repo, &worktree::preflight(&repo).await?, &cli.trusted_path)
            .await?;
    }
    let max_workers = cli.max_workers;
    let id = cli.detached_id.unwrap_or_else(rand::random::<u128>);
    let session = format!("m-{id:032x}");
    if cli.detach && cli.detached_id.is_none() {
        worktree::preflight(&repo).await?;
        // A fresh process, argv preserved verbatim. Never fork a live runtime
        // into user work or ask a shell to parse a task again.
        if let Some(dir) = &resume {
            let status = mission::persistence::status(dir, &repo).await?;
            anyhow::ensure!(
                status["resumable"] == true && status["base"] == worktree::head(&repo).await?,
                "checkpoint is active, accepted or its base changed"
            );
        }
        return detach(&root, id).await;
    }
    let run_dir = root.join(&session);
    std::fs::create_dir_all(&root)?;
    std::fs::create_dir(&run_dir)?;

    eprintln!("mission {session}");
    if let Some(b) = persistent {
        eprintln!(
            "  persistent: {}s · {} provider attempts · up to {max_workers} workers",
            b.seconds, b.requests
        );
    }
    eprintln!("  control: native:{} → {}", control.name, control.model);
    eprintln!("  worker:  native:{} → {}", worker.name, worker.model);
    if let Some(a) = &auditor {
        eprintln!("  auditor: native:{} → {}", a.name, a.model);
    }
    let verified = control.credentials_available()
        && worker.credentials_available()
        && auditor.as_ref().is_none_or(Profile::credentials_available);
    if !verified {
        eprintln!("  warning: credentials missing — report will be UNVERIFIED");
    }
    if cli.compare && cli.acceptance.is_empty() {
        eprintln!("  warning: --compare without --acceptance has no independent yardstick");
    }

    let mission_cfg = |env: &Path, rd: &Path, sess: &str| {
        let al = sui::config::agent_limits(env);
        mission::MissionCfg {
            options: mission::Options {
                background: false,
                expected_base: None,
                persistent,
                resume: resume.clone(),
                config_path: cli.config.clone(),
                mcp: Some(services.mcp.clone()),
                trusted_paths: if cli.compare {
                    vec![]
                } else {
                    cli.trusted_path.clone()
                },
                acceptance: if cli.compare {
                    vec![]
                } else {
                    cli.acceptance.clone()
                },
            },
            repo: env.to_path_buf(),
            run_dir: rd.to_path_buf(),
            control: control.clone(),
            worker: worker.clone(),
            auditor: auditor.clone(),
            objective: task.clone(),
            max_workers,
            session: sess.to_string(),
            keep_worktrees: true, // compare envs are disposable; keep candidates
            request_timeout: Duration::from_millis(al.request_timeout_ms),
            task_timeout: Duration::from_secs(900),
            context_budget: al.context_token_budget,
            context_reserve: al.context_reserve_tokens,
            control_max_turns: al.max_turns,
            worker_max_turns: al.max_turns,
            events: None,
            cancel: None,
            session_approve: None,
            web: Some(sui::web::WebService::new(services.web.clone())),
            run: 1,
        }
    };

    let mut rows: Vec<TrialRow> = vec![];

    if cli.compare {
        let (control_p, worker_p) = (&control, &worker);
        // strategies rotate per trial so order effects are visible
        let order = [Strat::StrongOnly, Strat::CheapOnly, Strat::Mission];
        for trial in 0..cli.trials {
            for k in 0..3 {
                let s = order[(k + trial) % 3];
                let name = match s {
                    Strat::StrongOnly => "strong-only",
                    Strat::CheapOnly => "cheap-only",
                    Strat::Mission => "mission",
                };
                eprintln!("· trial {trial} strategy {name}");
                let env = run_dir.join("envs").join(format!("{name}-t{trial}"));
                let env = fresh_env(&repo, &env).await?;
                let env_base = worktree::head(&env).await?;
                let mrd = run_dir.join(format!("m{trial}-{name}"));
                std::fs::create_dir_all(&mrd)?;

                let mut row = match s {
                    Strat::StrongOnly => {
                        solo(
                            &env,
                            &mrd,
                            &format!("strong-{trial}"),
                            &session,
                            control_p,
                            &task,
                            &services,
                        )
                        .await?
                    }
                    Strat::CheapOnly => {
                        solo(
                            &env,
                            &mrd,
                            &format!("cheap-{trial}"),
                            &session,
                            worker_p,
                            &task,
                            &services,
                        )
                        .await?
                    }
                    Strat::Mission => {
                        let r = mission::run(mission_cfg(
                            &env,
                            &mrd,
                            &format!("{session}-{name}-t{trial}"),
                        ))
                        .await?;
                        let mut row = TrialRow {
                            strategy: name.into(),
                            outcome: r.outcome.clone(),
                            candidate_sha: r.accepted_sha.clone(),
                            external: vec![],
                            ext_pass: None,
                            control: r.control_usage,
                            worker: r.worker_usage,
                            elapsed_ms: r.elapsed_ms,
                            repairs: r.repairs,
                            escalations: r.escalations,
                        };
                        // external acceptance on the integrated candidate
                        let integ = mrd.join("worktrees/integration");
                        let (ext, pass) = external_acceptance(
                            &integ,
                            &cli.acceptance,
                            &cli.trusted_path,
                            &env_base,
                        )
                        .await;
                        row.external = ext;
                        row.ext_pass = pass;
                        row
                    }
                };
                if !matches!(s, Strat::Mission) {
                    // solo candidate dir = its worktree
                    let wt = worktree::worktrees_dir(&mrd).join(match s {
                        Strat::StrongOnly => format!("strong-{trial}"),
                        _ => format!("cheap-{trial}"),
                    });
                    let (ext, pass) =
                        external_acceptance(&wt, &cli.acceptance, &cli.trusted_path, &env_base)
                            .await;
                    row.external = ext;
                    row.ext_pass = pass;
                }
                rows.push(row);
            }
        }
    } else {
        // plain mission in the user's repo: the integration branch IS the
        // deliverable; original checkout stays untouched.
        let cfg = mission::MissionCfg {
            keep_worktrees: cli.keep_worktrees,
            ..mission_cfg(&repo, &run_dir, &session)
        };
        let r = mission::run(cfg).await?;
        let row = TrialRow {
            strategy: "mission".into(),
            outcome: r.outcome.clone(),
            candidate_sha: r.accepted_sha.clone(),
            external: r
                .operator_checks
                .iter()
                .map(|item| format!("{}: {}", item["cmd"], item["ok"]))
                .collect(),
            ext_pass: if r.operator_checks.is_empty() {
                None
            } else {
                Some(r.operator_checks.iter().all(|x| x["ok"] == true))
            },
            control: r.control_usage,
            worker: r.worker_usage,
            elapsed_ms: r.elapsed_ms,
            repairs: r.repairs,
            escalations: r.escalations,
        };
        if let (Some(b), Some(sha)) = (&r.branch, &r.accepted_sha) {
            eprintln!("· accepted candidate: {b} @ {sha}");
        }
        rows.push(row);
    }

    // ── report ──────────────────────────────────────────────────────
    let mut out = String::new();
    macro_rules! p {
        ($($a:tt)*) => {{ let _ = writeln!(out, $($a)*); }};
    }
    p!("# mission {session}");
    p!("objective: {}", task);
    p!(
        "repo: {} (compare envs are disposable clones of committed state)",
        repo.display()
    );
    p!(
        "operator checks: {}",
        if cli.resume.is_some() {
            "preserved from checkpoint".into()
        } else if cli.acceptance.is_empty() {
            "none provided".into()
        } else {
            cli.acceptance.join(" && ")
        }
    );
    p!("");

    p!("| strategy | outcome | ext accept | sha | reqs(c/w) | cached(c/w) | cost | elapsed | repairs | escal |");
    p!("|---|---|---|---|---|---|---|---|---|---|");
    for r in &rows {
        let cost = r
            .control
            .total_cost(&r.worker)
            .map_or_else(|| "unknown".into(), |total| format!("${total:.6}"));
        p!(
            "| {} | {} | {} | {} | {}/{} | {}/{} | {} | {}ms | {} | {} |",
            r.strategy,
            r.outcome,
            r.ext_pass
                .map(|b| if b { "PASS" } else { "FAIL" }.to_string())
                .unwrap_or("—".into()),
            r.candidate_sha
                .as_deref()
                .map(|s| &s[..8.min(s.len())])
                .unwrap_or("—"),
            r.control.requests,
            r.worker.requests,
            known_count(
                r.control.cache_read,
                r.control.cache_read_known,
                r.control.requests
            ),
            known_count(
                r.worker.cache_read,
                r.worker.cache_read_known,
                r.worker.requests
            ),
            cost,
            r.elapsed_ms,
            r.repairs,
            r.escalations,
        );
        for e in &r.external {
            p!("  - {} ext: {}", r.strategy, e);
        }
    }
    p!("");
    p!(
        "telemetry: control {}/{} complete, worker {}/{} complete",
        rows.iter().map(|r| r.control.telemetry_known).sum::<u64>(),
        rows.iter().map(|r| r.control.requests).sum::<u64>(),
        rows.iter().map(|r| r.worker.telemetry_known).sum::<u64>(),
        rows.iter().map(|r| r.worker.requests).sum::<u64>()
    );
    p!("host: RSS {}KB", rss_kb());
    if !verified {
        p!("");
        p!("**verdict: UNVERIFIED — credentials missing**");
    }
    p!("");
    p!("artifacts: {}", run_dir.display());
    p!("note: failed runs count toward cost; cache numbers are provider-reported usage, not prefix-hash inference.");
    p!("note: compare envs are separate repositories, not a filesystem sandbox — agents could still read sibling dirs via bash; inspect transcripts for cross-strategy access.");
    if !cli.trusted_path.is_empty() {
        p!(
            "trusted paths restored from base before external acceptance: {}",
            cli.trusted_path.join(", ")
        );
    }

    print!("{out}");
    let rfile = run_dir.join("mission-report.md");
    std::fs::write(&rfile, &out)?;
    eprintln!("report: {}", rfile.display());
    if !cli.compare && rows[0].outcome != "accepted" {
        anyhow::bail!("Mission unfinished: {}", rows[0].outcome);
    }
    Ok(())
}
