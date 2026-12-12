//! Resolve the same choices in Settings and in the read-only CLI explanation.
//! Never spawn a provider, read a keychain or print credentials/commands here.
use super::{app::Role, fx::Motion, theme::Theme, transcript::clean};
use crate::{
    config::{self, ProfileCfg, UiSettings},
    web::WebAccess,
};
use anyhow::{ensure, Result};
use std::{collections::BTreeMap, path::PathBuf};

pub(super) fn resolve_role<'a>(
    ui: &'a UiSettings,
    profiles: &'a BTreeMap<String, ProfileCfg>,
    role: Role,
) -> (Option<&'a str>, &'static str) {
    let explicit = match role {
        Role::Solo => &ui.solo_profile,
        Role::Orchestrator => &ui.orchestrator_profile,
        Role::Worker => &ui.worker_profile,
        Role::Auditor => &ui.auditor_profile,
    };
    if let Some(name) = explicit {
        return (Some(name), "saved role");
    }
    if role == Role::Auditor {
        return (
            resolve_role(ui, profiles, Role::Orchestrator).0,
            "follows orchestrator",
        );
    }
    // A discovered sign-in must not take priority over a configured model.
    let fallback = profiles
        .keys()
        .find(|n| {
            !config::Transport::from_kind(profiles[*n].kind.as_deref())
                .is_ok_and(|t| t.is_account())
        })
        .or_else(|| profiles.keys().next());
    (fallback.map(String::as_str), "automatic")
}

/// Model overrides are scoped to an explicitly bound role. When the auditor
/// follows the orchestrator it inherits the same model as well as the profile.
pub(super) fn role_model(ui: &UiSettings, role: Role) -> Option<&str> {
    match role {
        Role::Solo if ui.solo_profile.is_some() => ui.solo_model.as_deref(),
        Role::Orchestrator if ui.orchestrator_profile.is_some() => ui.orchestrator_model.as_deref(),
        Role::Worker if ui.worker_profile.is_some() => ui.worker_model.as_deref(),
        Role::Auditor if ui.auditor_profile.is_some() => ui.auditor_model.as_deref(),
        Role::Auditor => role_model(ui, Role::Orchestrator),
        _ => None,
    }
    .filter(|s| !s.is_empty())
}

pub(super) fn web_access(ui: &UiSettings) -> (WebAccess, &'static str) {
    match ui.web_access.as_deref() {
        Some("auto") => (WebAccess::Auto, "saved in [ui]"),
        Some("ask") => (WebAccess::Ask, "saved in [ui]"),
        Some("off") => (WebAccess::Off, "saved in [ui]"),
        _ => {
            let source = if std::env::var("SUI_WEB_ACCESS").is_ok() {
                "SUI_WEB_ACCESS"
            } else if config::global_config_path()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .and_then(|text| text.parse::<toml::Value>().ok())
                .is_some_and(|doc| doc.get("web").and_then(|v| v.get("access")).is_some())
            {
                "saved in [web]"
            } else {
                "default"
            };
            (crate::web::load_cfg(None).access, source)
        }
    }
}

