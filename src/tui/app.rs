//! TUI application state — deliberately terminal-free so tests can drive
//! it headless. `key()` translates input to state changes + Effects;
//! `apply_event()` folds core UiEvents into view state. mod.rs executes
//! Effects against the real runtime.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, Arc};
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::commands::Command;
use super::text::Buf;
use super::usage::UsageTotals;

fn preview_text(text: &str) -> String {
    if text.len() <= 32000 {
        text.into()
    } else {
        format!(
            "{}\n[session preview truncated; full text remains in the journal]",
            &text[..crate::context::floor_char_boundary(text, 32000)]
        )
    }
}
/// The Changes view shows the decision and work left. Structured review
/// records (including the candidate SHA) stay in the Mission journal.
fn review_summary(value: &serde_json::Value) -> String {
    use std::fmt::Write;
    let stage = if value["stage"] == "review" {
        "Final review"
    } else {
        "Audit"
    };
    let verdict = value["verdict"].as_str().unwrap_or("No verdict");
    let mut out = format!("{stage} · {verdict}");
    for (field, title) in [("required_fixes", "Required fix"), ("findings", "Finding")] {
        let Some(items) = value[field].as_array() else {
            continue;
        };
        for item in items.iter().take(40) {
            let level = item
                .get("severity")
                .and_then(|v| v.as_str())
                .unwrap_or(title);
            let detail = item
                .as_str()
                .or_else(|| item.get("detail").and_then(|v| v.as_str()))
                .unwrap_or("See the Mission journal");
            let _ = write!(out, "\n  {level} · {detail}");
            if out.len() > 32000 {
                return preview_text(&out);
            }
        }
        if items.len() > 40 {
            let _ = write!(out, "\n  {} more in the Mission journal", items.len() - 40);
        }
    }
    out
}

use crate::config::{self, ProfileCfg, UiSettings};
use crate::events::{GateChoice, UiEvent};
use crate::provider::Probe;

/// A new keyring entry belongs to the saved profile and server, independent
/// of model selection. Keep reading pre-0.20 entries in their original slots.
pub(super) fn provider_slot(name: &str, endpoint: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(name.as_bytes());
    hash.update([0]);
    hash.update(endpoint.trim().trim_end_matches('/').as_bytes());
    format!("provider:{:x}", hash.finalize())
}

fn provider_url(profile: &ProfileCfg) -> Option<String> {
    let transport = config::Transport::from_kind(profile.kind.as_deref()).ok()?;
    (!transport.is_account()).then(|| transport.resolve_url(profile.base_url.as_deref()))
}

fn saved_slot(name: &str, profile: &ProfileCfg) -> Option<String> {
    let url = provider_url(profile)?;
    match profile.keyring {
        Some(true) => Some(provider_slot(name, &url)),
        None if name != "svc:web" && !name.starts_with("provider:") => Some(name.to_owned()),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Screen {
    Setup,
    Main,
}

#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub enum Tab {
    Chat = 0,
    Tasks = 1,
    Changes = 2,
    Usage = 3,
    Settings = 4,
}
impl Tab {
    pub const ALL: [Tab; 5] = [
        Tab::Chat,
        Tab::Tasks,
        Tab::Changes,
        Tab::Usage,
        Tab::Settings,
    ];
    pub fn name(self) -> &'static str {
        ["Chat", "Tasks", "Changes", "Usage", "Settings"][self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Solo,
    Mission,
}

/// A clickable region recorded by the renderer each frame — the mouse
/// path hit-tests against these instead of re-deriving layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Tab(Tab),
    Commands,
    ModalBody,
    Command(Command),
    Home(Command),
    Suggest(usize),
    Provider(ProvType),
    ProviderField(Field),
    PickerItem(usize),
    /// Transcript row owner: group id + item id (None = group row).
    Activity(u64, Option<u64>),
    /// Permission decision button. The u64 is the ask's id — a stale
    /// zone from a just-decided modal must not decide the NEXT ask that
    /// took its place before the next frame.
    Perm(GateChoice, u64),
    Setting(usize),
    Section(SettingsPage),
    /// Wheel-scrollable details modal body.
    ViewScroll,
    /// The chat input box — clicking focuses it (exits transcript nav).
    Input,
    /// The home-screen slime — clicking pokes it.
    Mascot,
}

#[derive(Debug, Clone, Copy)]
pub struct HitZone {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub hit: Hit,
}
impl HitZone {
    fn has(&self, col: u16, row: u16) -> bool {
        col >= self.x && col < self.x + self.w && row >= self.y && row < self.y + self.h
    }
}

/// Last rendered transcript viewport — for hit-testing and mapping a
/// screen cell to a (row, col) in transcript coordinates. Plain values
/// so `draw` can set it through `&App`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChatGeom {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// Transcript index of the top visible row.
    pub top: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProvType {
    DeepSeek,
    OpenRouter,
    Codex,
    Custom,
    Copilot,
    Ollama,
}
impl ProvType {
    pub const ALL: [ProvType; 6] = [
        ProvType::DeepSeek,
        ProvType::OpenRouter,
        ProvType::Codex,
        ProvType::Custom,
        ProvType::Copilot,
        ProvType::Ollama,
    ];
    pub fn name(self) -> &'static str {
        [
            "DeepSeek",
            "OpenRouter",
            "ChatGPT (Codex OAuth)",
            "Custom OpenAI-compatible",
            "GitHub Copilot",
            "Ollama (local)",
        ][self as usize]
    }
    pub fn default_url(self) -> &'static str {
        match self {
            ProvType::DeepSeek => "https://api.deepseek.com",
            ProvType::OpenRouter => "https://openrouter.ai/api/v1",
            ProvType::Codex => "codex://oauth",
            ProvType::Custom => "",
            ProvType::Copilot => "copilot://oauth",
            ProvType::Ollama => "http://127.0.0.1:11434/v1",
        }
    }
    pub fn default_env(self) -> &'static str {
        match self {
            ProvType::DeepSeek => "DEEPSEEK_API_KEY",
            ProvType::OpenRouter => "OPENROUTER_API_KEY",
            ProvType::Codex | ProvType::Custom => "",
            ProvType::Copilot | ProvType::Ollama => "",
        }
    }
    pub fn login_provider(self) -> Option<crate::auth::LoginProvider> {
        use crate::auth::LoginProvider;
        match self {
            Self::Codex => Some(LoginProvider::Codex),
            Self::Copilot => Some(LoginProvider::Copilot),
            _ => None,
        }
    }
}

/// Authentication choices available for each provider preset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AuthMode {
    None,
    ApiKey,
    /// Headless/CI path: read the key from an environment variable.
    Advanced,
}
impl AuthMode {
    pub const ALL: [AuthMode; 3] = [AuthMode::None, AuthMode::ApiKey, AuthMode::Advanced];
    pub fn name(self) -> &'static str {
        ["None", "API key", "Environment variable"][self as usize]
    }
}

/// Where a typed API key lives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Store {
    Keychain,
    /// Plaintext api_key in ~/.config/sui/config.toml — the only durable
    /// choice on headless boxes where no OS keyring exists.
    ConfigFile,
    Session,
}
impl Store {
    pub const ALL: [Store; 3] = [Store::Keychain, Store::ConfigFile, Store::Session];
    pub fn name(self) -> &'static str {
        ["OS Keychain", "Config file (plaintext)", "Session only"][self as usize]
    }
}

/// Rows of the provider form — computed per provider type + auth mode so
/// irrelevant rows disappear entirely instead of rendering disabled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Field {
    Name,
    BaseUrl,
    Model,
    Auth,
    CredSrc, // Advanced: credential source (env var only today)
    KeyEnv,  // Advanced: variable name
    ApiKey,
    Store,
    SignIn,
    Test,
    Save,
    Cancel,
}
impl Field {
    pub fn hint(self) -> &'static str {
        match self {
            Self::Name => "Give this connection a short name, such as work or home.",
            Self::BaseUrl => "Paste the server address, including /v1 if your provider needs it.",
            Self::Model => "Press Enter for the list, or type the exact model ID.",
            Self::Auth => "Use ← → to choose how this server checks your identity.",
            Self::CredSrc | Self::KeyEnv => {
                "Type the variable name only. Keep the key in your environment."
            }
            Self::ApiKey => "Paste a key here. Sui hides it as you type.",
            Self::Store => "Use ← → to choose where a new key is saved.",
            Self::SignIn => "Press Enter to start sign-in. You can come back here with Esc.",
            Self::Test => "Sends one small request to this model. Usage charges may apply.",
            Self::Save => "Save this connection for your projects.",
            Self::Cancel => "Discard these edits and go back.",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Field::Name => "Profile name",
            Field::BaseUrl => "Base URL",
            Field::Model => "Model",
            Field::Auth => "Authentication",
            Field::CredSrc => "Credential source",
            Field::KeyEnv => "Variable name",
            Field::ApiKey => "API Key",
            Field::Store => "Store",
            Field::SignIn => "Sign in",
            Field::Test | Field::Save | Field::Cancel => "",
        }
    }
}

/// Provider editor form — dynamic row set, masked key, selectors cycle
/// with ←/→/Space.
pub struct ProvForm {
    pub name: Buf,
    pub ptype: ProvType,
    responses: bool,
    pub base_url: Buf,
    pub auth: AuthMode,
    pub key_env: Buf,
    pub key: Buf, // masked in the view
    pub store: Store,
    pub model: Buf,
    pub focus: usize,            // index into fields()
    pub editing: Option<String>, // original name when editing existing
    pub endpoint: String,        // preview of the real request destination
    pub status: String,
}

impl ProvForm {
    pub fn new(ptype: ProvType) -> Self {
        let mut f = Self {
            responses: false,
            name: Buf::from(&ptype.name().to_lowercase()),
            ptype,
            base_url: Buf::from(ptype.default_url()),
            auth: AuthMode::None,
            key_env: Buf::from(ptype.default_env()),
            key: Buf::new(),
            store: Store::Keychain,
            model: Buf::new(),
            focus: 0,
            editing: None,
            endpoint: String::new(),
            status: String::new(),
        };
        if ptype == ProvType::Codex {
            // The OAuth session owns the name/endpoint; the only real
            // choice is the model — default to what `codex` itself runs.
            f.name.set("codex");
            f.model.set(
                &crate::codex::CodexAuth::cli_default_model()
                    .unwrap_or_else(|| "gpt-5.3-codex".into()),
            );
            f.status = if crate::codex::CodexAuth::session_exists() {
                "chatgpt session detected — no sign-in needed".into()
            } else {
                "no session — run `codex login` or `sui auth`".into()
            };
        }
        if let Some(provider) = ptype
            .login_provider()
            .filter(|p| *p != crate::auth::LoginProvider::Codex)
        {
            f.name.set(provider.id());
            f.model.set(&provider.transport().default_model());
            f.status = if provider.session_exists() {
                "session detected".into()
            } else {
                "choose Sign in to connect your account".into()
            };
        }
        if ptype == ProvType::Custom {
            f.name.set("custom");
        }
        if ptype == ProvType::Ollama {
            f.name.set("ollama");
        }
        f.refresh_endpoint();
        f
    }
    /// Rebuild the form for an existing profile. `has_stored_key` tells the
    /// form whether a keyring/session key exists for it.
    pub fn from_existing(name: &str, p: &ProfileCfg, has_stored_key: bool) -> Self {
        let transport = config::Transport::from_kind(p.kind.as_deref()).unwrap_or_default();
        let base = p
            .base_url
            .as_deref()
            .unwrap_or_else(|| transport.default_url());
        let ptype = if p.kind.as_deref() == Some("codex-oauth") {
            ProvType::Codex
        } else if p.kind.as_deref() == Some("copilot") {
            ProvType::Copilot
        } else if p.kind.as_deref() == Some("ollama") {
            ProvType::Ollama
        } else if transport == config::Transport::OpenaiResponses
            || (p.key_env.is_some()
                && ![ProvType::DeepSeek, ProvType::OpenRouter]
                    .iter()
                    .any(|preset| {
                        p.key_env.as_deref() == Some(preset.default_env())
                            && base == preset.default_url()
                    }))
        {
            ProvType::Custom
        } else if base == ProvType::DeepSeek.default_url() {
            ProvType::DeepSeek
        } else if base == ProvType::OpenRouter.default_url() {
            ProvType::OpenRouter
        } else {
            ProvType::Custom
        };
        let mut f = Self::new(ptype);
        f.name.set(name);
        f.responses = transport == config::Transport::OpenaiResponses;
        if p.api_key.is_some() {
            f.store = Store::ConfigFile;
        }
        f.base_url.set(if base.is_empty() {
            ptype.default_url()
        } else {
            base
        });
        f.model
            .set(&p.model.clone().unwrap_or_else(|| transport.default_model()));
        if matches!(ptype, ProvType::Custom | ProvType::Ollama) {
            f.auth = if has_stored_key || p.keyring == Some(true) {
                AuthMode::ApiKey
            } else if let Some(env) = &p.key_env {
                f.key_env.set(env);
                AuthMode::Advanced
            } else if p.api_key.is_some() {
                AuthMode::ApiKey
            } else {
                AuthMode::None
            };
        }
        f.editing = Some(name.to_string());
        f.refresh_endpoint();
        f
    }
    pub fn refresh_endpoint(&mut self) {
        self.endpoint = if self.transport().is_account() {
            self.transport().default_url().into()
        } else if self.base_url.text().trim().is_empty() {
            "Enter a server address".into()
        } else {
            let path = if self.responses {
                "responses"
            } else {
                "chat/completions"
            };
            format!("{}/{path}", self.base_url.text().trim_end_matches('/'))
        };
    }

    /// The visible row set for the current provider type + auth mode.
    pub fn fields(&self) -> Vec<Field> {
        let mut v = vec![Field::Name];
        match self.ptype {
            ProvType::DeepSeek | ProvType::OpenRouter => {
                v.extend([Field::ApiKey, Field::Store, Field::Model]);
            }
            ProvType::Codex => {
                // No endpoint/key fields — the OAuth session IS the
                // credential. Model is the only real choice.
                v.extend([Field::SignIn, Field::Model]);
            }
            ProvType::Copilot => v.extend([Field::SignIn, Field::Model]),
            ProvType::Custom | ProvType::Ollama => {
                v.extend([Field::BaseUrl, Field::Model, Field::Auth]);
                match self.auth {
                    AuthMode::ApiKey => v.extend([Field::ApiKey, Field::Store]),
                    AuthMode::Advanced => v.extend([Field::CredSrc, Field::KeyEnv]),
                    AuthMode::None => {}
                }
            }
        }
        v.extend([Field::Test, Field::Save, Field::Cancel]);
        v
    }
    pub fn cur_field(&self) -> Field {
        let fs = self.fields();
        fs[self.focus.min(fs.len() - 1)]
    }
    fn cur(&mut self) -> Option<&mut Buf> {
        match self.cur_field() {
            Field::Name => Some(&mut self.name),
            Field::BaseUrl => Some(&mut self.base_url),
            Field::KeyEnv => Some(&mut self.key_env),
            Field::ApiKey => Some(&mut self.key),
            Field::Model => Some(&mut self.model),
            _ => None,
        }
    }
    /// The base URL effects should use — the Codex form has no URL field;
    /// its endpoint is fixed by the OAuth backend.
    pub fn endpoint_url(&self) -> String {
        if self.transport().is_account() {
            self.transport().default_url().to_string()
        } else {
            self.base_url.text()
        }
    }
    pub fn transport(&self) -> config::Transport {
        use config::Transport;
        match self.ptype {
            ProvType::Codex => Transport::CodexOauth,
            ProvType::Copilot => Transport::Copilot,
            ProvType::Ollama => Transport::Ollama,
            _ if self.responses => Transport::OpenaiResponses,
            _ => Transport::ChatCompletions,
        }
    }
    fn kind(&self) -> Option<String> {
        Some(
            match self.transport() {
                config::Transport::CodexOauth => "codex-oauth",
                config::Transport::Copilot => "copilot",
                config::Transport::Ollama => "ollama",
                config::Transport::OpenaiResponses => "openai-responses",
                _ => return None,
            }
            .into(),
        )
    }
    /// Selector rows cycle on ←/→/Space/Enter.
    fn cycle(&mut self, dir: isize) {
        match self.cur_field() {
            Field::Auth => {
                let choices = &AuthMode::ALL;
                let i = choices.iter().position(|a| *a == self.auth).unwrap_or(0);
                let n = choices.len() as isize;
                self.auth = choices[((i as isize + dir).rem_euclid(n)) as usize];
                self.refresh_endpoint();
            }
            Field::Store => {
                let i = Store::ALL.iter().position(|s| *s == self.store).unwrap();
                let n = Store::ALL.len() as isize;
                self.store = Store::ALL[((i as isize + dir).rem_euclid(n)) as usize];
            }
            Field::CredSrc => {} // env var only, for now
            _ => {}
        }
    }
    fn uses_api_key(&self) -> bool {
        self.auth == AuthMode::ApiKey
            || matches!(self.ptype, ProvType::DeepSeek | ProvType::OpenRouter)
    }

    fn effective_key(&self) -> Option<String> {
        if self.auth == AuthMode::Advanced {
            return std::env::var(self.key_env.text())
                .ok()
                .filter(|s| !s.is_empty());
        }
        if !self.uses_api_key() {
            return None;
        }
        let typed = self.key.text();
        if typed.is_empty() {
            std::env::var(self.ptype.default_env())
                .ok()
                .filter(|s| !s.is_empty())
        } else {
            Some(typed)
        }
    }

