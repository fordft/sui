use anyhow::Result;
use clap::Parser;
use rustyline::DefaultEditor;
use std::io::IsTerminal;
use std::time::Duration;
use sui::{agent, config, context, journal, permission, provider, tools, web};

#[derive(clap::Subcommand)]
enum Sub {
    /// Manage trusted MCP servers on this machine
    Mcp {
        #[command(subcommand)]
        action: Mcp,
    },
    /// Open the terminal interface
    Tui {
        /// Prefill the message box. Nothing is sent until you press Enter
        #[arg(long)]
        draft: Option<String>,
    },
    /// Change settings or see where the terminal gets its current values
    Settings {
        /// Print a read-only summary without opening a terminal
        #[arg(long)]
        explain: bool,
    },
    /// JSON-lines desktop transport over stdio (also works through SSH)
    #[command(hide = true)]
    DesktopBridge {
        #[arg(long)]
        workspace: std::path::PathBuf,
        #[arg(long)]
        profile: String,
        #[arg(long)]
        resume: Option<String>,
        /// Continue portable conversation text with new model settings.
        #[arg(long, conflicts_with = "resume")]
        continue_from: Option<String>,
        #[arg(long, value_enum)]
        reasoning_effort: Option<sui::reasoning::Effort>,
        #[arg(long)]
        model: Option<String>,
    },
    /// Save a desktop model profile from one private JSON line on stdin
    #[command(hide = true)]
    DesktopSetup,
    #[command(hide = true)]
    DesktopMission,
    /// Private desktop provider setup protocol (local or SSH).
    #[command(hide = true)]
    DesktopProvider,
    /// Sign in to an account or configure local/custom API access.
    #[command(alias = "login")]
    Auth {
        /// codex (default), copilot, ollama, or openai-compatible
        provider: Option<String>,
        /// Alternate spelling: sui login --provider copilot
        #[arg(long = "provider", conflicts_with = "provider")]
        provider_name: Option<String>,
        /// Paste the callback URL yourself (headless/SSH — the browser's
        /// localhost is not this machine's localhost)
        #[arg(long)]
        manual: bool,
        /// Base URL for Ollama or a custom OpenAI-compatible endpoint
        #[arg(long)]
        base_url: Option<String>,
        /// Model ID; local/custom setup prompts when omitted on a terminal
        #[arg(long)]
        model: Option<String>,
        /// Environment variable containing a local/custom API key
        #[arg(long)]
        key_env: Option<String>,
    },
    /// Export a recorded run's journals into a sanitized report (no API calls)
    Export {
        /// Export the latest run associated with the current workspace
        #[arg(long)]
        latest: bool,
        /// Run id — the runs/<id> directory name or a unique prefix
        #[arg(long)]
        run: Option<String>,
        /// markdown (default) or json
        #[arg(long, default_value = "markdown", value_parser = ["markdown", "json"])]
        format: String,
        /// Include a bounded git diff between recorded base and accepted sha
        #[arg(long)]
        include_diff: bool,
    },
}

