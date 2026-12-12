//! Trust is attached to user-selected servers. Never discover project files,
//! expand environment variables in argv, or use model-supplied endpoints.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Eq, PartialEq, Default, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Off,
    #[default]
    Ask,
    Auto,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub command: Option<PathBuf>,
    #[serde(default)]
    pub args: Vec<String>,
    pub url: Option<String>,
    pub bearer_env: Option<String>,
    #[serde(default)]
    pub access: Access,
    #[serde(default)]
    pub tools: BTreeSet<String>,
    #[serde(default = "timeout")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub legacy: bool,
}
fn timeout() -> u64 {
    30
}

pub(super) fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl Server {
    pub fn validate(&self, alias: &str) -> Result<()> {
        ensure!(
            identifier(alias),
            "use an MCP server name of 1–128 letters, digits, hyphens, dots or underscores"
        );
        ensure!(
            (1..=300).contains(&self.timeout_seconds),
            "MCP {alias} needs timeout_seconds between 1 and 300"
        );
        ensure!(
            self.tools.len() <= 128 && self.tools.iter().all(|t| identifier(t)),
            "MCP {alias} requires up to 128 literal tool names"
        );
        ensure!(
            self.access != Access::Auto || !self.tools.is_empty(),
            "MCP {alias} needs an explicit tool allowlist for automatic access"
        );
        match (&self.command, &self.url) {
            (Some(path), None) => {
                ensure!(
                    path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0),
                    "MCP {alias} requires an absolute executable path"
                );
                ensure!(
                    self.args.len() <= 128
                        && self
                            .args
                            .iter()
                            .all(|a| a.len() <= 4096 && !a.contains('\0')),
                    "invalid arguments for MCP {alias}"
                );
                ensure!(
                    self.bearer_env.is_none(),
                    "MCP {alias} only supports bearer_env with HTTP"
                );
            }
            (None, Some(raw)) => {
                let url = reqwest::Url::parse(raw)
                    .map_err(|_| anyhow::anyhow!("invalid MCP endpoint for {alias}"))?;
                let host = url.host_str().context("missing MCP endpoint host")?;
                let local = host == "localhost"
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback());
                ensure!(raw.len() <= 2048
                    && (url.scheme() == "https" || (url.scheme() == "http" && local))
                    && url.username().is_empty() && url.password().is_none()
                    && url.query().is_none() && url.fragment().is_none(),
                    "MCP {alias} requires HTTPS or loopback HTTP without credentials, query or fragment");
                ensure!(
                    self.args.is_empty(),
                    "MCP {alias} only supports args with stdio"
                );
                if let Some(key) = &self.bearer_env {
                    ensure!(
                        key.len() <= 128
                            && !key.is_empty()
                            && key.bytes().enumerate().all(|(i, b)| b.is_ascii_alphabetic()
                                || b == b'_'
                                || i > 0 && b.is_ascii_digit()),
                        "invalid bearer_env for MCP {alias}"
                    );
                }
            }
            _ => bail!("MCP {alias} needs exactly one of command or url"),
        }
        Ok(())
    }
    pub(super) fn allows(&self, name: &str) -> bool {
        self.access != Access::Off
            && identifier(name)
            && (self.tools.is_empty() || self.tools.contains(name))
    }
    pub(super) fn transport(&self) -> &'static str {
        if self.command.is_some() {
            "stdio"
        } else {
            "http"
        }
    }
}

#[derive(Clone, Default)]
pub struct Registry(pub(super) Arc<BTreeMap<String, Server>>, BTreeSet<String>);

impl Registry {
    pub fn load(explicit: Option<&Path>) -> Result<Self> {
        let mut entries = BTreeMap::new();
        let global = crate::config::global_config_path();
        for path in global
            .as_deref()
            .filter(|p| p.exists())
            .into_iter()
            .chain(explicit)
        {
            let contents =
                std::fs::read_to_string(path).context("read user configuration for MCP")?;
            let doc: toml::Value = contents
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid user configuration"))?;
            if let Some(table) = doc.get("mcp") {
                for (alias, v) in table.as_table().context("expected [mcp.<server>] tables")? {
                    ensure!(identifier(alias), "invalid MCP server name");
                    let cfg: Server = v.clone().try_into().map_err(|_| {
                        anyhow::anyhow!(
                            "invalid [mcp.{alias}] settings. Check field names and types"
                        )
                    })?;
                    cfg.validate(alias)?;
                    entries.insert(alias.clone(), cfg);
                }
            }
        }
        ensure!(entries.len() <= 32, "configure at most 32 MCP servers");
        Ok(Self(Arc::new(entries), BTreeSet::new()))
    }
    pub(crate) fn pause(&mut self, alias: &str, paused: bool) -> Result<()> {
        ensure!(
            self.0
                .get(alias)
                .is_some_and(|cfg| cfg.access != Access::Off),
            "MCP server unavailable in this session"
        );
        if paused {
            self.1.insert(alias.into());
        } else {
            self.1.remove(alias);
        }
        Ok(())
    }
    pub(super) fn paused(&self, alias: &str) -> bool {
        self.1.contains(alias)
    }
    pub(crate) fn known_secrets(&self) -> Vec<String> {
        self.0
            .values()
            .filter_map(|cfg| cfg.bearer_env.as_ref())
            .filter_map(|var| std::env::var(var).ok())
            .filter(|v| !v.is_empty())
            .collect()
    }
    pub fn enabled(&self) -> bool {
        self.0.values().any(|s| s.access != Access::Off)
    }
    /// The digest binds recovered sessions to the original destinations
    /// without storing argv, endpoints, or credentials in the journal.
    pub fn signature(&self) -> Option<String> {
        self.enabled().then(|| {
            crate::context::sha256_hex(
                &serde_json::to_vec(self.0.as_ref()).expect("MCP configuration serializes"),
            )
        })
    }
    pub fn inventory(&self) -> Vec<Value> {
        self.0.iter().map(|(alias,cfg)|json!({
            "name":alias,"transport":cfg.transport(),"access":cfg.access,"paused":self.paused(alias),
            "tools":cfg.tools.iter().take(12).collect::<Vec<_>>(),
            "omitted":cfg.tools.len().saturating_sub(12),"timeout_seconds":cfg.timeout_seconds,
            "auth":if cfg.bearer_env.is_some() {"bearer"} else {"none"}
        })).collect()
    }
}

/// Only called from explicit local CLI configuration commands.
pub fn edit(alias: &str, server: Option<Server>) -> Result<()> {
    ensure!(identifier(alias), "invalid server name");
    let path = crate::config::global_config_path().context("missing user configuration path")?;
    crate::config::edit_user_file(&path, |doc| {
        let table = doc
            .as_table_mut()
            .entry("mcp")
            .or_insert_with(|| {
                let mut t = toml_edit::Table::new();
                t.set_implicit(true);
                toml_edit::Item::Table(t)
            })
            .as_table_mut()
            .context("invalid MCP table")?;
        if let Some(server) = server {
            server.validate(alias)?;
            ensure!(
                !table.contains_key(alias),
                "MCP server already exists. Edit its user settings or remove it first"
            );
            ensure!(table.len() < 32, "configure at most 32 MCP servers");
            table.insert(
                alias,
                toml_edit::Item::Table(toml_edit::ser::to_document(&server)?.into_table()),
            );
        } else {
            ensure!(
                table.remove(alias).is_some(),
                "MCP server is not configured"
            );
        }
        Ok(())
    })
}
