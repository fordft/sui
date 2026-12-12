//! Mission-mode mock verification. In-process SSE mock + temp git repo;
//! drives the real mission::run driver end to end. All tests serialize on
//! a global lock because the cancellation test raises a real SIGINT.

mod common;

use common::{sse_text, sse_tool_calls, submit, tc};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use sui::config::Profile;
use sui::mission::{self, MissionCfg};

// tests serialize through this so fixture repos/env/ports can't interleave
// — tokio Mutex because the guard is held across every await in the test
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ── scriptable SSE mock ────────────────────────────────────────────────

struct Script {
    plan_payload: Value,
    worker_first: Value, // tool_calls to emit on a fresh worker turn
    /// (marker in first user msg, tool_calls) — per-task routing
    worker_routes: Vec<(&'static str, Value)>,
    worker_repair: Value, // on "REPAIR ROUND" / "AUDIT REPAIR"
    audit_verdicts: Vec<String>,
    escalation: Value, // payload for ESCALATION
}

fn mock(script: Script) -> u16 {
    let audit_left = Mutex::new(script.audit_verdicts.clone());
    common::serve(move |_raw, msgs| {
        let system = msgs
            .iter()
            .find(|m| m["role"] == "system")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("")
            .to_string();
        let last = msgs.last().cloned().unwrap_or_default();
        let last_user = msgs
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("")
            .to_string();

        if system.contains("control plane") {
            if last["role"] == "tool" {
                // resubmission / post-submit turn
                if last_user.contains("ESCALATION") {
                    sse_tool_calls(submit(script.escalation.clone()))
                } else if last_user.contains("auditor") {
                    let v = audit_left
                        .lock()
                        .unwrap()
                        .first()
                        .cloned()
                        .unwrap_or("PASS".into());
                    sse_tool_calls(submit(json!({"verdict": v, "findings": [],
                        "required_fixes": []})))
                } else {
                    sse_tool_calls(submit(script.plan_payload.clone()))
                }
            } else if last_user.contains("ESCALATION") {
                sse_tool_calls(submit(script.escalation.clone()))
            } else if last_user.contains("ROLE: auditor") {
                let v = {
                    let mut q = audit_left.lock().unwrap();
                    if q.len() > 1 {
                        q.remove(0)
                    } else {
                        q.first().cloned().unwrap_or("PASS".into())
                    }
                };
                if v == "PASS" {
                    return sse_tool_calls(submit(
                        json!({"verdict":v,"findings":[],"required_fixes":[]}),
                    ));
                }
                sse_tool_calls(submit(json!({
                    "verdict": v,
                    "findings": [{"severity":"blocker","detail":"missing marker"}],
                    "required_fixes": ["create out/fix.txt containing fixed"]})))
            } else {
                sse_tool_calls(submit(script.plan_payload.clone()))
            }
        } else if last["role"] == "tool" {
            sse_text("done")
        } else if last_user.contains("REPAIR ROUND") || last_user.contains("AUDIT REPAIR") {
            match &script.worker_repair {
                v if v.is_array() => sse_tool_calls(v.clone()),
                v if v.as_str() == Some("text") => sse_text("nothing to fix"),
                _ => sse_text("done"),
            }
        } else {
            let routed = script
                .worker_routes
                .iter()
                .find(|(m, _)| last_user.contains(m))
                .map(|(_, v)| v.clone());
            match routed.or_else(|| {
                if script.worker_first.is_array() {
                    Some(script.worker_first.clone())
                } else {
                    None
                }
            }) {
                Some(v) => sse_tool_calls(v),
                None => sse_text("done"),
            }
        }
    })
}

fn git(repo: &PathBuf, args: &[&str]) {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&o.stderr)
    );
}

fn fixture_repo() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sui-mtest-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "user.email", "t@t"]);
    git(&dir, &["config", "user.name", "t"]);
    std::fs::write(dir.join("README.md"), "# fixture\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "init"]);
    dir
}

fn repo_clean(repo: &PathBuf) -> bool {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    o.status.success() && String::from_utf8_lossy(&o.stdout).trim().is_empty()
}