#[derive(clap::Subcommand)]
enum Mcp {
    /// Share read-only file, symbol and code search with a local MCP host over stdio
    Serve {
        /// The only project directory the host may inspect
        #[arg(long)]
        workspace: std::path::PathBuf,
    },
    /// Show configured aliases, permissions and transports without connecting
    List,
    /// Connect to one server and inspect its allowed tools without calling one
    Tools {
        server: String,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Add to the user configuration. Supply arguments after -- for stdio
    Add {
        server: String,
        #[arg(long, conflicts_with = "url", required_unless_present = "url")]
        command: Option<std::path::PathBuf>,
        #[arg(long, conflicts_with = "command", required_unless_present = "command")]
        url: Option<String>,
        /// Host environment variable name. Never pass the credential itself
        #[arg(long, requires = "url")]
        bearer_env: Option<String>,
        #[arg(long, value_enum, default_value = "ask")]
        access: sui::mcp::Access,
        /// Allowed tool names. Repeat or separate by commas. Required for auto
        #[arg(long = "tool", value_delimiter = ',')]
        tools: Vec<String>,
        #[arg(long, default_value_t = 30)]
        timeout_seconds: u64,
        /// Skip discovery for legacy servers requiring initialize
        #[arg(long)]
        legacy: bool,
        #[arg(last = true, requires = "command")]
        args: Vec<String>,
    },
    /// Remove an alias from the user configuration
    Remove { server: String },
}

async fn mcp_command(
    action: Mcp,
    explicit: Option<&std::path::Path>,
    workspace: Option<&std::path::Path>,
) -> Result<()> {
    use sui::mcp::{Client, Registry, Server};
    if explicit.is_some() && matches!(action, Mcp::Add { .. } | Mcp::Remove { .. }) {
        anyhow::bail!("MCP add and remove edit only the user configuration. Omit --config");
    }
    match action {
        Mcp::Serve { workspace: root } => {
            anyhow::ensure!(
                workspace.is_none(),
                "specify the workspace once, after mcp serve"
            );
            sui::mcp::serve(&root).await?;
        }
        Mcp::List => println!(
            "{}",
            serde_json::to_string_pretty(&Registry::load(explicit)?.inventory())?
        ),
        Mcp::Tools { server, offset } => {
            let root = workspace
                .unwrap_or_else(|| std::path::Path::new("."))
                .canonicalize()?;
            let mut client = Client::new(Registry::load(explicit)?);
            println!("{}", client.inspect(&root, &server, offset).await?);
        }
        Mcp::Add {
            server,
            command,
            url,
            bearer_env,
            access,
            tools,
            timeout_seconds,
            legacy,
            args,
        } => {
            let cfg = Server {
                command,
                url,
                bearer_env,
                access,
                tools: tools.into_iter().collect(),
                timeout_seconds,
                legacy,
                args,
            };
            sui::mcp::edit(&server, Some(cfg))?;
            println!("Added {server}. Inspect with sui mcp tools {server}");
        }
        Mcp::Remove { server } => {
            sui::mcp::edit(&server, None)?;
            println!("Removed {server}. Existing sessions keep their original settings.");
        }
    }
    Ok(())
}

#[derive(Parser)]
#[command(
    name = "sui",
    version,
    about = "A coding agent for your terminal and desktop",
    after_help = "Get started\n  sui auth codex          Sign in to your account\n  sui                     Open your workspace · type / for commands\n  sui \"Explain the tests\" Ask a single question\n  sui --mission           Plan with the coordinator · /run starts a Mission\n  sui settings            Models, permissions, Mission limits and appearance\n  sui settings --explain  See which settings are in effect\n  sui-mission --help      Run, inspect or resume persistent work\n  sui mcp list            Inspect configured tools"
)]
struct Cli {
    /// Desktop protocol guard; prevents old CLIs interpreting setup as a prompt.
    #[arg(long, global = true, help_heading="Desktop integration", value_parser = clap::value_parser!(u32).range(1..=7))]
    desktop_protocol: Option<u32>,
    #[command(subcommand)]
    sub: Option<Sub>,
    /// OpenAI-compatible base URL (e.g. http://localhost:8000/v1)
    #[arg(long)]
    base_url: Option<String>,
    /// Model name passed verbatim to the endpoint
    #[arg(long)]
    model: Option<String>,
    /// Named profile from config (e.g. `codex` — auto-registered when a
    /// Codex OAuth session exists). Explicit --base-url/--model/--api-key
    /// flags override the profile's values.
    #[arg(long)]
    profile: Option<String>,
    /// API key (prefer SUI_API_KEY or OPENAI_API_KEY)
    #[arg(long)]
    api_key: Option<String>,
    /// Extra trusted settings for one-shot prompts and MCP inspection
    #[arg(long)]
    config: Option<std::path::PathBuf>,
    /// Workspace root (default: cwd)
    #[arg(long)]
    workspace: Option<std::path::PathBuf>,
    /// Auto-approve local tools (same as --yolo)
    #[arg(long, short = 'y', global = true)]
    yes: bool,
    /// Auto-approve local changes and commands. Other permissions stay independent
    #[arg(long, global = true)]
    yolo: bool,
    /// Start the TUI in mission mode (orchestrator → workers → auditor)
    #[arg(long, global = true)]
    mission: bool,
    /// Resume a recorded native session (exact run ID or "latest"). No old tools are rerun.
    #[arg(long, global = true)]
    resume: Option<String>,
    /// One-shot prompt. Omit to open the terminal interface
    prompt: Option<String>,
}

