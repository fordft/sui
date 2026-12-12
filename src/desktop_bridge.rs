//! Private JSON-lines transport for the Desktop shell. The Rust agent remains
//! the sole owner of tools, permissions, journals and session recovery.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, Notify};

use crate::events::{GateChoice, PermissionScope, UiEvent};

const MAX_COMMAND: usize = 12 * 1024 * 1024;
const MAX_MESSAGE: usize = 64 * 1024;

#[derive(Deserialize)]
struct Setup {
    name: String,
    kind: String,
    base_url: String,
    model: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    keep_key: bool,
    #[serde(default)]
    create_only: bool,
}

/// Configuration uses the existing owner-only global profile store. The key
/// travels only over local stdio or the user's SSH channel, never argv/logs.
pub fn setup() -> Result<()> {
    let mut line = String::new();
    std::io::Read::take(std::io::stdin().lock(), 16 * 1024 + 1).read_line(&mut line)?;
    if line.len() > 16 * 1024 {
        bail!("profile request exceeds 16 KiB");
    }
    let input: Setup =
        serde_json::from_str(&line).map_err(|_| anyhow::anyhow!("invalid profile request"))?;
    if input.name.is_empty()
        || input.name.len() > 64
        || !input
            .name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        bail!("profile name must use letters, digits, hyphens or underscores");
    }
    if !matches!(
        input.kind.as_str(),
        "chat-completions" | "openai-responses" | "ollama"
    ) {
        bail!("unsupported desktop model kind");
    }
    crate::config::validate_setup_url(&input.base_url).context("invalid base URL")?;
    if input.model.trim().is_empty() || input.model.len() > 200 || input.api_key.len() > 8192 {
        bail!("invalid model or API key length");
    }
    use crate::config::ProfileKey;
    let supplied = (!input.api_key.is_empty()).then_some(input.api_key.as_str());
    let key = match (input.create_only, input.keep_key, supplied) {
        (true, false, supplied) => ProfileKey::Create(supplied),
        (false, true, None) => ProfileKey::KeepForServer,
        (false, false, Some(value)) => ProfileKey::Inline(value),
        (false, false, None) => ProfileKey::Clear,
        _ => bail!("choose either the saved key or a replacement"),
    };
    crate::config::write_profile(
        &crate::config::global_path()?,
        &input.name,
        &input.base_url,
        &input.model,
        None,
        key,
        Some(&input.kind),
    )?;
    send_line(&json!({"type":"profile_saved","name":input.name}))
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Command {
    Send {
        run: u64,
        text: String,
        #[serde(default)]
        images: Vec<crate::desktop_images::Image>,
        #[serde(default)]
        mode: ConversationMode,
    },
    RunMission {
        run: u64,
        text: String,
        #[serde(default)]
        images: Vec<crate::desktop_images::Image>,
        worker_profile: Option<String>,
        auditor_profile: Option<String>,
        #[serde(default = "one_worker")]
        max_workers: usize,
        #[serde(default)]
        background: bool,
        persistent_minutes: Option<u64>,
        max_requests: Option<usize>,
        #[serde(default)]
        acceptance: Vec<String>,
        resume: Option<String>,
    },
    MissionInfo,
    MissionStatus {
        directory: String,
    },
    StopMission {
        directory: String,
    },
    SetMcpPaused {
        server: String,
        paused: bool,
    },
    ReviewMission {
        request: u64,
        directory: String,
        file: Option<String>,
        agent: Option<String>,
        #[serde(default)]
        worktree: Option<String>,
    },
    Approve {
        id: u64,
        choice: String,
    },
    Stop,
    ListSessions,
    ListProfiles,
    SetApproval {
        mode: ApprovalMode,
    },
}