fn head(repo: &PathBuf) -> String {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn cfg(port: u16, repo: &Path) -> MissionCfg {
    let prof = |name: &str| Profile {
        reasoning_effort: None,
        transport: Default::default(),
        name: name.into(),
        base_url: format!("http://127.0.0.1:{port}/v1"),
        model: "mock".into(),
        api_key: None,
        prompt_cache_key: None,
        pricing: None,
        image_input: false,
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    MissionCfg {
        options: Default::default(),
        repo: repo.to_path_buf(),
        run_dir: std::env::temp_dir().join(format!("sui-mrun-{ts}")),
        control: prof("strong"),
        worker: prof("cheap"),
        auditor: None,
        objective: "test objective".into(),
        max_workers: 1,
        session: format!("t{ts}"),
        keep_worktrees: false,
        request_timeout: Duration::from_secs(10),
        task_timeout: Duration::from_secs(60),
        context_budget: 120_000,
        context_reserve: 8_192,

        control_max_turns: 10,
        worker_max_turns: 10,
        events: None,
        cancel: None,
        session_approve: None,
        web: None,
        run: 1,
    }
}

fn good_plan(base: &str) -> Value {
    json!({
        "objective": "test objective",
        "base_commit": base,
        "tasks": [{
            "id": "W1",
            "objective": "create out/ok.txt",
            "owned_paths": ["out/**"],
            "read_paths": [],
            "depends_on": [],
            "acceptance": ["test -f out/ok.txt && grep -q ok out/ok.txt"]
        }],
        "integration_checks": ["test -f out/ok.txt"]
    })
}

fn worker_writes(file: &str, content: &str) -> Value {
    json!([tc(
        "w1",
        "write_file",
        &json!({"path": file, "content": content}).to_string()
    )])
}

// ── tests ──────────────────────────────────────────────────────────────

#[test]
fn cost_tracks_the_actual_profile_and_requires_complete_telemetry() {
    use sui::{config::PricingCfg, mission::UsageAgg};
    let mut profile = cfg(9, Path::new(".")).control;
    let rates = |rate| {
        Some(PricingCfg {
            input: Some(rate),
            ..Default::default()
        })
    };
    let usage = json!({"input_tokens": 1000000, "output_tokens": 0,
        "cache_read_tokens": 0, "cache_write_tokens": 0, "complete": true});
    let (mut control, mut workers) = (UsageAgg::default(), UsageAgg::default());
    assert_eq!(control.total_cost(&workers), None);
    profile.pricing = rates(3.0);
    control.add_priced(&usage, &profile);
    assert_eq!(control.total_cost(&workers), Some(3.0));
    profile.pricing = rates(6.0);
    control.add_priced(&usage, &profile);
    profile.pricing = rates(0.5);
    workers.add_priced(&usage, &profile);
    assert_eq!(control.total_cost(&workers), Some(9.5));
    workers.add_priced(&json!({"complete":false}), &profile);
    assert_eq!(control.total_cost(&workers), None);
}

#[tokio::test]
async fn mission_success() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let port = mock(Script {
        plan_payload: good_plan(&base),
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let r = mission::run(cfg(port, &repo)).await.unwrap();
    assert_eq!(r.outcome, "accepted");
    assert!(repo_clean(&repo), "original checkout must be untouched");
    assert_eq!(head(&repo), base, "original HEAD must not move");
    assert_eq!(r.worker_usage.requests, 2, "worker: write + done");
    assert!(r.control_usage.requests >= 2, "orchestrator + auditor");
    // accepted candidate is a durable ref even after worktree cleanup —
    // the audit + gate records in the journal bind to this sha
    let sha = r.accepted_sha.expect("accepted sha recorded");
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args([
            "rev-parse",
            "--verify",
            &format!("{}^{{commit}}", r.branch.unwrap()),
        ])
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "integration branch must survive cleanup"
    );
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), sha);
}

#[tokio::test]
async fn native_mission_cli_runs_profiles_through_acceptance_and_audit() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let port = mock(Script {
        plan_payload: good_plan(&base),
        worker_routes: vec![],
        worker_first: json!([
            tc(
                "locate",
                "inventory",
                r#"{"action":"files","query":"README"}"#
            ),
            tc(
                "write",
                "write_file",
                r#"{"path":"out/ok.txt","content":"ok\n"}"#
            ),
        ]),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let fixture_home = repo.with_extension("cli-home");
    std::fs::create_dir_all(&fixture_home).unwrap();
    let config = fixture_home.join("profiles.toml");
    std::fs::write(
        &config,
        format!(
            "[profiles.strong]\nbase_url = 'http://127.0.0.1:{port}/v1'\nmodel = 'mock'\n\
         [profiles.cheap]\nbase_url = 'http://127.0.0.1:{port}/v1'\nmodel = 'mock'\n"
        ),
    )
    .unwrap();
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_sui-mission"))
            .env("HOME", &fixture_home)
            .args([
                "--control-profile",
                "strong",
                "--worker-profile",
                "cheap",
                "--auditor-profile",
                "strong",
                "--task",
                "write the marker",
            ])
            .arg("--workspace")
            .arg(&repo)
            .arg("--config")
            .arg(&config)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("accepted"));
    assert!(repo_clean(&repo), "original checkout must stay untouched");
    assert_eq!(head(&repo), base);
    let runs = fixture_home.join(".local/share/sui/runs");
    let run = std::fs::read_dir(runs)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let journal = std::fs::read_to_string(run.join("mission.jsonl")).unwrap();
    assert!(journal.contains("Accepted"));
    assert!(journal.contains("PASS"));
    let worker = std::fs::read_to_string(run.join("w-W1.jsonl")).unwrap();
    assert!(worker.contains("inventory"));
    assert!(worker.contains("README.md [file]"));
    let _ = std::fs::remove_dir_all(fixture_home);
}

