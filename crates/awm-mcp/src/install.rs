//! Registering the MCP server with Antigravity, Claude Code and Codex.
//!
//! Antigravity reads user-scope servers under `mcpServers` from
//! `~/.gemini/config/mcp_config.json`, which this module edits in place.
//! Claude Code keeps user-scope servers under `mcpServers` in `~/.claude.json`
//! (in `$CLAUDE_CONFIG_DIR` when set). This module reads the registration from
//! there and changes it through `claude mcp add --scope user`, because the file
//! belongs to Claude Code. Codex reads `[mcp_servers.<name>]` from
//! `~/.codex/config.toml` (in `$CODEX_HOME` when set), which this module edits
//! in place with its formatting and comments intact.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, Value};

use crate::SERVER_NAME;

/// Arguments after the `awm` executable that start the MCP server.
const SERVE_ARGS: [&str; 1] = ["mcp"];

/// Seconds Codex waits for the server to start.
const CODEX_STARTUP_TIMEOUT_SEC: i64 = 20;

/// Seconds Codex waits for a tool call: more than the longest `get_job` wait.
const CODEX_TOOL_TIMEOUT_SEC: i64 = 1800;

/// The coding agents to register the server with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clients {
    /// Antigravity, in `~/.gemini/config/mcp_config.json`, whether or not
    /// Antigravity is installed yet.
    Antigravity,
    /// Claude Code, through `claude mcp add --scope user`; fails when
    /// `claude` is not on `PATH`.
    Claude,
    /// Codex, in its `config.toml`, whether or not `codex` is installed yet.
    Codex,
    /// Every agent that is installed; the others are skipped.
    All,
}

impl Clients {
    fn includes(self, client: Self) -> bool {
        self == Self::All || self == client
    }
}

/// What to register, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOptions {
    /// The `awm` executable that agents start as `awm mcp`, registered as
    /// given; see [`default_command`].
    pub command: PathBuf,
    pub clients: Clients,
    /// Antigravity's configuration file; defaults to
    /// `~/.gemini/config/mcp_config.json`.
    pub antigravity_config: Option<PathBuf>,
    /// Codex's configuration file; defaults to `~/.codex/config.toml`.
    pub codex_config: Option<PathBuf>,
    /// Report the changes without making them.
    pub dry_run: bool,
}

/// The changes made, or that would be made in a dry run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallReport {
    pub changes: Vec<String>,
    /// Registrations that are current, and agents that were skipped.
    pub notes: Vec<String>,
}

impl InstallReport {
    /// Whether every requested registration is current.
    pub fn is_current(&self) -> bool {
        self.changes.is_empty()
    }
}

/// Registers the server. Running it again changes nothing when the
/// registrations are current.
pub fn install(options: &InstallOptions) -> anyhow::Result<InstallReport> {
    install_in(options, &Environment::from_process()?)
}

/// The running executable, or a program of the same name on `PATH` that is
/// the same file, as that path outlives upgrades that replace the file.
pub fn default_command() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe().context("cannot locate the running executable")?;
    Ok(stable_command(&exe, std::env::var_os("PATH").as_deref()))
}

/// The parts of the process environment that locate the agents.
#[derive(Debug, Clone)]
struct Environment {
    home: PathBuf,
    claude_config_dir: Option<PathBuf>,
    codex_home: Option<PathBuf>,
    path: Option<OsString>,
}

impl Environment {
    fn from_process() -> anyhow::Result<Self> {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        Ok(Self {
            home: var("HOME").context("HOME is not set")?.into(),
            claude_config_dir: var("CLAUDE_CONFIG_DIR").map(Into::into),
            codex_home: var("CODEX_HOME").map(Into::into),
            path: var("PATH"),
        })
    }

    fn find_program(&self, name: &str) -> Option<PathBuf> {
        find_program(name, self.path.as_deref()?)
    }
}

fn install_in(options: &InstallOptions, env: &Environment) -> anyhow::Result<InstallReport> {
    let command = std::path::absolute(&options.command)
        .with_context(|| format!("cannot resolve {}", options.command.display()))?;
    let Some(command) = command.to_str() else {
        bail!("{} is not valid UTF-8", command.display());
    };
    let mut report = InstallReport::default();
    if options.clients.includes(Clients::Antigravity) {
        install_antigravity(command, options, env, &mut report)?;
    }
    if options.clients.includes(Clients::Claude) {
        install_claude(command, options, env, &mut report)?;
    }
    if options.clients.includes(Clients::Codex) {
        install_codex(command, options, env, &mut report)?;
    }
    Ok(report)
}