pub fn explain(
    workspace: Option<PathBuf>,
    profile: Option<String>,
    mission: bool,
    yolo: bool,
) -> Result<()> {
    let mut ui = config::read_ui()?;
    let path = config::ui_workspace(workspace.clone(), &ui)?;
    config::validate_native_config(None, &path)?;
    let profiles = config::profiles(None)?;
    if let Some(name) = &profile {
        ensure!(
            profiles.contains_key(name),
            "Unknown profile. Use sui settings to choose or add one."
        );
        ui.solo_profile = profile.clone();
        ui.orchestrator_profile = profile.clone();
        ui.solo_model = None;
        ui.orchestrator_model = None;
    }
    let mode = if mission || ui.mode.as_deref() == Some("mission") {
        "Mission"
    } else {
        "Solo"
    };
    let show = |key: &str, value: &str, source: &str| {
        let value = clean(value).replace(['\n', '\r'], " ");
        println!(
            "  {key:<16} {}  ·  {source}",
            super::text::ellipsize(&value, 200)
        );
    };
    let origin = |changed: bool| if changed { "saved in [ui]" } else { "default" };
    println!("Sui terminal settings");
    if let Some(conf) = config::global_config_path() {
        show(
            "Settings file",
            &conf.display().to_string(),
            if conf.exists() {
                "user settings"
            } else {
                "created on first save"
            },
        );
    }
    show(
        "Folder",
        &path.display().to_string(),
        if workspace.is_some() {
            "--workspace"
        } else if ui.workspace.is_some() {
            "saved in [ui]"
        } else {
            "current directory"
        },
    );
    show(
        "Work mode",
        mode,
        if mission {
            "--mission"
        } else {
            origin(ui.mode.is_some())
        },
    );
    println!("\nModels");
    for role in Role::ALL {
        let (name, mut source) = resolve_role(&ui, &profiles, role);
        if profile.is_some() && matches!(role, Role::Orchestrator | Role::Solo) {
            source = "--profile (this session)";
        }
        let value = match name {
            None => "Add a provider in sui settings".to_owned(),
            Some(name) if !profiles.contains_key(name) => format!("{name} (profile missing)"),
            Some(name) => format!(
                "{} / {}",
                name,
                role_model(&ui, role)
                    .or(profiles[name].model.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("provider default")
            ),
        };
        show(role.name(), &value, source);
    }
    println!("\nPermissions");
    show(
        "Solo commands",
        if yolo {
            "allow all"
        } else {
            "ask before changes"
        },
        if yolo {
            "--yes / --yolo"
        } else {
            "new session"
        },
    );
    show(
        "Mission workers",
        "automatic commands",
        "isolated Git copies",
    );
    let (web, source) = web_access(&ui);
    show("Web research", web.name(), source);
    let inventory = crate::mcp::Registry::load(None)?.inventory();
    show(
        "MCP servers",
        &inventory.len().to_string(),
        "sui mcp list for permissions",
    );
    println!("\nMission");
    let budget = ui.persistent_minutes.map_or("Standard".to_owned(), |m| {
        format!(
            "Persistent · {}",
            super::chrome::duration(m.saturating_mul(60))
        )
    });
    show("Budget", &budget, origin(ui.persistent_minutes.is_some()));
    if ui.persistent_minutes.is_some() {
        show(
            "Requests",
            &ui.mission_requests
                .unwrap_or(crate::mission::persistence::DEFAULT_REQUESTS)
                .to_string(),
            origin(ui.mission_requests.is_some()),
        );
    }
    show(
        "Workers",
        &ui.worker_count
            .unwrap_or(1)
            .clamp(1, crate::mission::MAX_WORKERS)
            .to_string(),
        origin(ui.worker_count.is_some()),
    );
    show(
        "Required tests",
        &ui.acceptance.len().to_string(),
        origin(!ui.acceptance.is_empty()),
    );
    println!("\nAppearance");
    show(
        "Theme",
        Theme::name(ui.theme.as_deref()),
        origin(ui.theme.is_some()),
    );
    let saved = ui.motion.as_deref();
    let motion = Motion::resolve(saved);
    let motion_source = if std::env::var("SUI_MOTION")
        .ok()
        .as_deref()
        .and_then(Motion::from_name)
        .is_some()
    {
        "SUI_MOTION"
    } else if saved.and_then(Motion::from_name).is_some() {
        "saved in [ui]"
    } else if motion == Motion::Calm {
        "SSH default"
    } else {
        "default"
    };
    show("Motion", motion.name(), motion_source);
    if path.join("sui.toml").is_file() {
        println!("\nThis folder has a sui.toml. It can set agent limits. Terminal profiles and permissions come from your own settings.");
    }
    println!("\nOpen sui settings to make changes. No model or tool was contacted.");
    Ok(())
}
