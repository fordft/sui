//! Bounded mission execution: strong-plan → cheap-implement →
//! deterministic-validate → integrate → strong-audit.
//!
//! The state machine lives here in Rust — models produce typed artifacts
//! (plans, verdicts); the runtime owns scheduling, transitions, budgets.
//! Nothing model-driven manages the process.

pub mod background;
pub mod chat;
pub mod persistence;
pub mod plan;
use persistence::Supervisor;
pub use persistence::{Budget, Options, MAX_WORKERS};
pub mod prompts;
pub mod review;
pub mod worktree;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::agent::{Agent, Identity, Intercept, Limits};
use crate::config::Profile;
use crate::context;
use crate::journal::Journal;
use crate::permission::Gate;
use crate::provider::Provider;
use crate::tools::bash::spawn_bounded;
use crate::tools::ToolContext;
use plan::{MissionPlan, TaskContract};

#[derive(Debug, Clone, Copy, PartialEq)]
enum S {
    Planning,
    Dispatching,
    Integrating,
    Auditing,
    Reviewing,
    Repairing,
    Accepted,
    Failed,
    Cancelled,
}

/// Mission terminal state produced by the driver body.
enum Flow {
    Accepted,
    Failed(String),
}

#[derive(Clone)]
pub struct MissionCfg {
    pub repo: PathBuf,
    pub run_dir: PathBuf,
    /// Orchestrator/escalation plane.
    pub control: Profile,
    /// Implementation plane.
    pub worker: Profile,
    /// Auditor plane — None = the control profile.
    pub auditor: Option<Profile>,
    pub objective: String,
    pub options: Options,
    /// Bounded concurrency across each dependency wave.
    pub max_workers: usize,
    pub session: String,
    pub keep_worktrees: bool,
    pub request_timeout: Duration,
    pub task_timeout: Duration,
    pub context_budget: usize,
    pub context_reserve: usize,
    pub control_max_turns: usize,
    pub worker_max_turns: usize,
    /// UI wiring: events out, shared cancel in. None = headless.
    pub events: Option<crate::events::Sink>,
    pub cancel: Option<(Arc<tokio::sync::Notify>, Arc<std::sync::atomic::AtomicBool>)>,
    /// Shared session-approval flag from the UI (see Gate::set_ui).
    pub session_approve: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Per-mission web-research service — shared across control, every
    /// worker, and the auditor so run limits are global, not per-agent.
    pub web: Option<Arc<crate::web::WebService>>,
    /// Activity-run id stamped on UI events — one mission = one run
    /// group in the transcript. Headless callers pass 1.
    pub run: u64,
}

#[derive(Default)]
pub struct UsageAgg {
    pub requests: u64,
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub telemetry_known: u64,
    pub input_known: u64,
    pub cache_read_known: u64,
    pub cache_write_known: u64,
    pub output_known: u64,
    priced: u64,
    estimated_cost: f64,
}

impl UsageAgg {
    /// Fold one request's usage. Missing counts fold to 0 — the
    /// unknown-vs-zero rule lives here once; `telemetry_known` is what
    /// gates "0" from being read as "the provider reported zero".
    pub fn add(
        &mut self,
        complete: bool,
        input: Option<u64>,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
        output: Option<u64>,
    ) {
        self.requests += 1;
        if complete {
            self.telemetry_known += 1;
        }
        self.input_known += u64::from(complete && input.is_some());
        self.cache_read_known += u64::from(complete && cache_read.is_some());
        self.cache_write_known += u64::from(complete && cache_write.is_some());
        self.output_known += u64::from(complete && output.is_some());
        self.input += input.unwrap_or(0);
        self.cache_read += cache_read.unwrap_or(0);
        self.cache_write += cache_write.unwrap_or(0);
        self.output += output.unwrap_or(0);
    }

    /// Price each attempt with the profile that made it. A separately
    /// configured auditor shares the control counters, but not its rates.
    pub fn add_priced(&mut self, usage: &Value, profile: &Profile) {
        self.add_journal(usage);
        if let Some(price) = profile
            .pricing
            .as_ref()
            .and_then(|rates| rates.estimate(&serde_json::from_value(usage.clone()).ok()?))
        {
            self.priced += 1;
            self.estimated_cost += price;
        }
    }

    pub fn total_cost(&self, other: &Self) -> Option<f64> {
        let total = self.estimated_cost + other.estimated_cost;
        (self.requests + other.requests > 0
            && self.priced == self.requests
            && other.priced == other.requests
            && total.is_finite())
        .then_some(total)
    }

    /// Fold a journal `request` event's `data.usage` object.
    pub fn add_journal(&mut self, u: &serde_json::Value) {
        self.add(
            u["complete"] == true && u["estimated"] != true,
            u["input_tokens"].as_u64(),
            u["cache_read_tokens"].as_u64(),
            u["cache_write_tokens"].as_u64(),
            u["output_tokens"].as_u64(),
        );
    }
}

pub struct MissionReport {
    pub outcome: String,
    pub plan: Option<MissionPlan>,
    pub tasks: Vec<Value>,
    pub audit: Option<Value>,
    pub branch: Option<String>,
    /// Commit sha of the accepted integration candidate — durable even
    /// after worktree cleanup; audit + gate records bind to this.
    pub accepted_sha: Option<String>,
    /// Executed operator checks for the most recent candidate.
    pub operator_checks: Vec<Value>,
    pub control_usage: UsageAgg,
    pub worker_usage: UsageAgg,
    pub elapsed_ms: u128,
    pub repairs: usize,
    pub escalations: usize,
    pub run_dir: PathBuf,
}