/// `command`, or a path on `PATH` that names the same file.
fn stable_command(command: &Path, path: Option<&OsStr>) -> PathBuf {
    let (Some(name), Some(path), Ok(target)) =
        (command.file_name(), path, fs::canonicalize(command))
    else {
        return command.to_owned();
    };
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            candidate.is_absolute() && fs::canonicalize(candidate).is_ok_and(|c| c == target)
        })
        .unwrap_or_else(|| command.to_owned())
}

fn find_program(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

fn verb(dry_run: bool, done: &'static str, planned: &'static str) -> &'static str {
    if dry_run { planned } else { done }
}

// ---------------------------------------------------------------------------
// Antigravity

fn install_antigravity(
    command: &str,
    options: &InstallOptions,
    env: &Environment,
    report: &mut InstallReport,
) -> anyhow::Result<()> {
    let path = match &options.antigravity_config {
        Some(path) => path.clone(),
        None => {
            let dir = env.home.join(".gemini/config");
            if options.clients == Clients::All
                && !dir.exists()
                && env.find_program("agy").is_none()
                && env.find_program("antigravity").is_none()
            {
                report.notes.push(format!(
                    "Antigravity: skipped, `agy` and `antigravity` are not on PATH and {} does not exist",
                    dir.display()
                ));
                return Ok(());
            }
            dir.join("mcp_config.json")
        }
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).context(format!("cannot read {}", path.display())),
    };
    let mut document: serde_json::Value = if text.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(&text)
            .with_context(|| format!("{} is not valid JSON", path.display()))?
    };

    let wanted = StdioServer::wanted(command);
    if !set_antigravity_server(&mut document, &wanted)
        .with_context(|| format!("cannot register {SERVER_NAME} in {}", path.display()))?
    {
        report.notes.push(format!(
            "Antigravity: {SERVER_NAME} is registered as `{}`",
            wanted.display()
        ));
        return Ok(());
    }
    report.changes.push(format!(
        "Antigravity: {} mcpServers.{SERVER_NAME} in {}",
        verb(options.dry_run, "updated", "would update"),
        path.display()
    ));
    if !options.dry_run {
        let mut rendered = serde_json::to_string_pretty(&document)?;
        rendered.push('\n');
        write_replacing(&path, rendered.as_bytes())
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// Updates `mcpServers.agentic-writing` and returns whether anything changed.
/// Other keys of the entry, such as `env` and `disabled`, stay unchanged.
fn set_antigravity_server(
    document: &mut serde_json::Value,
    wanted: &StdioServer,
) -> anyhow::Result<bool> {
    let root = document
        .as_object_mut()
        .context("the root value is not a JSON object")?;
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .context("`mcpServers` is not a JSON object")?;
    let server = servers
        .entry(SERVER_NAME)
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .with_context(|| format!("`mcpServers.{SERVER_NAME}` is not a JSON object"))?;

    let mut changed = false;
    let command = serde_json::Value::String(wanted.command.clone());
    if server.get("command") != Some(&command) {
        server.insert("command".into(), command);
        changed = true;
    }
    let args = serde_json::Value::Array(
        wanted
            .args
            .iter()
            .cloned()
            .map(serde_json::Value::String)
            .collect(),
    );
    if server.get("args") != Some(&args) {
        server.insert("args".into(), args);
        changed = true;
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Claude Code

/// The command and arguments of a stdio server.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StdioServer {
    command: String,
    args: Vec<String>,
}

impl StdioServer {
    fn wanted(command: &str) -> Self {
        Self {
            command: command.to_owned(),
            args: SERVE_ARGS.map(String::from).to_vec(),
        }
    }

    fn display(&self) -> String {
        std::iter::once(self.command.as_str())
            .chain(self.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn install_claude(
    command: &str,
    options: &InstallOptions,
    env: &Environment,
    report: &mut InstallReport,
) -> anyhow::Result<()> {
    let dry_run = options.dry_run;
    let config = env
        .claude_config_dir
        .as_ref()
        .unwrap_or(&env.home)
        .join(".claude.json");
    let current = claude_registration(&config)?;
    let wanted = StdioServer::wanted(command);
    if current.as_ref() == Some(&wanted) {
        report.notes.push(format!(
            "Claude Code: {SERVER_NAME} is registered as `{}`",
            wanted.display()
        ));
        return Ok(());
    }
    let Some(claude) = env.find_program("claude") else {
        if options.clients == Clients::Claude {
            bail!("cannot register with Claude Code: `claude` is not on PATH");
        }
        report
            .notes
            .push("Claude Code: skipped, `claude` is not on PATH".into());
        return Ok(());
    };

    report.changes.push(match &current {
        Some(old) => format!(
            "Claude Code: {} {SERVER_NAME} from `{}` to `{}`",
            verb(dry_run, "changed", "would change"),
            old.display(),
            wanted.display()
        ),
        None => format!(
            "Claude Code: {} {SERVER_NAME} as `{}`",
            verb(dry_run, "registered", "would register"),
            wanted.display()
        ),
    });
    if dry_run {
        return Ok(());
    }
    // `claude mcp add` refuses to overwrite an existing server.
    if current.is_some() {
        run_claude(
            &claude,
            env,
            ["mcp", "remove", "--scope", "user", SERVER_NAME],
        )?;
    }
    run_claude(
        &claude,
        env,
        ["mcp", "add", "--scope", "user", SERVER_NAME, "--", command]
            .into_iter()
            .chain(SERVE_ARGS),
    )
}

/// The user-scope registration of the server in Claude Code's `config`.
fn claude_registration(config: &Path) -> anyhow::Result<Option<StdioServer>> {
    let text = match fs::read_to_string(config) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context(format!("cannot read {}", config.display())),
    };
    let json: serde_json::Value = serde_json::from_str(&text)
        .with_context(|| format!("{} is not valid JSON", config.display()))?;
    let Some(server) = json
        .get("mcpServers")
        .and_then(|servers| servers.get(SERVER_NAME))
    else {
        return Ok(None);
    };
    let command = server.get("command").and_then(serde_json::Value::as_str);
    let args = server.get("args").and_then(serde_json::Value::as_array);
    Ok(Some(StdioServer {
        command: command.unwrap_or_default().to_owned(),
        args: args
            .into_iter()
            .flatten()
            .map(|arg| arg.as_str().unwrap_or_default().to_owned())
            .collect(),
    }))
}

fn run_claude<'a>(
    claude: &Path,
    env: &Environment,
    args: impl IntoIterator<Item = &'a str>,
) -> anyhow::Result<()> {
    let mut command = Command::new(claude);
    command
        .args(args)
        .env("HOME", &env.home)
        // A project directory would add project-scope state to the config.
        .current_dir(&env.home)
        .stdin(Stdio::null());
    if let Some(dir) = &env.claude_config_dir {
        command.env("CLAUDE_CONFIG_DIR", dir);
    }
    let output = command
        .output()
        .with_context(|| format!("cannot run {}", claude.display()))?;
    if !output.status.success() {
        bail!(
            "`claude {}` failed ({}): {}",
            command
                .get_args()
                .map(OsStr::to_string_lossy)
                .collect::<Vec<_>>()
                .join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Codex

fn install_codex(
    command: &str,
    options: &InstallOptions,
    env: &Environment,
    report: &mut InstallReport,
) -> anyhow::Result<()> {
    let path = match &options.codex_config {
        Some(path) => path.clone(),
        None => {
            let dir = env
                .codex_home
                .clone()
                .unwrap_or_else(|| env.home.join(".codex"));
            if options.clients == Clients::All
                && !dir.exists()
                && env.find_program("codex").is_none()
            {
                report.notes.push(format!(
                    "Codex: skipped, `codex` is not on PATH and {} does not exist",
                    dir.display()
                ));
                return Ok(());
            }
            dir.join("config.toml")
        }
    };
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).context(format!("cannot read {}", path.display())),
    };
    let mut document: DocumentMut = text
        .parse()
        .with_context(|| format!("{} is not valid TOML", path.display()))?;

    let wanted = StdioServer::wanted(command);
    if !set_codex_server(&mut document, &wanted)
        .with_context(|| format!("cannot register {SERVER_NAME} in {}", path.display()))?
    {
        report.notes.push(format!(
            "Codex: {SERVER_NAME} is registered as `{}`",
            wanted.display()
        ));
        return Ok(());
    }
    report.changes.push(format!(
        "Codex: {} [mcp_servers.{SERVER_NAME}] in {}",
        verb(options.dry_run, "updated", "would update"),
        path.display()
    ));
    if !options.dry_run {
        write_replacing(&path, document.to_string().as_bytes())
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// Brings `[mcp_servers.agentic-writing]` up to date and returns whether
/// anything changed. Other keys of the table, such as `env`, are kept, and
/// so are timeouts longer than the ones set here.
fn set_codex_server(document: &mut DocumentMut, wanted: &StdioServer) -> anyhow::Result<bool> {
    let servers = document.entry("mcp_servers").or_insert_with(|| {
        let mut table = Table::new();
        // Leave out an empty `[mcp_servers]` header.
        table.set_implicit(true);
        Item::Table(table)
    });
    let servers = servers
        .as_table_like_mut()
        .context("`mcp_servers` is not a table")?;
    let server = servers
        .entry(SERVER_NAME)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_like_mut()
        .with_context(|| format!("`mcp_servers.{SERVER_NAME}` is not a table"))?;

    let mut changed = false;
    changed |= ensure(server, "command", wanted.command.as_str().into(), |value| {
        value.as_str() == Some(wanted.command.as_str())
    });
    let args: Array = wanted.args.iter().map(String::as_str).collect();
    changed |= ensure(server, "args", args.into(), |value| {
        value.as_array().is_some_and(|array| {
            array
                .iter()
                .map(Value::as_str)
                .eq(wanted.args.iter().map(|arg| Some(arg.as_str())))
        })
    });
    for (key, seconds) in [
        ("startup_timeout_sec", CODEX_STARTUP_TIMEOUT_SEC),
        ("tool_timeout_sec", CODEX_TOOL_TIMEOUT_SEC),
    ] {
        changed |= ensure(server, key, seconds.into(), |value| {
            let current = value
                .as_integer()
                .map(|n| n as f64)
                .or_else(|| value.as_float());
            current.is_some_and(|current| current >= seconds as f64)
        });
    }
    Ok(changed)
}

/// Sets `key` to `wanted` unless its value is `acceptable`, keeping the
/// comments around an existing value. Returns whether it changed.
fn ensure(
    table: &mut dyn TableLike,
    key: &str,
    wanted: Value,
    acceptable: impl FnOnce(&Value) -> bool,
) -> bool {
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(value) if acceptable(value) => false,
        Some(value) => {
            let decor = value.decor().clone();
            *value = wanted;
            *value.decor_mut() = decor;
            true
        }
        None => {
            table.insert(key, Item::Value(wanted));
            true
        }
    }
}

/// Replaces the file at `path` (or the file a symlink there points to) with
/// `contents` in one step, keeping its permissions; a new file is private.
fn write_replacing(path: &Path, contents: &[u8]) -> io::Result<()> {
    let path = match fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_owned(),
        Err(error) => return Err(error),
    };
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let mode = match fs::metadata(&path) {
        Ok(meta) => meta.permissions().mode() & 0o7777,
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0o600,
        Err(error) => return Err(error),
    };
    let mut temporary_name = OsString::from(".");
    temporary_name.push(path.file_name().unwrap_or_default());
    temporary_name.push(format!(".{}.tmp", std::process::id()));
    let temporary = dir.join(temporary_name);

    let written = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&temporary, &path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        env: Environment,
        awm: PathBuf,
        claude_log: PathBuf,
    }

    /// A temporary home with an `awm` executable and a `claude` stand-in that
    /// logs its arguments and edits `.claude.json` as `claude mcp` does.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let bin = dir.path().join("bin");
        fs::create_dir_all(home.join(".gemini/config")).unwrap();
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let claude_log = dir.path().join("claude.log");
        let script = format!(
            r#"#!/bin/sh
echo "$*" >> '{log}'
case "$2" in
  add) printf '{{"mcpServers":{{"{name}":{{"type":"stdio","command":"%s","args":["%s"],"env":{{}}}}}}}}' "$7" "$8" > "$HOME/.claude.json" ;;
  remove) printf '{{"mcpServers":{{}}}}' > "$HOME/.claude.json" ;;
esac
"#,
            log = claude_log.display(),
            name = SERVER_NAME,
        );
        let executable = |path: &Path, text: &str| {
            fs::write(path, text).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        executable(&bin.join("claude"), &script);
        let awm = bin.join("awm");
        executable(&awm, "#!/bin/sh\n");
        Fixture {
            env: Environment {
                home,
                claude_config_dir: None,
                codex_home: None,
                path: Some(bin.into_os_string()),
            },
            awm,
            claude_log,
            _dir: dir,
        }
    }

    fn options(command: &Path) -> InstallOptions {
        InstallOptions {
            command: command.to_owned(),
            clients: Clients::All,
            antigravity_config: None,
            codex_config: None,
            dry_run: false,
        }
    }

    fn claude_calls(fixture: &Fixture) -> Vec<String> {
        fs::read_to_string(&fixture.claude_log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn install_is_idempotent() {
        let fixture = fixture();
        let awm = fixture.awm.to_str().unwrap();

        let dry = install_in(
            &InstallOptions {
                dry_run: true,
                ..options(&fixture.awm)
            },
            &fixture.env,
        )
        .unwrap();
        assert_eq!(dry.changes.len(), 3);
        assert!(claude_calls(&fixture).is_empty());
        assert!(
            !fixture
                .env
                .home
                .join(".gemini/config/mcp_config.json")
                .exists()
        );
        assert!(!fixture.env.home.join(".codex/config.toml").exists());

        let first = install_in(&options(&fixture.awm), &fixture.env).unwrap();
        assert_eq!(first.changes.len(), 3, "{first:?}");
        assert_eq!(
            claude_calls(&fixture),
            [format!("mcp add --scope user {SERVER_NAME} -- {awm} mcp")]
        );
        let antigravity =
            fs::read_to_string(fixture.env.home.join(".gemini/config/mcp_config.json")).unwrap();
        assert_eq!(
            antigravity,
            format!(
                "{{\n  \"mcpServers\": {{\n    \"{SERVER_NAME}\": {{\n      \"args\": [\n        \"mcp\"\n      ],\n      \"command\": \"{awm}\"\n    }}\n  }}\n}}\n"
            )
        );
        let antigravity_mode =
            fs::metadata(fixture.env.home.join(".gemini/config/mcp_config.json"))
                .unwrap()
                .permissions()
                .mode();
        assert_eq!(antigravity_mode & 0o777, 0o600);
        let codex = fs::read_to_string(fixture.env.home.join(".codex/config.toml")).unwrap();
        assert_eq!(
            codex,
            format!(
                "[mcp_servers.{SERVER_NAME}]\ncommand = \"{awm}\"\nargs = [\"mcp\"]\n\
                 startup_timeout_sec = 20\ntool_timeout_sec = 1800\n"
            )
        );
        let mode = fs::metadata(fixture.env.home.join(".codex/config.toml"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        let second = install_in(&options(&fixture.awm), &fixture.env).unwrap();
        assert!(second.is_current(), "{second:?}");
        assert_eq!(claude_calls(&fixture).len(), 1);
    }

    #[test]
    fn changed_command_replaces_the_claude_registration() {
        let fixture = fixture();
        let old = StdioServer::wanted("/old/awm");
        fs::write(
            fixture.env.home.join(".claude.json"),
            serde_json::json!({
                "mcpServers": {SERVER_NAME: {"command": old.command, "args": old.args}}
            })
            .to_string(),
        )
        .unwrap();
        let report = install_in(
            &InstallOptions {
                clients: Clients::Claude,
                ..options(&fixture.awm)
            },
            &fixture.env,
        )
        .unwrap();
        assert_eq!(report.changes.len(), 1);
        let calls = claude_calls(&fixture);
        assert_eq!(calls[0], format!("mcp remove --scope user {SERVER_NAME}"));
        assert!(calls[1].starts_with("mcp add --scope user"));
    }

    #[test]
    fn codex_edit_keeps_formatting_and_user_settings() {
        let fixture = fixture();
        let config = fixture.env.home.join(".codex/config.toml");
        let original = format!(
            "# my settings\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other\"\n\n\
             [mcp_servers.{SERVER_NAME}]\ncommand = \"/old/awm\" # keep me\n\
             tool_timeout_sec = 3600\nenv = {{ RUST_LOG = \"debug\" }}\n"
        );
        fs::write(&config, &original).unwrap();
        let report = install_in(
            &InstallOptions {
                clients: Clients::Codex,
                ..options(&fixture.awm)
            },
            &fixture.env,
        )
        .unwrap();
        assert_eq!(report.changes.len(), 1);

        let edited = fs::read_to_string(&config).unwrap();
        let awm = fixture.awm.to_str().unwrap();
        assert!(edited.starts_with("# my settings\nmodel = \"o3\"\n\n[mcp_servers.other]\n"));
        assert!(edited.contains(&format!("command = \"{awm}\" # keep me\n")));
        assert!(edited.contains("tool_timeout_sec = 3600\n"));
        assert!(edited.contains("env = { RUST_LOG = \"debug\" }\n"));
        assert!(edited.contains("startup_timeout_sec = 20\n"));
        assert!(edited.contains("args = [\"mcp\"]\n"));
    }

    #[test]
    fn antigravity_handles_empty_file_and_keeps_user_settings() {
        let fixture = fixture();
        let config = fixture.env.home.join(".gemini/config/mcp_config.json");
        fs::write(&config, "").unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();

        let antigravity_only = InstallOptions {
            clients: Clients::Antigravity,
            ..options(&fixture.awm)
        };
        let report = install_in(&antigravity_only, &fixture.env).unwrap();
        assert_eq!(report.changes.len(), 1);
        let mode = fs::metadata(&config).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
        assert!(fs::read_to_string(&config).unwrap().ends_with('\n'));

        fs::write(
            &config,
            serde_json::json!({
                "customKey": true,
                "mcpServers": {
                    "other": { "command": "other" },
                    SERVER_NAME: {
                        "command": "/old/awm",
                        "disabled": true,
                        "env": { "RUST_LOG": "debug" }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let report = install_in(&antigravity_only, &fixture.env).unwrap();
        assert_eq!(report.changes.len(), 1);

        let edited: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&config).unwrap()).unwrap();
        let awm = fixture.awm.to_str().unwrap();
        assert_eq!(
            edited,
            serde_json::json!({
                "customKey": true,
                "mcpServers": {
                    "other": { "command": "other" },
                    SERVER_NAME: {
                        "command": awm,
                        "args": ["mcp"],
                        "disabled": true,
                        "env": { "RUST_LOG": "debug" }
                    }
                }
            })
        );
        assert!(
            install_in(&antigravity_only, &fixture.env)
                .unwrap()
                .is_current()
        );
    }

    #[test]
    fn missing_agents_are_skipped() {
        let mut fixture = fixture();
        fs::remove_dir_all(fixture.env.home.join(".gemini")).unwrap();
        fs::remove_dir(fixture.env.home.join(".codex")).unwrap();
        fixture.env.path = Some(OsString::from("/nonexistent"));
        let report = install_in(&options(&fixture.awm), &fixture.env).unwrap();
        assert!(report.is_current());
        assert_eq!(report.notes.len(), 3);

        // `agy` on PATH triggers registration under `All` even before first run.
        let agy_bin = fixture._dir.path().join("agy-bin");
        fs::create_dir_all(&agy_bin).unwrap();
        let agy = agy_bin.join("agy");
        fs::write(&agy, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&agy, fs::Permissions::from_mode(0o755)).unwrap();
        fixture.env.path = Some(agy_bin.into_os_string());
        assert_eq!(
            install_in(&options(&fixture.awm), &fixture.env)
                .unwrap()
                .changes
                .len(),
            1
        );
        fs::remove_dir_all(fixture.env.home.join(".gemini")).unwrap();
        fixture.env.path = Some(OsString::from("/nonexistent"));

        // An agent asked for by name is registered, or the install fails.
        let antigravity = InstallOptions {
            clients: Clients::Antigravity,
            ..options(&fixture.awm)
        };
        assert_eq!(
            install_in(&antigravity, &fixture.env)
                .unwrap()
                .changes
                .len(),
            1
        );
        assert!(
            fixture
                .env
                .home
                .join(".gemini/config/mcp_config.json")
                .exists()
        );
        let codex = InstallOptions {
            clients: Clients::Codex,
            ..options(&fixture.awm)
        };
        assert_eq!(install_in(&codex, &fixture.env).unwrap().changes.len(), 1);
        assert!(fixture.env.home.join(".codex/config.toml").exists());
        let claude = InstallOptions {
            clients: Clients::Claude,
            ..options(&fixture.awm)
        };
        assert!(install_in(&claude, &fixture.env).is_err());
    }

    #[test]
    fn stable_command_prefers_path_entry() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let bin = dir.path().join("bin");
        fs::create_dir_all(&store).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::write(store.join("awm"), "").unwrap();
        std::os::unix::fs::symlink(store.join("awm"), bin.join("awm")).unwrap();
        let path = std::env::join_paths([&bin]).unwrap();
        assert_eq!(
            stable_command(&store.join("awm"), Some(&path)),
            bin.join("awm")
        );
        let unrelated = dir.path().join("awm");
        fs::write(&unrelated, "").unwrap();
        assert_eq!(stable_command(&unrelated, Some(&path)), unrelated);
    }
}