fn one_worker() -> usize {
    1
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum ConversationMode {
    #[default]
    Solo,
    Mission,
}

// Only a Mission recorded by this conversation may be reopened. The
// checkpoint reader separately validates owner, permissions and workspace.
fn checkpoint_dir(directory: &str) -> Result<std::path::PathBuf> {
    let root = crate::session::runs_root();
    let relative = Path::new(directory)
        .strip_prefix(&root)?
        .to_str()
        .context("invalid run ID")?;
    crate::mission::persistence::resolve(&root, relative)
}

fn annotate_checkpoint(result: &mut Value, workspace: &Path, head: Option<&str>) {
    let Some(path) = result["run_dir"].as_str() else {
        return;
    };
    if let Ok(status) = checkpoint_dir(path)
        .and_then(|dir| crate::mission::persistence::status_at(&dir, workspace, head))
    {
        if matches!(
            result["outcome"].as_str(),
            Some("interrupted" | "background")
        ) && !status["result"].is_null()
        {
            for key in ["outcome", "branch", "accepted_sha"] {
                result[key] = status["result"][key].clone();
            }
        }
        if result["outcome"] == "background" && status["active"] != true {
            result["outcome"] = json!("interrupted");
        }
        result["checkpoint"] = status;
    }
}

async fn mission_info(workspace: &Path) -> Value {
    let issue = crate::mission::worktree::preflight(workspace)
        .await
        .err()
        .map(|error| error.to_string());
    let profiles = crate::config::profiles(None)
        .unwrap_or_default()
        .into_iter()
        .take(200)
        .map(|(name, p)| json!({"name":name,"model":p.model}))
        .collect::<Vec<_>>();
    json!({"ready":issue.is_none(),"issue":issue,"profiles":profiles})
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum ApprovalMode {
    Ask,
    AutoEdits,
    Yolo,
}

impl ApprovalMode {
    fn label(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AutoEdits => "auto-edits",
            Self::Yolo => "yolo",
        }
    }
}
type PermissionReply = (u64, PermissionScope, mpsc::UnboundedSender<GateChoice>);
fn project_event(event: UiEvent) -> (Value, Option<PermissionReply>) {
    match event {
        UiEvent::ReqStart { run, agent, req } => (
            json!({"type":"request_start","run":run,"agent":agent,"req":req}),
            None,
        ),
        UiEvent::Delta {
            run,
            agent,
            req,
            text,
        } => (
            json!({"type":"delta","run":run,"agent":agent,"req":req,"text":text}),
            None,
        ),
        UiEvent::Reason {
            run,
            agent,
            req,
            text,
        } => (
            json!({"type":"reason","run":run,"agent":agent,"req":req,"text":text}),
            None,
        ),
        UiEvent::ReqDone {
            run,
            agent,
            req,
            ms,
            ok,
            reasoning,
        } => (
            json!({"type":"request_done","run":run,"agent":agent,"req":req,"ms":ms,"ok":ok,"reasoning":reasoning}),
            None,
        ),
        UiEvent::ToolStart {
            run,
            agent,
            req,
            call,
            name,
            summary,
        } => (
            json!({"type":"tool_start","run":run,"agent":agent,"req":req,"call":call,"name":name,"summary":summary}),
            None,
        ),
        UiEvent::ToolOut {
            run,
            agent,
            call,
            err,
            text,
        } => (
            json!({"type":"tool_out","run":run,"agent":agent,"call":call,"err":err,"text":text}),
            None,
        ),
        UiEvent::ToolDone {
            run,
            agent,
            call,
            name,
            summary,
            ms,
            status,
            exit,
            result,
            truncated,
            dropped,
        } => (
            json!({"type":"tool_done","run":run,"agent":agent,"call":call,"name":name,"summary":summary,"ms":ms,"status":status.label(),"exit":exit,"result":result,"truncated":truncated,"dropped":dropped}),
            None,
        ),
        UiEvent::Usage {
            run,
            agent,
            model,
            input,
            cached,
            written,
            output,
            complete,
            ..
        } => (
            json!({"type":"usage","run":run,"agent":agent,"model":model,"input":input,"cached":cached,"written":written,"output":output,"complete":complete}),
            None,
        ),
        UiEvent::Permission {
            run,
            id,
            agent,
            summary,
            scope,
            reply,
        } => (
            json!({"type":"permission","run":run,"id":id,"agent":agent,"allow_session":scope == PermissionScope::Local,"allow_yolo":scope != PermissionScope::Independent,"summary":crate::provider::truncate(&summary, 64 * 1024)}),
            Some((id, scope, reply)),
        ),
        UiEvent::Phase { run, agent, text } => (
            json!({"type":"phase","run":run,"agent":agent,"text":text}),
            None,
        ),
        UiEvent::RunDone {
            run,
            outcome,
            accepted_sha,
        } => (
            json!({"type":"run_done","run":run,"outcome":outcome,"accepted_sha":accepted_sha}),
            None,
        ),
        UiEvent::Error { run, agent, msg } => (
            json!({"type":"error","run":run,"agent":agent,"message":msg}),
            None,
        ),
        UiEvent::MissionResult {
            run,
            outcome,
            branch,
            accepted_sha,
            run_dir,
        } => (
            json!({"type":"mission_result","run":run,"outcome":outcome,"branch":branch,"accepted_sha":accepted_sha,"run_dir":run_dir}),
            None,
        ),
        UiEvent::MissionCheck {
            run,
            kind,
            command,
            ok,
            elapsed_ms,
        } => (
            json!({"type":"mission_check","run":run,"kind":kind,"command":command,"ok":ok,"elapsed_ms":elapsed_ms}),
            None,
        ),
        UiEvent::MissionProgress {
            run,
            seconds,
            used,
            limit,
            repairs,
            completed,
            total,
        } => (
            json!({"type":"mission_progress","run":run,"seconds":seconds,"used":used,"limit":limit,"repairs":repairs,"completed":completed,"total":total}),
            None,
        ),
        UiEvent::MissionState(state) => (json!({"type":"mission_state","state":state}), None),
        UiEvent::TaskRows(rows) => (json!({"type":"task_rows","rows":rows}), None),
        UiEvent::ChangeSet { files, sha, base } => (
            json!({"type":"change_set","files":files,"sha":sha,"base":base}),
            None,
        ),
        UiEvent::AuditResult(result) => (json!({"type":"audit_result","result":result}), None),
    }
}

fn send_line(value: &Value) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

fn send_projected(value: &Value) -> Result<()> {
    let Some(content) = value.get("text").and_then(Value::as_str) else {
        return send_line(value);
    };
    if content.len() <= 16 * 1024 {
        return send_line(value);
    }
    let mut start = 0;
    while start < content.len() {
        let mut end = (start + 16 * 1024).min(content.len());
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        let mut part = value.clone();
        part["text"] = Value::String(content[start..end].to_string());
        send_line(&part)?;
        start = end;
    }
    Ok(())
}

/// One bridge process owns one native Solo session. It may handle many turns.
pub async fn run(
    workspace: &Path,
    profile: &str,
    resume: Option<&str>,
    continue_from: Option<&str>,
    reasoning_effort: Option<crate::reasoning::Effort>,
    model_override: Option<&str>,
) -> Result<()> {
    let workspace = workspace
        .canonicalize()
        .context("workspace does not exist")?;
    if !workspace.is_dir() {
        bail!("workspace is not a directory");
    }
    let mut prof = crate::config::resolve_profile(profile, None)?;
    let chatgpt = prof.transport == crate::config::Transport::Chatgpt;
    if chatgpt && !crate::chatgpt::connected(profile) {
        bail!("connect this ChatGPT account and enable plan usage in provider setup");
    }
    let resume_id = if resume == Some("latest") {
        crate::session::recent(&crate::session::runs_root(), &workspace, None)?
            .into_iter()
            .find(|s| s.profile.as_deref() == Some(profile))
            .map(|s| s.id)
    } else {
        resume.map(String::from)
    };
    let saved = resume_id
        .as_deref()
        .map(|id| {
            crate::session::SavedSession::load_desktop(&crate::session::runs_root(), id, &workspace)
        })
        .transpose()?;
    let source = continue_from
        .map(|id| {
            crate::session::SavedSession::load_desktop(&crate::session::runs_root(), id, &workspace)
        })
        .transpose()?;
    let continuation = source
        .as_ref()
        .map(crate::continuation::Continuation::from_session)
        .transpose()?;
    let catalog = if chatgpt {
        Some(crate::chatgpt::catalog(profile, false).await?)
    } else {
        None
    };
    let selected_model = model_override.or_else(|| {
        saved
            .as_ref()
            .filter(|_| chatgpt)
            .map(|s| s.header.model.as_str())
    });
    if let Some(selected) = selected_model {
        if selected != prof.model {
            prof.reasoning_effort = None;
        }
        if !chatgpt && selected != prof.model {
            bail!("this provider uses the model configured in its profile");
        }
        prof.model = selected.into();
    }
    let catalog_model = if let Some(catalog) = &catalog {
        let chosen = catalog
            .items
            .iter()
            .find(|m| m.id == prof.model)
            .or_else(|| {
                if selected_model.is_none() {
                    catalog.items.first()
                } else {
                    None
                }
            })
            .context(
                "choose a model available to this ChatGPT account; refresh models in the composer",
            )?;
        if chosen.id != prof.model {
            prof.reasoning_effort = None;
        }
        prof.model = chosen.id.clone();
        Some(chosen)
    } else {
        None
    };
    let model = prof.model.clone();
    if model.trim().is_empty() {
        bail!("choose a model in provider setup before connecting");
    }
    if let Some(saved) = &saved {
        if let Some(enabled) = saved.header.image_input {
            prof.image_input = enabled;
        }
    } else if crate::config::profiles(None)?
        .get(profile)
        .and_then(|p| p.image_input)
        .is_none()
    {
        if let Some(modalities) = catalog_model.and_then(|m| m.input_modalities.as_ref()) {
            prof.image_input = modalities.iter().any(|m| m == "image");
        }
    }
    let model_name = catalog_model.map(|m| m.name.as_str()).unwrap_or(&model);
    let reasoning_choices = catalog_model
        .map(|m| m.reasoning_choices(&prof))
        .unwrap_or_else(|| crate::reasoning::choices(&prof));
    let reasoning_levels = catalog_model.and_then(|m| m.reasoning_levels.as_ref());
    let default_reasoning = catalog_model
        .and_then(|m| m.default_reasoning.as_ref())
        .and_then(|effort| serde_json::from_value::<crate::reasoning::Effort>(json!(effort)).ok())
        .filter(|e| reasoning_choices.contains(e));
    let requested = reasoning_effort.or(match &saved {
        Some(saved) => saved.header.reasoning_effort,
        None => prof.reasoning_effort,
    });
    if let Some(effort) = requested {
        if !reasoning_choices.contains(&effort) {
            bail!("choose a reasoning level supported by this model and transport");
        }
    }
    // Honor the account catalog's model-specific default, when it publishes one.
    prof.reasoning_effort = if saved.is_some() && reasoning_effort.is_none() {
        requested
    } else {
        match requested {
            None | Some(crate::reasoning::Effort::Default) => default_reasoning.or(requested),
            Some(effort) => Some(effort),
        }
    };
    let reasoning_effort = prof.reasoning_effort.unwrap_or(
        if prof.transport == crate::config::Transport::CodexOauth {
            crate::reasoning::Effort::High
        } else {
            crate::reasoning::Effort::Default
        },
    );
    let conversation = saved.as_ref().or(source.as_ref());
    let all = conversation
        .map(|s| crate::continuation::entries(&s.events))
        .unwrap_or_default();
    let history_truncated =
        all.len() > 30 || all.iter().any(|entry| entry.content.chars().count() > 4000);
    let history: Vec<Value> = all.into_iter().rev().take(30).map(|entry| {
        let body = if entry.role == "runtime" {
            let text = entry.content.trim_start_matches("<runtime_observation>\n");
            let text = text.split("\nRun records:").next().unwrap_or(text);
            text.split("\nThis is runtime activity").next().unwrap_or(text)
        } else { entry.content.as_str() };
        let preview: String = body.chars().take(4000).collect();
        json!({"role":entry.role,"content":if preview.len() < body.len() { format!("{preview}\n… [preview truncated]") } else { preview }})
    }).collect::<Vec<_>>().into_iter().rev().collect();
    if let Some(saved) = &saved {
        if saved
            .header
            .profile
            .as_deref()
            .is_some_and(|name| name != profile)
            || saved.header.signature
                != crate::session::Signature::current(
                    &crate::provider::Provider::from_profile(&prof),
                    &workspace,
                )
        {
            bail!("recorded profile, model, tools or project guidance changed");
        }
    }
    let dir = crate::session::new_run_dir()?;
    if let Some(saved) = &saved {
        saved.fork(&dir, "solo")?;
    }
    let image_input = prof.image_input;
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let cancel = Arc::new(Notify::new());
    let stopped = Arc::new(AtomicBool::new(false));
    let session_allow = Arc::new(AtomicBool::new(false));
    let selected_profile = prof.clone();
    let web = Some(crate::web::WebService::new(crate::web::load_cfg(None)));
    let mut solo = crate::tui::start_solo_with_continuation(
        prof,
        workspace.clone(),
        dir.clone(),
        event_tx.clone(),
        cancel.clone(),
        stopped.clone(),
        session_allow.clone(),
        web.clone(),
        saved.as_ref(),
        continuation.as_ref(),
    )?;
    let recovered = saved
        .as_ref()
        .or(source.as_ref())
        .is_some_and(|s| s.recovered);
    let conversation = saved.as_ref().or(source.as_ref());
    let conversation_mode = conversation
        .map(|s| crate::continuation::mode(&s.events))
        .unwrap_or("solo")
        .to_string();
    let mut last_mission_task = conversation
        .map(|s| crate::continuation::last_mission_task(&s.events))
        .unwrap_or("")
        .to_string();
    let handoff_info = continuation
        .as_ref()
        .map(|c| serde_json::to_value(c).expect("serializable continuation"))
        .or_else(|| {
            saved
                .as_ref()
                .and_then(|s| {
                    s.events
                        .iter()
                        .rev()
                        .find(|e| e["type"] == "conversation_handoff")
                })
                .map(|e| e["data"]["handoff"].clone())
        });
    let mut mission_results = saved
        .as_ref()
        .or(source.as_ref())
        .map(|s| crate::continuation::mission_results(&s.events))
        .unwrap_or_default();
    let mut background = std::collections::HashSet::new();
    if !mission_results.is_empty() {
        let head = crate::mission::worktree::head(&workspace).await.ok();
        for result in &mut mission_results {
            let pending = result["outcome"] == "background" || result["outcome"] == "interrupted";
            annotate_checkpoint(result, &workspace, head.as_deref());
            if pending {
                if let Some(directory) = result["run_dir"].as_str() {
                    if result["checkpoint"]["active"] == true {
                        background.insert(directory.to_owned());
                    } else if result["checkpoint"]["result"].is_object() {
                        solo.background_result(directory, &result["checkpoint"]["result"])?;
                    }
                }
            }
        }
    }
    let mut review_directories: std::collections::HashSet<String> = mission_results
        .iter()
        .filter_map(|r| r["run_dir"].as_str().map(String::from))
        .collect();
    drop(saved);
    drop(source);
    let mission = mission_info(&workspace).await;
    let mcp = solo.mcp.inventory();
    let (command_tx, mut command_rx) = mpsc::channel::<Result<Command, String>>(4);
    std::thread::spawn(move || {
        use std::io::Read;
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        loop {
            let mut line = Vec::new();
            let command = match reader
                .by_ref()
                .take(MAX_COMMAND as u64 + 1)
                .read_until(b'\n', &mut line)
            {
                Ok(0) => break,
                Ok(_) if line.len() <= MAX_COMMAND => {
                    serde_json::from_slice(&line).map_err(|_| "invalid desktop command".to_string())
                }
                Ok(_) => {
                    let _ = command_tx.blocking_send(Err("command exceeds 12 MiB".into()));
                    break;
                }
                Err(_) => {
                    let _ = command_tx.blocking_send(Err("desktop input closed".into()));
                    break;
                }
            };
            if command_tx.blocking_send(command).is_err() {
                break;
            }
        }
    });
    send_line(
        &json!({"type":"hello","conversation_id":solo.conversation_id,"version":env!("CARGO_PKG_VERSION"),"workspace":workspace,"profile":profile,"model":model,"model_name":model_name,"reasoning_levels":reasoning_levels,"catalog_warning":catalog.as_ref().and_then(|c| c.warning.as_ref()),"reasoning_effort":reasoning_effort,"reasoning_choices":reasoning_choices,"recovered":recovered,"conversation_mode":conversation_mode,"last_mission_task":last_mission_task,"mission":mission,"mcp":mcp,"mission_results":mission_results,"approval":"ask","image_input":image_input,"kind":if chatgpt { "chatgpt" } else { "" },"run_id":dir.file_name().unwrap_or_default().to_string_lossy(),"history":history,"history_truncated":history_truncated,"continuation":handoff_info}),
    )?;
    let mut pending: std::collections::HashMap<
        u64,
        (PermissionScope, mpsc::UnboundedSender<GateChoice>),
    > = std::collections::HashMap::new();
    let mut active = None;
    let mut next_permission = 0u64;
    let mut input_open = true;
    let yolo = Arc::new(AtomicBool::new(false));
    let mut approval = ApprovalMode::Ask;
    loop {
        tokio::select! {
            command = command_rx.recv(), if input_open => match command {
                Some(Ok(Command::Send { run, text, images, mode })) => {
                    if (text.trim().is_empty() && images.is_empty()) || text.len() > MAX_MESSAGE || run == 0 {
                        send_line(&json!({"type":"send_error","run":run,"message":"provide text or images, at most 65536 text bytes, and a positive run number"}))?;
                    } else if active.is_some() {
                        send_line(&json!({"type":"error","message":"a turn is already running"}))?;
                    } else {
                        let images = match crate::desktop_images::parts(images, image_input) {
                            Ok(images) => images,
                            Err(error) => { send_line(&json!({"type":"send_error","run":run,"message":error.to_string()}))?; continue; },
                        };
                        pending.clear();
                        stopped.store(false, Ordering::SeqCst);
                        active = Some(run);
                        let sent = if mode == ConversationMode::Mission {
                            last_mission_task = text.clone();
                            solo.send_mission_chat(run, text, web.clone(), images, Some(yolo.clone()))
                        } else { solo.send_desktop(run, text, images, yolo.clone()) };
                        if !sent { bail!("agent session closed"); }
                    }
                }
                Some(Ok(Command::SetMcpPaused {server,paused})) => {
                    let error=if active.is_some(){ Some("Finish or stop the current run first".to_string()) }
                        else {solo.pause_mcp(&server,paused).err().map(|err|err.to_string())};
                    send_line(&json!({"type":"mcp_settings","mcp":solo.mcp.inventory(),"error":error}))?;
                }
                Some(Ok(Command::MissionInfo)) => send_line(&json!({"type":"mission_info","mission":mission_info(&workspace).await}))?,
                Some(Ok(cmd @ (Command::MissionStatus { .. } | Command::StopMission { .. }))) => {
                    let stop = matches!(cmd, Command::StopMission { .. });
                    let directory = match cmd {
                        Command::MissionStatus { directory } | Command::StopMission { directory } => directory,
                        _ => unreachable!(),
                    };
                    let result = async {
                        if !review_directories.contains(&directory) { bail!("Choose a Mission from this conversation"); }
                        let dir = checkpoint_dir(&directory)?;
                        let mut status = crate::mission::persistence::status(&dir, &workspace).await?;
                        if stop && status["active"] == true {
                            crate::mission::persistence::request_stop(&dir)?;
                            status["stop_requested"] = json!(true);
                        }
                        if status["active"] == false && status["result"].is_object() && background.remove(&directory) {
                            solo.background_result(&directory, &status["result"])?;
                        }
                        Ok::<_,anyhow::Error>(status)
                    }.await;
                    let response = match result {
                        Ok(status) => json!({"type":"mission_status","run_dir":directory,"checkpoint":status}),
                        Err(error) => json!({"type":"mission_status","run_dir":directory,"error":error.to_string()}),
                    };
                    send_line(&response)?;
                }
                Some(Ok(Command::ReviewMission { request, directory, file, agent, worktree })) => {
                    let result = async {
                        if active.is_some() { bail!("Wait for the current turn before opening recorded Mission results"); }
                        if !review_directories.contains(&directory) { bail!("Choose a Mission result from this conversation"); }
                        let directory = Path::new(&directory).canonicalize()?;
                        if !directory.starts_with(crate::session::runs_root().canonicalize()?) { bail!("Mission records are outside the runs directory"); }
                        crate::mission::review::load_selection(&workspace, &directory, file.as_deref(), agent.as_deref(), worktree.as_deref()).await
                    }.await;
                    let response = match result {
                        Ok(data) => json!({"type":"mission_review","request":request,"data":data}),
                        Err(error) => json!({"type":"mission_review","request":request,"error":error.to_string()}),
                    };
                    if serde_json::to_vec(&response)?.len() > 768 * 1024 {
                        send_line(&json!({"type":"mission_review","request":request,"error":"Review exceeds the display limit; inspect the run journal or branch directly"}))?;
                    } else { send_line(&response)?; }
                }
                Some(Ok(Command::RunMission { run, text, images, worker_profile, auditor_profile, max_workers, background, persistent_minutes, max_requests, acceptance, resume })) => {
                    let objective = if resume.is_some() {
                        String::from("Resume the recorded Mission")
                    } else if text.trim().is_empty() { last_mission_task.clone() } else { text.clone() };
                    let preparation = async {
                        if active.is_some() { bail!("a turn is already running"); }
                        if run == 0 || objective.trim().is_empty() || objective.len() > MAX_MESSAGE { bail!("provide a mission objective of at most 65536 bytes"); }
                        if !images.is_empty() { bail!("Send images to the coordinator before running the mission"); }
                        if !(1..=crate::mission::MAX_WORKERS).contains(&max_workers) { bail!("choose 1–4 workers"); }
                        let base = crate::mission::worktree::preflight(&workspace).await?;
                        crate::mission::plan::validate_commands(&acceptance)?;
                        let persistent = match persistent_minutes {
                            Some(minutes) => Some(crate::mission::Budget::new(minutes.saturating_mul(60), max_requests.unwrap_or(crate::mission::persistence::DEFAULT_REQUESTS))?),
                            None if background || max_requests.is_some() || resume.is_some() => bail!("Choose a persistent time budget"),
                            None => None,
                        };
                        let prior = if let Some(path) = resume.as_deref() {
                            if !text.trim().is_empty() || !acceptance.is_empty() { bail!("Resume uses the original objective and checks"); }
                            if !review_directories.contains(path) { bail!("Choose a Mission from this conversation"); }
                            let dir = checkpoint_dir(path)?;
                            let status = crate::mission::persistence::status_at(&dir, &workspace, Some(&base))?;
                            if status["resumable"] != true || status["base"] != base { bail!("Checkpoint is active, accepted, or the project's HEAD has changed"); }
                            Some(dir)
                        } else { None };
                        let options = crate::mission::Options { persistent, background, expected_base: Some(base), acceptance, resume:prior, ..Default::default() };
                        let resolve = |name: Option<String>| -> Result<crate::config::Profile> {
                            match name.filter(|n| !n.is_empty()) {
                                Some(name) if name != profile => crate::config::resolve_profile(&name, None),
                                _ => Ok(selected_profile.clone()),
                            }
                        };
                        Ok((resolve(worker_profile)?, resolve(auditor_profile)?, options))
                    }.await;
                    match preparation {
                        Err(error) => send_line(&json!({"type":"send_error","run":run,"message":error.to_string()}))?,
                        Ok((worker, auditor, options)) => {
                            stopped.store(false, Ordering::SeqCst);
                            pending.clear(); active = Some(run);
                            if resume.is_none() { last_mission_task = objective.clone(); }
                            let al = crate::config::agent_limits(&workspace);
                            let session = format!("desktop-{:032x}",rand::random::<u128>());
                            let cfg = crate::mission::MissionCfg {
                                options,
                                repo:workspace.clone(), run_dir:dir.join(&session), control:selected_profile.clone(), worker, auditor:Some(auditor), objective,
                                max_workers, session, keep_worktrees:false,
                                request_timeout:std::time::Duration::from_millis(al.request_timeout_ms), task_timeout:std::time::Duration::from_secs(900),
                                context_budget:al.context_token_budget, context_reserve:al.context_reserve_tokens, control_max_turns:al.max_turns, worker_max_turns:al.max_turns,
                                events:Some(event_tx.clone()), cancel:Some((cancel.clone(),stopped.clone())), session_approve:Some(session_allow.clone()), web:web.clone(), run,
                            };
                            send_line(&json!({"type":"mission_started","run":run}))?;
                            if !solo.run_mission(cfg) { bail!("agent session closed"); }
                        }
                    }
                }
                Some(Ok(Command::Approve { id, choice })) => {
                    if let Some((scope, reply)) = pending.remove(&id) {
                        let choice = match choice.as_str() {
                            "once" => GateChoice::Once,
                            "session" if scope == PermissionScope::Local => GateChoice::Session,
                            "session" => GateChoice::Once,
                            "yolo" if scope != PermissionScope::Independent => {
                                approval = ApprovalMode::Yolo;
                                session_allow.store(true, Ordering::SeqCst);
                                yolo.store(true, Ordering::SeqCst);
                                send_line(&json!({"type":"settings","approval":approval.label()}))?;
                                // The explicit click also grants future local commands.
                                // Independent surface permissions remain separate.
                                GateChoice::Once
                            },
                            _ => GateChoice::Deny,
                        };
                        let _ = reply.send(choice);
                        send_line(&json!({"type":"permission_resolved","id":id}))?;
                    }
                }
                Some(Ok(Command::Stop)) => { stopped.store(true, Ordering::SeqCst); cancel.notify_waiters(); }
                Some(Ok(Command::ListSessions)) => {
                    let sessions = crate::session::recent_limit(&crate::session::runs_root(), &workspace, None, 200)?;
                    send_line(&json!({"type":"sessions","items":sessions.into_iter().map(|s| json!({"id":s.id,"conversation_id":s.conversation_id,"label":s.label,"profile":s.profile})).collect::<Vec<_>>()}))?;
                }
                Some(Ok(Command::ListProfiles)) => {
                    let value = match crate::config::profiles(None) {
                        Ok(profiles) => json!({"type":"profiles","truncated":profiles.len() > 200,"items":profiles.into_iter().take(200).map(|(name, p)| json!({"name":name,"model":p.model})).collect::<Vec<_>>()}),
                        Err(error) => json!({"type":"profiles","error":error.to_string()}),
                    };
                    send_line(&value)?;
                }
                Some(Ok(Command::SetApproval { mode })) => {
                    if active.is_some() && pending.is_empty() {
                        send_line(&json!({"type":"settings_error","message":"change mode while idle or at an approval prompt"}))?;
                    } else {
                        approval = mode;
                        session_allow.store(mode != ApprovalMode::Ask, Ordering::SeqCst);
                        yolo.store(mode == ApprovalMode::Yolo, Ordering::SeqCst);
                        if mode != ApprovalMode::Ask {
                            let local: Vec<_> = pending.iter().filter(|(_, (scope, _))| *scope == PermissionScope::Local || (mode == ApprovalMode::Yolo && *scope == PermissionScope::Command)).map(|(id, _)| *id).collect();
                            for id in local { if let Some((_, reply)) = pending.remove(&id) { let _ = reply.send(GateChoice::Once); send_line(&json!({"type":"permission_resolved","id":id}))?; } }
                        }
                        send_line(&json!({"type":"settings","approval":approval.label()}))?;
                    }
                }
                Some(Err(message)) => send_line(&json!({"type":"error","message":message}))?,
                None => {
                    input_open = false;
                    stopped.store(true, Ordering::SeqCst);
                    cancel.notify_waiters();
                    if active.is_none() { break; }
                },
            },
            event = event_rx.recv() => match event {
                Some(event) => {
                    let (mut value, reply) = project_event(event);
                    if value["type"] == "mission_result" {
                        let head = crate::mission::worktree::head(&workspace).await.ok();
                        let launched = value["outcome"] == "background";
                        annotate_checkpoint(&mut value, &workspace, head.as_deref());
                        if let Some(directory) = value["run_dir"].as_str() {
                            review_directories.insert(directory.to_string());
                            if launched && value["checkpoint"]["active"] == true {
                                background.insert(directory.to_owned());
                            } else if launched && value["checkpoint"]["result"].is_object() {
                                solo.background_result(directory, &value["checkpoint"]["result"])?;
                            }
                        }
                    }
                    if let Some((_, scope, reply)) = reply {
                        next_permission = next_permission.checked_add(1).context("permission sequence exhausted")?;
                        value["id"] = json!(next_permission);
                        pending.insert(next_permission, (scope, reply));
                    }
                    let done = value["type"] == "run_done";
                    if done { active = None; pending.clear(); }
                    send_projected(&value)?;
                    if done {
                        if approval == ApprovalMode::Ask && session_allow.load(Ordering::SeqCst) { approval = ApprovalMode::AutoEdits; }
                        send_line(&json!({"type":"settings","approval":approval.label()}))?;
                        if !input_open { break; }
                    }
                }
                None => break,
            },
        }
    }
    stopped.store(true, Ordering::SeqCst);
    cancel.notify_waiters();
    Ok(())
}