    fn validate(&self, profiles: &BTreeMap<String, ProfileCfg>) -> Result<(), &'static str> {
        let name = self.name.text();
        let existing = self.editing.as_deref();
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("Use 1–64 letters, numbers, hyphens or underscores for the name.");
        }
        if existing != Some(&name) && profiles.contains_key(&name) {
            return Err("Name in use. Pick a new name or open the existing profile.");
        }
        if !self.transport().is_account() {
            if config::validate_setup_url(&self.endpoint_url()).is_err() {
                return Err("Enter an HTTP(S) address without a key, password or query.");
            }
            if let Some(original) = existing.and_then(|n| profiles.get(n)) {
                let old = self.transport().resolve_url(original.base_url.as_deref());
                if old != self.endpoint_url().trim_end_matches('/') {
                    return Err("For a different server, go back and select Add provider.");
                }
            }
        }
        if self.cur_field() != Field::Model {
            let model = self.model.text();
            if model.trim().is_empty() || model.len() > 200 || model.chars().any(char::is_control) {
                return Err("Select a model or enter its ID before testing or saving.");
            }
        }
        if self.auth == AuthMode::Advanced {
            let var = self.key_env.text();
            if var.is_empty()
                || var.as_bytes()[0].is_ascii_digit()
                || !var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return Err("Enter a variable name such as MY_API_KEY.");
            }
        }
        Ok(())
    }
    fn save_inputs(&self) -> (Option<String>, Option<String>, Store) {
        let env = match self.ptype {
            ProvType::DeepSeek | ProvType::OpenRouter => Some(self.ptype.default_env().to_owned()),
            _ if self.auth == AuthMode::Advanced => Some(self.key_env.text()),
            _ => None,
        };
        let key = self
            .uses_api_key()
            .then(|| self.key.text())
            .filter(|s| !s.is_empty());
        (env, key, self.store)
    }
}

pub struct PickerItem {
    pub label: String,
    pub value: String,
}

impl PickerItem {
    fn plain(value: impl Into<String>) -> Self {
        let value = value.into();
        Self {
            label: value.clone(),
            value,
        }
    }
}

pub struct Picker {
    pub title: String,
    pub items: Vec<PickerItem>,
    pub filter: Buf,
    pub sel: usize,
    pub target: PickTarget,
    pub loading: bool,
    /// Identifies the catalog fetch belonging to this particular dialog.
    pub catalog_request: Option<u64>,
}

impl Picker {
    pub fn filtered(&self) -> Vec<&PickerItem> {
        let filter = self.filter.text().to_lowercase();
        self.items
            .iter()
            .filter(|item| filter.is_empty() || item.label.to_lowercase().contains(&filter))
            .collect()
    }
}

#[derive(Clone, PartialEq)]
pub enum PickTarget {
    ProvModel, // into ProvForm.model
    Role(Role),
    ModelForRole(Role, String), // after profile chosen → pick model
    NewProvider,                // provider type → open its form
    Session,
    Mission,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Role {
    Solo,
    Orchestrator,
    Worker,
    Auditor,
}
pub(super) fn saved_role(saved: &crate::session::SavedSession) -> Role {
    if saved
        .events
        .iter()
        .rev()
        .find(|e| e["type"] == "task")
        .and_then(|e| e["data"]["mode"].as_str())
        .is_some_and(|m| m.starts_with("mission-"))
    {
        Role::Orchestrator
    } else {
        Role::Solo
    }
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Solo, Role::Orchestrator, Role::Worker, Role::Auditor];
    pub fn name(self) -> &'static str {
        ["Solo", "Orchestrator", "Workers", "Auditor"][self as usize]
    }
}

/// Reasoning display preference — visibility only, never a request change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReasonPref {
    /// Live bounded preview while streaming, collapsed after.
    Auto,
    /// Never render reasoning rows (still stored on the item).
    Hidden,
    /// Always show full reasoning text.
    Expanded,
}
impl ReasonPref {
    pub fn name(self) -> &'static str {
        match self {
            ReasonPref::Auto => "auto",
            ReasonPref::Hidden => "hidden",
            ReasonPref::Expanded => "expanded",
        }
    }
    pub fn next(self) -> Self {
        match self {
            ReasonPref::Auto => ReasonPref::Hidden,
            ReasonPref::Hidden => ReasonPref::Expanded,
            ReasonPref::Expanded => ReasonPref::Auto,
        }
    }
}

/// One activity entry inside a run group. `id` is a per-app stable id for
/// navigation/scroll anchoring — unrelated to model/tool identity, which
/// is carried by `req`/`call`.
#[derive(Clone)]
pub enum Act {
    /// A request in flight (renders an honest waiting row until output).
    Req {
        id: u64,
        agent: String,
        req: u64,
        done: bool,
        had_output: bool,
        ms: u128,
    },
    /// Assistant message for one request — streams via Delta.
    Assistant {
        id: u64,
        agent: String,
        req: u64,
        text: String,
        done: bool,
        at: String,
    },
    /// Provider-exposed reasoning for one request.
    Reason {
        id: u64,
        agent: String,
        req: u64,
        text: String,
        done: bool,
        expanded: bool,
        at: String,
    },
    /// One tool call. `status` None = running; live holds a bounded tail
    /// of streamed output for the active preview only.
    Tool {
        id: u64,
        agent: String,
        call: String,
        name: String,
        summary: String,
        status: Option<crate::events::ToolStatus>,
        exit: Option<i32>,
        /// Bounded captured result excerpt (≤8KB) — display + detail view.
        result: String,
        /// The captured result itself was truncated at the capture cap.
        truncated: bool,
        /// Live-preview chunks the tap dropped (channel full).
        dropped: u64,
        live: String,
        ms: u128,
        expanded: bool,
        at: String,
    },
    /// Phase notes (repair reason + attempt) and sys/error lines.
    Note {
        id: u64,
        agent: Option<String>,
        text: String,
        err: bool,
        at: String,
    },
}
impl Act {
    pub fn id(&self) -> u64 {
        match self {
            Act::Req { id, .. }
            | Act::Assistant { id, .. }
            | Act::Reason { id, .. }
            | Act::Tool { id, .. }
            | Act::Note { id, .. } => *id,
        }
    }
    /// Full text for the detail/transcript view — captured data, never
    /// the shortened preview.
    pub fn detail(&self) -> String {
        match self {
            Act::Assistant { text, .. } | Act::Reason { text, .. } => text.clone(),
            Act::Tool {
                name,
                summary,
                result,
                truncated,
                dropped,
                ..
            } => {
                let mut s = format!("{name}: {summary}\n\n{result}");
                if *truncated {
                    s.push_str("\n\n[captured output truncated at the capture cap — the omitted portion was never retained]");
                }
                if *dropped > 0 {
                    s.push_str(&format!("\n\n[{dropped} live-preview chunks dropped — the captured result above is unaffected]"));
                }
                s
            }
            Act::Req { agent, req, ms, .. } => format!("{agent} request #{req} — {ms}ms"),
            Act::Note { text, .. } => text.clone(),
        }
    }
}

/// One submitted task = one activity group. While running, items stream
/// live; on success the group collapses to a summary (task + final answer
/// stay visible). Failures never auto-collapse.
#[derive(Clone)]
pub struct ActGroup {
    pub id: u64,
    /// The submitted task ("" for implicit/session groups).
    pub task: String,
    pub at: String,
    pub started: Instant,
    pub done: bool,
    pub failed: bool,
    pub outcome: String,
    /// User-forced open — overrides auto-collapse until closed.
    pub expanded: bool,
    /// User-forced closed — allowed even on failure (still shows the
    /// red one-line outcome, never hidden silently).
    pub collapsed: bool,
    pub items: Vec<Act>,
    pub dur_ms: u128,
    pub reqs: u32,
    pub tools_ok: u32,
    /// Real failures: nonzero exit, runtime error, timeout.
    pub tools_bad: u32,
    /// Non-failures that still aren't ok: denied/skipped/intercepted/
    /// cancelled — counted separately so "1 denied" never reads as a
    /// green "1 tool" nor a red "1 failed".
    pub tools_other: u32,
}
impl ActGroup {
    /// Effective fold state: running → open; failed → open unless the
    /// user closed it; done-ok → collapsed unless manually expanded.
    pub fn folded(&self) -> bool {
        if !self.done {
            return false;
        }
        if self.expanded {
            return false;
        }
        if self.failed {
            return self.collapsed;
        }
        true
    }
    /// Deterministic one-line summary — counts/duration, no LLM text.
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("{} req", self.reqs)];
        if self.tools_ok > 0 {
            parts.push(format!(
                "{} tool{} ok",
                self.tools_ok,
                if self.tools_ok == 1 { "" } else { "s" }
            ));
        }
        if self.tools_bad > 0 {
            parts.push(format!("{} failed", self.tools_bad));
        }
        if self.tools_other > 0 {
            parts.push(format!("{} denied/skipped", self.tools_other));
        }
        parts.push(format!("{}s", self.dur_ms / 1000));
        parts.join(" · ")
    }
}

/// Normalize a drag's two endpoints into (top-left → bottom-right).
fn norm_sel(a: (usize, usize), b: (usize, usize)) -> (usize, usize, usize, usize) {
    if a.0 < b.0 || (a.0 == b.0 && a.1 <= b.1) {
        (a.0, a.1, b.0, b.1)
    } else {
        (b.0, b.1, a.0, a.1)
    }
}

/// Wall-clock HH:MM UTC label for chat items — dim, and honest about TZ.
pub fn now_hm() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{:02}:{:02}Z", (secs / 3600) % 24, (secs / 60) % 60)
}

#[derive(Clone)]
pub struct TaskRow {
    pub id: String,
    pub status: String,
    pub owned: String,
    pub objective: String,
    pub sha: String,
}

pub enum Modal {
    Commands {
        filter: Buf,
        sel: usize,
    },
    Provider(ProvForm),
    Login(LoginDialog),
    Picker(Picker),
    Permission {
        id: u64,
        agent: String,
        summary: String,
        reply: UnboundedSender<GateChoice>,
    },
    ConfirmMission {
        id: String,
    },
    ConfirmLocalAccess,
    ConfirmTest {
        name: String,
    }, // warn: probe costs one small request
    Text {
        title: String,
        buf: Buf,
        target: TextTarget,
    },
    /// Full-details/transcript viewer for one activity item or run group.
    /// Shows captured records (bounded excerpts), not display previews.
    View {
        title: String,
        text: String,
        scroll: usize,
    },
    Help,
}

#[derive(Clone, PartialEq)]
pub enum TextTarget {
    Workspace,
    Acceptance(Option<usize>),
    RequestLimit,
    WebKey,
}

pub struct LoginDialog {
    pub request: u64,
    pub provider: crate::auth::LoginProvider,
    pub prompt: Option<crate::auth::login::Prompt>,
    pub input: Buf,
    pub submitted: bool,
    pub status: String,
}

/// Side-effect the loop must execute — keeps App pure.
pub enum Effect {
    SignIn {
        provider: crate::auth::LoginProvider,
        request: u64,
    },
    SignInInput {
        request: u64,
        input: String,
    },
    CancelSignIn {
        request: u64,
    },
    SendTask {
        task: String,
        mode: Mode,
        run: u64,
    },
    RunMission {
        task: String,
        run: u64,
        resume: Option<String>,
    },
    ListMissions {
        request: u64,
    },
    Stop,
    Quit,
    /// Run one tiny web search to verify the service + credentials.
    TestWeb,
    SaveProfile {
        name: String,
        keep_key: bool,
        base_url: String,
        model: String,
        key_env: Option<String>,
        key: Option<String>,
        store: Store,
        /// Some("codex-oauth") = OAuth-backed profile (no base_url/key);
        /// None = standard chat-completions profile.
        kind: Option<String>,
    },
    SaveUi,
    /// Export this session's journals to a sanitized report file.
    ExportRun,
    ShowMcp,
    ListSessions {
        request: u64,
    },
    ResumeSession {
        id: String,
    },
    FetchModels {
        transport: config::Transport,
        base_url: String,
        key: Option<String>,
        request: u64,
    },
    Probe {
        transport: config::Transport,
        name: String,
        base_url: String,
        model: String,
        key: Option<String>,
    },
    KeyringStore {
        profile: String,
        key: String,
    },
    /// Write text to the local clipboard (OSC52 — reaches the SSH
    /// client's machine through the terminal).
    Clip(String),
    /// Enable/disable terminal mouse capture (live settings toggle).
    Mouse(bool),
}

#[derive(Debug, Clone, Copy)]
pub struct MissionMeter {
    pub seconds: u64,
    pub used: usize,
    pub limit: usize,
    pub repairs: usize,
    pub completed: usize,
    pub total: usize,
}

pub struct App {
    pub screen: Screen,
    pub tab: Tab,
    pub sidebar: bool,
    /// Last terminal size; shared layout keeps anchors valid as input grows.
    pub viewport: std::cell::Cell<ratatui::layout::Rect>,
    pub mode: Mode,
    pub input: Buf,
    pub(super) suggestion: usize,
    dismiss_suggestions: bool,
    /// Activity transcript: one group per submitted run. Display state
    /// (folding, live previews) lives here only — model-visible history
    /// and journals are untouched by expansion/collapse.
    pub groups: Vec<ActGroup>,
    /// Run-id counter — each submitted task gets the next one.
    pub next_run: u64,
    /// Stable per-item id counter (navigation + scroll anchor).
    next_item: u64,
    /// Activity-navigation mode: Tab on Chat focuses the transcript;
    /// Enter/Space expand, 'v' opens the detail view, Esc/Tab return.
    pub nav: bool,
    /// Index into the focusable list (transcript order).
    pub nav_sel: usize,
    /// Reasoning display preference (persisted via [ui]).
    pub reasoning: ReasonPref,
    /// Scroll offset in rows from the bottom; 0 = follow live output.
    pub scroll: usize,
    /// Independent top-row offsets for Tasks, Changes, and Usage.
    pub panel_scroll: [std::cell::Cell<usize>; 3],
    pub panel_max_scroll: [std::cell::Cell<usize>; 3],
    /// Anchor while scrolled: (group id, item id, rows-into-block) of the
    /// top visible row — survives folding, appends, and resizes.
    anchor: Option<(u64, Option<u64>, usize)>,
    /// Last rendered chat viewport, for anchor math. Set by the renderer.
    pub view_w: std::cell::Cell<usize>,
    pub view_h: std::cell::Cell<usize>,
    /// Frame hitmap for mouse dispatch — rebuilt every draw.
    pub hits: std::cell::RefCell<Vec<HitZone>>,
    /// Chat inner rect + top transcript row, for hit/selection mapping.
    pub chat_geom: std::cell::Cell<ChatGeom>,
    /// Mouse capture on/off (persisted [ui] mouse; default on).
    /// Off = terminal keeps native click-drag selection.
    pub mouse: bool,
    /// Button-press cell — distinguishes click from drag on release.
    down: Option<(u16, u16)>,
    /// Selection anchor in transcript (row, col) while dragging.
    sel_anchor: Option<(usize, usize)>,
    /// Active text selection in transcript coords:
    /// (start_row, start_col, end_row, end_col) — normalized.
    pub sel: Option<(usize, usize, usize, usize)>,
    pub tasks: Vec<TaskRow>,
    pub changes: Vec<String>,
    pub diff_text: String,
    pub diff_stale: bool,
    pub accepted_sha: Option<String>,
    pub candidate_base: Option<String>,
    pub audit: Option<String>,
    pub usage: BTreeMap<(String, String), UsageTotals>, // (agent, model) → totals
    pub last_requests: BTreeMap<String, crate::events::RequestDetails>,
    pub resume_pending: bool,
    pub profiles: BTreeMap<String, ProfileCfg>,
    pub signed_in: std::collections::BTreeSet<String>,
    pub session_keys: BTreeMap<String, String>,
    pub ui: UiSettings,
    pub workspace: PathBuf,
    pub running: bool,
    pub stage: String,
    pub mission_progress: Option<MissionMeter>,
    pub mission_checks: std::collections::VecDeque<(bool, String)>,
    pub checks_omitted: usize,
    pub started: Option<Instant>,
    pub outcome: String,
    pub modal: Option<Modal>,
    pub dialog_scroll: std::cell::Cell<usize>,
    pub dialog_max_scroll: std::cell::Cell<usize>,
    pub form_stash: Option<ProvForm>,
    pub settings_sel: usize,
    pub status: String,
    pub cancel: Arc<tokio::sync::Notify>,
    pub stop_flag: Arc<AtomicBool>,
    pub effects: Vec<Effect>,
    pub keyring_ok: bool,
    /// Session-scoped auto-approval flag, shared live with every spawned
    /// gate. Raised by [a] on a permission modal or the Settings toggle;
    /// cleared by the toggle, workspace change, and restart. Never
    /// persisted — every launch starts in Ask.
    pub auto: Arc<AtomicBool>,
    /// Web research service (None = disabled/unavailable).
    pub web: Option<Arc<crate::web::WebService>>,
    pub web_access: crate::web::WebAccess,
    /// Optional Exa API key — session memory only, keychain when usable.
    pub web_key: Option<String>,
    pub web_key_env: Option<String>,
    /// This TUI session's journal dir (~/.local/share/sui/runs/<id>) —
    /// the exportable run unit. None in tests.
    pub run_dir: Option<PathBuf>,
    /// Permission asks that arrived while one was already open — a
    /// mission can have several workers wanting approval at once.
    /// Replies stay parked here; nothing is denied by overwrite.
    pub pending_perms: std::collections::VecDeque<(
        u64,
        String,
        String,
        tokio::sync::mpsc::UnboundedSender<crate::events::GateChoice>,
    )>,
    /// Submitted tasks, oldest first — Up recalls when input is empty.
    pub history: Vec<String>,
    pub hist_i: Option<usize>,
    /// Physical keys currently held (Press seen, no Release yet). Used to
    /// deduplicate permission decisions: a Release only counts as a
    /// decision when no matching Press is outstanding — so on terminals
    /// reporting Press+Release, one physical keypress can never approve
    /// two consecutive prompts. Release-only transports (no Press ever
    /// seen) still work.
    held: std::collections::HashSet<KeyCode>,
    /// Motion policy and one-shot animation timestamps — presentation only.
    pub anim: super::fx::Anim,
}

impl App {
    /// Production constructor: real config + keyring.
    pub fn new(workspace: PathBuf) -> Self {
        Self::with_state(
            workspace,
            config::profiles(None).unwrap_or_default(),
            config::load_ui(),
        )
    }

