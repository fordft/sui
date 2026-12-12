//! A user can diagnose conflicting settings without contacting a model,
//! publishing private fields, or modifying a file.
use std::path::PathBuf;
use std::process::Command;

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        let home = std::env::temp_dir().join(format!("sui-explain-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&home).unwrap();
        Self(home)
    }
    fn run(&self, flags: &[&str], success: bool) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_sui"))
            .env("SUI_HOME", &self.0)
            .env("HOME", &self.0)
            .env("CODEX_HOME", &self.0)
            .env("SUI_MOTION", "off")
            .env("SUI_WEB_ACCESS", "ask")
            .current_dir(&self.0)
            .args(flags)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.success(), success, "{text}");
        assert!(!text.contains("private-value"));
        text
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn settings_explanation_uses_live_precedence_and_redacts_values() {
    let home = Home::new();
    let config = home.0.join("config.toml");
    let contents = r#"
[profiles.alpha]
model = "first"
base_url = "https://private-value.invalid"
api_key = "private-value"
[profiles.beta]
model = "second"
kind = "ollama"
[ui]
mode = "solo"
worker_profile = "alpha"
worker_model = "small"
solo_profile = "alpha"
solo_model = "override"
orchestrator_profile = "alpha"
worker_count = 3
motion = "full"
persistent_minutes = 1440
mission_requests = 111
acceptance = ["test private-value"]
web_access = "off"
[web]
access = "auto"
[mcp.local]
command = "/private-value/program"
"#;
    std::fs::write(&config, contents).unwrap();
    std::fs::write(
        home.0.join("sui.toml"),
        "[ui]\nsolo_profile = 'private-value'\n",
    )
    .unwrap();
    let lines = home.run(
        &["--profile", "beta", "--mission", "settings", "--explain"],
        true,
    );
    for expected in [
        "beta / second  ·  --profile",
        "alpha / small  ·  saved role",
        "follows orchestrator",
        "Persistent · 24h",
        "111  ·  saved",
        "off  ·  SUI_MOTION",
        "off  ·  saved in [ui]",
        "Mission  ·  --mission",
        "This folder has a sui.toml",
    ] {
        assert!(lines.contains(expected), "Missing {expected:?} in {lines}");
    }
    assert_eq!(std::fs::read_to_string(config).unwrap(), contents);
    assert!(!home.0.join(".local").exists());
    assert!(home.run(&["settings"], true).contains("alpha / override"));
    assert_eq!(
        home.run(&["settings"], true),
        home.run(&["settings", "--explain"], true)
    );
}

#[test]
fn invalid_config_or_missing_workspace_does_not_silently_switch_targets() {
    let home = Home::new();
    let config = home.0.join("config.toml");
    std::fs::write(&config, "[profiles.foo]\napi_key = 'private-value\n").unwrap();
    assert!(home
        .run(&["settings", "--explain"], false)
        .contains("line 2"));
    std::fs::write(&config, "[ui]\nworkspace='not-here'\n").unwrap();
    assert!(home
        .run(&["settings"], false)
        .contains("--workspace . settings"));
    assert!(home
        .run(&["--workspace", ".", "settings"], true)
        .contains("--workspace"));
    std::fs::write(&config, "[ui]\nworker_count='private-value'\n").unwrap();
    assert!(home.run(&["settings"], false).contains("[ui]"));
}