#[tokio::test]
async fn mission_malformed_plan() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let port = mock(Script {
        plan_payload: json!({"not": "a plan"}),
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let r = mission::run(cfg(port, &repo)).await.unwrap();
    assert!(r.outcome.starts_with("failed"), "got {}", r.outcome);
    assert!(r.outcome.contains("no valid plan"), "{}", r.outcome);
    assert!(repo_clean(&repo));
}

#[tokio::test]
async fn mission_overlapping_ownership() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let mut plan = good_plan(&base);
    plan["tasks"] = json!([
        {"id":"W1","objective":"a","owned_paths":["src/**"],"acceptance":["true"]},
        {"id":"W2","objective":"b","owned_paths":["src/x.rs"],"acceptance":["true"]},
    ]);
    let port = mock(Script {
        plan_payload: plan,
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let r = mission::run(cfg(port, &repo)).await.unwrap();
    assert!(r.outcome.contains("no valid plan"), "{}", r.outcome);
    assert!(repo_clean(&repo));
}

#[tokio::test]
async fn mission_out_of_scope() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let port = mock(Script {
        plan_payload: good_plan(&base),
        // worker writes owned file AND an out-of-scope file; repair does nothing
        worker_routes: vec![],
        worker_first: json!([
            tc(
                "w1",
                "write_file",
                &json!({"path":"out/ok.txt","content":"ok\n"}).to_string()
            ),
            tc(
                "w2",
                "write_file",
                &json!({"path":"evil.txt","content":"x\n"}).to_string()
            ),
        ]),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let r = mission::run(cfg(port, &repo)).await.unwrap();
    assert!(
        r.outcome.contains("escalat")
            || r.outcome.contains("aborted")
            || r.outcome.contains("failed"),
        "{}",
        r.outcome
    );
    assert!(repo_clean(&repo), "out-of-scope write must not touch repo");
    assert_eq!(head(&repo), base);
}

#[tokio::test]
async fn mission_acceptance_failure_then_escalation_abort() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let mut plan = good_plan(&base);
    plan["tasks"][0]["acceptance"] = json!(["exit 7"]);
    let port = mock(Script {
        plan_payload: plan,
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort", "reason": "unfixable"}),
    });
    let r = mission::run(cfg(port, &repo)).await.unwrap();
    assert!(r.outcome.contains("aborted"), "{}", r.outcome);
    assert!(repo_clean(&repo));
}

#[tokio::test]
async fn mission_audit_fail_then_repair_then_pass() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let port = mock(Script {
        plan_payload: good_plan(&base),
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        // audit repair writes the required fix file
        worker_repair: worker_writes("out/fix.txt", "fixed\n"),
        audit_verdicts: vec!["FAIL".into(), "PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let r = mission::run(cfg(port, &repo)).await.unwrap();
    assert_eq!(r.outcome, "accepted", "tasks: {:?}", r.tasks);
    assert_eq!(r.repairs, 1, "one audit repair round");
    assert!(repo_clean(&repo));
}

#[tokio::test]
async fn mission_repair_budget_exhausted() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let mut plan = good_plan(&base);
    plan["tasks"][0]["acceptance"] = json!(["exit 7"]);
    let port = mock(Script {
        plan_payload: plan,
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        // escalation retries with a contract that still can't pass
        escalation: json!({
            "decision": "retry",
            "revised_task": {
                "id":"W1b","objective":"retry create","owned_paths":["out2/**"],
                "acceptance":["exit 7"]
            },
            "reason": "try different dir"
        }),
    });
    let _ = base;
    let r = mission::run(cfg(port, &repo)).await.unwrap();
    assert!(r.outcome.starts_with("failed"), "{}", r.outcome);
    assert!(r.escalations >= 1);
    assert!(repo_clean(&repo));
}

#[tokio::test]
async fn mission_cancelled_midtask() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let port = mock(Script {
        plan_payload: good_plan(&base),
        // worker runs a long bash — mission gets SIGINT during it
        worker_routes: vec![],
        worker_first: json!([tc("w1", "bash", &json!({"command":"sleep 30"}).to_string())]),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let c = cfg(port, &repo);
    let h = tokio::spawn(async move { mission::run(c).await });
    // wait for the worker's bash to be in flight, then SIGINT ourselves
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let pid = std::process::id().to_string();
    std::process::Command::new("kill")
        .args(["-INT", &pid])
        .status()
        .unwrap();
    let r = h.await.unwrap().unwrap();
    assert!(
        r.outcome.contains("cancelled") || r.outcome.starts_with("failed"),
        "{}",
        r.outcome
    );
    assert!(repo_clean(&repo));
    // no orphaned sleep — match the full cmdline (`-x sleep` prints PIDs,
    // so a "contains sleep" check is vacuous), with a short grace for the
    // process-group kill to land
    let mut orphans = String::new();
    for _ in 0..20 {
        let out = std::process::Command::new("pgrep")
            .args(["-f", "^sleep 30$"])
            .output()
            .unwrap();
        orphans = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if orphans.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        orphans.is_empty(),
        "orphaned sleep survived cancel: {orphans}"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn mission_cancelled_during_git_hook_stops_commit_and_descendants() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{atomic::AtomicBool, Arc};

    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let port = mock(Script {
        plan_payload: good_plan(&base),
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let mut c = cfg(port, &repo);
    let run_dir = c.run_dir.clone();
    let started = repo.join(".git/hook-started");
    let survived = repo.join(".git/hook-survived");
    let hook = repo.join(".git/hooks/pre-commit");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\nprintf started > '{}'\n(sleep 1; printf survived > '{}') &\nwait\n",
            started.display(),
            survived.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let stop = Arc::new(tokio::sync::Notify::new());
    c.cancel = Some((stop.clone(), Arc::new(AtomicBool::new(false))));
    let task = tokio::spawn(async move { mission::run(c).await });
    tokio::time::timeout(Duration::from_secs(10), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("mission must reach the worker commit hook");
    stop.notify_one();
    let report = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("Stop must not wait for the hook")
        .unwrap()
        .unwrap();
    assert!(report.outcome.contains("cancelled"), "{}", report.outcome);
    // Killing only Git leaves the hook and its background child alive.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!survived.exists(), "Git hook descendants survived Stop");
    assert_eq!(head(&run_dir.join("worktrees/W1")), base);
    assert_eq!(head(&repo), base);
    assert!(repo_clean(&repo));
    std::fs::remove_dir_all(run_dir).unwrap();
    std::fs::remove_dir_all(repo).unwrap();
}

#[tokio::test]
async fn mission_out_of_scope_after_commit() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    // worker writes the owned file, then STAGES AND COMMITS an
    // out-of-scope file inside its worktree before finishing — the
    // ownership check must still see it (diff vs task base, not index).
    let port = mock(Script {
        plan_payload: good_plan(&base),
        worker_routes: vec![],
        worker_first: json!([
            tc("w1","write_file",&json!({"path":"out/ok.txt","content":"ok\n"}).to_string()),
            tc("w2","bash",&json!({"command":"echo x > evil.txt && git add -A && git -c user.email=t@t -c user.name=t commit -qm sneak"}).to_string()),
        ]),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let r = mission::run(cfg(port, &repo)).await.unwrap();
    assert!(r.outcome.starts_with("failed"), "{}", r.outcome);
    assert!(repo_clean(&repo));
    assert_eq!(head(&repo), base);
}

#[tokio::test]
async fn mission_two_workers_parallel_wave() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let mut plan = good_plan(&base);
    plan["tasks"] = json!([
        {"id":"W1","objective":"create out/ok.txt","owned_paths":["out/**"],
         "acceptance":["test -f out/ok.txt"]},
        {"id":"W2","objective":"create lib/lib.txt","owned_paths":["lib/**"],
         "acceptance":["test -f lib/lib.txt"]},
    ]);
    plan["integration_checks"] = json!(["test -f out/ok.txt && test -f lib/lib.txt"]);
    let port = mock(Script {
        plan_payload: plan,
        worker_first: json!("none"),
        worker_routes: vec![
            ("TASK W2", worker_writes("lib/lib.txt", "l\n")),
            ("TASK W1", worker_writes("out/ok.txt", "ok\n")),
        ],
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let mut c = cfg(port, &repo);
    c.max_workers = 2;
    let r = mission::run(c).await.unwrap();
    assert_eq!(r.outcome, "accepted", "tasks: {:?}", r.tasks);
    assert!(repo_clean(&repo));
}

/// Full pipeline: run a real (mocked) mission, then export its journal
/// directory — the same code path the TUI Export action uses.
#[tokio::test]
async fn mission_export_report() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let port = mock(Script {
        plan_payload: good_plan(&base),
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    });
    let mut c = cfg(port, &repo);
    // run_dir must sit under a "runs" root so the exporter can resolve it
    let runs = std::env::temp_dir().join(format!("sui-expruns-{}", std::process::id()));
    let out = runs.join("../exp-out");
    c.run_dir = runs.join("m-1");
    let r = mission::run(c).await.unwrap();
    assert_eq!(r.outcome, "accepted");

    let p = sui::export::run_export(&sui::export::ExportOpts {
        run_id: Some("m-1".into()),
        latest_for_workspace: None,
        format: sui::export::Format::Markdown,
        include_diff: true,
        runs_root: Some(runs.clone()),
        out_root: Some(out),
        running: false,
    })
    .unwrap();
    let md = std::fs::read_to_string(&p).unwrap();
    for must in [
        "Run overview",
        "test objective",
        "mission",
        "Planning",
        "w-W1",
        "Executed successfully",
        "acceptance",
        "PASS",
        "accepted sha",
        "Usage and timing",
        "Limitations",
    ] {
        assert!(md.contains(must), "report missing {must:?}:\n{md}");
    }
    // gate evidence shows the acceptance command + exit code, not claims
    assert!(md.contains("test -f out/ok.txt"), "acceptance cmd recorded");
    // secrets never appear
    assert!(!md.contains("api_key"));
}

#[tokio::test]
async fn mission_setup_failure_still_sends_run_done() {
    // Regression: mission::run errors used to be dropped by the TUI's
    // `let _ = run(cfg)` spawn — the UI hung in 'running'. RunDone must
    // arrive on every exit path.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let blocker = std::env::temp_dir().join(format!("sui-mblock-{}", std::process::id()));
    std::fs::write(&blocker, b"x").unwrap();
    let mut c = cfg(1, &blocker);
    c.run_dir = blocker.join("sub"); // create_dir_all fails: parent is a file
    c.events = Some(tx);
    let res = mission::run(c).await;
    assert!(res.is_err());
    let mut saw_done = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, sui::events::UiEvent::RunDone { .. }) {
            saw_done = true;
        }
    }
    assert!(saw_done, "RunDone missing on setup failure");
    let _ = std::fs::remove_file(&blocker);
}

fn simple_script(plan: Value) -> Script {
    Script {
        plan_payload: plan,
        worker_routes: vec![],
        worker_first: worker_writes("out/ok.txt", "ok\n"),
        worker_repair: json!("text"),
        audit_verdicts: vec!["PASS".into()],
        escalation: json!({"decision": "abort"}),
    }
}

#[tokio::test]
async fn merged_recheck_and_operator_failure_override_a_green_auditor() {
    let _g = LOCK.lock().await;
    for operator in [false, true] {
        let repo = fixture_repo();
        let mut plan = good_plan(&head(&repo));
        if !operator {
            plan["tasks"][0]["acceptance"] =
                json!(["test \"$(basename \"$PWD\")\" != integration"]);
        }
        let port = mock(simple_script(plan));
        let mut c = cfg(port, &repo);
        if operator {
            c.options.acceptance.push("exit 19".into());
        }
        let r = mission::run(c).await.unwrap();
        assert!(r.outcome.contains("check failed"), "{}", r.outcome);
        assert!(r.audit.is_none() && r.accepted_sha.is_none());
        let journal = std::fs::read_to_string(r.run_dir.join("mission.jsonl")).unwrap();
        assert!(journal.contains(if operator {
            "operator"
        } else {
            "merged-acceptance"
        }));
        assert!(!journal.contains("\"type\":\"accepted\""));
        assert!(repo_clean(&repo));
    }
}

#[tokio::test]
async fn persistent_repairs_operator_gate_and_rechecks_new_commit() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let mut script = simple_script(good_plan(&head(&repo)));
    script.worker_repair = worker_writes("out/fix.txt", "fixed");
    let mut c = cfg(mock(script), &repo);
    c.options.persistent = Some(mission::Budget::new(86400, 30).unwrap());
    c.options
        .acceptance
        .push("grep -q fixed out/fix.txt".into());
    let r = mission::run(c).await.unwrap();
    assert_eq!(r.outcome, "accepted");
    assert_eq!(r.repairs, 1);
    let events = std::fs::read_to_string(r.run_dir.join("mission.jsonl")).unwrap();
    let gates: Vec<Value> = events
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .filter(|e| e["data"]["kind"] == "operator")
        .collect();
    assert_eq!(gates.len(), 2);
    assert_eq!(gates[0]["data"]["ok"], false);
    assert_eq!(gates[1]["data"]["ok"], true);
    assert_eq!(gates[1]["data"]["sha"], r.accepted_sha.unwrap());
    assert_eq!(
        mission::persistence::status(&r.run_dir, &repo)
            .await
            .unwrap()["resumable"],
        false
    );
    let mut next = cfg(1, &repo);
    next.options.resume = Some(r.run_dir);
    next.options.persistent = Some(mission::Budget::new(60, 30).unwrap());
    assert!(mission::run(next)
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("already accepted"));
}

#[tokio::test]
async fn persistent_resume_rechecks_commits_without_replaying_workers_or_old_approvals() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let port = mock(simple_script(good_plan(&head(&repo))));
    let mut c = cfg(port, &repo);
    c.options.persistent = Some(mission::Budget::new(60, 3).unwrap());
    c.options.acceptance.push("grep -qx ok out/ok.txt".into());
    c.worker.api_key = Some("ephemeral-fixture-marker".into());
    let first = mission::run(c).await.unwrap();
    assert!(
        first.outcome.contains("request budget exhausted"),
        "{}",
        first.outcome
    );
    assert!(first.accepted_sha.is_none());
    let status = mission::persistence::status(&first.run_dir, &repo)
        .await
        .unwrap();
    assert_eq!(status["requests"], 3);
    assert_eq!(status["completed"], json!(["W1"]));
    let checkpoint = first.run_dir.join("mission-checkpoint.json");
    let saved = std::fs::read_to_string(&checkpoint).unwrap();
    assert!(!saved.contains("ephemeral-fixture-marker"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&checkpoint).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let next = || {
        let mut c = cfg(port, &repo);
        c.options.persistent = Some(mission::Budget::new(60, 2).unwrap());
        c.options.resume = Some(first.run_dir.clone());
        c
    };
    let lock = sui::session::SessionLock::acquire(&first.run_dir).unwrap();
    assert!(mission::run(next()).await.is_err());
    drop(lock);
    let old = first.run_dir.join("worktrees/W1/out/ok.txt");
    std::fs::write(&old, "edited but never committed").unwrap();
    let resumed = mission::run(next()).await.unwrap();
    assert_eq!(resumed.outcome, "accepted");
    assert_eq!(resumed.worker_usage.requests, 0);
    assert_eq!(resumed.control_usage.requests, 2);
    assert_eq!(resumed.tasks[0]["status"], "restored");
    assert_eq!(
        std::fs::read_to_string(old).unwrap(),
        "edited but never committed"
    );
    assert_eq!(std::fs::read_to_string(checkpoint).unwrap(), saved);
    assert!(
        std::fs::read_to_string(resumed.run_dir.join("mission.jsonl"))
            .unwrap()
            .contains("operator")
    );
    git(&repo, &["commit", "--allow-empty", "-qm", "new base"]);
    let old = mission::persistence::status(&first.run_dir, &repo)
        .await
        .unwrap();
    assert_eq!(old["base_matches"], false);
    assert_eq!(old["resumable"], false);
    assert!(mission::run(next())
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("HEAD changed"));
}

#[tokio::test]
async fn persistent_deadline_and_stall_stop_early() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let mut script = simple_script(good_plan(&head(&repo)));
    script.worker_first = json!([tc("run", "bash", r#"{"command":"sleep 29"}"#)]);
    let mut c = cfg(mock(script), &repo);
    c.options.persistent = Some(mission::Budget::new(1, 10).unwrap());
    let result = tokio::time::timeout(Duration::from_secs(5), mission::run(c))
        .await
        .unwrap()
        .unwrap();
    assert!(
        result.outcome.contains("time budget exhausted"),
        "{}",
        result.outcome
    );
    assert!(result.accepted_sha.is_none());
    let mut c = cfg(mock(simple_script(good_plan(&head(&repo)))), &repo);
    c.options.acceptance.push("exit 22".into());
    c.options.persistent = Some(mission::Budget::new(86400, 100).unwrap());
    let result = mission::run(c).await.unwrap();
    assert_eq!(result.repairs, 2);
    assert!(result.outcome.contains("no progress"), "{}", result.outcome);
    assert!(result.accepted_sha.is_none());
}

#[tokio::test]
async fn wide_wave_respects_pool_size_and_orders_merges_before_dependencies() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let mut plan = good_plan(&head(&repo));
    plan["tasks"] = json!([
        {"id":"W1","objective":"a","owned_paths":["a"],"acceptance":["test -f a"]},
        {"id":"W2","objective":"b","owned_paths":["b"],"acceptance":["test -f b"]},
        {"id":"W3","objective":"c","owned_paths":["c"],"acceptance":["test -f c"]},
        {"id":"W4","objective":"d","owned_paths":["d"],"depends_on":["W2","W3"],"acceptance":["test -f a && test -f b && test -f c && test -f d"]}
    ]);
    plan["integration_checks"] = json!([]);
    let mut script = simple_script(plan);
    script.worker_routes = vec![
        ("TASK W1", worker_writes("a", "ok")),
        ("TASK W2", worker_writes("b", "ok")),
        ("TASK W3", worker_writes("c", "ok")),
        ("TASK W4", worker_writes("d", "ok")),
    ];
    let mut c = cfg(mock(script), &repo);
    c.max_workers = 2;
    c.options.persistent = Some(mission::Budget::new(60, 11).unwrap());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    c.events = Some(tx);
    let r = mission::run(c).await.unwrap();
    assert_eq!(r.outcome, "accepted");
    assert_eq!(
        r.tasks
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["W1", "W2", "W3", "W4"]
    );
    let mut counts = vec![];
    while let Some(e) = rx.recv().await {
        if let sui::events::UiEvent::TaskRows(rows) = e {
            counts.push(
                rows.as_array()
                    .unwrap()
                    .iter()
                    .filter(|r| r["status"] == "working")
                    .count(),
            );
        }
    }
    assert_eq!(counts.into_iter().max(), Some(2));
    assert_eq!(
        mission::persistence::status(&r.run_dir, &repo)
            .await
            .unwrap()["requests"],
        11
    );
    assert!(repo_clean(&repo));
}

#[cfg(unix)]
#[tokio::test]
async fn detached_mission_has_status_stop_and_resumable_checkpoint_after_launcher_exits() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let mut script = simple_script(good_plan(&head(&repo)));
    script.worker_first = json!([tc("wait", "bash", r#"{"command":"sleep 28"}"#)]);
    let port = mock(script);
    let fixture = repo.with_extension("detached");
    std::fs::create_dir_all(&fixture).unwrap();
    let config = fixture.join("profiles.toml");
    std::fs::write(&config,format!("[profiles.test]\nkind = 'ollama'\nbase_url = 'http://127.0.0.1:{port}/v1'\nmodel='mock'\n")).unwrap();
    let invoke = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_sui-mission"))
            .env("HOME", &fixture)
            .env("SUI_HOME", &fixture)
            .arg("--workspace")
            .arg(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let id = invoke(&[
        "--persistent",
        "--detach",
        "--control-profile",
        "test",
        "--worker-profile",
        "test",
        "--task",
        "wait for Stop",
        "--config",
        config.to_str().unwrap(),
    ]);
    assert!(id.starts_with("m-"));
    let status = || serde_json::from_str::<Value>(&invoke(&["--status", &id])).unwrap();
    let first = status();
    let index = serde_json::from_str::<Value>(&invoke(&["--list"])).unwrap();
    assert_eq!(index["runs"][0]["id"], id);
    assert_eq!(index["runs"][0]["active"], true);
    assert_eq!(index["runs"][0]["base_matches"], true);
    assert!(!index.to_string().contains("wait for Stop"));
    assert_eq!(first["active"], true);
    assert_eq!(first["seconds"], 86400);
    assert_eq!(first["max_requests"], 500);
    assert_eq!(
        serde_json::from_str::<Value>(&invoke(&["--stop", &id])).unwrap()["stop_requested"],
        true
    );
    let stopped = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let info = status();
            if info["active"] == false {
                break info;
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(stopped["stage"], "Cancelled");
    assert_eq!(stopped["resumable"], true);
    assert_eq!(stopped["result"]["accepted_sha"], Value::Null);
    assert!(repo_clean(&repo));
}

#[tokio::test]
async fn final_review_checks_original_objective_and_can_reopen_a_passing_audit() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let mut script = simple_script(good_plan(&head(&repo)));
    script.audit_verdicts = vec!["PASS".into(), "FAIL".into(), "PASS".into(), "PASS".into()];
    script.worker_repair = worker_writes("out/fix.txt", "fixed");
    let mut c = cfg(mock(script), &repo);
    c.objective = "Keep the marker small and preserve all public APIs".into();
    c.options.persistent = Some(mission::Budget::new(3600, 30).unwrap());
    let r = mission::run(c).await.unwrap();
    assert_eq!(r.outcome, "accepted");
    assert_eq!(r.repairs, 1);
    assert_eq!(r.audit.unwrap()["stage"], "review");
    let review = std::fs::read_to_string(r.run_dir.join("reviewer.jsonl")).unwrap();
    assert!(review.contains("preserve all public APIs"));
    let events = std::fs::read_to_string(r.run_dir.join("mission.jsonl")).unwrap();
    assert_eq!(events.matches("\"type\":\"audit\"").count(), 4);
    assert!(r.tasks[0]["changed"]
        .as_array()
        .unwrap()
        .contains(&json!("out/fix.txt")));
}

#[tokio::test]
async fn provider_attempts_include_retries_and_block_permanent_failure_loops() {
    let _g = LOCK.lock().await;
    for (status, attempts) in [(503, 2), (401, 1)] {
        let repo = fixture_repo();
        let plan = good_plan(&head(&repo));
        let port = common::serve_http(move |_, msgs| {
            if msgs[0]["content"]
                .as_str()
                .unwrap_or("")
                .contains("control plane")
            {
                (200, sse_tool_calls(submit(plan.clone())))
            } else {
                (status, "{}".into())
            }
        });
        let mut c = cfg(port, &repo);
        c.options.persistent = Some(mission::Budget::new(60, 3).unwrap());
        let r = mission::run(c).await.unwrap();
        assert_eq!(r.worker_usage.requests, attempts);
        assert_eq!(r.control_usage.requests, 1);
        assert_eq!(r.repairs, 0);
        assert!(r.accepted_sha.is_none());
    }
}

#[tokio::test]
async fn persistent_preserves_active_tool_history_and_requires_submission_after_prose() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let plan = good_plan(&head(&repo));
    let port = common::serve(move |_, msgs| {
        let text = msgs
            .iter()
            .map(|m| m["content"].as_str().unwrap_or(""))
            .collect::<Vec<_>>()
            .join(" ");
        if text.contains("control plane") {
            if !text.contains("Mission is still open") {
                return sse_text("I'm done. Everything passed.");
            }
            if text.contains("ROLE: auditor") {
                return sse_tool_calls(submit(
                    json!({"verdict":"PASS","findings":[],"required_fixes":[]}),
                ));
            }
            return sse_tool_calls(submit(plan.clone()));
        }
        if msgs.last().unwrap()["role"] == "tool" {
            return sse_text("done");
        }
        sse_tool_calls(worker_writes("out/ok.txt", "ok"))
    });
    let mut c = cfg(port, &repo);
    c.worker_max_turns = 1;
    c.options.persistent = Some(mission::Budget::new(60, 8).unwrap());
    let r = mission::run(c).await.unwrap();
    assert_eq!(r.outcome, "accepted");
    assert_eq!(r.worker_usage.requests, 2);
    assert_eq!(r.repairs, 0);
    assert_eq!(r.control_usage.requests, 6);
    assert!(std::fs::read_to_string(r.run_dir.join("w-W1.jsonl"))
        .unwrap()
        .contains("mission_continue"));
}

#[tokio::test]
async fn interruption_during_wave_keeps_each_validated_worker() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let mut plan = good_plan(&head(&repo));
    plan["tasks"].as_array_mut().unwrap().push(json!({
        "id":"W2", "objective":"create second","owned_paths":["second"],"acceptance":["test -f second"]
    }));
    let mut script = simple_script(plan);
    script.worker_routes = vec![("TASK W2", worker_writes("second", "ok"))];
    let port = mock(script);
    let mut first = cfg(port, &repo);
    first.options.persistent = Some(mission::Budget::new(60, 3).unwrap());
    let r = mission::run(first).await.unwrap();
    assert!(r.outcome.contains("budget exhausted"));
    assert_eq!(
        mission::persistence::status(&r.run_dir, &repo)
            .await
            .unwrap()["completed"],
        json!(["W1"])
    );
    let mut next = cfg(port, &repo);
    next.options.persistent = Some(mission::Budget::new(60, 4).unwrap());
    next.options.resume = Some(r.run_dir);
    let r = mission::run(next).await.unwrap();
    assert_eq!(r.outcome, "accepted");
    assert_eq!(r.worker_usage.requests, 2);
    assert_eq!(r.tasks[0]["status"], "restored");
}

#[tokio::test]
async fn trusted_checks_run_on_a_disposable_copy_and_preserve_candidate_tree() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let mut plan = good_plan(&head(&repo));
    plan["tasks"][0]["owned_paths"] = json!(["README.md"]);
    plan["tasks"][0]["acceptance"] = json!(["grep -q new README.md"]);
    plan["integration_checks"] = json!([]);
    let mut script = simple_script(plan);
    script.worker_first = worker_writes("README.md", "new");
    let mut c = cfg(mock(script), &repo);
    c.options.acceptance = vec!["grep -q fixture README.md".into()];
    c.options.trusted_paths = vec!["README.md".into()];
    c.keep_worktrees = true;
    let r = mission::run(c).await.unwrap();
    assert_eq!(r.outcome, "accepted");
    assert_eq!(r.operator_checks[0]["ok"], true);
    assert_eq!(
        std::fs::read_to_string(r.run_dir.join("worktrees/integration/README.md")).unwrap(),
        "new"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
        "# fixture\n"
    );
    assert!(mission::plan::validate_trusted(&["../other".into()]).is_err());
}

#[tokio::test]
async fn restored_dependent_preserves_upstream_repairs() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let original = head(&repo);
    std::fs::write(repo.join("child"), "child").unwrap();
    git(&repo, &["add", "child"]);
    git(&repo, &["commit", "-qm", "child"]);
    let finished = head(&repo);
    git(&repo, &["checkout", "-qb", "new-base", &original]);
    std::fs::write(repo.join("fixed"), "parent").unwrap();
    git(&repo, &["add", "fixed"]);
    git(&repo, &["commit", "-qm", "repair"]);
    let tip = head(&repo);
    let wt = repo.with_extension("restored");
    mission::worktree::add(&repo, &wt, "restored", &tip)
        .await
        .unwrap();
    mission::worktree::restore_tree(&wt, &original, &finished, &tip)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(wt.join("fixed")).unwrap(), "parent");
    assert_eq!(
        mission::worktree::changed_files(&wt, &tip).await.unwrap(),
        ["child"]
    );
    mission::worktree::remove(&repo, &wt).await;
}

#[cfg(unix)]
#[tokio::test]
async fn recent_runs_are_scoped_to_workspace_and_skip_links_and_live_recovery_sources() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let other = fixture_repo();
    let root = repo.with_extension("list");
    let id = "session-test/desktop-recovered";
    let mut c = cfg(mock(simple_script(good_plan(&head(&repo)))), &repo);
    c.run_dir = root.join(id);
    c.options.persistent = Some(mission::Budget::new(60, 1).unwrap());
    c.objective = "USER MISSION OBJECTIVE:\nA real objective\n\nPrivate discussion".into();
    let report = mission::run(c).await.unwrap();
    assert!(report.accepted_sha.is_none());
    std::os::unix::fs::symlink(root.join(id), root.join("m-fake")).unwrap();
    assert!(mission::persistence::resolve(&root, "m-fake").is_err());
    assert!(mission::persistence::recent(&root, &other)
        .await
        .unwrap()
        .runs
        .is_empty());
    let list = mission::persistence::recent(&root, &repo).await.unwrap();
    assert_eq!(list.runs.len(), 1);
    assert_eq!(list.runs[0].id, id);
    assert_eq!(list.runs[0].title, "A real objective");
    assert_eq!(list.runs[0].status["resumable"], true);
    let mut next = cfg(1, &repo);
    next.options.persistent = Some(mission::Budget::new(60, 1).unwrap());
    next.options.resume = Some(root.join(id));
    let dir = next.run_dir.clone();
    let mut resumed = std::pin::pin!(mission::run(next));
    // Poll until startup is confirmed while the source reservation is live.
    tokio::select! {
        biased;
        result=&mut resumed => panic!("unexpected early return {:?}",result.err()),
        _ = async {
            while !dir.join("mission-checkpoint.json").is_file() { tokio::task::yield_now().await; }
        } => {}
    }
    let old = mission::persistence::status(&root.join(id), &repo)
        .await
        .unwrap();
    assert_eq!(old["resuming"], true);
    assert_eq!(old["active"], false);
    assert_eq!(old["resumable"], false);
    mission::persistence::request_stop(&dir).unwrap();
    assert!(resumed.await.unwrap().accepted_sha.is_none());
}

#[tokio::test]
async fn persistent_stops_identical_read_loops_even_across_turn_slices() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let port = common::serve(|_, msgs| {
        let calls = msgs.iter().filter(|m| m["role"] == "tool").count();
        sse_tool_calls(json!([tc(
            &format!("read-{calls}"),
            "read_file",
            r#"{"path":"README.md"}"#
        )]))
    });
    let mut c = cfg(port, &repo);
    c.control_max_turns = 1;
    c.options.persistent = Some(mission::Budget::new(60, 500).unwrap());
    let r = mission::run(c).await.unwrap();
    assert!(
        r.outcome.contains("five identical tool batches"),
        "{}",
        r.outcome
    );
    assert_eq!(r.control_usage.requests, 5);
    assert!(r.accepted_sha.is_none());
    let records = std::fs::read_to_string(r.run_dir.join("orchestrator.jsonl")).unwrap();
    assert!(records.contains("Change approach"));
    assert!(records.contains("mission_stalled"));
}

#[tokio::test]
async fn rejected_tree_cannot_pass_after_only_a_model_changes_its_vote() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let mut script = simple_script(good_plan(&head(&repo)));
    script.audit_verdicts = vec!["FAIL".into(), "PASS".into()];
    script.worker_repair = script.worker_first.clone();
    let mut c = cfg(mock(script), &repo);
    c.options.persistent = Some(mission::Budget::new(60, 30).unwrap());
    let r = mission::run(c).await.unwrap();
    assert!(r.outcome.contains("no progress"), "{}", r.outcome);
    assert_eq!(r.repairs, 2);
    assert_eq!(r.control_usage.requests, 2);
    assert!(r.accepted_sha.is_none());

    let mut same = cfg(mock(simple_script(good_plan(&head(&repo)))), &repo);
    same.options.persistent = Some(mission::Budget::new(60, 30).unwrap());
    same.options.resume = Some(r.run_dir);
    let next = mission::run(same).await.unwrap();
    assert!(
        next.accepted_sha.is_none(),
        "resume cannot erase a rejection"
    );
    assert_eq!(next.control_usage.requests, 0);

    let mut fixed = simple_script(good_plan(&head(&repo)));
    fixed.worker_repair = worker_writes("out/fix.txt", "fixed");
    let mut changed = cfg(mock(fixed), &repo);
    changed.options.persistent = Some(mission::Budget::new(60, 30).unwrap());
    changed.options.resume = Some(next.run_dir);
    let updated = mission::run(changed).await.unwrap();
    assert!(updated.accepted_sha.is_some(), "{}", updated.outcome);
    assert_eq!(updated.control_usage.requests, 2);
}

#[tokio::test]
async fn worker_history_and_scratch_branch_collisions_cannot_bypass_ownership() {
    let _g = LOCK.lock().await;
    let repo = fixture_repo();
    let base = head(&repo);
    let scratch = repo.with_extension("worker");
    git(&repo, &["branch", "already-in-use"]);
    assert!(
        mission::worktree::add(&repo, &scratch, "already-in-use", &base)
            .await
            .is_err()
    );
    assert_eq!(
        mission::worktree::git_rev(&repo, "already-in-use")
            .await
            .unwrap(),
        base
    );
    mission::worktree::add(&repo, &scratch, "scratch", &base)
        .await
        .unwrap();
    let owned = ["out/**".to_string()];
    std::fs::create_dir_all(scratch.join("out")).unwrap();
    std::fs::write(scratch.join("out/ok.txt"), "ok").unwrap();
    mission::worktree::commit_all(&scratch, "in scope")
        .await
        .unwrap();
    mission::worktree::verify_worker_history(&scratch, &base, &owned)
        .await
        .unwrap();
    std::fs::write(scratch.join("unexpected"), "hidden").unwrap();
    mission::worktree::commit_all(&scratch, "outside")
        .await
        .unwrap();
    std::fs::remove_file(scratch.join("unexpected")).unwrap();
    mission::worktree::commit_all(&scratch, "restore")
        .await
        .unwrap();
    assert_eq!(
        mission::worktree::changed_files(&scratch, &base)
            .await
            .unwrap(),
        ["out/ok.txt"]
    );
    assert!(
        mission::worktree::verify_worker_history(&scratch, &base, &owned)
            .await
            .is_err()
    );
    assert!(
        mission::worktree::verify_trusted(&repo, &base, &["out/ok.txt".into()])
            .await
            .is_err()
    );
    assert!(repo_clean(&repo));
}