    /// Injectable constructor — tests pass their own profiles/ui.
    pub fn with_state(
        workspace: PathBuf,
        profiles: BTreeMap<String, ProfileCfg>,
        ui: UiSettings,
    ) -> Self {
        let motion_pref = ui.motion.clone();
        let no_profiles = profiles.is_empty();
        // authoritative probe: NoEntry on reads proves nothing — a write
        // must round-trip before we call the keyring usable (headless
        // boxes report NoEntry forever and would silently drop keys).
        // Once per process: on a dbus-less box each secret-service call
        // can block tens of seconds, and probing per App would hang CI.
        static KEYRING_OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let keyring_ok = *KEYRING_OK.get_or_init(|| {
            // linux secret-service needs a session bus; without one the
            // dbus connect can block for a very long time on headless CI —
            // no probe at all, the verdict is already "unusable"
            #[cfg(target_os = "linux")]
            if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
                && std::env::var_os("XDG_RUNTIME_DIR").is_none()
            {
                return false;
            }
            // hard timeout: a wedged secret-service call must never stall
            // startup; the probe thread may linger blocked, that's fine
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(
                    keyring::Entry::new("sui", "__probe__")
                        .and_then(|e| {
                            e.set_password("x")?;
                            let _ = e.delete_credential();
                            Ok(())
                        })
                        .is_ok(),
                );
            });
            rx.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap_or(false)
        });
        let ui_web_access = super::settings::web_access(&ui).0;
        let ui_web_key_env = ui.web_key_env.clone();
        let mut session_keys = BTreeMap::new();
        let mut web_key = None;
        if keyring_ok {
            // Bounded batch: a keyring that probed OK can still stall
            // per-entry reads (locked vault, re-auth prompt). One worker
            // thread reads every entry sequentially; we collect whatever
            // arrives inside a shared deadline — missing entries behave
            // exactly like NoEntry (session-only), never a startup hang.
            let (tx, rx) = std::sync::mpsc::channel();
            // Keep the web service and provider slots separate even for
            // a profile literally called "web". Read the old web slot first
            // only if no profile claims it.
            let mut names: Vec<_> = profiles
                .iter()
                .filter_map(|(name, p)| Some((name.clone(), saved_slot(name, p)?, false)))
                .collect();
            if !profiles.contains_key("web") {
                names.push(("web".into(), "web".into(), true));
            }
            names.push(("svc:web".into(), "svc:web".into(), true));
            std::thread::spawn(move || {
                for (name, slot, is_web) in names {
                    let r = keyring::Entry::new("sui", &slot)
                        .and_then(|e| e.get_password())
                        .ok();
                    if tx.send((name, is_web, r)).is_err() {
                        return;
                    }
                }
            });
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(rem) {
                    // namespaced slot wins over the legacy fallback —
                    // a present svc:web key overrides, an absent one
                    // doesn't clobber a migrated value
                    Ok((_, true, k)) => {
                        if k.is_some() {
                            web_key = k;
                        }
                    }
                    Ok((n, false, Some(k))) => {
                        session_keys.insert(n, k);
                    }
                    Ok(_) => {}      // entry absent — same as NoEntry
                    Err(_) => break, // deadline hit or worker finished
                }
            }
        }
        let mut app = Self {
            signed_in: [
                crate::auth::LoginProvider::Codex,
                crate::auth::LoginProvider::Copilot,
            ]
            .into_iter()
            .filter(|p| p.session_exists())
            .map(|p| p.id().to_string())
            .collect(),
            screen: if no_profiles {
                Screen::Setup
            } else {
                Screen::Main
            },
            tab: Tab::Chat,
            sidebar: ui.mode.as_deref() == Some("mission"),
            viewport: std::cell::Cell::new(ratatui::layout::Rect::new(0, 0, 80, 24)),
            mode: match ui.mode.as_deref() {
                Some("mission") => Mode::Mission,
                _ => Mode::Solo,
            },
            input: Buf::new(),
            suggestion: 0,
            dismiss_suggestions: false,
            groups: {
                // session group 0: runtime notes, never collapses
                let mut g = ActGroup {
                    id: 0,
                    task: String::new(),
                    at: now_hm(),
                    started: Instant::now(),
                    done: false,
                    failed: false,
                    outcome: String::new(),
                    expanded: true,
                    collapsed: false,
                    items: vec![],
                    dur_ms: 0,
                    reqs: 0,
                    tools_ok: 0,
                    tools_bad: 0,
                    tools_other: 0,
                };
                g.id = 0;
                vec![g]
            },
            next_run: 0,
            next_item: 1,
            nav: false,
            nav_sel: 0,
            reasoning: match ui.reasoning.as_deref() {
                Some("hidden") => ReasonPref::Hidden,
                Some("expanded") => ReasonPref::Expanded,
                _ => ReasonPref::Auto,
            },
            scroll: 0,
            panel_scroll: std::array::from_fn(|_| std::cell::Cell::new(0)),
            panel_max_scroll: std::array::from_fn(|_| std::cell::Cell::new(0)),
            anchor: None,
            view_w: std::cell::Cell::new(80),
            view_h: std::cell::Cell::new(20),
            hits: std::cell::RefCell::new(Vec::new()),
            chat_geom: std::cell::Cell::new(ChatGeom::default()),
            mouse: ui.mouse.unwrap_or(true),
            down: None,
            sel_anchor: None,
            sel: None,
            tasks: vec![],
            changes: vec![],
            diff_text: String::new(),
            diff_stale: true,
            accepted_sha: None,
            candidate_base: None,
            audit: None,
            usage: BTreeMap::new(),
            last_requests: BTreeMap::new(),
            resume_pending: false,
            profiles,
            session_keys,
            ui,
            workspace,
            running: false,
            mission_progress: None,
            mission_checks: Default::default(),
            checks_omitted: 0,
            stage: "idle".into(),
            started: None,
            outcome: String::new(),
            modal: if no_profiles {
                Some(Modal::Picker(Picker {
                    title: "add a provider".into(),
                    items: ProvType::ALL
                        .iter()
                        .map(|t| PickerItem::plain(t.name()))
                        .collect(),
                    filter: Buf::new(),
                    sel: 0,
                    target: PickTarget::NewProvider,
                    loading: false,
                    catalog_request: None,
                }))
            } else {
                None
            },
            dialog_scroll: std::cell::Cell::new(0),
            dialog_max_scroll: std::cell::Cell::new(0),
            form_stash: None,
            settings_sel: 1,
            status: String::new(),
            cancel: Arc::new(tokio::sync::Notify::new()),
            stop_flag: Arc::new(AtomicBool::new(false)),
            effects: vec![],
            keyring_ok,
            auto: Arc::new(AtomicBool::new(false)),
            web: None,
            // [ui] web_access wins; absent → inherit [web].access so a
            // config-set policy isn't silently reset by opening the TUI.
            web_access: ui_web_access,
            web_key_env: ui_web_key_env,
            web_key,
            run_dir: None,
            pending_perms: Default::default(),
            history: Vec::new(),
            hist_i: None,
            held: std::collections::HashSet::new(),
            anim: super::fx::Anim::new(motion_pref.as_deref()),
        };
        app.rebuild_web();
        app
    }

    // ── model resolution ────────────────────────────────────────────
    /// A login or save also reloads edits made by other windows. A cached
    /// secret must not follow a reused profile name to another destination.
    pub(super) fn replace_profiles(&mut self, profiles: BTreeMap<String, ProfileCfg>) {
        self.session_keys.retain(|name, _| {
            let (Some(old), Some(new)) = (self.profiles.get(name), profiles.get(name)) else {
                return false;
            };
            provider_url(old).is_some_and(|url| provider_url(new).as_ref() == Some(&url))
                && old.keyring == new.keyring
                && old.key_env == new.key_env
                && old.api_key == new.api_key
        });
        self.profiles = profiles;
    }

    pub(super) fn matches_server(&self, name: &str, url: &str) -> bool {
        self.profiles.get(name).and_then(provider_url).as_deref()
            == Some(url.trim().trim_end_matches('/'))
    }

    /// Resolve a profile into a concrete (base_url, key, model). Session
    /// keys override env; nothing is persisted here.
    pub fn resolve(&self, name: &str) -> Option<(String, Option<String>, String)> {
        let p = self.profiles.get(name)?;
        let transport = config::Transport::from_kind(p.kind.as_deref()).ok()?;
        let key = self
            .session_keys
            .get(name)
            .cloned()
            .or_else(|| p.key_env.as_deref().and_then(|e| std::env::var(e).ok()))
            .or_else(|| p.api_key.clone());
        Some((
            if transport == config::Transport::Chatgpt {
                format!("chatgpt://{name}")
            } else {
                transport.resolve_url(p.base_url.as_deref())
            },
            if transport.is_account() { None } else { key },
            p.model.clone().unwrap_or_else(|| transport.default_model()),
        ))
    }

    pub fn role_profile(&self, r: Role) -> Option<String> {
        super::settings::resolve_role(&self.ui, &self.profiles, r)
            .0
            .map(str::to_owned)
    }

    pub fn model_for_role(&self, role: Role) -> Option<&str> {
        super::settings::role_model(&self.ui, role).or_else(|| {
            let name = super::settings::resolve_role(&self.ui, &self.profiles, role).0?;
            self.profiles.get(name)?.model.as_deref()
        })
    }

    // ── event application ───────────────────────────────────────────
    /// Bounded display state; full evidence lives in the journals.
    const GROUP_CAP: usize = 60;
    /// Items per group (display only — never a capture limit).
    const ITEM_CAP: usize = 400;
    /// Live-preview tail kept per running tool (bytes).
    const LIVE_CAP: usize = 12_000;

    fn next_id(&mut self) -> u64 {
        let i = self.next_item;
        self.next_item += 1;
        i
    }

    /// Group index for a run id — created lazily so late events still
    /// land in the right place (session group 0 catches run-less noise).
    fn group_for(&mut self, run: u64) -> usize {
        if let Some(i) = self.groups.iter().position(|g| g.id == run) {
            return i;
        }
        self.groups.push(ActGroup {
            id: run,
            task: String::new(),
            at: now_hm(),
            started: Instant::now(),
            done: false,
            failed: false,
            outcome: String::new(),
            expanded: false,
            collapsed: false,
            items: vec![],
            dur_ms: 0,
            reqs: 0,
            tools_ok: 0,
            tools_bad: 0,
            tools_other: 0,
        });
        self.groups.len() - 1
    }

    fn find_item(
        items: &mut [Act],
        agent: &str,
        req: u64,
        call: Option<&str>,
        want: u8,
    ) -> Option<usize> {
        items.iter_mut().rposition(|it| match (it, want) {
            (
                Act::Req {
                    agent: a,
                    req: r,
                    done,
                    ..
                },
                0,
            ) => *a == agent && *r == req && !*done,
            (
                Act::Assistant {
                    agent: a, req: r, ..
                },
                1,
            ) => *a == agent && *r == req,
            (
                Act::Reason {
                    agent: a, req: r, ..
                },
                2,
            ) => *a == agent && *r == req,
            (
                Act::Tool {
                    agent: a,
                    call: c,
                    status,
                    ..
                },
                3,
            ) => *a == agent && Some(c.as_str()) == call && status.is_none(),
            _ => false,
        })
    }

    pub fn apply_event(&mut self, e: UiEvent) {
        match e {
            UiEvent::ReqStart { run, agent, req } => {
                let id = self.next_id();
                let g = self.group_for(run);
                let items = &mut self.groups[g].items;
                if items.len() >= Self::ITEM_CAP {
                    items.remove(0);
                }
                items.push(Act::Req {
                    id,
                    agent,
                    req,
                    done: false,
                    had_output: false,
                    ms: 0,
                });
            }
            UiEvent::Delta {
                run,
                agent,
                req,
                text,
            } => {
                let g = self.group_for(run);
                let items = &mut self.groups[g].items;
                if let Some(i) = Self::find_item(items, &agent, req, None, 0) {
                    if let Act::Req { had_output, .. } = &mut items[i] {
                        *had_output = true;
                    }
                }
                if let Some(r) = Self::find_item(items, &agent, req, None, 2) {
                    if let Act::Reason { done, .. } = &mut items[r] {
                        *done = true; // content following reasoning ends the block
                    }
                }
                match Self::find_item(items, &agent, req, None, 1) {
                    Some(i) => {
                        if let Act::Assistant { text: t, .. } = &mut items[i] {
                            t.push_str(&text);
                        }
                    }
                    None => {
                        let id = self.next_id();
                        let items = &mut self.groups[g].items;
                        if items.len() >= Self::ITEM_CAP {
                            items.remove(0);
                        }
                        items.push(Act::Assistant {
                            id,
                            agent,
                            req,
                            text,
                            done: false,
                            at: now_hm(),
                        });
                    }
                }
            }
            UiEvent::Reason {
                run,
                agent,
                req,
                text,
            } => {
                let g = self.group_for(run);
                let items = &mut self.groups[g].items;
                if let Some(i) = Self::find_item(items, &agent, req, None, 0) {
                    if let Act::Req { had_output, .. } = &mut items[i] {
                        *had_output = true;
                    }
                }
                match Self::find_item(items, &agent, req, None, 2) {
                    Some(i) => {
                        if let Act::Reason { text: t, .. } = &mut items[i] {
                            t.push_str(&text);
                        }
                    }
                    None => {
                        let id = self.next_id();
                        let items = &mut self.groups[g].items;
                        if items.len() >= Self::ITEM_CAP {
                            items.remove(0);
                        }
                        items.push(Act::Reason {
                            id,
                            agent,
                            req,
                            text,
                            done: false,
                            expanded: false,
                            at: now_hm(),
                        });
                    }
                }
            }
            UiEvent::ReqDone {
                run,
                agent,
                req,
                ms,
                ..
            } => {
                let g = self.group_for(run);
                self.groups[g].reqs += 1;
                let items = &mut self.groups[g].items;
                for it in items.iter_mut() {
                    match it {
                        Act::Req {
                            agent: a,
                            req: r,
                            done,
                            ms: m,
                            ..
                        } if *a == agent && *r == req => {
                            *done = true;
                            *m = ms;
                        }
                        Act::Assistant {
                            agent: a,
                            req: r,
                            done,
                            ..
                        } if *a == agent && *r == req => {
                            *done = true;
                        }
                        Act::Reason {
                            agent: a,
                            req: r,
                            done,
                            ..
                        } if *a == agent && *r == req => {
                            *done = true;
                        }
                        _ => {}
                    }
                }
            }
            UiEvent::ToolStart {
                run,
                agent,
                req: _,
                call,
                name,
                summary,
            } => {
                let id = self.next_id();
                let g = self.group_for(run);
                let items = &mut self.groups[g].items;
                if items.len() >= Self::ITEM_CAP {
                    items.remove(0);
                }
                items.push(Act::Tool {
                    id,
                    agent,
                    call,
                    name,
                    summary,
                    status: None,
                    exit: None,
                    result: String::new(),
                    truncated: false,
                    dropped: 0,
                    live: String::new(),
                    ms: 0,
                    expanded: false,
                    at: now_hm(),
                });
            }
            UiEvent::ToolOut {
                run,
                agent,
                call,
                err: _,
                text,
            } => {
                let g = self.group_for(run);
                let items = &mut self.groups[g].items;
                if let Some(i) = Self::find_item(items, &agent, 0, Some(&call), 3) {
                    if let Act::Tool { live, .. } = &mut items[i] {
                        live.push_str(&text);
                        if live.len() > Self::LIVE_CAP {
                            let start = crate::context::floor_char_boundary(
                                live,
                                live.len() - Self::LIVE_CAP,
                            );
                            live.drain(..start);
                        }
                    }
                }
            }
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
            } => {
                let g = self.group_for(run);
                match status {
                    crate::events::ToolStatus::Ok => self.groups[g].tools_ok += 1,
                    // real failures only — denied/skipped/intercepted/
                    // cancelled are user/plane choices, not command errors
                    crate::events::ToolStatus::Failed
                    | crate::events::ToolStatus::Error
                    | crate::events::ToolStatus::Timeout => self.groups[g].tools_bad += 1,
                    _ => self.groups[g].tools_other += 1,
                }
                let items = &mut self.groups[g].items;
                let at = now_hm();
                match Self::find_item(items, &agent, 0, Some(&call), 3) {
                    Some(i) => {
                        if let Act::Tool {
                            status: s,
                            exit: x,
                            result: r,
                            truncated: tr,
                            dropped: d,
                            ms: m,
                            ..
                        } = &mut items[i]
                        {
                            *s = Some(status);
                            *x = exit;
                            *r = result;
                            *tr = truncated;
                            *d = dropped;
                            *m = ms;
                        }
                    }
                    // no ToolStart seen — the call never executed (denied,
                    // skipped, intercepted); create it already-finished
                    None => {
                        let id = self.next_id();
                        let items = &mut self.groups[g].items;
                        if items.len() >= Self::ITEM_CAP {
                            items.remove(0);
                        }
                        items.push(Act::Tool {
                            id,
                            agent,
                            call,
                            name,
                            summary, // denied/skipped rows show what was refused
                            status: Some(status),
                            exit,
                            result,
                            truncated,
                            dropped,
                            live: String::new(),
                            ms,
                            expanded: false,
                            at,
                        });
                    }
                }
            }
            UiEvent::Usage {
                agent,
                model,
                input,
                cached,
                written,
                output,
                complete,
                request,
                ..
            } => {
                self.usage
                    .entry((agent.clone(), model))
                    .or_default()
                    .add_request(
                        &crate::types::Usage {
                            input_tokens: input,
                            cache_read_tokens: cached,
                            cache_write_tokens: written,
                            output_tokens: output,
                            complete,
                            estimated: false,
                        },
                        request.as_ref(),
                        self.last_requests.get(&agent),
                    );
                if let Some(request) = request {
                    self.last_requests.insert(agent, request);
                }
            }
            UiEvent::Permission {
                id,
                agent,
                summary,
                reply,
                ..
            } => {
                // Park the ask while ANY modal is open — not just a
                // Permission. Replacing e.g. a provider form would drop
                // its state AND the next keystrokes meant for it would
                // become permission decisions (`a` = session-approve).
                if self.modal.is_some() {
                    self.pending_perms.push_back((id, agent, summary, reply));
                } else {
                    self.dialog_scroll.set(0);
                    self.modal = Some(Modal::Permission {
                        id,
                        agent,
                        summary,
                        reply,
                    });
                }
            }
            UiEvent::Phase { run, agent, text } => {
                let id = self.next_id();
                let g = self.group_for(run);
                let items = &mut self.groups[g].items;
                if items.len() >= Self::ITEM_CAP {
                    items.remove(0);
                }
                items.push(Act::Note {
                    id,
                    agent: Some(agent),
                    text,
                    err: false,
                    at: now_hm(),
                });
            }
            UiEvent::MissionResult {
                run,
                outcome,
                branch,
                accepted_sha,
                run_dir,
            } => {
                self.apply_event(UiEvent::Phase {
                    run,
                    agent: "mission".into(),
                    text: crate::mission::chat::summary(
                        &outcome,
                        branch.as_deref(),
                        accepted_sha.as_deref(),
                        &run_dir,
                    ),
                });
            }
            UiEvent::MissionCheck {
                run,
                kind,
                command,
                ok,
                elapsed_ms,
            } => {
                let text = format!(
                    "{kind} {} ({elapsed_ms}ms) · {command}",
                    if ok { "passed" } else { "failed" }
                );
                if self.mission_checks.len() == 40 {
                    self.mission_checks.pop_front();
                    self.checks_omitted += 1;
                }
                self.mission_checks.push_back((ok, preview_text(&text)));
                self.apply_event(UiEvent::Phase {
                    run,
                    agent: "mission".into(),
                    text,
                });
            }
            UiEvent::MissionProgress {
                seconds,
                used,
                limit,
                repairs,
                completed,
                total,
                ..
            } => {
                self.mission_progress = Some(MissionMeter {
                    seconds,
                    used,
                    limit,
                    repairs,
                    completed,
                    total,
                });
            }
            UiEvent::MissionState(s) => {
                self.stage = s;
            }
            UiEvent::TaskRows(v) => {
                self.tasks = v
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|t| TaskRow {
                        id: t["id"].as_str().unwrap_or("?").into(),
                        objective: t["objective"].as_str().unwrap_or_default().into(),
                        status: t["status"].as_str().unwrap_or("planned").into(),
                        owned: t["owned_paths"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|p| p.as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                        sha: t["sha"].as_str().unwrap_or("").chars().take(8).collect(),
                    })
                    .collect();
            }
            UiEvent::ChangeSet { files, sha, base } => {
                self.candidate_base = Some(base);
                self.diff_text.clear();
                self.changes = files;
                self.accepted_sha = sha;
                self.diff_stale = true;
            }
            UiEvent::AuditResult(v) => {
                self.audit = Some(review_summary(&v));
            }
            UiEvent::RunDone {
                run,
                outcome,
                accepted_sha,
            } => {
                self.running = false;
                self.diff_stale = true;
                if matches!(
                    self.status.as_str(),
                    "stopping…" | "stop the current task first"
                ) || self.status.starts_with("run in progress —")
                {
                    self.status.clear();
                }
                // pending permission asks deliberately survive run end —
                // never auto-decide or hide a prompt (pinned by
                // transcript_permission_never_hidden)
                self.outcome = outcome.clone();
                if let Some(s) = accepted_sha {
                    self.accepted_sha = Some(s);
                }
                let id = self.next_id();
                let g = self.group_for(run);
                let grp = &mut self.groups[g];
                grp.done = true;
                grp.failed = !matches!(outcome.as_str(), "done" | "accepted");
                grp.outcome = outcome.clone();
                grp.dur_ms = grp.started.elapsed().as_millis();
                // Keep the full outcome in state/export, but don't repeat
                // an error already shown immediately above this summary.
                let reported = grp.items.last().is_some_and(
                    |item| matches!(item, Act::Note { text, err: true, .. } if text == &outcome),
                );
                let summary = if reported && outcome.starts_with("error:") {
                    "error"
                } else {
                    outcome.as_str()
                };
                if grp.items.len() >= Self::ITEM_CAP {
                    grp.items.remove(0);
                }
                grp.items.push(Act::Note {
                    id,
                    agent: None,
                    text: format!("run finished: {summary}"),
                    err: grp.failed,
                    at: now_hm(),
                });
            }
            UiEvent::Error { run, agent, msg } => {
                let g = self.group_for(run);
                let text = format!("error: {msg}");
                // Agent and launcher both report request failures. Collapse
                // only consecutive identical reports for the same agent/run.
                if self.groups[g].items.last().is_some_and(|item| {
                    matches!(item, Act::Note { agent: Some(a), text: t, err: true, .. }
                        if a == &agent && t == &text)
                }) {
                    return;
                }
                let id = self.next_id();
                let items = &mut self.groups[g].items;
                if items.len() >= Self::ITEM_CAP {
                    items.remove(0);
                }
                items.push(Act::Note {
                    id,
                    agent: Some(agent),
                    text,
                    err: true,
                    at: now_hm(),
                });
            }
        }
        // oldest folded groups drop first when over the group cap —
        // the session group and anything running always stay
        while self.groups.len() > Self::GROUP_CAP {
            if let Some(i) = self.groups.iter().position(|g| g.id != 0 && g.done) {
                self.groups.remove(i);
            } else {
                break;
            }
        }
        self.fix_anchor();
    }

    // ── scroll anchoring ────────────────────────────────────────────
    /// Capture the top visible row's (group, item, offset) so folding,
    /// appends, and resizes can restore the same visual position.
    fn capture_anchor(&mut self) {
        let rows = super::transcript::rows(self, self.view_w.get());
        let h = self.view_h.get().max(1);
        let total = rows.len();
        if total == 0 {
            return;
        }
        let top = total
            .saturating_sub(h)
            .saturating_sub(self.scroll)
            .min(total - 1);
        let owner = rows[top].owner;
        let start = rows.iter().position(|r| r.owner == owner).unwrap_or(top);
        self.anchor = Some((owner.0, owner.1, top - start));
    }

    /// After content changes, restore scroll so the anchored row stays
    /// put. No-op while following (scroll == 0) or when the anchored
    /// item left the display buffer.
    fn fix_anchor(&mut self) {
        if self.scroll == 0 {
            self.anchor = None;
            return;
        }
        let rows = super::transcript::rows(self, self.view_w.get());
        let total = rows.len();
        let h = self.view_h.get().max(1);
        self.scroll = self.scroll.min(total.saturating_sub(h));
        let Some((g, i, off)) = self.anchor else {
            return;
        };
        if let Some(idx) = rows.iter().position(|r| r.owner == (g, i)) {
            let top = idx + off;
            self.scroll = total.saturating_sub(h).saturating_sub(top.min(total));
        }
    }

    /// Scroll by `d` rows (positive = up). Entering scrolled state
    /// captures the anchor so later appends don't shift the viewport.
    /// One projection per tick — the anchor always refers to the
    /// post-scroll top row.
    pub fn scroll_by(&mut self, d: isize) {
        self.scroll = if d > 0 {
            self.scroll.saturating_add(d as usize)
        } else {
            self.scroll.saturating_sub((-d) as usize)
        };
        let max = super::transcript::rows(self, self.view_w.get())
            .len()
            .saturating_sub(self.view_h.get().max(1));
        self.scroll = self.scroll.min(max);
        if self.scroll == 0 {
            self.anchor = None;
        } else {
            self.capture_anchor();
        }
    }

    pub fn panel_scroll_index(&self) -> Option<usize> {
        match self.tab {
            Tab::Tasks => Some(0),
            Tab::Changes => Some(1),
            Tab::Usage => Some(2),
            _ => None,
        }
    }

    fn scroll_panel(&self, delta: isize) {
        if let Some(i) = self.panel_scroll_index() {
            self.panel_scroll[i].set(
                self.panel_scroll[i]
                    .get()
                    .min(self.panel_max_scroll[i].get())
                    .saturating_add_signed(delta)
                    .min(self.panel_max_scroll[i].get()),
            );
        }
    }

    /// Bring the selected activity into view without jumping if already visible.
    fn reveal_navigation(&mut self) {
        let targets = self.focusables();
        self.nav_sel = self.nav_sel.min(targets.len().saturating_sub(1));
        let Some(&(group, item)) = targets.get(self.nav_sel) else {
            return;
        };
        let owner = (
            self.groups[group].id,
            item.map(|i| self.groups[group].items[i].id()),
        );
        let rows = super::transcript::rows(self, self.view_w.get());
        let Some(row) = rows.iter().position(|r| {
            r.owner == owner && r.line.spans.iter().any(|s| !s.content.trim().is_empty())
        }) else {
            return;
        };
        let height = self.view_h.get().max(1);
        let max = rows.len().saturating_sub(height);
        let top = max.saturating_sub(self.scroll);
        let target_top = if row < top {
            row
        } else if row >= top + height {
            row + 1 - height
        } else {
            top
        };
        self.scroll = max.saturating_sub(target_top);
        if self.scroll == 0 {
            self.anchor = None;
        } else {
            self.capture_anchor();
        }
    }

    /// Back to live output.
    pub fn follow(&mut self) {
        self.scroll = 0;
        self.anchor = None;
    }

    // ── mouse ────────────────────────────────────────────────────────
    /// Mouse event → state. Click dispatches through the same code paths
    /// as keys; drag on the transcript selects text, release copies via
    /// OSC52. Shift+drag never reaches us — terminals keep native select.
    pub fn mouse(&mut self, m: MouseEvent) {
        if !self.mouse {
            return;
        }
        self.clamp_detail_scroll();
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = matches!(m.kind, MouseEventKind::ScrollUp);
                // details modal scrolls with the wheel
                if let Some(Modal::View { scroll, .. }) = &mut self.modal {
                    *scroll = if up {
                        scroll.saturating_sub(3)
                    } else {
                        scroll.saturating_add(3)
                    };
                    self.clamp_detail_scroll();
                    return;
                }
                if matches!(self.modal, Some(Modal::Help | Modal::Permission { .. })) {
                    self.scroll_dialog(if up { -3 } else { 3 });
                    return;
                }
                if let Some(Modal::Picker(p)) = &mut self.modal {
                    p.sel = if up {
                        p.sel.saturating_sub(1)
                    } else {
                        (p.sel + 1).min(p.filtered().len().saturating_sub(1))
                    };
                    return;
                }
                if let Some(Modal::Commands { filter, sel }) = &mut self.modal {
                    *sel = if up {
                        sel.saturating_sub(1)
                    } else {
                        (*sel + 1).min(Command::matching(&filter.text()).len().saturating_sub(1))
                    };
                    return;
                }
                if self.modal.is_some() {
                    return;
                }
                match self.tab {
                    Tab::Chat => self.scroll_by(if up { 3 } else { -3 }),
                    // settings rows don't scroll — the wheel moves selection
                    Tab::Settings => self.settings_move(if up { -1 } else { 1 }),
                    _ => self.scroll_panel(if up { -3 } else { 3 }),
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.down = Some((m.column, m.row));
                self.sel = None;
                self.sel_anchor = if self.modal.is_none() && self.tab == Tab::Chat {
                    self.transcript_pos(m.column, m.row)
                } else {
                    None
                };
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.modal.is_none() && self.tab == Tab::Chat {
                    if let (Some(a), Some(b)) =
                        (self.sel_anchor, self.transcript_pos(m.column, m.row))
                    {
                        if a != b {
                            self.sel = Some(norm_sel(a, b));
                        }
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let down = self.down.take();
                self.sel_anchor = None;
                if self.sel.is_some() {
                    self.copy_selection();
                    return;
                }
                if down == Some((m.column, m.row)) {
                    self.click(m.column, m.row);
                }
            }
            _ => {}
        }
    }

    /// Screen cell → transcript (row, display col), clamped to the
    /// viewport so drags off the edge extend to the nearest row.
    fn transcript_pos(&self, col: u16, row: u16) -> Option<(usize, usize)> {
        let g = self.chat_geom.get();
        if g.w == 0 || g.h == 0 {
            return None;
        }
        if col < g.x || col >= g.x + g.w || row < g.y || row >= g.y + g.h {
            return None;
        }
        Some((g.top + (row - g.y) as usize, (col - g.x) as usize))
    }

    /// Single-cell click → hit-test the last drawn frame. Zones are
    /// registered body-first, modal-last — iterate in REVERSE so a
    /// modal zone wins over the transcript zone beneath it (otherwise
    /// permission buttons overlapping the chat pane are dead clicks).
    fn click(&mut self, col: u16, row: u16) {
        let hit = self
            .hits
            .borrow()
            .iter()
            .rev()
            .find(|z| z.has(col, row))
            .map(|z| z.hit);
        match hit {
            Some(Hit::Perm(c, zone_id)) => {
                // only a live Permission modal may be decided, and only
                // by a zone drawn FOR that ask — a stale zone from the
                // previous prompt must never decide the parked ask that
                // replaced it, nor eat a different modal entirely
                let live = matches!(
                    &self.modal,
                    Some(Modal::Permission { id, .. }) if *id == zone_id
                );
                if live {
                    if let Some(Modal::Permission { reply, .. }) = self.modal.take() {
                        self.modal = self.decide_perm(c, reply);
                    }
                }
            }
            Some(Hit::ProviderField(field)) => {
                if let Some(Modal::Provider(f)) = &mut self.modal {
                    if let Some(i) = f.fields().iter().position(|v| *v == field) {
                        f.focus = i;
                        if matches!(
                            field,
                            Field::Test
                                | Field::Save
                                | Field::Cancel
                                | Field::SignIn
                                | Field::Store
                                | Field::Auth
                                | Field::Model
                        ) {
                            self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                        }
                    }
                }
            }
            Some(Hit::PickerItem(i)) => {
                if let Some(Modal::Picker(p)) = &mut self.modal {
                    if matches!(
                        p.target,
                        PickTarget::Role(_) | PickTarget::ModelForRole(..) | PickTarget::ProvModel
                    ) && i < p.filtered().len()
                    {
                        p.sel = i;
                        self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                    }
                }
            }
            Some(Hit::Provider(kind)) if matches!(&self.modal,Some(Modal::Picker(p)) if p.target==PickTarget::NewProvider && p.filtered().iter().any(|item|item.value==kind.name())) =>
            {
                self.modal = self.pick(PickTarget::NewProvider, kind.name().into());
            }
            Some(Hit::Commands) if self.modal.is_none() => self.open_commands(),
            Some(Hit::Home(c)) if self.modal.is_none() && super::slime::is_home(self) => {
                if c == Command::RunMission {
                    if !self.input.text().starts_with('/') {
                        self.input.set(&format!("/run {}", self.input.text()));
                        self.hist_i = None;
                    }
                } else {
                    self.command(c);
                }
            }
            Some(Hit::Suggest(i)) if self.suggestions().contains(&i) => self.fill_suggestion(i),
            Some(Hit::Command(c)) if matches!(self.modal, Some(Modal::Commands { .. })) => {
                if c.unavailable(self).is_none() {
                    self.modal = None;
                    self.command(c);
                    self.promote_perm();
                }
            }
            Some(Hit::Tab(t)) if self.modal.is_none() => self.command(Command::View(t)),
            Some(Hit::Section(page)) if self.modal.is_none() && self.tab == Tab::Settings => {
                self.open_settings_page(page);
            }
            Some(Hit::Setting(i)) if self.modal.is_none() && self.tab == Tab::Settings => {
                self.settings_sel = i;
                self.settings_activate(i);
            }
            Some(Hit::Activity(gid, iid)) if self.modal.is_none() && self.tab == Tab::Chat => {
                // clicking a row selects it and does what Enter would do
                self.nav = true;
                if let Some(gi) = self.groups.iter().position(|g| g.id == gid) {
                    let ii = iid
                        .and_then(|iid| self.groups[gi].items.iter().position(|it| it.id() == iid));
                    if let Some(n) = self.focusables().iter().position(|&f| f == (gi, ii)) {
                        self.nav_sel = n;
                        self.nav_activate();
                    }
                }
            }
            Some(Hit::ViewScroll | Hit::ModalBody) => {} // inside the details view — not a dismiss click
            Some(Hit::Input) if self.modal.is_none() => {
                self.nav = false; // clicking the input focuses it
            }
            Some(Hit::Mascot) if self.modal.is_none() => self.anim.poke(super::slime::now_ms()),
            _ => {
                // click outside a dismissible modal closes it; a click
                // inside the transcript pane focuses it for keyboard nav
                match self.modal {
                    Some(Modal::Help) | Some(Modal::Commands { .. }) | Some(Modal::View { .. }) => {
                        self.modal = None;
                        self.promote_perm();
                    }
                    _ => {
                        let g = self.chat_geom.get();
                        let inside = col >= g.x
                            && col < g.x + g.w
                            && row >= g.y.saturating_sub(1) // border counts too
                            && row < g.y + g.h;
                        if self.modal.is_none() && self.tab == Tab::Chat && inside {
                            self.nav = true;
                        }
                    }
                }
            }
        }
    }

    /// Copy the drag selection to the clipboard (OSC52) and keep the
    /// highlight until the next press — same shape as opencode's
    /// select-on-drag / copy-on-release.
    fn copy_selection(&mut self) {
        let Some((r0, c0, r1, c1)) = self.sel else {
            return;
        };
        let rows = super::transcript::rows(self, self.view_w.get());
        let mut out = String::new();
        for (ri, r) in rows.iter().enumerate() {
            if ri < r0 || ri > r1 {
                continue;
            }
            let text: String = r.line.spans.iter().map(|s| s.content.as_ref()).collect();
            let from = if ri == r0 { c0 } else { 0 };
            let to = if ri == r1 { c1 } else { usize::MAX };
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&super::transcript::slice_cols(&text, from, to));
        }
        let n = out.chars().count();
        if n > 0 {
            self.effects.push(Effect::Clip(out));
            self.status = format!("copied {n} chars — shift+drag still selects natively");
        }
    }

    /// Terminal resized — resolve the anchor against the new viewport
    /// dims (uses the same geometry as drawing so scroll survives a resize
    /// even while no events are flowing).
    pub fn on_resize(&mut self, w: u16, h: u16) {
        self.viewport.set(ratatui::layout::Rect::new(0, 0, w, h));
        self.sync_layout();
    }

    pub fn sync_layout(&mut self) {
        let layout = super::layout::regions(self.viewport.get(), self);
        let changed = self.view_w.get() != layout.content.width as usize
            || self.view_h.get() != layout.content.height as usize;
        self.view_w.set(layout.content.width as usize);
        self.view_h.set(layout.content.height as usize);
        if changed {
            self.fix_anchor();
        }
        self.clamp_detail_scroll();
    }

    fn detail_max_scroll(&self, text: &str) -> usize {
        let viewport = self.viewport.get();
        let width = viewport.width.min(90).saturating_sub(2).max(1) as usize;
        let height = viewport.height.saturating_sub(4).min(34).saturating_sub(2) as usize;
        text.split('\n')
            .map(|line| super::transcript::wrap(&super::transcript::clean(line), width).len())
            .sum::<usize>()
            .saturating_sub(height)
    }

    fn clamp_detail_scroll(&mut self) {
        let max = match &self.modal {
            Some(Modal::View { text, .. }) => self.detail_max_scroll(text),
            _ => return,
        };
        if let Some(Modal::View { scroll, .. }) = &mut self.modal {
            *scroll = (*scroll).min(max);
        }
    }

    // ── activity navigation ─────────────────────────────────────────
    /// Focusable targets in transcript order: folded/done groups get a
    /// summary row; open groups expose each item.
    pub fn focusables(&self) -> Vec<(usize, Option<usize>)> {
        super::transcript::focusable_items(self)
    }

    /// Toggle expansion at the current nav target — or open the detail
    /// view for leaf items that don't fold.
    pub fn nav_activate(&mut self) {
        let fs = self.focusables();
        let Some(&(gi, ii)) = fs.get(self.nav_sel) else {
            return;
        };
        match ii {
            None => {
                let g = &mut self.groups[gi];
                if g.folded() {
                    g.expanded = true;
                    g.collapsed = false;
                } else {
                    g.expanded = false;
                    g.collapsed = true;
                }
                self.fix_anchor();
            }
            Some(i) => match &mut self.groups[gi].items[i] {
                Act::Tool { expanded, .. } | Act::Reason { expanded, .. } => {
                    *expanded = !*expanded;
                    self.fix_anchor();
                }
                other => {
                    let title = match other {
                        Act::Assistant { agent, .. } => format!("{agent} — message"),
                        Act::Note { .. } => "note".into(),
                        Act::Req { .. } => "request".into(),
                        _ => "item".into(),
                    };
                    self.modal = Some(Modal::View {
                        title,
                        text: other.detail(),
                        scroll: 0,
                    });
                }
            },
        }
        if self.modal.is_none() {
            self.reveal_navigation();
        }
    }

    /// 'v' — full details/transcript for the current nav target.
    pub fn nav_view(&mut self) {
        let fs = self.focusables();
        let Some(&(gi, ii)) = fs.get(self.nav_sel) else {
            return;
        };
        match ii {
            Some(i) => {
                let it = &self.groups[gi].items[i];
                let title = match it {
                    Act::Tool { name, call, .. } => format!("{name} — {call}"),
                    Act::Reason { agent, .. } => format!("{agent} — reasoning"),
                    Act::Assistant { agent, .. } => format!("{agent} — message"),
                    Act::Note { .. } => "note".into(),
                    Act::Req { agent, req, .. } => format!("{agent} — request #{req}"),
                };
                self.modal = Some(Modal::View {
                    title,
                    text: it.detail(),
                    scroll: 0,
                });
            }
            None => {
                // whole-run transcript: deterministic dump of the group
                let g = &self.groups[gi];
                let mut s = format!("task: {}\noutcome: {}\n\n", g.task, g.outcome);
                for it in &g.items {
                    let head = match it {
                        Act::Req { agent, req, ms, .. } => {
                            format!("[request] {agent} #{req} {ms}ms")
                        }
                        Act::Assistant { agent, .. } => format!("[assistant] {agent}"),
                        Act::Reason { agent, .. } => format!("[reasoning] {agent}"),
                        Act::Tool {
                            agent,
                            name,
                            summary,
                            status,
                            exit,
                            ..
                        } => format!(
                            "[tool] {agent} {name} {} — {}{}",
                            status.map(|s| s.label()).unwrap_or("running"),
                            summary.lines().next().unwrap_or(""),
                            exit.map(|e| format!(" exit {e}")).unwrap_or_default(),
                        ),
                        Act::Note { text, .. } => {
                            format!("[note] {}", text.lines().next().unwrap_or(""))
                        }
                    };
                    s.push_str(&head);
                    s.push('\n');
                    match it {
                        Act::Assistant { text, .. } | Act::Reason { text, .. } => {
                            for l in text.lines() {
                                s.push_str("    ");
                                s.push_str(l);
                                s.push('\n');
                            }
                        }
                        Act::Tool { result, .. } if !result.is_empty() => {
                            for l in result.lines() {
                                s.push_str("    ");
                                s.push_str(l);
                                s.push('\n');
                            }
                        }
                        _ => {}
                    }
                }
                self.modal = Some(Modal::View {
                    title: format!("run transcript — {}", g.task.lines().next().unwrap_or("")),
                    text: s,
                    scroll: 0,
                });
            }
        }
    }

    /// Cycle reasoning display pref — view-only, no request parameters
    /// change; persisted in [ui].
    /// Rebuild the web service from current access/key settings.
    fn rebuild_web(&mut self) {
        let mut c = crate::web::load_cfg(None);
        c.access = self.web_access;
        c.api_key = self
            .web_key
            .clone()
            .or_else(|| {
                self.web_key_env
                    .as_deref()
                    .and_then(|e| std::env::var(e).ok())
            })
            .or(c.api_key);
        self.web = Some(crate::web::WebService::new(c));
    }

    pub fn cycle_reasoning(&mut self) {
        let selected = if self.nav {
            self.focusables().get(self.nav_sel).copied()
        } else {
            None
        };
        self.reasoning = self.reasoning.next();
        self.ui.reasoning = Some(self.reasoning.name().into());
        self.effects.push(Effect::SaveUi);
        self.status = format!("reasoning display: {}", self.reasoning.name());
        self.fix_anchor();
        if self.nav {
            let targets = self.focusables();
            self.nav_sel = selected
                .and_then(|owner| targets.iter().position(|&target| target == owner))
                .unwrap_or_else(|| self.nav_sel.min(targets.len().saturating_sub(1)));
            self.reveal_navigation();
        }
    }

    // ── input handling → effects ────────────────────────────────────
    pub fn key(&mut self, k: KeyEvent) {
        self.handle_key(k);
        self.sync_layout();
    }

    pub(super) fn suggestions(&self) -> Vec<usize> {
        if self.dismiss_suggestions
            || self.viewport.get().width < 18
            || self.viewport.get().height < 12
            || self.tab != Tab::Chat
            || self.modal.is_some()
            || self.nav
            || self.running
            || self.resume_pending
        {
            return Vec::new();
        }
        self.input
            .command_prefix()
            .map(|p| super::commands::suggestions(&p))
            .unwrap_or_default()
    }

    fn fill_suggestion(&mut self, i: usize) {
        let (name, command, _) = super::commands::SLASH[i];
        self.input.set(name);
        if command == Command::RunMission {
            self.input.insert(' ');
        }
        self.suggestion = 0;
        self.dismiss_suggestions = true;
        self.hist_i = None;
    }

    fn complete_command(&mut self, code: KeyCode) -> bool {
        let matches = self.suggestions();
        let n = matches.len();
        if n == 0 {
            return false;
        }
        let selected = self.suggestion.min(n - 1);
        match code {
            KeyCode::Up => self.suggestion = (selected + n - 1) % n,
            KeyCode::Down => self.suggestion = (selected + 1) % n,
            KeyCode::Esc => self.dismiss_suggestions = true,
            KeyCode::Tab => self.fill_suggestion(matches[selected]),
            KeyCode::Enter => {
                self.fill_suggestion(matches[selected]);
                // No completion alone can execute a Mission.
                return self.input.text() == "/run ";
            }
            _ => return false,
        }
        true
    }

    fn handle_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        // Track physical key state before any dispatch: a Release is only a
        // fresh decision when no matching Press is outstanding.
        let held_press = self.held.contains(&k.code);
        match k.kind {
            KeyEventKind::Press => {
                self.held.insert(k.code);
            }
            KeyEventKind::Release => {
                self.held.remove(&k.code);
            }
            _ => {}
        }
        let press = k.kind == KeyEventKind::Press;
        // Global chords preempt modal input — Ctrl+Q always quits, Ctrl+S
        // stops a running task even while a permission modal is parked.
        // Accepted on any event kind: on transports that only deliver
        // Release-kind events these are still the user's way out.
        if ctrl && k.code == KeyCode::Char('q') {
            self.effects.push(Effect::Quit);
            return;
        }
        if ctrl && k.code == KeyCode::Char('s') {
            self.stop();
            return;
        }
        if let Some(m) = self.modal.take() {
            // Permission shortcuts: Press decides. A Release decides only
            // when no matching Press was seen (release-only transports) —
            // a Press+Release pair is ONE keypress and must not approve two
            // consecutive prompts. Repeat never decides. Everywhere else
            // non-Press kinds are dropped so those same terminals don't
            // double-type or leak decision keys into the chat input.
            let usable = if matches!(m, Modal::Permission { .. }) {
                match k.kind {
                    KeyEventKind::Press => true,
                    KeyEventKind::Release => !held_press,
                    _ => false,
                }
            } else {
                press
            };
            if usable {
                // handlers consume the modal and return the next state —
                // Some(m) stays open, a different Some replaces, None closes
                self.modal = self.modal_key(k, m);
                self.promote_perm();
            } else {
                self.modal = Some(m);
            }
            return;
        }
        if !press {
            return;
        }
        if ctrl && k.code == KeyCode::Char('p') {
            self.open_commands();
            return;
        }
        if ctrl && k.code == KeyCode::Char('t') {
            self.command(Command::View(Tab::ALL[((self.tab as usize) + 1) % 5]));
            return;
        }
        // View commands work from both composer and activity focus. Keep
        // them after modal dispatch so editing fields and approvals retain
        // their own key handling.
        match (ctrl, k.code) {
            (true, KeyCode::Char('b')) => {
                self.command(Command::Sidebar);
                return;
            }
            // Ctrl+M aliases Enter in legacy terminals; Ctrl+O is portable.
            (true, KeyCode::Char('m' | 'o')) => {
                self.toggle_mode();
                return;
            }
            (true, KeyCode::Char('r')) => {
                self.command(Command::Reasoning);
                return;
            }
            (_, KeyCode::F(1)) => {
                self.command(Command::Help);
                return;
            }
            _ => {}
        }
        if !ctrl
            && matches!(
                k.code,
                KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::Esc | KeyCode::Enter
            )
            && self.complete_command(k.code)
        {
            return;
        }
        if matches!(
            k.code,
            KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete
        ) {
            self.suggestion = 0;
            self.dismiss_suggestions = false;
        }
        if self.tab == Tab::Settings && !ctrl {
            let step = match k.code {
                KeyCode::Right | KeyCode::Tab => 1,
                KeyCode::Left | KeyCode::BackTab => -1,
                _ => 0,
            };
            if step != 0 {
                let rows = self.settings_rows();
                let page = rows[self.settings_selection(&rows)].page();
                let next = (page as isize + step).rem_euclid(SettingsPage::ALL.len() as isize);
                self.open_settings_page(SettingsPage::ALL[next as usize]);
                return;
            }
        }
        if let Some(i) = self.panel_scroll_index() {
            match k.code {
                KeyCode::Up => self.scroll_panel(-1),
                KeyCode::Down => self.scroll_panel(1),
                KeyCode::PageUp => {
                    self.scroll_panel(-(self.view_h.get().saturating_sub(2).max(1) as isize))
                }
                KeyCode::PageDown => {
                    self.scroll_panel(self.view_h.get().saturating_sub(2).max(1) as isize)
                }
                KeyCode::Home => self.panel_scroll[i].set(0),
                KeyCode::End => self.panel_scroll[i].set(self.panel_max_scroll[i].get()),
                _ => {}
            }
            if matches!(
                k.code,
                KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Home
                    | KeyCode::End
            ) {
                return;
            }
        }
        // Activity-navigation mode: ↑/↓ select, Enter/Space expand or
        // collapse, 'v' full details, End returns to live, Tab/Esc exits
        // back to the input box. Enter here never sends.
        if self.nav && self.tab == Tab::Chat {
            match k.code {
                KeyCode::Esc | KeyCode::Tab => {
                    self.nav = false;
                    self.sel = None;
                }
                KeyCode::Up => {
                    self.nav_sel = self.nav_sel.saturating_sub(1);
                    self.reveal_navigation();
                }
                KeyCode::Down => {
                    let n = self.focusables().len();
                    if n > 0 && self.nav_sel + 1 < n {
                        self.nav_sel += 1;
                    }
                    self.reveal_navigation();
                }
                KeyCode::PageUp => self.scroll_by(10),
                KeyCode::PageDown => self.scroll_by(-10),
                KeyCode::Enter | KeyCode::Char(' ') => self.nav_activate(),
                KeyCode::Char('v') => self.nav_view(),
                KeyCode::End => self.follow(),
                _ => {}
            }
            return;
        }
        match (ctrl, k.code) {
            // NB: Ctrl+J is 0x0A = Enter on legacy terminals — binding it
            // would submit the task instead of inserting a newline.
            (true, KeyCode::Char('n')) if self.tab == Tab::Chat => {
                self.input.insert('\n');
                self.hist_i = None;
            }
            (_, KeyCode::PageUp) => self.scroll_by(10),
            (_, KeyCode::PageDown) => self.scroll_by(-10),
            (_, KeyCode::Tab) => {
                if self.tab == Tab::Chat {
                    // focus the transcript — selection starts at the
                    // latest focusable row
                    self.nav = true;
                    let targets = self.focusables();
                    let latest_group = targets.last().map(|&(group, _)| group);
                    self.nav_sel = targets
                        .iter()
                        .rposition(|&(group, item)| Some(group) == latest_group && item.is_none())
                        .unwrap_or_else(|| targets.len().saturating_sub(1));
                    self.reveal_navigation();
                }
            }
            (_, KeyCode::Enter) => {
                if self.tab == Tab::Chat
                    && !self.input.is_empty()
                    && (self.running || self.resume_pending)
                {
                    self.status = "run in progress — Ctrl+S stops it; text kept".into();
                } else if self.tab == Tab::Chat
                    && !self.input.is_empty()
                    && !self.running
                    && !self.resume_pending
                {
                    let task = self.input.text();
                    if task.starts_with('/') {
                        if let Some(objective) = task.strip_prefix("/run ") {
                            if self.mode == Mode::Mission {
                                self.submit_task(objective.trim().into(), true);
                            } else {
                                self.status = "switch to Mission with /mission before /run".into();
                            }
                            return;
                        }
                        if task == "/run" {
                            self.status = "usage: /run <mission objective> — Enter chats with the coordinator".into();
                            return;
                        }
                        if let Some(&(_, command, _)) = super::commands::SLASH
                            .iter()
                            .find(|(name, ..)| *name == task)
                        {
                            self.input.clear();
                            self.dismiss_suggestions = false;
                            self.hist_i = None;
                            self.command(command);
                        } else {
                            self.status = "unknown command · type / for commands".into();
                        }
                        return;
                    }
                    self.submit_task(task, false);
                } else if self.tab == Tab::Settings {
                    self.settings_sel = self.settings_selection(&self.settings_rows());
                    self.settings_activate(self.settings_sel);
                }
            }
            (_, KeyCode::Up) => {
                if self.tab == Tab::Settings {
                    self.settings_move(-1);
                } else if self.tab == Tab::Chat
                    && (self.input.is_empty() || self.hist_i.is_some())
                    && !self.history.is_empty()
                {
                    let i = self
                        .hist_i
                        .map(|i| i.saturating_sub(1))
                        .unwrap_or(self.history.len() - 1);
                    self.hist_i = Some(i);
                    self.input.set(&self.history[i]);
                } else {
                    self.scroll_by(1);
                }
            }
            (_, KeyCode::Down) => {
                if self.tab == Tab::Settings {
                    self.settings_move(1);
                } else if self.tab == Tab::Chat && self.hist_i.is_some() {
                    let i = self.hist_i.unwrap() + 1;
                    if i >= self.history.len() {
                        self.hist_i = None;
                        self.input.clear();
                    } else {
                        self.hist_i = Some(i);
                        self.input.set(&self.history[i]);
                    }
                } else {
                    self.scroll_by(-1);
                }
            }
            (_, KeyCode::End) => {
                if self.tab == Tab::Chat && self.scroll > 0 {
                    self.follow();
                } else if self.tab == Tab::Chat {
                    self.input.end();
                }
            }
            (_, KeyCode::Esc) => {
                self.sel = None; // drop any drag-selection highlight
                if self.tab != Tab::Chat {
                    self.command(Command::View(Tab::Chat));
                }
            }
            (_, KeyCode::Backspace) => {
                if self.tab == Tab::Chat {
                    self.input.backspace();
                    self.hist_i = None;
                }
            }
            (_, KeyCode::Delete) => {
                if self.tab == Tab::Chat {
                    self.input.delete();
                    self.hist_i = None;
                }
            }
            (_, KeyCode::Left) => {
                if self.tab == Tab::Chat {
                    self.input.left();
                }
            }
            (_, KeyCode::Right) => {
                if self.tab == Tab::Chat {
                    self.input.right();
                }
            }
            (_, KeyCode::Home) => {
                if self.tab == Tab::Chat {
                    self.input.home();
                }
            }
            (false, KeyCode::Char(c)) if self.tab == Tab::Chat => {
                self.input.insert(c);
                self.hist_i = None;
            }
            _ => {}
        }
    }

    pub fn paste(&mut self, s: &str) {
        self.suggestion = 0;
        self.dismiss_suggestions = false;
        self.handle_paste(s);
        self.sync_layout();
    }

    pub fn login_prompt(&mut self, request: u64, prompt: crate::auth::login::Prompt) {
        if let Some(Modal::Login(dialog)) = &mut self.modal {
            if dialog.request == request {
                dialog.status = if prompt.input_required {
                    "Paste the code or callback URL, then Enter".into()
                } else {
                    "Waiting for browser authorization…".into()
                };
                dialog.prompt = Some(prompt);
            }
        }
    }
    pub fn login_finished(&mut self, request: u64, result: Result<(), String>) {
        let Some(Modal::Login(dialog)) = &self.modal else {
            return;
        };
        if dialog.request != request {
            return;
        }
        let provider = dialog.provider;
        let status = match result {
            Ok(()) => {
                self.signed_in.insert(provider.id().into());
                format!("{} signed in — choose a model and Save", provider.id())
            }
            Err(error) => format!("sign-in failed: {error}"),
        };
        self.modal = self.form_stash.take().map(|mut form| {
            form.status = status.clone();
            Modal::Provider(form)
        });
        self.status = status;
    }

    fn handle_paste(&mut self, s: &str) {
        // modal field wins over chat input — pasting an API key into the
        // setup form must not leak it into the task box
        match &mut self.modal {
            Some(Modal::Login(dialog))
                if dialog.prompt.as_ref().is_some_and(|p| p.input_required)
                    && !dialog.submitted =>
            {
                if dialog.input.text().len().saturating_add(s.len()) <= 16_384 {
                    dialog.input.insert_str(s.trim());
                }
            }
            Some(Modal::Provider(f)) => {
                if let Some(b) = f.cur() {
                    b.insert_str(s.trim());
                    f.refresh_endpoint();
                }
            }
            Some(Modal::Commands { filter, sel }) => {
                filter.insert_str(s);
                *sel = 0;
            }
            Some(Modal::Picker(p)) => {
                p.filter.insert_str(s);
                p.sel = 0;
            }
            Some(Modal::Text { buf, .. }) => buf.insert_str(s),
            Some(_) => {}
            None => {
                if self.tab == Tab::Chat {
                    self.input.insert_str(s);
                    self.hist_i = None;
                }
            }
        }
    }

    /// Flip solo ↔ mission and persist the choice so the next launch
    /// remembers it (ui.mode in config.toml).
    pub fn toggle_mode(&mut self) {
        let mode = if self.mode == Mode::Solo {
            Mode::Mission
        } else {
            Mode::Solo
        };
        self.command(Command::Mode(mode));
    }
    pub fn set_mode(&mut self, mode: Mode) {
        if self.running {
            self.status = "stop the current task first".into();
            return;
        }
        if self.mode == mode {
            self.status = format!(
                "already {}",
                if mode == Mode::Solo {
                    "solo"
                } else {
                    "mission"
                }
            );
            return;
        }
        self.mode = mode;
        self.mission_progress = None;
        self.sidebar = mode == Mode::Mission;
        self.ui.mode = Some(
            if mode == Mode::Solo {
                "solo"
            } else {
                "mission"
            }
            .into(),
        );
        self.effects.push(Effect::SaveUi);
        self.status = if mode == Mode::Solo {
            "mode: solo (one worker)"
        } else {
            "Mission: Enter chats · /run <objective> starts workers"
        }
        .into();
    }

    fn scroll_dialog(&self, delta: isize) {
        self.dialog_scroll.set(
            self.dialog_scroll
                .get()
                .saturating_add_signed(delta)
                .min(self.dialog_max_scroll.get()),
        );
    }

    pub fn theme(&self) -> super::theme::Theme {
        super::theme::Theme::new(self.ui.theme.as_deref())
    }

    pub fn open_commands(&mut self) {
        if self.modal.is_none() {
            self.modal = Some(Modal::Commands {
                filter: Buf::new(),
                sel: 0,
            });
        }
    }

    pub fn missions_loaded(
        &mut self,
        request: u64,
        result: Result<crate::mission::persistence::Recent, String>,
    ) {
        let Some(Modal::Picker(p)) = &mut self.modal else {
            return;
        };
        if p.target != PickTarget::Mission || p.catalog_request != Some(request) {
            return;
        }
        p.loading = false;
        match result {
            Ok(recent) => {
                let incomplete = recent.omitted > 0 || recent.scan_truncated;
                p.items = recent
                    .runs
                    .into_iter()
                    .filter(|r| r.status["resumable"] == true)
                    .map(|r| {
                        let done = r.status["completed"].as_array().map_or(0, Vec::len);
                        let total = r.status["total"]
                            .as_u64()
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| "?".into());
                        let suffix = &r.id[r.id.len().saturating_sub(8)..];
                        PickerItem {
                            label: format!("{suffix}  {done}/{total}  {}", r.title),
                            value: r.id,
                        }
                    })
                    .collect();
                p.title = if p.items.is_empty() {
                    "No resumable Missions at current HEAD".into()
                } else {
                    "Resume a Mission · saved tasks · Enter to review".into()
                };
                if incomplete {
                    p.title.push_str(" · partial list");
                }
            }
            Err(e) => {
                p.title = "Could not read saved Missions".into();
                self.status = format!("Missions · {e}");
            }
        }
    }

    pub fn sessions_loaded(
        &mut self,
        request: u64,
        result: Result<Vec<crate::session::Summary>, String>,
    ) {
        if let Some(Modal::Picker(p)) = &mut self.modal {
            if p.target == PickTarget::Session && p.catalog_request == Some(request) {
                p.loading = false;
                match result {
                    Ok(rows) => {
                        p.items = rows
                            .into_iter()
                            .map(|s| PickerItem {
                                label: s.label,
                                value: s.id,
                            })
                            .collect();
                        if p.items.is_empty() {
                            self.status = "no native sessions for this workspace".into();
                        }
                    }
                    Err(e) => self.status = format!("sessions: {e}"),
                }
            }
        }
    }

    /// Fold recorded facts into a bounded transcript; this never dispatches tools.
    pub fn restore_saved(
        &mut self,
        saved: &crate::session::SavedSession,
        profile: &str,
        dir: PathBuf,
    ) {
        self.groups.clear();
        self.usage.clear();
        self.last_requests.clear();
        self.tasks.clear();
        self.changes.clear();
        self.audit = None;
        self.accepted_sha = None;
        self.candidate_base = None;
        self.diff_stale = true;
        self.history.clear();
        self.hist_i = None;
        self.stage.clear();
        self.mission_progress = None;
        self.mission_checks.clear();
        self.checks_omitted = 0;
        self.started = None;
        self.outcome = "resumed (historical evidence)".into();
        self.scroll = 0;
        self.anchor = None;
        self.sel = None;
        self.nav = false;
        self.next_run = 0;
        let mut run = 0;
        let mut req = 0;
        let mut pending_task = String::new();
        let mut turn_started = None;
        let agent = saved.header.agent_id.clone();
        for event in &saved.events {
            let d = &event["data"];
            match event["type"].as_str() {
                Some("task") => pending_task = preview_text(d["task"].as_str().unwrap_or("")),
                Some("turn_start") => {
                    turn_started = event["ts_unix"].as_u64();
                    self.next_run += 1;
                    run = self.next_run;
                    let g = self.group_for(run);
                    self.groups[g].task = std::mem::take(&mut pending_task);
                }
                Some("user") => {
                    let g = self.group_for(run);
                    if self.groups[g].task.is_empty() {
                        self.groups[g].task = preview_text(d["content"].as_str().unwrap_or(""));
                    }
                }
                Some("request") => {
                    req = d["request_id"].as_u64().unwrap_or(0);
                    self.apply_event(UiEvent::ReqStart {
                        run,
                        agent: agent.clone(),
                        req,
                    });
                    self.apply_event(UiEvent::ReqDone {
                        run,
                        agent: agent.clone(),
                        req,
                        ms: d["timing"]["request_total_ms"].as_u64().unwrap_or(0) as u128,
                        ok: d["error_class"].is_null(),
                        reasoning: false,
                    });
                    let u: crate::types::Usage =
                        serde_json::from_value(d["usage"].clone()).unwrap_or_default();
                    self.apply_event(UiEvent::Usage {
                        run,
                        agent: agent.clone(),
                        model: d["returned_model"]
                            .as_str()
                            .or_else(|| d["requested_model"].as_str())
                            .unwrap_or("unknown")
                            .into(),
                        input: u.input_tokens.filter(|_| !u.estimated),
                        cached: u.cache_read_tokens.filter(|_| !u.estimated),
                        written: u.cache_write_tokens.filter(|_| !u.estimated),
                        output: u.output_tokens.filter(|_| !u.estimated),
                        complete: u.complete && !u.estimated,
                        request: crate::events::RequestDetails::from_trace(d),
                    });
                }
                Some("assistant") => {
                    if let Some(text) = d["content"].as_str().filter(|s| !s.is_empty()) {
                        self.apply_event(UiEvent::Delta {
                            run,
                            agent: agent.clone(),
                            req,
                            text: preview_text(text),
                        });
                    }
                }
                Some("runtime_observation")
                    if d["content"]
                        .as_str()
                        .is_some_and(|text| text.contains("Mission result:")) =>
                {
                    self.apply_event(UiEvent::Phase {
                        run,
                        agent: "mission".into(),
                        text: preview_text(d["content"].as_str().unwrap_or("")),
                    });
                }
                Some("tool") => {
                    let status = match d["status"].as_str() {
                        Some("ok") => crate::events::ToolStatus::Ok,
                        Some("failed") => crate::events::ToolStatus::Failed,
                        Some("denied") => crate::events::ToolStatus::Denied,
                        Some("timeout") => crate::events::ToolStatus::Timeout,
                        Some("cancelled") => crate::events::ToolStatus::Cancelled,
                        Some("skipped") => crate::events::ToolStatus::Skipped,
                        Some("intercepted") => crate::events::ToolStatus::Intercepted,
                        _ => crate::events::ToolStatus::Error,
                    };
                    self.apply_event(UiEvent::ToolDone {
                        run,
                        agent: agent.clone(),
                        call: d["tool_call_id"].as_str().unwrap_or("").into(),
                        name: d["name"].as_str().unwrap_or("unknown").into(),
                        summary: "recorded result".into(),
                        ms: d["execution_ms"].as_u64().unwrap_or(0) as u128,
                        status,
                        exit: d["exit_code"].as_i64().and_then(|n| i32::try_from(n).ok()),
                        result: preview_text(d["result"].as_str().unwrap_or("")),
                        truncated: d["result"].as_str().is_some_and(|s| s.len() > 32000),
                        dropped: 0,
                    });
                }
                Some("turn_end") => {
                    let g = self.group_for(run);
                    self.groups[g].dur_ms = turn_started
                        .zip(event["ts_unix"].as_u64())
                        .and_then(|(start, end)| end.checked_sub(start))
                        .unwrap_or(0) as u128;
                    self.groups[g].done = true;
                    self.groups[g].outcome =
                        format!("recorded: {}", d["outcome"].as_str().unwrap_or("unknown"));
                    self.groups[g].failed =
                        matches!(d["outcome"].as_str(), Some("error" | "stopped"));
                }
                _ => {}
            }
            if self.groups.len() > Self::GROUP_CAP {
                self.groups.remove(0);
            }
        }
        self.run_dir = Some(dir);
        let role = saved_role(saved);
        self.mode = if role == Role::Orchestrator {
            Mode::Mission
        } else {
            Mode::Solo
        };
        self.sidebar = self.mode == Mode::Mission;
        let pinned = self.profiles.get(profile).and_then(|p| p.model.as_deref())
            != Some(saved.header.model.as_str());
        self.set_role(
            role,
            profile.to_owned(),
            pinned.then(|| saved.header.model.clone()),
        );
        self.tab = Tab::Chat;
        self.running = false;
        self.resume_pending = false;
        self.status = format!("resumed {} · saved checks are historical", saved.id);
        self.sync_layout();
    }

    fn submit_task(&mut self, task: String, execute_mission: bool) {
        self.begin_task(task, execute_mission, None);
    }

    fn begin_task(&mut self, task: String, execute_mission: bool, resume: Option<String>) {
        if task.trim().is_empty() || self.running || self.resume_pending {
            return;
        }
        if resume.is_none() {
            self.input.clear();
        }
        // one activity group per submitted task — events with
        // this run id route here until RunDone
        self.next_run += 1;
        let run = self.next_run;
        self.groups.push(ActGroup {
            id: run,
            task: task.clone(),
            at: now_hm(),
            started: Instant::now(),
            done: false,
            failed: false,
            outcome: String::new(),
            expanded: false,
            collapsed: false,
            items: vec![],
            dur_ms: 0,
            reqs: 0,
            tools_ok: 0,
            tools_bad: 0,
            tools_other: 0,
        });
        if resume.is_none() {
            self.history.push(task.clone());
        }
        if self.history.len() > 200 {
            self.history.remove(0);
        }
        self.hist_i = None;
        self.running = true;
        self.status.clear();
        self.mission_progress = None;
        self.stage.clear();
        if self.mode == Mode::Solo {
            self.diff_stale = true;
            self.candidate_base = None;
            self.accepted_sha = None;
            self.changes.clear();
            self.audit = None;
            self.diff_text.clear();
        }
        if execute_mission {
            self.tasks.clear();
            self.mission_checks.clear();
            self.checks_omitted = 0;
            self.audit = None;
            self.accepted_sha = None;
            self.candidate_base = None;
            self.diff_stale = true;
            self.changes.clear();
            self.diff_text.clear();
        }
        self.started = Some(Instant::now());
        self.outcome.clear();
        self.follow();
        self.stop_flag
            .store(false, std::sync::atomic::Ordering::Relaxed);
        if execute_mission {
            self.effects.push(Effect::RunMission { task, run, resume });
        } else {
            self.effects.push(Effect::SendTask {
                task,
                mode: self.mode,
                run,
            });
        }
    }

    pub fn command(&mut self, command: Command) {
        if let Some(reason) = command.unavailable(self) {
            self.status = reason.into();
            return;
        }
        match command {
            Command::View(t) => {
                self.tab = t;
                if t == Tab::Changes {
                    self.diff_stale = true;
                }
                self.nav = false;
                self.sel = None;
            }
            Command::Mode(m) => self.set_mode(m),
            Command::RunMission => self.submit_task(self.input.text(), true),
            Command::Sidebar => self.sidebar = !self.sidebar,
            Command::Reasoning => self.cycle_reasoning(),
            Command::Theme => {
                self.ui.theme = Some(super::theme::Theme::next(self.ui.theme.as_deref()).into());
                self.effects.push(Effect::SaveUi);
            }
            Command::Motion => {
                self.anim.motion = self.anim.motion.next();
                self.ui.motion = Some(self.anim.motion.name().into());
                self.effects.push(Effect::SaveUi);
            }
            Command::Export => self.effects.push(Effect::ExportRun),
            Command::Mcp => self.effects.push(Effect::ShowMcp),
            Command::Missions => {
                let request = self.next_id();
                self.modal = Some(Modal::Picker(Picker {
                    title: "Resume a persistent Mission".into(),
                    items: vec![],
                    filter: Buf::new(),
                    sel: 0,
                    target: PickTarget::Mission,
                    loading: true,
                    catalog_request: Some(request),
                }));
                self.effects.push(Effect::ListMissions { request });
            }
            Command::Sessions => {
                let request = self.next_id();
                self.modal = Some(Modal::Picker(Picker {
                    title: "Recent sessions / Resume (current workspace)".into(),
                    items: vec![],
                    filter: Buf::new(),
                    sel: 0,
                    target: PickTarget::Session,
                    loading: true,
                    catalog_request: Some(request),
                }));
                self.effects.push(Effect::ListSessions { request });
            }
            Command::Help => {
                self.dialog_scroll.set(0);
                self.modal = Some(Modal::Help);
            }
            Command::Stop => self.stop(),
            Command::Quit => self.effects.push(Effect::Quit),
        }
        self.sync_layout();
    }

    pub fn stop(&mut self) {
        if self.running {
            self.stop_flag
                .store(true, std::sync::atomic::Ordering::Relaxed);
            self.cancel.notify_waiters();
            self.effects.push(Effect::Stop);
            self.status = "stopping…".into();
            self.drain_perms(); // the gate will deny on drop — don't let
                                // the user "decide" dead asks
        }
    }

    // ── modal keys ──────────────────────────────────────────────────
    /// Handlers consume the modal and return the next modal state.
    /// Forward a permission decision (key or click). Gate owns local
    /// session grants; surface consent must not raise the local auto flag.
    /// The next parked ask becomes the modal.
    fn decide_perm(&mut self, c: GateChoice, reply: UnboundedSender<GateChoice>) -> Option<Modal> {
        self.dialog_scroll.set(0);
        let _ = reply.send(c);
        self.pending_perms
            .pop_front()
            .map(|(id, agent, summary, reply)| Modal::Permission {
                id,
                agent,
                summary,
                reply,
            })
    }

    /// Surface a parked permission ask when the modal slot frees up —
    /// asks are parked while ANY modal is open, so closing a provider
    /// form or picker must promote the next ask, not strand it.
    fn promote_perm(&mut self) {
        if self.modal.is_none() {
            if let Some((id, agent, summary, reply)) = self.pending_perms.pop_front() {
                self.dialog_scroll.set(0);
                self.modal = Some(Modal::Permission {
                    id,
                    agent,
                    summary,
                    reply,
                });
            }
        }
    }

    /// Drop every pending ask and any open Permission modal — on stop or
    /// run-end the reply channels are dead, and deciding a zombie prompt
    /// silently no-ops while popping more dead asks into view.
    fn drain_perms(&mut self) {
        self.pending_perms.clear();
        if matches!(self.modal, Some(Modal::Permission { .. })) {
            self.modal = None;
        }
    }

    fn modal_key(&mut self, k: KeyEvent, m: Modal) -> Option<Modal> {
        let detail_max = if let Modal::View { text, .. } = &m {
            self.detail_max_scroll(text)
        } else {
            0
        };
        if matches!(m, Modal::Help | Modal::Permission { .. }) {
            match k.code {
                KeyCode::Up => self.scroll_dialog(-1),
                KeyCode::Down => self.scroll_dialog(1),
                KeyCode::PageUp => self.scroll_dialog(-10),
                KeyCode::PageDown => self.scroll_dialog(10),
                KeyCode::Home => self.dialog_scroll.set(0),
                KeyCode::End => self.dialog_scroll.set(self.dialog_max_scroll.get()),
                _ => {}
            }
        }
        match m {
            Modal::Login(mut dialog) => {
                if k.code == KeyCode::Esc {
                    self.effects.push(Effect::CancelSignIn {
                        request: dialog.request,
                    });
                    return self.form_stash.take().map(Modal::Provider);
                }
                if k.code == KeyCode::Char('u') && k.modifiers.contains(KeyModifiers::CONTROL) {
                    if let Some(prompt) = &dialog.prompt {
                        self.effects.push(Effect::Clip(prompt.url.clone()));
                    }
                } else if dialog.prompt.as_ref().is_some_and(|p| p.input_required)
                    && !dialog.submitted
                {
                    match k.code {
                        KeyCode::Enter if !dialog.input.text().trim().is_empty() => {
                            self.effects.push(Effect::SignInInput {
                                request: dialog.request,
                                input: dialog.input.text(),
                            });
                            dialog.input.clear();
                            dialog.submitted = true;
                            dialog.status = "Completing sign-in…".into();
                        }
                        KeyCode::Backspace => dialog.input.backspace(),
                        KeyCode::Char(c)
                            if !k.modifiers.contains(KeyModifiers::CONTROL)
                                && dialog.input.text().len() < 16_384 =>
                        {
                            dialog.input.insert(c)
                        }
                        _ => {}
                    }
                }
                Some(Modal::Login(dialog))
            }
            Modal::Commands {
                mut filter,
                mut sel,
            } => {
                let matches = Command::matching(&filter.text());
                match k.code {
                    KeyCode::Esc => return None,
                    KeyCode::Up => sel = sel.saturating_sub(1),
                    KeyCode::Down => sel = (sel + 1).min(matches.len().saturating_sub(1)),
                    KeyCode::Backspace => {
                        filter.backspace();
                        sel = 0;
                    }
                    KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                        filter.insert(c);
                        sel = 0;
                    }
                    KeyCode::Enter => {
                        if let Some(c) = matches.get(sel) {
                            if c.unavailable(self).is_none() {
                                self.command(*c);
                                return self.modal.take();
                            }
                        }
                    }
                    _ => {}
                }
                Some(Modal::Commands { filter, sel })
            }
            Modal::Permission {
                id,
                agent,
                summary,
                reply,
            } => {
                let decided = match k.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => Some(GateChoice::Once),
                    KeyCode::Char('a') | KeyCode::Char('A') => Some(GateChoice::Session),
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        Some(GateChoice::Deny)
                    }
                    // Enter does nothing: the modal has no selected action
                    // to confirm — approval must never be granted silently.
                    _ => None,
                };
                match decided {
                    None => Some(Modal::Permission {
                        id,
                        agent,
                        summary,
                        reply,
                    }),
                    Some(c) => self.decide_perm(c, reply),
                }
            }
            Modal::Help => {
                if matches!(k.code, KeyCode::Esc | KeyCode::Enter | KeyCode::F(1)) {
                    None
                } else {
                    Some(Modal::Help)
                }
            }
            Modal::View {
                title,
                text,
                scroll,
            } => match k.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => None,
                KeyCode::Up => Some(Modal::View {
                    title,
                    text,
                    scroll: scroll.min(detail_max).saturating_sub(1),
                }),
                KeyCode::Down => Some(Modal::View {
                    title,
                    text,
                    scroll: scroll.saturating_add(1).min(detail_max),
                }),
                KeyCode::PageUp => Some(Modal::View {
                    title,
                    text,
                    scroll: scroll.min(detail_max).saturating_sub(10),
                }),
                KeyCode::PageDown => Some(Modal::View {
                    title,
                    text,
                    scroll: scroll.saturating_add(10).min(detail_max),
                }),
                KeyCode::Home => Some(Modal::View {
                    title,
                    text,
                    scroll: 0,
                }),
                KeyCode::End => Some(Modal::View {
                    title,
                    text,
                    scroll: detail_max,
                }),
                _ => Some(Modal::View {
                    title,
                    text,
                    scroll,
                }),
            },
            Modal::ConfirmMission { id } => match k.code {
                KeyCode::Char('y') if !self.running && !self.resume_pending => {
                    if self.mode != Mode::Mission {
                        self.set_mode(Mode::Mission);
                    }
                    self.tab = Tab::Chat;
                    self.begin_task(format!("Resume saved Mission {id}"), true, Some(id));
                    None
                }
                KeyCode::Char('n') | KeyCode::Esc => None,
                _ => Some(Modal::ConfirmMission { id }),
            },
            Modal::ConfirmLocalAccess => match k.code {
                KeyCode::Char('y' | 'Y') => {
                    self.auto.store(true, std::sync::atomic::Ordering::Relaxed);
                    None
                }
                KeyCode::Esc | KeyCode::Char('n' | 'N') => None,
                _ => Some(Modal::ConfirmLocalAccess),
            },
            Modal::ConfirmTest { name } => match k.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    if let Some((base, key, model)) = self.resolve(&name) {
                        self.effects.push(Effect::Probe {
                            transport: config::Transport::from_kind(
                                self.profiles.get(&name).and_then(|p| p.kind.as_deref()),
                            )
                            .unwrap_or_default(),
                            name,
                            base_url: base,
                            model,
                            key,
                        });
                    }
                    None
                }
                KeyCode::Char('n') | KeyCode::Esc => None,
                _ => Some(Modal::ConfirmTest { name }),
            },
            Modal::Provider(f) => self.provider_key(k, f),
            Modal::Picker(p) => self.picker_key(k, p),
            Modal::Text {
                title,
                mut buf,
                target,
            } => {
                match k.code {
                    KeyCode::Esc => None,
                    KeyCode::Enter => {
                        let v = buf.text();
                        match target {
                            TextTarget::Workspace => {
                                self.ui.workspace = if v.is_empty() {
                                    None
                                } else {
                                    let path = if let Some(path) = v.strip_prefix("~/") {
                                        std::env::home_dir().unwrap_or_default().join(path)
                                    } else {
                                        PathBuf::from(&v)
                                    };
                                    let Some(path) =
                                        path.canonicalize().ok().filter(|p| p.is_dir())
                                    else {
                                        return Some(Modal::Text {
                                        title: "Folder not found · check the path or clear to reset".into(), buf, target
                                    });
                                    };
                                    Some(path.to_string_lossy().into_owned())
                                };
                                // new workspace → approvals default back to Ask
                                self.auto.store(false, std::sync::atomic::Ordering::Relaxed);
                            }
                            TextTarget::Acceptance(index) => {
                                let mut checks = self.ui.acceptance.clone();
                                match index {
                                    Some(i) if v.trim().is_empty() => {
                                        checks.remove(i);
                                    }
                                    Some(i) => checks[i] = v,
                                    None if v.trim().is_empty() => return None,
                                    None => checks.push(v),
                                }
                                if let Err(e) = crate::mission::plan::validate_commands(&checks) {
                                    return Some(Modal::Text {
                                        title: e.to_string(),
                                        buf,
                                        target,
                                    });
                                }
                                self.ui.acceptance = checks;
                            }
                            TextTarget::RequestLimit => {
                                self.ui.mission_requests =
                                    match v.trim() {
                                        "" => None,
                                        text => match text.parse::<usize>() {
                                            Ok(n @ 1..=10_000) => Some(n),
                                            _ => return Some(Modal::Text {
                                                title:
                                                    "Use 1 to 10000 attempts or leave empty for 500"
                                                        .into(),
                                                buf,
                                                target,
                                            }),
                                        },
                                    };
                            }
                            TextTarget::WebKey => {
                                self.web_key = if v.is_empty() { None } else { Some(v) };
                                self.status =
                                    if !self.keyring_ok {
                                        "no OS keyring — key is session-only".to_string()
                                    } else {
                                        // namespaced slot — see the startup
                                        // loader; the plain "web" slot belongs
                                        // to a profile of that name
                                        match keyring::Entry::new("sui", "svc:web") {
                                    Ok(e) => match &self.web_key {
                                        Some(k) => match e.set_password(k) {
                                            Ok(()) => "web key → OS keyring".to_string(),
                                            Err(_) => "keyring write failed — key is session-only"
                                                .to_string(),
                                        },
                                        None => match e.delete_credential() {
                                            Ok(()) => "web key cleared".to_string(),
                                            Err(_) => "keyring delete failed — old key may persist"
                                                .to_string(),
                                        },
                                    },
                                    Err(_) => {
                                        "keyring unavailable — key is session-only".to_string()
                                    }
                                }
                                    };
                                self.rebuild_web();
                            }
                        }
                        self.effects.push(Effect::SaveUi);
                        None
                    }
                    KeyCode::Backspace => {
                        buf.backspace();
                        Some(Modal::Text { title, buf, target })
                    }
                    KeyCode::Delete => {
                        buf.delete();
                        Some(Modal::Text { title, buf, target })
                    }
                    KeyCode::Left => {
                        buf.left();
                        Some(Modal::Text { title, buf, target })
                    }
                    KeyCode::Right => {
                        buf.right();
                        Some(Modal::Text { title, buf, target })
                    }
                    KeyCode::Home => {
                        buf.home();
                        Some(Modal::Text { title, buf, target })
                    }
                    KeyCode::End => {
                        buf.end();
                        Some(Modal::Text { title, buf, target })
                    }
                    KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                        buf.insert(c);
                        Some(Modal::Text { title, buf, target })
                    }
                    _ => Some(Modal::Text { title, buf, target }),
                }
            }
        }
    }

    fn provider_key(&mut self, k: KeyEvent, mut f: ProvForm) -> Option<Modal> {
        let n = f.fields().len();
        let mut keep_key = false;
        let mut key = None;
        if k.code == KeyCode::Enter
            && matches!(f.cur_field(), Field::Test | Field::Model | Field::Save)
        {
            if let Err(message) = f.validate(&self.profiles) {
                f.status = message.into();
                return Some(Modal::Provider(f));
            }
            // Resolve a saved secret only for the original profile and endpoint.
            keep_key = f.uses_api_key()
                && f.key.text().is_empty()
                && f.editing.as_deref() == Some(f.name.text().as_str());
            if f.cur_field() != Field::Save {
                key = keep_key
                    .then(|| self.resolve(&f.name.text()).and_then(|(_, k, _)| k))
                    .flatten()
                    .or_else(|| f.effective_key());
            }
        }
        match k.code {
            KeyCode::Esc => return None,
            KeyCode::Tab | KeyCode::Down => f.focus = (f.focus + 1) % n,
            KeyCode::BackTab | KeyCode::Up => f.focus = (f.focus + n - 1) % n,
            KeyCode::Left | KeyCode::Right => {
                if f.cur().is_some() {
                    match k.code {
                        KeyCode::Left => f.cur().unwrap().left(),
                        _ => f.cur().unwrap().right(),
                    }
                } else {
                    f.cycle(if k.code == KeyCode::Right { 1 } else { -1 });
                }
            }
            KeyCode::Home | KeyCode::End => {
                if let Some(buf) = f.cur() {
                    if k.code == KeyCode::Home {
                        buf.home();
                    } else {
                        buf.end();
                    }
                }
            }
            KeyCode::Char(' ') if f.cur().is_none() => f.cycle(1),
            KeyCode::Enter => match f.cur_field() {
                Field::SignIn => {
                    if self.running {
                        f.status = "Stop the current run before signing in".into();
                        return Some(Modal::Provider(f));
                    }
                    if let Some(provider) = f.ptype.login_provider() {
                        let request = self.next_id();
                        self.effects.push(Effect::SignIn { provider, request });
                        self.form_stash = Some(f);
                        return Some(Modal::Login(LoginDialog {
                            request,
                            provider,
                            prompt: None,
                            input: Buf::new(),
                            submitted: false,
                            status: "Preparing sign-in…".into(),
                        }));
                    }
                }
                Field::Test => {
                    let name = f.name.text();
                    if !name.is_empty() {
                        f.status = "Checking the connection…".into();
                        self.effects.push(Effect::Probe {
                            transport: f.transport(),
                            name,
                            base_url: f.endpoint_url(),
                            model: f.model.text(),
                            key,
                        });
                    }
                }
                Field::Save => {
                    let (key_env, key, store) = f.save_inputs();
                    self.effects.push(Effect::SaveProfile {
                        name: f.name.text(),
                        keep_key,
                        base_url: f.endpoint_url(),
                        model: f.model.text(),
                        key_env,
                        key,
                        store,
                        kind: f.kind().or_else(|| {
                            f.editing
                                .as_ref()
                                .and_then(|name| self.profiles.get(name))
                                .and_then(|p| p.kind.clone())
                        }),
                    });
                    self.screen = Screen::Main;
                    return None;
                }
                Field::Cancel => return None,
                Field::Model => {
                    // catalog picker; filter text doubles as manual entry
                    let request = self.next_id();
                    self.effects.push(Effect::FetchModels {
                        base_url: f.endpoint_url(),
                        transport: f.transport(),
                        key,
                        request,
                    });
                    self.form_stash = Some(f);
                    return Some(Modal::Picker(Picker {
                        title: "models (type to filter; Enter picks filter text if no match)"
                            .into(),
                        items: vec![],
                        filter: Buf::new(),
                        sel: 0,
                        target: PickTarget::ProvModel,
                        loading: true,
                        catalog_request: Some(request),
                    }));
                }
                _ => f.cycle(1), // selectors advance on Enter too
            },
            KeyCode::Backspace => {
                if let Some(b) = f.cur() {
                    b.backspace();
                }
                f.refresh_endpoint();
            }
            KeyCode::Delete => {
                if let Some(b) = f.cur() {
                    b.delete();
                }
                f.refresh_endpoint();
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(b) = f.cur() {
                    b.insert(c);
                    f.refresh_endpoint();
                }
            }
            _ => {}
        }
        Some(Modal::Provider(f))
    }

    fn picker_key(&mut self, k: KeyEvent, mut p: Picker) -> Option<Modal> {
        match k.code {
            KeyCode::Esc => {
                // back to provider form if one was stashed
                return match (p.target.clone(), self.form_stash.take()) {
                    (PickTarget::ProvModel, Some(f)) => Some(Modal::Provider(f)),
                    _ => None,
                };
            }
            KeyCode::Up => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down => {
                let n = p.filtered().len();
                if p.sel + 1 < n {
                    p.sel += 1;
                }
            }
            KeyCode::Backspace => {
                p.filter.backspace();
                p.sel = 0;
            }
            KeyCode::Char(c) => {
                p.filter.insert(c);
                p.sel = 0;
            }
            KeyCode::Enter => {
                let list = p.filtered();
                let choice = list.get(p.sel).map(|item| item.value.clone()).or_else(|| {
                    if !matches!(
                        p.target,
                        PickTarget::ModelForRole(..) | PickTarget::ProvModel
                    ) {
                        return None;
                    }
                    let t = p.filter.text();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t)
                    }
                });
                if let Some(c) = choice {
                    return self.pick(p.target.clone(), c);
                }
            }
            _ => {}
        }
        Some(Modal::Picker(p))
    }

    fn pick(&mut self, target: PickTarget, choice: String) -> Option<Modal> {
        match target {
            PickTarget::Mission => Some(Modal::ConfirmMission { id: choice }),
            PickTarget::Session => {
                if !self.running && !self.resume_pending {
                    self.resume_pending = true;
                    self.status = "loading session…".into();
                    self.effects.push(Effect::ResumeSession { id: choice });
                }
                None
            }
            PickTarget::ProvModel => {
                let mut f = self
                    .form_stash
                    .take()
                    .unwrap_or_else(|| ProvForm::new(ProvType::Custom));
                f.model.set(&choice);
                f.refresh_endpoint();
                Some(Modal::Provider(f))
            }
            PickTarget::Role(r) => {
                if r == Role::Auditor && choice == "(same as orchestrator)" {
                    self.ui.auditor_profile = None;
                    self.ui.auditor_model = None;
                    self.effects.push(Effect::SaveUi);
                    self.status = "auditor follows orchestrator".into();
                    return None;
                }
                // profile chosen → fetch its models for a second pick
                if let Some((base, key, _)) = self.resolve(&choice) {
                    let request = self.next_id();
                    // Selecting the profile is tentative until a model is
                    // chosen. Esc must leave both role and profile unchanged.
                    self.effects.push(Effect::FetchModels {
                        base_url: base,
                        transport: config::Transport::from_kind(
                            self.profiles.get(&choice).and_then(|p| p.kind.as_deref()),
                        )
                        .unwrap_or_default(),
                        key,
                        request,
                    });
                    return Some(Modal::Picker(Picker {
                        title: format!(
                            "{} · {choice} · Enter to select or type a model ID",
                            r.name()
                        ),
                        items: vec![],
                        filter: Buf::new(),
                        sel: 0,
                        target: PickTarget::ModelForRole(r, choice),
                        loading: true,
                        catalog_request: Some(request),
                    }));
                }
                None
            }
            PickTarget::ModelForRole(role, prof) => {
                if !self.profiles.contains_key(&prof) {
                    self.status = "Profile is no longer available".into();
                    return None;
                }
                let default = self.profiles[&prof].model.as_deref();
                let model =
                    (Some(choice.as_str()) != default && !choice.is_empty()).then_some(choice);
                self.set_role(role, prof, model);
                self.status = format!("{} model updated", role.name());
                self.effects.push(Effect::SaveUi);
                None
            }
            PickTarget::NewProvider => {
                let ptype = ProvType::ALL
                    .iter()
                    .find(|t| t.name() == choice)
                    .copied()
                    .unwrap_or(ProvType::Custom);
                let mut f = ProvForm::new(ptype);
                // headless: no working keyring → default to durable storage
                if !self.keyring_ok {
                    f.store = Store::ConfigFile;
                }
                Some(Modal::Provider(f))
            }
        }
    }

    fn set_role(&mut self, role: Role, name: String, model: Option<String>) {
        let (profile, selected) = match role {
            Role::Solo => (&mut self.ui.solo_profile, &mut self.ui.solo_model),
            Role::Orchestrator => (
                &mut self.ui.orchestrator_profile,
                &mut self.ui.orchestrator_model,
            ),
            Role::Worker => (&mut self.ui.worker_profile, &mut self.ui.worker_model),
            Role::Auditor => (&mut self.ui.auditor_profile, &mut self.ui.auditor_model),
        };
        *profile = Some(name);
        *selected = model;
    }

    /// Called by the loop when a model fetch resolves.
    pub fn models_loaded(
        &mut self,
        request: u64,
        models: Vec<crate::provider::ModelInfo>,
        err: Option<String>,
    ) {
        if let Some(Modal::Picker(p)) = &mut self.modal {
            if p.catalog_request != Some(request) {
                return;
            }
            p.catalog_request = None;
            p.loading = false;
            match err {
                Some(_) => {
                    p.items = vec![];
                    p.title = "Catalog unavailable · type a model ID and press Enter".into();
                }
                None => {
                    p.items = models
                        .iter()
                        .map(|m| {
                            let ctx = m
                                .context_length
                                .map(|c| format!(" ctx={}", c))
                                .unwrap_or_default();
                            let tools = m
                                .tools_claimed
                                .map(|t| if t { " tools" } else { "" })
                                .unwrap_or_default();
                            let price = match (m.price_in, m.price_out) {
                                (Some(a), Some(b)) => {
                                    format!(" ${:.2}/${:.2}per-M", a * 1e6, b * 1e6)
                                }
                                _ => String::new(),
                            };
                            PickerItem {
                                label: format!("{}{}{}{}", m.id, ctx, tools, price),
                                value: m.id.clone(),
                            }
                        })
                        .collect();
                    if p.items.is_empty() {
                        p.title = "No models listed · type a model ID and press Enter".into();
                    }
                }
            }
        }
        // A missing remote catalog should still allow selecting the
        // configured profile default, even when working offline.
        if let Some(Modal::Picker(p)) = &mut self.modal {
            if let PickTarget::ModelForRole(_, ref name) = p.target {
                if let Some(id) = self
                    .profiles
                    .get(name)
                    .and_then(|c| c.model.as_ref())
                    .filter(|s| !s.is_empty())
                {
                    if let Some(item) = p.items.iter_mut().find(|item| item.value == *id) {
                        item.label.push_str("   (profile default)");
                    } else {
                        p.items.push(PickerItem {
                            value: id.clone(),
                            label: format!("{id}   (profile default)"),
                        });
                    }
                }
            }
        }
    }

    pub fn probe_done(&mut self, name: &str, res: Result<Probe, String>) {
        match res {
            Ok(p) => {
                self.status = format!(
                    "{name} · stream={:?} tools={:?} usage={:?} ({})",
                    p.streaming, p.tool_calls, p.usage, p.model
                );
            }
            Err(_) => self.status = format!("{name}: check the address, sign-in and model ID."),
        }
        if let Some(Modal::Provider(f)) = &mut self.modal {
            if f.name.text() == name && f.status == "Checking the connection…" {
                f.status.clone_from(&self.status);
            }
        }
    }

    /// Settings rows (computed each draw so they stay in sync), grouped
    /// under non-selectable Header rows. Navigation skips headers.
    pub fn settings_rows(&self) -> Vec<SettingsRow> {
        let mut v = vec![SettingsRow::Header(SettingsPage::Models, "providers")];
        for n in self.profiles.keys() {
            v.push(SettingsRow::EditProfile(n.clone()));
        }
        v.push(SettingsRow::AddProfile);
        v.push(SettingsRow::Header(SettingsPage::Models, "roles"));
        for r in Role::ALL {
            v.push(SettingsRow::Role(r));
        }
        v.extend([
            SettingsRow::Header(SettingsPage::Mission, "execution"),
            SettingsRow::Mode,
            SettingsRow::Workers,
            SettingsRow::Persistence,
        ]);
        if self.ui.persistent_minutes.is_some() {
            v.push(SettingsRow::RequestLimit);
        }
        v.extend((0..self.ui.acceptance.len()).map(SettingsRow::EditCheck));
        if self.ui.acceptance.len() < 16 {
            v.push(SettingsRow::Acceptance);
        }
        v.extend([
            SettingsRow::Header(SettingsPage::Permissions, "local actions"),
            SettingsRow::Auto,
            SettingsRow::Mcp,
            SettingsRow::Header(SettingsPage::Permissions, "web research"),
            SettingsRow::WebAccess,
            SettingsRow::WebKey,
            SettingsRow::WebTest,
            SettingsRow::Header(SettingsPage::Appearance, "appearance"),
            SettingsRow::Theme,
            SettingsRow::Motion,
            SettingsRow::Reasoning,
            SettingsRow::Mouse,
            SettingsRow::Header(SettingsPage::Project, "workspace"),
            SettingsRow::Export,
            SettingsRow::Workspace,
        ]);
        v
    }

    pub(super) fn settings_selection(&self, rows: &[SettingsRow]) -> usize {
        let first = self.settings_sel.min(rows.len() - 1);
        (first..rows.len())
            .find(|&i| !rows[i].is_header())
            .unwrap_or(first)
    }

    fn open_settings_page(&mut self, page: SettingsPage) {
        if let Some(index) = self
            .settings_rows()
            .iter()
            .position(|r| r.page() == page && !r.is_header())
        {
            self.settings_sel = index;
        }
    }

    /// Move the settings selection, skipping section headers. Saturates
    /// at both ends; a selection parked on a header (fresh state, or a
    /// layout change after adding/removing a profile) normalizes first.
    pub fn settings_move(&mut self, dir: isize) {
        let rows = self.settings_rows();
        if rows.is_empty() {
            return;
        }
        let i = self.settings_selection(&rows);
        let mut j = i as isize;
        loop {
            let k = j + dir;
            if k < 0 || k >= rows.len() as isize {
                break;
            }
            j = k;
            if !rows[j as usize].is_header() {
                break;
            }
        }
        // if the step landed on a header (e.g. section above i), keep the
        // normalized position rather than parking on a non-row
        self.settings_sel = if rows[j as usize].is_header() {
            i
        } else {
            j as usize
        };
    }

    /// Settings-tab row activation.
    pub fn settings_activate(&mut self, row: usize) {
        match self.settings_rows().get(row).cloned() {
            Some(SettingsRow::AddProfile) => {
                self.modal = Some(Modal::Picker(Picker {
                    title: "add a provider".into(),
                    items: ProvType::ALL
                        .iter()
                        .map(|t| PickerItem::plain(t.name()))
                        .collect(),
                    filter: Buf::new(),
                    sel: 0,
                    target: PickTarget::NewProvider,
                    loading: false,
                    catalog_request: None,
                }));
            }
            Some(SettingsRow::EditProfile(name)) => {
                if let Some(p) = self.profiles.get(&name).cloned() {
                    if config::Transport::from_kind(p.kind.as_deref()).is_err() {
                        self.status =
                            "Unsupported connection. Choose Add provider to set up a new one."
                                .into();
                        return;
                    }
                    if p.kind.as_deref() == Some("chatgpt") {
                        self.modal=Some(Modal::View {
                            title: "ChatGPT account".into(),
                            text: "Manage this sign-in in SUI Desktop. To change the model here, select a role in Models.".into(),
                            scroll: 0,
                        });
                        return;
                    }
                    let has_key = self.session_keys.contains_key(&name);
                    let mut f = ProvForm::from_existing(&name, &p, has_key);
                    if !self.keyring_ok {
                        f.store = Store::ConfigFile;
                    }
                    self.modal = Some(Modal::Provider(f));
                }
            }
            Some(SettingsRow::Role(role)) => {
                let mut items: Vec<String> = self.profiles.keys().cloned().collect();
                if role == Role::Auditor {
                    items.insert(0, "(same as orchestrator)".into());
                }
                self.modal = Some(Modal::Picker(Picker {
                    title: format!("profile for {}", role.name()),
                    items: items.into_iter().map(PickerItem::plain).collect(),
                    filter: Buf::new(),
                    sel: 0,
                    target: PickTarget::Role(role),
                    loading: false,
                    catalog_request: None,
                }));
            }
            Some(SettingsRow::Mode) => self.toggle_mode(),
            Some(SettingsRow::Export) => {
                self.effects.push(Effect::ExportRun);
            }
            Some(SettingsRow::Workers) => {
                self.ui.worker_count =
                    Some(self.ui.worker_count.unwrap_or(1) % crate::mission::MAX_WORKERS + 1);
                self.effects.push(Effect::SaveUi);
            }
            Some(SettingsRow::Persistence) => {
                self.ui.persistent_minutes = match self.ui.persistent_minutes {
                    None => Some(60),
                    Some(60) => Some(360),
                    Some(360) => Some(1440),
                    _ => None,
                };
                self.effects.push(Effect::SaveUi);
            }
            Some(SettingsRow::Theme) => self.command(Command::Theme),
            Some(SettingsRow::Motion) => self.command(Command::Motion),
            Some(SettingsRow::Reasoning) => self.cycle_reasoning(),
            Some(SettingsRow::Mouse) => {
                self.mouse = !self.mouse;
                self.ui.mouse = Some(self.mouse);
                self.effects.push(Effect::Mouse(self.mouse));
                self.effects.push(Effect::SaveUi);
            }
            Some(SettingsRow::Auto) => {
                // Revocation applies immediately. Enabling unrestricted local
                // commands requires an explicit choice, never two Returns.
                if !self.auto.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    self.modal = Some(Modal::ConfirmLocalAccess);
                }
            }
            Some(SettingsRow::Mcp) => self.command(Command::Mcp),
            Some(SettingsRow::WebAccess) => {
                self.web_access = match self.web_access {
                    crate::web::WebAccess::Off => crate::web::WebAccess::Ask,
                    crate::web::WebAccess::Ask => crate::web::WebAccess::Auto,
                    crate::web::WebAccess::Auto => crate::web::WebAccess::Off,
                };
                self.ui.web_access = Some(self.web_access.name().into());
                self.rebuild_web();
                self.effects.push(Effect::SaveUi);
            }
            Some(SettingsRow::WebKey) => {
                self.modal = Some(Modal::Text {
                    title: "exa api key (optional — masked)".into(),
                    buf: Buf::new(),
                    target: TextTarget::WebKey,
                });
            }
            Some(SettingsRow::WebTest) => {
                self.effects.push(Effect::TestWeb);
            }
            Some(SettingsRow::Workspace) => {
                self.modal = Some(Modal::Text {
                    title: "Default folder · clear to use the current folder".into(),
                    buf: Buf::from(
                        self.ui
                            .workspace
                            .as_deref()
                            .unwrap_or(&self.workspace.to_string_lossy()),
                    ),
                    target: TextTarget::Workspace,
                });
            }
            Some(SettingsRow::RequestLimit) => {
                self.modal = Some(Modal::Text {
                    title: "Provider attempts across all agents · 1 to 10000".into(),
                    buf: Buf::from(
                        &self
                            .ui
                            .mission_requests
                            .unwrap_or(crate::mission::persistence::DEFAULT_REQUESTS)
                            .to_string(),
                    ),
                    target: TextTarget::RequestLimit,
                });
            }
            Some(SettingsRow::EditCheck(index)) => {
                self.modal = Some(Modal::Text {
                    title: format!("Check {} · clear to remove", index + 1),
                    buf: Buf::from(&self.ui.acceptance[index]),
                    target: TextTarget::Acceptance(Some(index)),
                });
            }
            Some(SettingsRow::Acceptance) => {
                self.modal = Some(Modal::Text {
                    title: "Add a required command · no secrets".into(),
                    buf: Buf::new(),
                    target: TextTarget::Acceptance(None),
                });
            }
            Some(SettingsRow::Header(..)) | None => {}
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SettingsPage {
    Models,
    Mission,
    Permissions,
    Appearance,
    Project,
}

impl SettingsPage {
    pub const ALL: [Self; 5] = [
        Self::Models,
        Self::Mission,
        Self::Permissions,
        Self::Appearance,
        Self::Project,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Models => "Models",
            Self::Mission => "Mission",
            Self::Permissions => "Permissions",
            Self::Appearance => "Appearance",
            Self::Project => "Project",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::Models => "Providers & roles",
            Self::Mission => "Limits & tests",
            Self::Permissions => "Commands, web & MCP",
            Self::Appearance => "Theme & motion",
            Self::Project => "Folder & exports",
        }
    }
}