async fn setup_endpoint(
    name: &str,
    base: Option<&str>,
    model: Option<&str>,
    key_env: Option<&str>,
) -> Result<()> {
    use std::io::Write;
    let ollama = name == "ollama";
    let interactive = std::io::stdin().is_terminal();
    let prompt = |label: &str| -> Result<String> {
        if !interactive {
            anyhow::bail!(
                "{label} required; pass --base-url and --model for non-interactive setup"
            );
        }
        print!("{label}> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        Ok(line.trim().into())
    };
    let base: String = match base {
        Some(base) => base.into(),
        None if ollama => config::Transport::Ollama.default_url().into(),
        None => prompt("Base URL")?,
    };
    config::validate_setup_url(&base)?;
    let model: String = match model.filter(|m| !m.trim().is_empty()) {
        Some(model) => model.into(),
        None => {
            if !interactive {
                anyhow::bail!("--model is required for non-interactive endpoint setup");
            }
            let key = key_env.and_then(|name| std::env::var(name).ok());
            match provider::list_models(&base, key.as_deref()).await {
                Ok(models) => {
                    for model in models.iter().take(50) {
                        println!("  {}", model.id);
                    }
                }
                Err(_) => println!("Model catalog unavailable; enter the exact model ID."),
            }
            prompt("Model ID")?
        }
    };
    if model.is_empty() {
        anyhow::bail!("model ID required");
    }
    let profile = if ollama { "ollama" } else { "custom" };
    config::save_profile(
        profile,
        &base,
        &model,
        key_env,
        None,
        if ollama { Some("ollama") } else { None },
    )?;
    println!("Saved profile '{profile}'. Run: sui --profile {profile} \"your task\"");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if cli.desktop_protocol.is_some()
        && !matches!(
            cli.sub,
            Some(
                Sub::DesktopBridge { .. }
                    | Sub::DesktopSetup
                    | Sub::DesktopProvider
                    | Sub::DesktopMission
            )
        )
    {
        anyhow::bail!("Desktop protocol requires a desktop command; update SUI on this host");
    }
    if let Some(Sub::Mcp { action }) = cli.sub {
        return mcp_command(action, cli.config.as_deref(), cli.workspace.as_deref()).await;
    }
    if let Some(Sub::DesktopBridge {
        workspace,
        profile,
        resume,
        continue_from,
        reasoning_effort,
        model,
    }) = &cli.sub
    {
        return sui::desktop_bridge::run(
            workspace,
            profile,
            resume.as_deref(),
            continue_from.as_deref(),
            *reasoning_effort,
            model.as_deref(),
        )
        .await;
    }
    if let Some(Sub::DesktopMission) = &cli.sub {
        anyhow::ensure!(
            cli.desktop_protocol == Some(7),
            "private Desktop protocol required"
        );
        return sui::mission::background::run_from_pipe().await;
    }
    if let Some(Sub::DesktopSetup) = &cli.sub {
        return sui::desktop_bridge::setup();
    }
    if let Some(Sub::DesktopProvider) = &cli.sub {
        return sui::desktop_setup::run().await;
    }
    if cli.prompt.as_deref() == Some("acp-bridge") {
        anyhow::bail!("ACP agents and acp-bridge have been removed; use Sui's native profiles");
    }
    if matches!(cli.sub, Some(Sub::Tui { .. } | Sub::Settings { .. }))
        || (cli.sub.is_none() && cli.prompt.is_none() && std::io::stdin().is_terminal())
    {
        if cli.config.is_some()
            || cli.base_url.is_some()
            || cli.model.is_some()
            || cli.api_key.is_some()
        {
            anyhow::bail!("The terminal uses saved profiles. Run sui settings to add one, then use sui --profile NAME. Use --config or endpoint overrides with a one-shot prompt.");
        }
        let settings = matches!(cli.sub, Some(Sub::Settings { .. }));
        if settings
            && (matches!(cli.sub, Some(Sub::Settings { explain: true }))
                || !std::io::stdin().is_terminal()
                || !std::io::stdout().is_terminal())
        {
            return sui::tui::settings::explain(
                cli.workspace,
                cli.profile,
                cli.mission,
                cli.yes || cli.yolo,
            );
        }
        return sui::tui::launch(sui::tui::Launch {
            force_mission: cli.mission,
            yolo: cli.yes || cli.yolo,
            resume: cli.resume,
            workspace: cli.workspace,
            profile: cli.profile,
            draft: if let Some(Sub::Tui { draft }) = cli.sub {
                draft
            } else {
                None
            },
            settings,
        })
        .await;
    }
    if let Some(Sub::Auth {
        provider,
        provider_name,
        manual,
        base_url,
        model,
        key_env,
    }) = &cli.sub
    {
        let name = provider
            .as_deref()
            .or(provider_name.as_deref())
            .unwrap_or("codex");
        if model.as_deref().is_some_and(|m| m.trim().is_empty()) {
            anyhow::bail!("--model must not be empty");
        }
        if matches!(name, "ollama" | "custom" | "openai-compatible") {
            return setup_endpoint(
                name,
                base_url.as_deref(),
                model.as_deref(),
                key_env.as_deref(),
            )
            .await;
        }
        if base_url.is_some() || key_env.is_some() {
            anyhow::bail!("--base-url and --key-env apply to ollama/openai-compatible");
        }
        let provider = sui::auth::LoginProvider::parse(name)?;
        let path = sui::auth::login::cli(provider, *manual).await?;
        if let Some(model) = model {
            config::save_profile(
                provider.id(),
                provider.transport().default_url(),
                model,
                None,
                None,
                Some(provider.kind()),
            )?;
        }
        println!("Signed in. Token store: {}", path.display());
        println!(
            "Profile {} is available in Settings and --profile {}.",
            provider.id(),
            provider.id()
        );
        return Ok(());
    }
    if let Some(Sub::Export {
        latest,
        run,
        format,
        include_diff,
    }) = &cli.sub
    {
        if !latest && run.is_none() {
            anyhow::bail!("specify --latest or --run <run-id> (see ~/.local/share/sui/runs/)");
        }
        let path = sui::export::run_export(&sui::export::ExportOpts {
            run_id: run.clone(),
            latest_for_workspace: if *latest {
                std::env::current_dir().ok()
            } else {
                None
            },
            format: if format == "json" {
                sui::export::Format::Json
            } else {
                sui::export::Format::Markdown
            },
            include_diff: *include_diff,
            runs_root: None,
            out_root: None,
            running: false,
        })?;
        println!("Report exported:\n  {}", path.display());
        println!("\nReview before sharing: the report may contain project code and commands.");
        return Ok(());
    }
    let non_interactive = cli.prompt.is_some() || !std::io::stdin().is_terminal();
    // Explicit flags beat a --profile choice — capture before they move.
    let flag_base = cli.base_url.clone();
    let flag_model = cli.model.clone();
    let flag_key = cli.api_key.clone();
    let mut cfg = config::load(config::Overrides {
        base_url: cli.base_url,
        api_key: cli.api_key,
        model: cli.model,
        auto_approve: cli.yes || cli.yolo,
        workspace: cli.workspace.clone(),
        config_path: cli.config.clone(),
        non_interactive,
    })?;
    let mcp = sui::mcp::Registry::load(cli.config.as_deref())?;
    let saved = cli
        .resume
        .as_ref()
        .map(|id| sui::session::SavedSession::load(&sui::session::runs_root(), id, &cfg.workspace))
        .transpose()?;
    let profile_name = cli
        .profile
        .clone()
        .or_else(|| saved.as_ref().and_then(|s| s.header.profile.clone()));
    if let Some(pname) = &profile_name {
        let p = config::resolve_profile(pname, cli.config.as_deref())
            .map_err(|e| anyhow::anyhow!("--profile {pname}: {e:#}"))?;
        cfg.base_url = if p.transport.is_account() {
            p.base_url.clone()
        } else {
            p.transport
                .resolve_url(flag_base.as_deref().or(Some(&p.base_url)))
        };
        cfg.model = flag_model.clone().unwrap_or(p.model);
        cfg.reasoning_effort = p.reasoning_effort;
        cfg.image_input = p.image_input;
        cfg.transport = p.transport;
        cfg.api_key = if p.transport.is_account() {
            None
        } else {
            flag_key.or(p.api_key)
        };
        cfg.prompt_cache_key = p.prompt_cache_key.or(cfg.prompt_cache_key);
    }
    if let Some(saved) = &saved {
        if let Some(enabled) = saved.header.image_input {
            cfg.image_input = enabled;
        }
        if cfg.transport == config::Transport::Chatgpt {
            cfg.model = saved.header.model.clone();
        }
        if saved.header.reasoning_effort.is_some() {
            cfg.reasoning_effort = saved.header.reasoning_effort;
        }
        let provider = provider::Provider::new(
            &cfg.base_url,
            cfg.api_key.clone(),
            cfg.model.clone(),
            cfg.prompt_cache_key.clone(),
        )
        .with_transport(cfg.transport)
        .with_image_input(cfg.image_input)
        .with_reasoning_effort(cfg.reasoning_effort);
        if saved.header.signature
            != sui::session::Signature::with_mcp(&provider, &cfg.workspace, &mcp)
        {
            anyhow::bail!("session provider, model, tools or project guidance changed; restore the configuration or start a new session");
        }
        cfg.session_id = saved.header.session_id.clone();
        saved.fork(&cfg.run_dir, "headless")?;
    }
    let _session_lock = sui::session::SessionLock::acquire(&cfg.run_dir)?;

    eprintln!(
        "sui v{} · model={} · base={} · ws={} · log={}",
        env!("CARGO_PKG_VERSION"),
        cfg.model,
        cfg.base_url,
        cfg.workspace.display(),
        cfg.run_dir.display()
    );
    if cfg.api_key.is_none()
        && !cfg.transport.is_account()
        && cfg.transport != config::Transport::Ollama
    {
        eprintln!("warning: no API key set; configure this provider in Settings");
    }

    let mut journal = journal::Journal::open_named(&cfg.run_dir, "headless")?;
    journal.log(
        journal::ev::SESSION,
        serde_json::json!({
            "mode": "headless",
            "workspace": cfg.workspace,
            "sui_version": env!("CARGO_PKG_VERSION"),
            "approval": if cfg.auto_approve { "auto" } else { "ask" },
            "model": cfg.model,
            "base_url": cfg.base_url,
        }),
    );

    let provider = provider::Provider::new(
        &cfg.base_url,
        cfg.api_key.clone(),
        cfg.model.clone(),
        cfg.prompt_cache_key.clone(),
    )
    .with_transport(cfg.transport)
    .with_image_input(cfg.image_input)
    .with_reasoning_effort(cfg.reasoning_effort);
    let tools = tools::ToolContext {
        workspace: cfg.workspace.clone(),
        bash_timeout: Duration::from_millis(cfg.bash_timeout_ms),
        bash_timeout_max: Duration::from_millis(cfg.bash_timeout_max_ms),
        web: Some(web::WebService::new(web::load_cfg(None))),
        canon_root: std::sync::OnceLock::new(),
        ui: std::sync::OnceLock::new(),
        code_intel: Default::default(),
        code_context: Default::default(),
        tool_outputs: Default::default(),
    };
    let mut agent = agent::Agent::new(
        provider,
        tools,
        permission::Gate::new(cfg.auto_approve),
        journal,
        agent::Limits {
            max_turns: cfg.max_turns,
            context_budget: cfg.context_token_budget,
            context_reserve: cfg.context_reserve_tokens,
            compact_context: cfg.context_compaction,
            request_timeout: Duration::from_millis(cfg.request_timeout_ms),
        },
        agent::Identity {
            session_id: cfg.session_id.clone(),
            agent_id: saved
                .as_ref()
                .map(|s| s.header.agent_id.clone())
                .unwrap_or_else(|| "fast-path".into()),
            role: "worker".into(),
            base_url: cfg.base_url.clone(),
            model: cfg.model.clone(),
            cache_key_fingerprint: cfg
                .prompt_cache_key
                .as_ref()
                .map(|k| context::sha256_hex(k.as_bytes())),
        },
    )
    .with_mcp(mcp);
    if let Some(saved) = &saved {
        agent.restore_session(saved)?;
        agent.jlog("session_resumed", serde_json::json!({"source": saved.id}));
        eprintln!(
            "resumed {} · recorded checks are historical; no old tools rerun",
            saved.id
        );
    } else {
        agent.record_session(profile_name)?;
    }
    drop(saved);

    match cli.prompt {
        Some(p) => agent.run_turn(&p).await?,
        None => repl(&mut agent).await?,
    }
    Ok(())
}

async fn repl(agent: &mut agent::Agent) -> Result<()> {
    let mut rl = DefaultEditor::new()?;
    let hist = std::env::home_dir()
        .unwrap_or_default()
        .join(".local/share/sui/history.txt");
    let _ = rl.load_history(&hist);
    eprintln!("REPL · /quit to exit · /help for commands");
    while let Ok(line) = rl.readline("sui> ") {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let _ = rl.add_history_entry(line);
        match line {
            "/quit" | "/q" | "/exit" => break,
            "/help" => {
                eprintln!("commands: /quit /help — anything else is sent to the agent")
            }
            _ => {
                if let Err(e) = agent.run_turn(line).await {
                    eprintln!("error: {e:#}");
                }
            }
        }
    }
    if let Some(dir) = hist.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = rl.save_history(&hist);
    Ok(())
}
