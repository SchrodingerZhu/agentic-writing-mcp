//! Registering the MCP server with Claude Code and Codex.

use std::path::PathBuf;

/// What to register, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOptions {
    /// The `awm` executable that agents start as `awm mcp`.
    pub command: PathBuf,
    /// Register with Claude Code through `claude mcp add --scope user`.
    pub claude: bool,
    /// Register in Codex's `config.toml`.
    pub codex: bool,
    /// Codex's configuration file; defaults to `~/.codex/config.toml`.
    pub codex_config: Option<PathBuf>,
    /// Report the changes without making them.
    pub dry_run: bool,
}

/// The changes made, or that would be made in a dry run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallReport {
    pub changes: Vec<String>,
}

/// Registers the server. Running it again changes nothing when the
/// registrations are current.
pub fn install(options: &InstallOptions) -> anyhow::Result<InstallReport> {
    let _ = options;
    anyhow::bail!("`awm mcp install` is not implemented")
}