struct Cap {
    payload: Option<Value>,
    rejects: usize,
    last_error: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn mk_agent(
    cfg: &MissionCfg,
    prof: &Profile,
    workspace: &Path,
    system: &str,
    journal: Journal,
    agent_id: &str,
    role: &str,
    session: &str,
    max_turns: usize,
    req_timeout: Duration,
    budget: usize,
    reserve: usize,
    rt: &MissionRt,
) -> Result<Agent> {
    // [agent] bash timeouts resolve against the source repo, not the
    // worktree — sui.toml precedence still applies via cfg.repo. Parsed
    // once per mission in MissionRt, not per spawn.
    let al = &rt.limits;
    let mut a = Agent::new(
        Provider::from_profile(prof),
        ToolContext {
            workspace: workspace.to_path_buf(),
            bash_timeout: Duration::from_millis(al.bash_timeout_ms),
            bash_timeout_max: Duration::from_millis(al.bash_timeout_max_ms),
            web: cfg.web.clone(),
            canon_root: std::sync::OnceLock::new(),
            ui: std::sync::OnceLock::new(),
            code_intel: Default::default(),
            code_context: Default::default(),
            tool_outputs: Default::default(),
        },
        Gate::new(true).unattended(rt.supervisor.is_some()), // worktrees are disposable; bounds still apply
        journal,
        Limits {
            max_turns,
            context_budget: budget,
            context_reserve: reserve,
            compact_context: al.context_compaction,
            request_timeout: req_timeout,
        },
        Identity {
            session_id: session.to_string(),
            agent_id: agent_id.to_string(),
            role: role.to_string(),
            base_url: prof.base_url.clone(),
            model: prof.model.clone(),
            cache_key_fingerprint: prof
                .prompt_cache_key
                .as_ref()
                .map(|k| context::sha256_hex(k.as_bytes())),
        },
    )
    .with_mcp(rt.mcp.clone());
    a.supervisor = rt.supervisor.clone();
    a.set_quiet(true);
    a.set_system(system.to_string());
    a.set_run_id(cfg.run);
    if let (Some(sink), Some((n, f))) = (&cfg.events, &cfg.cancel) {
        a.wire_ui(
            sink.clone(),
            n.clone(),
            f.clone(),
            cfg.session_approve.clone(),
        );
    }
    Ok(a)
}

/// Native runtime settings resolved once per mission.
struct MissionRt {
    mcp: crate::mcp::Registry,
    limits: crate::config::AgentLimits,
    supervisor: Option<Arc<Supervisor>>,
}

/// Run the native worker inside its task worktree. Ownership and
/// acceptance gates validate the result after the turn returns.
async fn drive_task(
    cfg: &MissionCfg,
    rt: &MissionRt,
    c: &TaskContract,
    wt: &Path,
    prompt: String,
    agent_id: &str,
    journal_name: &str,
) -> Result<()> {
    let mut agent = mk_agent(
        cfg,
        &cfg.worker,
        wt,
        &prompts::worker_system(),
        Journal::open_named(&cfg.run_dir, journal_name)?,
        agent_id,
        "worker",
        &cfg.session,
        c.max_turns
            .unwrap_or(cfg.worker_max_turns)
            .min(cfg.worker_max_turns),
        cfg.request_timeout,
        cfg.context_budget,
        cfg.context_reserve,
        rt,
    )?;
    tokio::time::timeout(cfg.task_timeout, agent.run_turn(&prompt))
        .await
        .context("task deadline")?
}

/// Shape validator for a control payload (plan, verdict, escalation).
type PayloadCheck = Arc<dyn Fn(&Value) -> Result<()> + Send + Sync>;

/// Capture a runtime-validated native submit_result payload.
#[allow(clippy::too_many_arguments)]
async fn run_control(
    cfg: &MissionCfg,
    rt: &MissionRt,
    prof: &Profile,
    agent_id: &str,
    workspace: &Path,
    prompt: String,
    check: PayloadCheck,
) -> Result<Cap> {
    let (mut a, cap) = control_agent(cfg, rt, prof, workspace, agent_id, check)?;
    tokio::time::timeout(cfg.task_timeout, async {
        a.run_turn(&prompt).await?;
        // Prose alone never proves a plan, an audit or an escalation.
        // Permit two reminders, but honor the existing hard rejection cap.
        if rt.supervisor.is_some() {
            for _ in 0..2 {
                {
                    let c = cap.lock().unwrap();
                    if c.payload.is_some() || c.rejects >= 2 { break; }
                }
                a.continue_mission("This Mission is still open. Continue your assigned control role and call submit_result with the required structured payload.").await?;
            }
        }
        Ok::<(), anyhow::Error>(())
    }).await.context("control deadline")??;
    let c = cap.lock().unwrap();
    Ok(Cap {
        payload: c.payload.clone(),
        rejects: c.rejects,
        last_error: c.last_error.clone(),
    })
}

/// Control-plane agent (orchestrator / auditor / escalation) with
/// submit_result interception. `check` validates payloads; rejected
/// payloads get one resubmission before the turn is ended.
fn control_agent(
    cfg: &MissionCfg,
    rt: &MissionRt,
    prof: &Profile,
    workspace: &Path,
    agent_id: &str,
    check: PayloadCheck,
) -> Result<(Agent, Arc<Mutex<Cap>>)> {
    let mut a = mk_agent(
        cfg,
        prof,
        workspace,
        prompts::CONTROL_SYSTEM,
        Journal::open_named(&cfg.run_dir, agent_id)?,
        agent_id,
        "control",
        &cfg.session,
        cfg.control_max_turns,
        cfg.request_timeout,
        cfg.context_budget,
        cfg.context_reserve,
        rt,
    )?;
    a.add_tool_schema(prompts::submit_result_schema());
    let cap = Arc::new(Mutex::new(Cap {
        payload: None,
        rejects: 0,
        last_error: None,
    }));
    let cap2 = cap.clone();
    a.set_interceptor(Arc::new(move |call| {
        if call.function.name != "submit_result" {
            return None;
        }
        let args: Value = serde_json::from_str(&call.function.arguments).unwrap_or_default();
        let payload = args["payload"].clone();
        let mut c = cap2.lock().unwrap();
        match check(&payload) {
            Ok(()) => {
                c.payload = Some(payload);
                Some(Intercept::Finish("status: success\nresult accepted".into()))
            }
            Err(e) => {
                c.rejects += 1;
                c.last_error = Some(format!("{e:#}"));
                if c.rejects >= 2 {
                    Some(Intercept::Finish(format!(
                        "status: error\npayload rejected: {e:#}"
                    )))
                } else {
                    Some(Intercept::Result(format!(
                        "status: error\npayload rejected: {e:#}\nfix and resubmit"
                    )))
                }
            }
        }
    }));
    Ok((a, cap))
}

/// Failure capsule: bounded evidence handed to repair/escalation —
/// never a history dump.
fn capsule(kind: &str, evidence: &str) -> String {
    let ev = if evidence.len() > 4000 {
        let i = crate::context::floor_char_boundary(evidence, 4000);
        format!("{}…<truncated>", &evidence[..i])
    } else {
        evidence.to_string()
    };
    format!("kind={kind}\n{ev}")
}

#[derive(Debug)]
pub struct TaskOut {
    pub ok: bool,
    pub branch: String,
    pub sha: String,
    pub changed: Vec<String>,
    pub capsule: String,
    /// The revision this task's worktree was actually created from —
    /// ownership diffs must compare against this, not a recomputed tip.
    pub task_base: String,
    /// Deterministic gate evidence (ownership + acceptance commands) —
    /// journaled as part of task_result for the run export.
    pub gates: Vec<Value>,
}

/// One gate record: a command the runtime itself executed, not a model
/// claim. Output tails are bounded; truncation is flagged.
fn gate_rec(kind: &str, cmd: &str, cwd: &Path, out: &crate::tools::bash::ProcOut) -> Value {
    let tail = |s: &str| -> String {
        if s.len() > 4000 {
            let i = crate::context::floor_char_boundary(s, 4000);
            format!("{}…<truncated>", &s[..i])
        } else {
            s.to_string()
        }
    };
    json!({
        "kind": kind,
        "cmd": cmd,
        "cwd": cwd.file_name().map(|n| format!("worktrees/{}", n.to_string_lossy()))
            .unwrap_or_else(|| cwd.display().to_string()),
        "exit_code": out.code,
        "ok": out.code == Some(0),
        "timed_out": out.timed_out,
        "truncated": out.truncated,
        "stdout_tail": tail(&out.stdout),
        "stderr_tail": tail(&out.stderr),
    })
}

/// Which revision a task's worktree branches from: the mission base for
/// independent tasks, the integration tip once dependencies have merged.
async fn base_for(
    cfg: &MissionCfg,
    c: &TaskContract,
    base: &str,
    integ_branch: &str,
) -> Result<String> {
    if c.depends_on.is_empty() {
        Ok(base.to_string())
    } else {
        worktree::git_rev(&cfg.repo, integ_branch)
            .await
            .with_context(|| format!("integration branch missing for dependent task {}", c.id))
    }
}

/// Every dispatch starts on the frozen tip for its dependency wave. A
/// resumed worker must pass the same ownership and command gates again.
async fn spawn_task(
    cfg: &MissionCfg,
    rt: &MissionRt,
    c: &TaskContract,
    task_base: &str,
    restored: Option<&persistence::Finished>,
) -> Result<TaskOut> {
    let wt = worktree::worktrees_dir(&cfg.run_dir).join(&c.id);
    let mut branch = format!("sui-task-{}-{}", cfg.session, c.id);
    if wt.exists() {
        // Keep prior commits reachable for checkpoints and review.
        branch.push_str(&format!("-retry-{:016x}", rand::random::<u64>()));
        worktree::remove(&cfg.repo, &wt).await;
        anyhow::ensure!(!wt.exists(), "could not detach previous worker");
    }
    worktree::add(&cfg.repo, &wt, &branch, task_base).await?;
    if let Some(finished) = restored {
        worktree::restore_tree(&wt, &finished.base, &finished.sha, task_base).await?;
    } else {
        drive_task(
            cfg,
            rt,
            c,
            &wt,
            prompts::worker_task(c, &wt.to_string_lossy()),
            &format!("w-{}", c.id),
            &format!("w-{}", c.id),
        )
        .await?;
    }
    finish_task(cfg, &wt, &branch, c, task_base).await
}

/// Deterministic worker-candidate gates: ownership check against the
/// actual diff, then every acceptance command.
async fn finish_task(
    cfg: &MissionCfg,
    wt: &Path,
    branch: &str,
    c: &TaskContract,
    base: &str,
) -> Result<TaskOut> {
    let mut out = TaskOut {
        ok: false,
        branch: branch.to_string(),
        sha: String::new(),
        changed: vec![],
        capsule: String::new(),
        task_base: base.to_string(),
        gates: vec![],
    };
    worktree::verify_worker_history(wt, base, &c.owned_paths).await?;
    let changed = worktree::changed_files(wt, base).await?;
    out.changed = changed.clone();
    if changed.is_empty() {
        out.capsule = capsule("empty", "no changes produced");
        return Ok(out);
    }
    let oos: Vec<_> = changed
        .iter()
        .filter(|f| !plan::path_owned(f, &c.owned_paths))
        .cloned()
        .collect();
    let in_scope = oos.is_empty();
    out.gates.push(json!({
        "kind": "ownership",
        "cmd": format!("changed files ⊆ owned_paths ({})", c.owned_paths.join(", ")),
        "cwd": wt.file_name().map(|n| format!("worktrees/{}", n.to_string_lossy()))
            .unwrap_or_else(|| wt.display().to_string()),
        "changed": changed,
        "out_of_scope": oos,
        "ok": in_scope,
    }));
    if !in_scope {
        out.capsule = capsule(
            "out_of_scope",
            &format!(
                "changed: {}",
                out.gates[0]["out_of_scope"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        return Ok(out);
    }
    out.sha = worktree::commit_all(wt, &format!("task {} [{}]", c.id, cfg.session)).await?;
    // Hooks can change the index during commit. Re-read the actual diff.
    worktree::verify_worker_history(wt, base, &c.owned_paths).await?;
    anyhow::ensure!(
        worktree::changed_files(wt, base).await? == changed,
        "committed paths differ from the validated worker diff"
    );
    worktree::verify_tip(wt, &out.sha).await?;
    for cmd in &c.acceptance {
        let r = spawn_bounded(
            wt,
            cmd,
            Duration::from_secs(120),
            Duration::from_secs(300),
            std::future::pending(),
            None,
        )
        .await?;
        out.gates.push(gate_rec("acceptance", cmd, wt, &r));
        if r.code != Some(0) {
            out.capsule = capsule(
                "acceptance",
                &format!(
                    "cmd: {cmd}\nexit: {:?}\nstdout:\n{}\nstderr:\n{}",
                    r.code, r.stdout, r.stderr
                ),
            );
            return Ok(out);
        }
    }
    worktree::verify_tip(wt, &out.sha).await?;
    out.ok = true;
    Ok(out)
}

/// One bounded repair round in the same worktree, fresh worker session
/// carrying only the failure capsule (bounded artifact).
async fn repair_task(
    cfg: &MissionCfg,
    rt: &MissionRt,
    c: &TaskContract,
    prev: &TaskOut,
    task_base: &str,
) -> Result<TaskOut> {
    let wt = worktree::worktrees_dir(&cfg.run_dir).join(&c.id);
    drive_task(
        cfg,
        rt,
        c,
        &wt,
        prompts::repair_task(c, &prev.capsule),
        &format!("w-{}-repair", c.id),
        &format!("w-{}-repair", c.id),
    )
    .await?;
    finish_task(cfg, &wt, &prev.branch, c, task_base).await
}

/// Escalation: a fresh control session gets only the task contract +
/// failure capsule and decides retry(revised contract)/abort.
async fn escalate(
    cfg: &MissionCfg,
    rt: &MissionRt,
    plan: &MissionPlan,
    c: &TaskContract,
    prev: &TaskOut,
    budget_left: usize,
) -> Result<Option<TaskContract>> {
    let orig_id = c.id.clone();
    // A retry contract is validated by substituting it into the plan and
    // running the FULL shape validator — same id (repair/merge/audit
    // key on the original ids), bounded owned_paths, disjointness vs
    // siblings, acyclic depends_on. A bare from_value would admit a
    // contract that breaks the ownership invariant or orphans the
    // repair path under a different id.
    let shape_check = {
        let orig_id = orig_id.clone();
        let plan = plan.clone();
        let original = c.clone();
        move |newc: &TaskContract| -> Result<()> {
            if newc.id != orig_id {
                bail!(
                    "revised_task id '{}' must keep the original id '{orig_id}'",
                    newc.id
                );
            }
            anyhow::ensure!(
                newc.owned_paths == original.owned_paths
                    && newc.depends_on == original.depends_on
                    && newc.acceptance == original.acceptance,
                "retry must keep ownership, dependencies and acceptance checks"
            );
            let mut p2 = plan.clone();
            for t in &mut p2.tasks {
                if t.id == orig_id {
                    *t = newc.clone();
                }
            }
            plan::validate_shape(&p2).context("revised_task fails plan invariants")
        }
    };
    let check: PayloadCheck = Arc::new(move |p| match p["decision"].as_str() {
        Some("abort") => Ok(()),
        Some("retry") => {
            let newc: TaskContract = serde_json::from_value(p["revised_task"].clone())
                .context("revised_task is not a contract")?;
            shape_check(&newc)
        }
        _ => bail!("decision must be retry or abort"),
    });
    let contract_json = serde_json::to_string_pretty(c).unwrap_or_default();
    let c2 = run_control(
        cfg,
        rt,
        &cfg.control,
        "escalation",
        &worktree::worktrees_dir(&cfg.run_dir).join("control"),
        prompts::escalation_task(&contract_json, &prev.capsule, budget_left),
        check,
    )
    .await
    .context("escalation session")?;
    match &c2.payload {
        Some(p) if p["decision"] == "retry" => {
            Ok(Some(serde_json::from_value(p["revised_task"].clone())?))
        }
        _ => Ok(None),
    }
}

/// Outcome of one escalate → respawn round. Callers map each arm to
/// their own terminal message — abort and escalation-session error are
/// always distinct from "still failing".
enum Esc {
    /// Respawned contract passed — its output.
    Recovered(TaskOut),
    /// Orchestrator declined to retry.
    Aborted,
    /// Respawn still failed (or failed to launch).
    StillFailing,
}

/// The shared half of both escalation paths: decrements the budget,
/// bumps the escalation counter, emits the phase line, and on success
/// journals the ok_after_escalation record + TaskRows update.
/// Err = escalation-session error (never a merge conflict).
#[allow(clippy::too_many_arguments)]
async fn escalate_and_respawn(
    cfg: &MissionCfg,
    rt: &MissionRt,
    report: &mut MissionReport,
    plan: &MissionPlan,
    contract: &TaskContract,
    out: &TaskOut,
    escalations_left: &mut usize,
    base: &str,
    integ_branch: &str,
) -> Result<Esc> {
    *escalations_left -= 1;
    report.escalations += 1;
    if let Some(tx) = &cfg.events {
        let why = out.capsule.lines().take(2).collect::<Vec<_>>().join(" ");
        let _ = tx.send(crate::events::UiEvent::Phase {
            run: cfg.run,
            agent: "mission".into(),
            text: format!("escalating {} to control — {}", contract.id, why),
        });
    }
    let Some(newc) = escalate(cfg, rt, plan, contract, out, *escalations_left).await? else {
        return Ok(Esc::Aborted);
    };
    let start = base_for(cfg, &newc, base, integ_branch).await?;
    match spawn_task(cfg, rt, &newc, &start, None)
        .await
        .map_err(|e| e.to_string())
    {
        Ok(o) if o.ok => Ok(Esc::Recovered(o)),
        _ => Ok(Esc::StillFailing),
    }
}

/// A failed check is a hard failure, even if the auditor would vote PASS.
/// Each success refers to this exact candidate. An identical command on
/// another worker or a different merged revision always runs afresh.
async fn merged_checks(
    cfg: &MissionCfg,
    plan: &MissionPlan,
    wt: &Path,
    sha: &str,
    journal: &mut Journal,
    operator_checks: &mut Vec<Value>,
) -> Result<String> {
    operator_checks.clear();
    let mut summary = String::new();
    let checks = plan
        .integration_checks
        .iter()
        .map(|c| ("integration", "integration", c))
        .chain(plan.tasks.iter().flat_map(|t| {
            t.acceptance
                .iter()
                .map(move |c| ("merged-acceptance", t.id.as_str(), c))
        }))
        .chain(
            cfg.options
                .acceptance
                .iter()
                .map(|c| ("operator", "operator", c)),
        )
        .collect::<Vec<_>>();
    let mut verification = None;
    for (kind, label, cmd) in checks {
        // Never stage a replacement test file on the delivery branch.
        let wt = if kind == "operator" && !cfg.options.trusted_paths.is_empty() {
            if verification.is_none() {
                let path = worktree::worktrees_dir(&cfg.run_dir)
                    .join(format!("verified-{:016x}", rand::random::<u64>()));
                worktree::verification_tree(
                    &cfg.repo,
                    &path,
                    sha,
                    &plan.base_commit,
                    &cfg.options.trusted_paths,
                )
                .await?;
                verification = Some(path);
            }
            verification.as_deref().unwrap()
        } else {
            wt
        };
        let t0 = Instant::now();
        let proc = spawn_bounded(
            wt,
            cmd,
            Duration::from_secs(120),
            Duration::from_secs(300),
            std::future::pending(),
            None,
        )
        .await;
        let mut record = match &proc {
            Ok(o) => gate_rec(kind, cmd, wt, o),
            Err(e) => json!({"kind":kind,"cmd":cmd,"ok":false,"error":e.to_string()}),
        };
        record["sha"] = json!(sha);
        record["elapsed_ms"] = json!(t0.elapsed().as_millis());
        if kind == "operator" {
            operator_checks.push(json!({"cmd":cmd,"ok":record["ok"], "sha":sha}));
        }
        journal.log("gate", record.clone());
        if let Some(tx) = &cfg.events {
            let _ = tx.send(crate::events::UiEvent::MissionCheck {
                run: cfg.run,
                kind: kind.to_string(),
                command: cmd.clone(),
                ok: record["ok"] == true,
                elapsed_ms: t0.elapsed().as_millis(),
            });
        }
        let result = proc?;
        if result.code != Some(0) {
            bail!(
                "{label} check failed: {cmd}\nexit: {:?}\nstdout:\n{}\nstderr:\n{}",
                result.code,
                result.stdout,
                result.stderr
            );
        }
        summary.push_str(&format!("{label} [{cmd}]: exit 0\n"));
    }
    Ok(summary)
}

fn progress(
    cfg: &MissionCfg,
    plan: &MissionPlan,
    report: &MissionReport,
    active: &[usize],
    status: &str,
) {
    if let Some(tx) = &cfg.events {
        let rows = plan.tasks.iter().enumerate().map(|(i,c)| {
            let result = report.tasks.iter().find(|r|r["id"] == c.id);
            json!({"id":c.id, "owned_paths":c.owned_paths, "objective":c.objective,
                "status": if active.contains(&i) {status} else {result.and_then(|r|r["status"].as_str()).unwrap_or("queued")},
                "sha":result.map(|r| &r["sha"])})
        }).collect::<Vec<_>>();
        let _ = tx.send(crate::events::UiEvent::TaskRows(json!(rows)));
    }
}

fn record_task(journal: &mut Journal, id: &str, out: &TaskOut) {
    journal.log(
        "task_result",
        json!({"id":id,"ok":out.ok,"branch":out.branch,"sha":out.sha,
        "changed":out.changed,"task_base":out.task_base,"capsule":out.capsule,"gates":out.gates}),
    );
}

fn validate_audit(payload: &Value) -> Result<()> {
    let verdict = payload["verdict"].as_str().context("verdict required")?;
    anyhow::ensure!(
        matches!(verdict, "PASS" | "FAIL"),
        "verdict must be PASS or FAIL"
    );
    let findings = payload["findings"]
        .as_array()
        .context("findings array required")?;
    let fixes = payload["required_fixes"]
        .as_array()
        .context("required_fixes array required")?;
    anyhow::ensure!(
        findings.iter().all(
            |f| matches!(f["severity"].as_str(), Some("blocker" | "minor"))
                && f["detail"].as_str().is_some_and(|s| !s.trim().is_empty())
        ) && fixes
            .iter()
            .all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())),
        "provide findings with severity and detail, and required fixes as strings"
    );
    let blocker = findings.iter().any(|f| f["severity"] == "blocker");
    anyhow::ensure!(
        if verdict == "PASS" {
            fixes.is_empty() && !blocker
        } else {
            !fixes.is_empty()
        },
        "PASS requires no blockers or required fixes. FAIL must name a concrete fix"
    );
    Ok(())
}

/// One auditor session over the integrated candidate.
#[allow(clippy::too_many_arguments)]
async fn audit_once(
    cfg: &MissionCfg,
    rt: &MissionRt,
    integ_wt: &Path,
    plan: &MissionPlan,
    diff: &str,
    gates: &str,
    risks: &str,
    final_review: bool,
) -> Result<(String, Value)> {
    let check: PayloadCheck = Arc::new(validate_audit);
    let mut prompt = prompts::audit_task(plan, diff, gates, risks);
    if final_review {
        prompt.push_str("\nFINAL REVIEW. Compare the changes with the original request below, including constraints the plan may have missed. Look for a concrete counterexample or an unverified user journey. Inspect source and run additional checks where useful. Request changes for material gaps within scope. A preference or arbitrary extra work is not a blocker.\nORIGINAL REQUEST:\n");
        prompt.push_str(&cfg.objective);
    }
    let auditor = if final_review {
        &cfg.control
    } else {
        cfg.auditor.as_ref().unwrap_or(&cfg.control)
    };
    let c = run_control(
        cfg,
        rt,
        auditor,
        if final_review { "reviewer" } else { "auditor" },
        integ_wt,
        prompt,
        check,
    )
    .await?;
    let p = c.payload.clone().ok_or_else(|| {
        anyhow::anyhow!(
            "auditor produced no verdict{}",
            c.last_error
                .as_ref()
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        )
    })?;
    Ok((p["verdict"].as_str().unwrap_or("FAIL").to_string(), p))
}

pub async fn run(mut cfg: MissionCfg) -> Result<MissionReport> {
    // Invariant: RunDone reaches event consumers on EVERY exit path —
    // setup errors, body errors, cancellation, success. The TUI's
    // running flag and any future consumer hang without it.
    let res = run_inner(&mut cfg).await;
    if let Err(e) = &res {
        if let Some(tx) = &cfg.events {
            let _ = tx.send(crate::events::UiEvent::Error {
                run: cfg.run,
                agent: "mission".into(),
                msg: format!("{e:#}"),
            });
            let _ = tx.send(crate::events::UiEvent::RunDone {
                run: cfg.run,
                outcome: format!("error: {e:#}"),
                accepted_sha: None,
            });
        }
    }
    res
}

async fn run_inner(cfg: &mut MissionCfg) -> Result<MissionReport> {
    anyhow::ensure!(
        (1..=MAX_WORKERS).contains(&cfg.max_workers),
        "choose 1–{MAX_WORKERS} workers"
    );
    let t0 = Instant::now();
    crate::config::validate_native_config(cfg.options.config_path.as_deref(), &cfg.repo)?;
    let mcp = match cfg.options.mcp.clone() {
        Some(registry) => registry,
        None => crate::mcp::Registry::load(cfg.options.config_path.as_deref())?,
    };
    plan::validate_commands(&cfg.options.acceptance)?;
    plan::validate_trusted(&cfg.options.trusted_paths)?;
    if !cfg.options.trusted_paths.is_empty() {
        anyhow::ensure!(
            !cfg.options.acceptance.is_empty(),
            "trusted paths require an operator check"
        );
        worktree::verify_trusted(
            &cfg.repo,
            &worktree::preflight(&cfg.repo).await?,
            &cfg.options.trusted_paths,
        )
        .await?;
    }
    let supervisor = Supervisor::start(cfg).await?;
    let deadline = cfg
        .options
        .persistent
        .map(|b| tokio::time::Instant::from_std(t0 + Duration::from_secs(b.seconds)));
    let mut journal = Journal::open_named(&cfg.run_dir, "mission")?;
    std::fs::create_dir_all(worktree::worktrees_dir(&cfg.run_dir))?;
    journal.log(crate::journal::ev::SESSION, json!({
        "mode": "mission",
        "persistent": cfg.options.persistent,
        "resumed_from": cfg.options.resume.as_ref().and_then(|p|p.file_name()),
        "operator_checks": cfg.options.acceptance,
        "trusted_paths": cfg.options.trusted_paths,
        "workspace": cfg.repo,
        "sui_version": env!("CARGO_PKG_VERSION"),
        "approval": if cfg.session_approve.as_ref().map(|f| f.load(Ordering::Relaxed)).unwrap_or(false) {
            "auto"
        } else if cfg.events.is_some() {
            "ask"
        } else {
            "auto (unattended)"
        },
    }));

    let mut report = MissionReport {
        outcome: "running".into(),
        plan: None,
        tasks: vec![],
        audit: None,
        branch: None,
        accepted_sha: None,
        operator_checks: vec![],
        control_usage: UsageAgg::default(),
        worker_usage: UsageAgg::default(),
        elapsed_ms: 0,
        repairs: 0,
        escalations: 0,
        run_dir: cfg.run_dir.clone(),
    };

    // Native limits stay stable for the lifetime of this mission.
    let rt = MissionRt {
        mcp,
        supervisor,
        limits: crate::config::agent_limits(&cfg.repo),
    };
    // scoped so the body's borrows release before report finalization
    let mut cancelled = false;
    let flow = {
        let body = body(cfg, &rt, &mut report, &mut journal);
        tokio::pin!(body);
        let n = cfg.cancel.as_ref().map(|(n, _)| n.clone());
        // catch_unwind: a panic inside body() must still reach the
        // terminal-evidence path below (journal Failed + RunDone) rather
        // than unwinding past it and leaving outcome stuck at "running"
        let guarded = std::panic::AssertUnwindSafe(async {
            tokio::select! {
                biased;
                _ = async {
                    if let Some(end) = deadline { tokio::time::sleep_until(end).await; }
                    else { std::future::pending::<()>().await; }
                } => Ok((Flow::Failed("persistent time budget exhausted".into()), false)),
                _ = async {
                    if let Some(supervisor)=&rt.supervisor { supervisor.stop_requested().await; }
                    else { std::future::pending::<()>().await; }
                } => Ok((Flow::Failed("cancelled".into()), true)),
                _ = tokio::signal::ctrl_c() => {
                    Ok((Flow::Failed("cancelled".into()), true))
                }
                _ = async {
                    if let Some(n) = n {
                        let notified = n.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        if !cfg.cancel.as_ref().is_some_and(|(_, f)| f.load(Ordering::Acquire)) { notified.await; }
                    } else { std::future::pending().await }
                } => {
                    if let Some((_, f)) = &cfg.cancel { f.store(true, Ordering::Relaxed); }
                    Ok((Flow::Failed("cancelled".into()), true))
                }
                r = &mut body => r.map(|f| (f, false)),
            }
        });
        match futures_util::FutureExt::catch_unwind(guarded).await {
            Ok(Ok((f, was_cancel))) => {
                cancelled = was_cancel;
                Ok(f)
            }
            Ok(Err(e)) => Err(e),
            Err(p) => {
                let msg = p
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "unknown".into());
                Ok(Flow::Failed(format!("panic: {msg}")))
            }
        }
    };
    let flow = flow.unwrap_or_else(|e| Flow::Failed(format!("{e:#}")));
    if cancelled {
        journal.log("mission", json!({ "state": format!("{:?}", S::Cancelled) }));
        if cfg.events.is_none() {
            eprintln!("· mission: cancelled");
        }
    }

    match flow {
        Flow::Accepted => report.outcome = "accepted".into(),
        Flow::Failed(why) => {
            report.accepted_sha = None;
            journal.log("mission", json!({ "state": "Failed", "why": why }));
            report.outcome = format!("failed: {why}");
        }
    }
    // usage aggregation: bucket request events by role
    for f in std::fs::read_dir(&cfg.run_dir)? {
        let p = f?.path();
        if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        use std::io::BufRead;
        let reader = std::io::BufReader::new(std::fs::File::open(&p)?);
        for line in reader.lines() {
            let line = line?;
            // cheap prefilter — most lines aren't request events; the
            // parsed check below stays authoritative (a payload could
            // legitimately contain this substring)
            if !line.contains("\"type\":\"request\"") {
                continue;
            }
            let e: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if e["type"] != "request" {
                continue;
            }
            let role = e["data"]["role"].as_str().unwrap_or("");
            let (agg, profile) = if role == "worker" {
                (&mut report.worker_usage, &cfg.worker)
            } else if e["data"]["agent_id"] == "auditor" {
                (
                    &mut report.control_usage,
                    cfg.auditor.as_ref().unwrap_or(&cfg.control),
                )
            } else {
                (&mut report.control_usage, &cfg.control)
            };
            agg.add_priced(&e["data"]["usage"], profile);
        }
    }
    report.elapsed_ms = t0.elapsed().as_millis();
    journal.log(
        "result",
        json!({
            "outcome": report.outcome,
            "accepted_sha": report.accepted_sha,
            "branch": report.branch,
            "elapsed_ms": report.elapsed_ms,
            "repairs": report.repairs,
            "escalations": report.escalations,
        }),
    );

    anyhow::ensure!(!journal.failed(), "Mission result could not be persisted");
    // worktrees persist on failure/cancel for inspection; cleaned on accept
    if report.outcome == "accepted" && !cfg.keep_worktrees {
        let wt_dir = worktree::worktrees_dir(&cfg.run_dir);
        for f in std::fs::read_dir(&wt_dir)? {
            worktree::remove(&cfg.repo, &f?.path()).await;
        }
        // the control scratch branch holds no deliverable — drop it
        worktree::branch_delete(&cfg.repo, &format!("sui-control-{}", cfg.session)).await;
    }
    if let Some(supervisor) = &rt.supervisor {
        supervisor.finish(&report, cancelled)?;
    }
    if let Some(tx) = &cfg.events {
        let _ = tx.send(crate::events::UiEvent::RunDone {
            run: cfg.run,
            outcome: report.outcome.clone(),
            accepted_sha: report.accepted_sha.clone(),
        });
    }

    Ok(report)
}

/// The mission state machine. Returns the terminal Flow; every transition
/// is journaled. `report` accumulates evidence as states complete.
async fn body(
    cfg: &MissionCfg,
    rt: &MissionRt,
    report: &mut MissionReport,
    journal: &mut Journal,
) -> Result<Flow> {
    let persistent = rt.supervisor.is_some();
    let mut escalations_left = if persistent { 8 } else { 1 };
    let mut audit_repairs_left = if persistent { 32 } else { 1 };

    macro_rules! state {
        ($s:expr) => {{
            if $s != S::Accepted {
                if let Some(supervisor) = &rt.supervisor {
                    supervisor.stage(&format!("{:?}", $s), report.repairs, report.escalations)?;
                }
            }
            journal.log("mission", json!({ "state": format!("{:?}", $s) }));
            anyhow::ensure!(!journal.failed(), "Mission evidence could not be persisted");
            if cfg.events.is_none() {
                eprintln!("· mission: {:?}", $s);
            }
            if let Some(tx) = &cfg.events {
                let _ = tx.send(crate::events::UiEvent::MissionState(format!("{:?}", $s)));
            }
        }};
    }
    macro_rules! fail {
        ($why:expr) => {{
            state!(S::Failed);
            return Ok(Flow::Failed($why.to_string()));
        }};
    }

    // ── PLANNING ────────────────────────────────────────────────────
    state!(S::Planning);
    let base = match worktree::preflight(&cfg.repo).await {
        Ok(b) => b,
        Err(e) => fail!(format!("resolve repo HEAD: {e:#}")),
    };
    journal.log("mission_base", json!({"sha":base}));
    let (restored_plan, completed) = if let Some(supervisor) = &rt.supervisor {
        let (recorded, plan, completed) = supervisor.restored();
        anyhow::ensure!(base == recorded, "HEAD changed during Mission setup");
        (plan, completed)
    } else {
        (None, vec![])
    };
    // Control roles (orchestrator, escalation) get a scratch worktree at
    // the mission base — they can read the real tree for planning
    // context but can never write into the user's checkout. It lives
    // under worktrees_dir so accept-cleanup reclaims it like the rest.
    let control_wt = worktree::worktrees_dir(&cfg.run_dir).join("control");
    anyhow::ensure!(!control_wt.exists(), "choose a fresh control worktree");
    let control_branch = format!("sui-control-{}", cfg.session);
    if let Err(e) = worktree::add(&cfg.repo, &control_wt, &control_branch, &base).await {
        fail!(format!("control worktree: {e:#}"));
    }
    let mut plan = if let Some(saved) = restored_plan {
        saved
    } else {
        // Shape invariants only — pure + sync so a malformed plan reprompts
        // inside run_control. base_commit resolution happens async right
        // after capture, where it ALSO has to equal the real HEAD.
        let check_plan: PayloadCheck = Arc::new(move |p| {
            let plan: MissionPlan =
                serde_json::from_value(p.clone()).context("payload is not a mission plan")?;
            plan::validate_shape(&plan)
        });
        let overview = {
            let out = spawn_bounded(
                &control_wt,
                "git ls-files | head -200",
                Duration::from_secs(10),
                Duration::from_secs(10),
                std::future::pending(),
                None,
            )
            .await;
            out.map(|o| o.stdout).unwrap_or_default()
        };
        let cap = match run_control(
            cfg,
            rt,
            &cfg.control,
            "orchestrator",
            &control_wt,
            prompts::orchestrator_task(&cfg.objective, &base, &overview),
            check_plan,
        )
        .await
        {
            Ok(c) => c,
            Err(e) => fail!(format!("orchestrator error: {e:#}")),
        };
        let plan: MissionPlan = {
            match &cap.payload {
                Some(p) => match serde_json::from_value(p.clone()) {
                    Ok(p) => p,
                    Err(e) => fail!(format!("plan decode: {e:#}")),
                },
                None => fail!(format!(
                    "orchestrator produced no valid plan{}",
                    cap.last_error
                        .as_ref()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default()
                )),
            }
        };
        plan
    };
    // The plan declares which commit it branched from — validate()
    // already proved it resolves; here it must BE the actual base or the
    // merge window silently shifts. Reject drift instead of ignoring it.
    match worktree::git_rev(&cfg.repo, &plan.base_commit).await {
        Ok(pb) if pb == base => {}
        Ok(pb) => fail!(format!(
            "plan base_commit {pb} is not repo HEAD {base} — replan from the real base"
        )),
        Err(e) => fail!(format!("resolve plan base_commit: {e:#}")),
    }
    plan.base_commit.clone_from(&base);
    // The model may summarize the brief. Only the original request is the
    // authoritative scope in the final review.
    if let Some(supervisor) = &rt.supervisor {
        supervisor.plan(&plan)?;
    }
    journal.log("plan", serde_json::to_value(&plan).unwrap_or_default());
    if let Some(tx) = &cfg.events {
        let _ = tx.send(crate::events::UiEvent::TaskRows(
            serde_json::to_value(&plan.tasks).unwrap_or_default(),
        ));
    }
    report.plan = Some(plan.clone());

    // ── integration candidate up front; workers may depend on its tip ──
    let integ_branch = format!("sui-mission-{}", cfg.session);
    let wt_dir = worktree::worktrees_dir(&cfg.run_dir);
    let integ_wt = wt_dir.join("integration");
    if let Err(e) = worktree::add(&cfg.repo, &integ_wt, &integ_branch, &base).await {
        fail!(format!("integration worktree: {e:#}"));
    }
    report.branch = Some(integ_branch.clone());
    let mut task_bases = std::collections::HashMap::new();
    let mut rejected = std::collections::HashMap::new();
    if let Some(supervisor) = &rt.supervisor {
        for tree in supervisor.rejected() {
            rejected.insert(tree, "An earlier audit rejected this exact candidate. Review the original objective, find a concrete gap, and fix it before requesting another audit.".to_owned());
        }
    }

    // Freeze dependency bases before starting a wave. Keep the pool full
    // while earlier workers wait on I/O, then merge in plan order.
    for wave in plan::waves(&plan) {
        state!(S::Dispatching);
        let tip = worktree::head(&integ_wt).await?;
        let mut queue = wave.iter().copied();
        let mut running = futures_util::stream::FuturesUnordered::new();
        let mut active = vec![];
        let mut results = std::collections::BTreeMap::new();
        let start = |i: usize| {
            let contract = &plan.tasks[i];
            let task_base = if contract.depends_on.is_empty() {
                &base
            } else {
                &tip
            };
            let prior = completed.iter().find(|f| f.id == contract.id);
            async move {
                let result = spawn_task(cfg, rt, contract, task_base, prior).await;
                (i, task_base, prior.is_some(), result)
            }
        };
        use futures_util::StreamExt;
        loop {
            while running.len() < cfg.max_workers {
                let Some(i) = queue.next() else { break };
                active.push(i);
                running.push(start(i));
            }
            if running.is_empty() {
                break;
            }
            progress(cfg, &plan, report, &active, "working");
            let (i, task_base, recovered, result) = running.next().await.unwrap();
            active.retain(|&index| index != i);
            if let Err(error) = &result {
                if error.is::<persistence::Exhausted>() {
                    fail!(error);
                }
                if recovered {
                    fail!(format!(
                        "cannot restore task {}: {error:#}",
                        plan.tasks[i].id
                    ));
                }
                if let Some(failure) = error.downcast_ref::<crate::provider::failure::Failure>() {
                    if !failure.retryable {
                        fail!(format!("provider needs attention: {failure}"));
                    }
                }
            }
            // A stopped or failed sibling must not lose this worker's
            // validated result. Merging still follows deterministic plan order.
            if let (Some(supervisor), Ok(out)) = (&rt.supervisor, &result) {
                if out.ok {
                    supervisor.finished(persistence::Finished {
                        id: plan.tasks[i].id.clone(),
                        base: out.task_base.clone(),
                        sha: out.sha.clone(),
                    })?;
                }
            }
            results.insert(i, (task_base.to_owned(), recovered, result));
        }
        for (i, (task_base, recovered, res)) in results {
            let contract = &plan.tasks[i];
            task_bases.insert(contract.id.clone(), task_base.clone());
            let mut out = res.unwrap_or_else(|error| TaskOut {
                ok: false,
                branch: format!("sui-task-{}-{}", cfg.session, contract.id),
                sha: String::new(),
                changed: vec![],
                capsule: capsule("runtime", &format!("{error:#}")),
                task_base: task_base.clone(),
                gates: vec![],
            });
            let mut stalled = 0;
            let mut previous = String::new();
            let mut attempts = 0;
            while !out.ok && attempts < if persistent { 32 } else { 1 } {
                record_task(journal, &contract.id, &out);
                let signature = format!("{}\n{:?}\n{}", out.sha, out.changed, out.capsule);
                if signature == previous {
                    stalled += 1;
                    if stalled >= 2 {
                        break;
                    }
                } else {
                    stalled = 0;
                }
                previous = signature;
                attempts += 1;
                report.repairs += 1;
                state!(S::Repairing);
                progress(cfg, &plan, report, &[i], "repairing");
                let why = out.capsule.lines().take(2).collect::<Vec<_>>().join(" ");
                if let Some(tx) = &cfg.events {
                    let _ = tx.send(crate::events::UiEvent::Phase {
                        run: cfg.run,
                        agent: "mission".into(),
                        text: format!("repair attempt {attempts} for {} — {why}", contract.id),
                    });
                }
                match repair_task(cfg, rt, contract, &out, &task_base).await {
                    Ok(next) => out = next,
                    Err(e) => {
                        if e.is::<persistence::Exhausted>() {
                            fail!(e);
                        }
                        if let Some(failure) = e.downcast_ref::<crate::provider::failure::Failure>()
                        {
                            if !failure.retryable {
                                fail!(format!("provider needs attention: {failure}"));
                            }
                        }
                        out.capsule = capsule("runtime", &format!("{e:#}"));
                    }
                }
            }
            let mut status = if recovered { "restored" } else { "ok" };
            if !out.ok {
                record_task(journal, &contract.id, &out);
                if escalations_left == 0 {
                    fail!(format!("task {} failed: {}", contract.id, out.capsule));
                }
                match escalate_and_respawn(
                    cfg,
                    rt,
                    report,
                    &plan,
                    contract,
                    &out,
                    &mut escalations_left,
                    &base,
                    &integ_branch,
                )
                .await
                {
                    Ok(Esc::Recovered(next)) => {
                        out = next;
                        status = "ok_after_escalation";
                    }
                    Ok(Esc::Aborted) => {
                        fail!(format!("orchestrator aborted on task {}", contract.id))
                    }
                    Ok(Esc::StillFailing) => fail!(format!(
                        "task {} still failed after escalation",
                        contract.id
                    )),
                    Err(e) => fail!(format!("escalation error: {e:#}")),
                }
            }
            state!(S::Integrating);
            // A mutable task branch is never the unit of acceptance.
            if let Err(error) = worktree::merge(&integ_wt, &out.sha).await {
                if escalations_left == 0 {
                    fail!(format!("merge conflict on {}: {error:#}", contract.id));
                }
                out.ok = false;
                out.capsule = capsule("merge_conflict", &format!("{error:#}"));
                record_task(journal, &contract.id, &out);
                match escalate_and_respawn(
                    cfg,
                    rt,
                    report,
                    &plan,
                    contract,
                    &out,
                    &mut escalations_left,
                    &base,
                    &integ_branch,
                )
                .await?
                {
                    Esc::Recovered(retry) => {
                        out = retry;
                        worktree::merge(&integ_wt, &out.sha).await?;
                        status = "ok_after_escalation";
                    }
                    _ => fail!(format!("merge conflict persists for {}", contract.id)),
                }
            }
            task_bases.insert(contract.id.clone(), out.task_base.clone());
            record_task(journal, &contract.id, &out);
            report.tasks.push(
                json!({"id":contract.id,"status":status,"sha":out.sha,"changed":out.changed}),
            );
            if let Some(supervisor) = &rt.supervisor {
                supervisor.finished(persistence::Finished {
                    id: contract.id.clone(),
                    base: out.task_base,
                    sha: out.sha,
                })?;
            }
            progress(cfg, &plan, report, &[], "");
        }
    }

    // A green model verdict cannot overrule a red gate. Each repair must
    // change the candidate and pass a full, new round of deterministic checks.
    let mut unchanged = 0;
    let accepted = 'verify: loop {
        state!(S::Integrating);
        let tip = worktree::head(&integ_wt).await?;
        worktree::verify_tip(&integ_wt, &tip).await?;
        let tree = worktree::tree(&integ_wt, &tip).await?;
        // A model changing its vote or a flaky check cannot erase a
        // recorded failure. Require an actual change before reconsidering.
        let reason = if let Some(prior) = rejected.get(&tree) {
            unchanged += 1;
            if unchanged >= 2 {
                fail!(format!("no progress after two repair rounds: {prior}"));
            }
            String::clone(prior)
        } else {
            unchanged = 0;
            let checked = merged_checks(
                cfg,
                &plan,
                &integ_wt,
                &tip,
                journal,
                &mut report.operator_checks,
            )
            .await;
            worktree::verify_tip(&integ_wt, &tip).await?;
            let reason = match checked {
                Err(e) if persistent => capsule("merged check", &format!("{e:#}")),
                Err(e) => fail!(format!("{e:#}")),
                Ok(gates) => {
                    state!(S::Auditing);
                    let diff = worktree::diff(&integ_wt, &base).await?;
                    anyhow::ensure!(!diff.is_empty(), "no candidate changes to audit");
                    let diff = if diff.len() > 30_000 {
                        let i = crate::context::floor_char_boundary(&diff, 30_000);
                        format!("{}…<truncated>", &diff[..i])
                    } else {
                        diff
                    };
                    let risks = format!(
                        "repairs used: {}; escalations used: {}",
                        report.repairs, report.escalations
                    );
                    let mut final_review = false;
                    loop {
                        if final_review {
                            state!(S::Reviewing);
                        }
                        let (verdict, mut payload) = audit_once(
                            cfg,
                            rt,
                            &integ_wt,
                            &plan,
                            &diff,
                            &gates,
                            &risks,
                            final_review,
                        )
                        .await
                        .context("audit error")?;
                        worktree::verify_tip(&integ_wt, &tip)
                            .await
                            .context("auditor modified the integration candidate")?;
                        payload["stage"] = json!(if final_review { "review" } else { "audit" });
                        payload["sha"] = json!(tip);
                        report.audit = Some(payload.clone());
                        journal.log("audit", payload.clone());
                        if let Some(tx) = &cfg.events {
                            let _ = tx.send(crate::events::UiEvent::AuditResult(payload.clone()));
                        }
                        if verdict != "PASS" {
                            // A fresh budget cannot turn a rejected diff into
                            // a pass by drawing another verdict for it. An
                            // interrupted command may still succeed on rerun.
                            if let Some(supervisor) = &rt.supervisor {
                                supervisor.reject(&tree)?;
                            }
                            break capsule(
                                "audit",
                                &format!(
                                    "AUDIT REPAIR required. Required fixes: {}. Findings: {}",
                                    payload["required_fixes"], payload["findings"]
                                ),
                            );
                        }
                        if !persistent || final_review {
                            break 'verify tip;
                        }
                        final_review = true;
                    }
                }
            };
            rejected.insert(tree, reason.clone());
            reason
        };
        if audit_repairs_left == 0 {
            fail!(format!("repair budget exhausted: {reason}"));
        }
        audit_repairs_left -= 1;
        report.repairs += 1;
        state!(S::Repairing);
        if let Some(tx) = &cfg.events {
            let _ = tx.send(crate::events::UiEvent::Phase {
                run: cfg.run,
                agent: "mission".into(),
                text: format!(
                    "Repair {} · {}",
                    report.repairs,
                    reason.lines().take(2).collect::<Vec<_>>().join(" ")
                ),
            });
        }
        let mut changed = false;
        for (i, t) in plan.tasks.iter().enumerate() {
            let tb = &task_bases[&t.id];
            let prev = TaskOut {
                ok: false,
                branch: format!("sui-task-{}-{}", cfg.session, t.id),
                sha: String::new(),
                changed: vec![],
                capsule: reason.clone(),
                task_base: tb.clone(),
                gates: vec![],
            };
            progress(cfg, &plan, report, &[i], "repairing");
            let out = repair_task(cfg, rt, t, &prev, tb).await?;
            record_task(journal, &t.id, &out);
            if !out.ok {
                continue;
            }
            let row = report.tasks.iter_mut().find(|r| r["id"] == t.id).unwrap();
            if row["sha"] == out.sha {
                continue;
            }
            worktree::merge(&integ_wt, &out.sha).await?;
            *row = json!({"id":t.id,"status":"repaired","sha":out.sha,"changed":out.changed});
            if let Some(supervisor) = &rt.supervisor {
                supervisor.finished(persistence::Finished {
                    id: t.id.clone(),
                    base: tb.clone(),
                    sha: out.sha,
                })?;
            }
            changed = true;
        }
        progress(cfg, &plan, report, &[], "");
        if !changed && !persistent {
            fail!("audit repair produced no changed, passing candidate");
        }
    };
    let sha = worktree::git_rev(&cfg.repo, &integ_branch).await?;
    anyhow::ensure!(sha == accepted, "integration branch moved after audit");
    anyhow::ensure!(!journal.failed(), "Mission evidence could not be persisted");
    journal.log(
        "accepted",
        json!({"sha": sha, "branch": integ_branch, "tasks": report.tasks, "audit": report.audit}),
    );
    anyhow::ensure!(
        !journal.failed(),
        "Mission acceptance could not be persisted"
    );
    state!(S::Accepted);
    report.accepted_sha = Some(sha.clone());
    if let Some(tx) = &cfg.events {
        let files: Vec<String> = report
            .tasks
            .iter()
            .flat_map(|t| {
                t["changed"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(String::from))
            })
            .collect();
        let _ = tx.send(crate::events::UiEvent::ChangeSet {
            base,
            files,
            sha: Some(sha.clone()),
        });
    }
    Ok(Flow::Accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_truncates_on_char_boundary() {
        // '…' is 3 bytes; a cut inside it previously panicked.
        let mut evidence = "x".repeat(3999);
        evidence.push('…');
        evidence.push_str(&"y".repeat(100));
        let c = capsule("test-fail", &evidence);
        assert!(c.contains("<truncated>"));
        assert!(c.len() <= 4200);
    }

    #[test]
    fn usage_agg_enforces_unknown_vs_zero_once() {
        let mut a = UsageAgg::default();
        a.add_journal(&json!({
            "complete": true, "input_tokens": 10,
            "cache_read_tokens": 5, "output_tokens": 3
        }));
        a.add_journal(&json!({"complete": false})); // unknown → 0, not "known zero"
        assert_eq!(a.requests, 2);
        assert_eq!(a.telemetry_known, 1);
        assert_eq!(a.input, 10);
        assert_eq!(a.cache_read, 5);
        assert_eq!(a.output, 3);
    }

    #[test]
    fn floor_char_boundary_never_splits_a_char() {
        let s = "ab…cdé🙂z";
        for i in 0..=s.len() {
            let j = crate::context::floor_char_boundary(s, i);
            assert!(s.is_char_boundary(j));
            let _ = &s[..j];
        }
    }
}