#[derive(Clone)]
pub enum SettingsRow {
    /// Section divider — rendered as a header, never selectable.
    Header(SettingsPage, &'static str),
    AddProfile,
    EditProfile(String),
    Role(Role),
    Mode,
    Export,
    Workers,
    Persistence,
    RequestLimit,
    EditCheck(usize),
    Reasoning,
    Theme,
    Motion,
    Mouse,
    Auto,
    Mcp,
    WebAccess,
    WebKey,
    WebTest,
    Workspace,
    Acceptance,
}

impl SettingsRow {
    pub fn is_header(&self) -> bool {
        matches!(self, Self::Header(..))
    }

    pub fn page(&self) -> SettingsPage {
        match self {
            Self::Header(page, _) => *page,
            Self::EditProfile(_) | Self::Role(_) | Self::AddProfile => SettingsPage::Models,
            Self::Workers
            | Self::Persistence
            | Self::RequestLimit
            | Self::Mode
            | Self::Acceptance
            | Self::EditCheck(_) => SettingsPage::Mission,
            Self::Auto | Self::WebAccess | Self::WebKey | Self::WebTest | Self::Mcp => {
                SettingsPage::Permissions
            }
            Self::Mouse | Self::Motion | Self::Theme | Self::Reasoning => SettingsPage::Appearance,
            Self::Workspace | Self::Export => SettingsPage::Project,
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            Self::Header(..) => "",
            Self::AddProfile => "Sign in, use an API key or connect to a local model.",
            Self::EditProfile(_) => "Change the model or sign in. You can also test the connection.",
            Self::Role(Role::Solo) => "The model you talk to when working directly in a project.",
            Self::Role(Role::Orchestrator) => "This model plans the work and decides what each worker should do.",
            Self::Role(Role::Worker) => "Workers make changes and run checks in separate copies of your code.",
            Self::Role(Role::Auditor) => "This model reviews the combined changes. It can ask for fixes.",
            Self::Mode => "Solo works in your folder. Mission plans first, then runs workers with /run.",
            Self::Export => "Save a report of this run, with sensitive fields removed.",
            Self::Workers => "Up to four tasks at once. More workers can use more requests.",
            Self::Persistence => "Choose Standard or a time limit of 1, 6 or 24 hours. Stop keeps a checkpoint in Persistent mode.",
            Self::Theme => "Choose Slime, dark or your terminal’s own colors.",
            Self::Motion => "Full, calm or off. SUI_MOTION overrides this setting.",
            Self::Reasoning => "Only changes how reasoning is shown. Model effort stays the same.",
            Self::Mouse => "Enable clicks and scrolling. Turn off to use terminal text selection.",
            Self::Auto => "Allow all local commands in Solo until you quit. Mission workers run commands automatically.",
            Self::Mcp => "Review connected tools. Each server has its own permission rules.",
            Self::WebAccess => "Search and fetch can send data off this device. Choose off, ask or auto.",
            Self::WebKey => "An Exa key is optional. Basic search has lower limits.",
            Self::WebTest => "Send one test search to check connectivity.",
            Self::Workspace => "Choose a default folder for the next launch.",
            Self::RequestLimit => "Shared by all agents, including retries. Clear to reset to 500.",
            Self::EditCheck(_) => "Change this test for all Missions. Clear and save to remove it.",
            Self::Acceptance => "Run a command before accepting any Mission. Saved across projects.",
        }
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn new_keyring_entries_follow_the_profile_and_server_only() {
        let mut p = ProfileCfg::default();
        assert_eq!(saved_slot("main", &p).as_deref(), Some("main"));
        assert_eq!(saved_slot("svc:web", &p), None);
        p.keyring = Some(true);
        let slot = saved_slot("main", &p).unwrap();
        assert_ne!(slot, "main");
        assert_eq!(saved_slot(&slot, &ProfileCfg::default()), None);
        p.model = Some("another-model".into());
        p.base_url = Some("https://api.openai.com/v1/".into());
        assert_eq!(saved_slot("main", &p), Some(slot.clone()));
        assert_ne!(saved_slot("other", &p), Some(slot.clone()));
        p.base_url = Some("https://other.example/v1".into());
        assert_ne!(saved_slot("main", &p), Some(slot));
        p.keyring = Some(false);
        assert_eq!(saved_slot("main", &p), None);
        p.keyring = Some(true);
        p.kind = Some("codex-oauth".into());
        assert_eq!(saved_slot("main", &p), None);
    }

    #[test]
    fn reload_drops_cached_keys_after_server_or_credential_changes() {
        let _guard = crate::TEST_ENV_LOCK.lock().unwrap();
        let home = crate::test_http::AuthHome::new();
        let mut app = App::with_state(home.path.clone(), Default::default(), Default::default());
        let mut profiles: BTreeMap<String, ProfileCfg> =
            ["model", "server", "key", "deleted", "auth"]
                .into_iter()
                .map(|n| (n.into(), ProfileCfg::default()))
                .collect();
        app.replace_profiles(profiles.clone());
        for name in profiles.keys() {
            app.session_keys
                .insert(name.clone(), "session-value".into());
        }
        profiles.get_mut("model").unwrap().model = Some("small".into());
        profiles.get_mut("server").unwrap().base_url = Some("https://other.example/v1".into());
        profiles.get_mut("key").unwrap().api_key = Some("replaced".into());
        profiles.get_mut("auth").unwrap().keyring = Some(false);
        profiles.remove("deleted");
        app.replace_profiles(profiles);
        assert_eq!(app.session_keys.len(), 1);
        assert_eq!(
            app.resolve("model").unwrap().1.as_deref(),
            Some("session-value")
        );
        assert_eq!(app.resolve("server").unwrap().1, None);
        assert_eq!(app.resolve("key").unwrap().1.as_deref(), Some("replaced"));
        assert!(!app.matches_server("server", "https://api.openai.com/v1"));
        assert!(app.matches_server("server", "https://other.example/v1/"));
    }
}
