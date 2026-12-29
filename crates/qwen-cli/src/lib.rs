//! Qwen Code Rust port CLI entrypoint and command assembly.

use std::collections::HashSet;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};
use qwen_acp::AcpServer;
use qwen_agents::AgentRegistry;
use qwen_auth::{AuthStore, resolve_api_key};
use qwen_client::{ClientConfig, LlmClient};
use qwen_config::{
    LoadedSettings, Settings, SettingsPaths, add_trusted_directory, load_settings,
    resolve_provider, settings_json_schema, settings_paths,
};
use qwen_engine::{DEFAULT_MAX_TURNS, Engine, EngineConfig};
use qwen_hooks::HookRunner;
use qwen_mcp::McpManager;
use qwen_memory::MemoryStore;
use qwen_permissions::{ApprovalHandler, DenyAllApprover, PermissionConfig, PermissionManager};
use qwen_plugins::{discover_plugins, render_plugin_list};
use qwen_resource::{ResourceOptions, load_agents, load_output_styles, load_skills};
use qwen_sandbox::sandbox_report;
use qwen_sdk::{OutputFormat, run_headless};
use qwen_session::{Session, SessionStore};
use qwen_skills::SkillRuntime;
use qwen_telemetry::init_tracing;
use qwen_tools::ToolRegistry;
use qwen_tui::{
    InteractiveApprover, ThemeKind, TuiOptions, approval_channel, run_repl, run_tui, shared_stdin,
};
use qwen_types::PermissionMode;
use qwen_types::paths::{config_dir as default_config_dir, expand_tilde, home_dir};
use qwen_types::secrets::SecretString;
use qwen_types::terminal::{sanitize_terminal_text, truncate_chars};
use qwen_workflows::{TaskStore, parse_schedule};

/// Top-level CLI arguments.
#[derive(Debug, Parser)]
#[command(name = "qwen", version, about = "Qwen Code (Rust port)")]
pub struct Cli {
    /// Optional subcommand.
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Prompt text (positional). Runs headlessly when provided.
    #[arg(value_name = "PROMPT")]
    pub prompt_args: Vec<String>,

    /// Run non-interactively (headless mode).
    #[arg(short = 'p', long = "print")]
    pub print: bool,

    /// Explicit prompt text.
    #[arg(long = "prompt", value_name = "TEXT")]
    pub prompt_flag: Option<String>,

    /// Model name (supports `provider/model` for configured providers).
    #[arg(short = 'm', long, value_name = "MODEL")]
    pub model: Option<String>,

    /// Provider id from settings.providers.
    #[arg(long, value_name = "PROVIDER")]
    pub provider: Option<String>,

    /// Permission mode: default, plan, auto, bypass_permissions, accept_edits, dont_ask.
    #[arg(long = "permission-mode", value_name = "MODE")]
    pub permission_mode: Option<PermissionMode>,

    /// Skip permission prompts (dangerous; alias for --permission-mode bypass_permissions).
    #[arg(long, conflicts_with = "permission_mode")]
    pub yolo: bool,

    /// Skip permission prompts (dangerous alias).
    #[arg(
        long = "dangerously-skip-permissions",
        hide = true,
        conflicts_with = "permission_mode"
    )]
    pub dangerously_skip_permissions: bool,

    /// Output format for headless mode: text, json, or stream-json.
    #[arg(
        short = 'o',
        long = "output-format",
        default_value = "text",
        value_name = "FORMAT"
    )]
    pub output_format: String,

    /// Working directory.
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<PathBuf>,

    /// Additional allowed directory for file tools (repeatable).
    #[arg(long = "add-dir", value_name = "DIR")]
    pub add_dir: Vec<PathBuf>,

    /// User configuration directory override (default ~/.qwen).
    #[arg(long = "config-dir", value_name = "DIR")]
    pub config_dir: Option<PathBuf>,

    /// Trust the workspace for this invocation.
    #[arg(long)]
    pub trust: bool,

    /// Maximum model turns per prompt.
    #[arg(long = "max-turns", value_name = "N")]
    pub max_turns: Option<u32>,

    /// Override the base system prompt.
    #[arg(long = "system-prompt", value_name = "TEXT")]
    pub system_prompt: Option<String>,

    /// Append instructions to the system prompt.
    #[arg(long = "append-system-prompt", value_name = "TEXT")]
    pub append_system_prompt: Option<String>,

    /// Output style name from configured output-styles.
    #[arg(long = "output-style", value_name = "NAME")]
    pub output_style: Option<String>,

    /// Continue the most recent session for this workspace.
    #[arg(short = 'c', long = "continue")]
    pub continue_session: bool,

    /// Resume a specific session id.
    #[arg(short = 'r', long = "resume", value_name = "SESSION_ID")]
    pub resume: Option<String>,

    /// List stored sessions for this workspace.
    #[arg(long = "list-sessions")]
    pub list_sessions: bool,

    /// Delete a stored session id.
    #[arg(long = "delete-session", value_name = "SESSION_ID")]
    pub delete_session: Option<String>,

    /// Do not persist session state.
    #[arg(long = "no-session-persistence")]
    pub no_session_persistence: bool,

    /// Run the Agent Client Protocol JSON-RPC server on stdio.
    #[arg(long)]
    pub acp: bool,

    /// Enable debug logging to stderr.
    #[arg(long)]
    pub debug: bool,
}

/// Subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Manage API keys in the private auth store.
    Auth {
        /// Auth action.
        #[command(subcommand)]
        action: AuthCommand,
    },
    /// Inspect settings, paths, and generated schema.
    Config {
        /// Config action.
        #[command(subcommand)]
        action: ConfigCommand,
    },
    /// List or delete stored sessions.
    Sessions {
        /// Sessions action.
        #[command(subcommand)]
        action: SessionsCommand,
    },
    /// Manage persistent memory entries.
    Memory {
        /// Memory action.
        #[command(subcommand)]
        action: MemoryCommand,
    },
    /// Inspect discovered skills.
    Skills {
        /// Skills action.
        #[command(subcommand)]
        action: SkillsCommand,
    },
    /// Inspect discovered agents.
    Agents {
        /// Agents action.
        #[command(subcommand)]
        action: AgentsCommand,
    },
    /// Inspect configured MCP servers.
    Mcp {
        /// MCP action.
        #[command(subcommand)]
        action: McpCommand,
    },
    /// Inspect installed plugins.
    Plugins {
        /// Plugins action.
        #[command(subcommand)]
        action: PluginsCommand,
    },
    /// Manage scheduled tasks.
    Cron {
        /// Cron action.
        #[command(subcommand)]
        action: CronCommand,
    },
    /// Show environment, sandbox, and configuration diagnostics.
    Doctor(DoctorArgs),
    /// Manage trusted workspace directories.
    Trust {
        /// Trust action.
        #[command(subcommand)]
        action: TrustCommand,
    },
}

/// Auth actions.
#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Store an API key for a provider (prompts securely if --key is omitted).
    SetKey {
        /// Provider id.
        provider: String,
        /// API key value (not recommended; visible in shell history).
        #[arg(long)]
        key: Option<String>,
    },
    /// Remove a stored API key.
    RemoveKey {
        /// Provider id.
        provider: String,
    },
    /// List providers with stored keys (not the keys themselves).
    List,
}

/// Config actions.
#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Print resolved settings file paths.
    Paths,
    /// Print effective merged settings with secrets redacted.
    Show,
    /// Print generated settings JSON Schema.
    Schema,
}

/// Session actions.
#[derive(Debug, Subcommand)]
pub enum SessionsCommand {
    /// List sessions for the workspace.
    List,
    /// Delete a session by id.
    Delete {
        /// Session id.
        id: String,
    },
}

/// Memory actions.
#[derive(Debug, Subcommand)]
pub enum MemoryCommand {
    /// Add a memory entry.
    Add {
        /// Memory text.
        text: String,
        /// Scope: user or project.
        #[arg(long, default_value = "user")]
        scope: String,
        /// Tag (repeatable).
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// Search memory entries.
    Search {
        /// Query text.
        query: String,
    },
    /// List memory entries.
    List,
    /// Remove a memory entry by id.
    Remove {
        /// Entry id.
        id: String,
    },
}

/// Skills actions.
#[derive(Debug, Subcommand)]
pub enum SkillsCommand {
    /// List visible skills.
    List,
    /// Show one skill's body.
    Show {
        /// Skill name.
        name: String,
    },
}

/// Agents actions.
#[derive(Debug, Subcommand)]
pub enum AgentsCommand {
    /// List agent definitions.
    List,
    /// Show one agent's details.
    Show {
        /// Agent name.
        name: String,
    },
}

/// MCP actions.
#[derive(Debug, Subcommand)]
pub enum McpCommand {
    /// List configured MCP servers.
    List,
}

/// Plugins actions.
#[derive(Debug, Subcommand)]
pub enum PluginsCommand {
    /// List discovered plugins.
    List,
}

/// Cron actions.
#[derive(Debug, Subcommand)]
pub enum CronCommand {
    /// Add a scheduled task.
    Add {
        /// Schedule (`@every 5m` or simple 5-field cron).
        schedule: String,
        /// Prompt to run when due.
        prompt: String,
    },
    /// List scheduled tasks.
    List,
    /// Remove a scheduled task.
    Remove {
        /// Task id.
        id: String,
    },
    /// Execute due tasks once.
    Tick,
}

/// Doctor options.
#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

/// Trust actions.
#[derive(Debug, Subcommand)]
pub enum TrustCommand {
    /// Trust a directory (defaults to current workspace).
    Add {
        /// Directory to trust.
        directory: Option<PathBuf>,
    },
    /// Check whether the workspace is trusted.
    Status,
}

/// Runs the CLI and maps failures to exit codes.
pub async fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let code = error.exit_code();
            let _ = error.print();
            return ExitCode::from(u8::try_from(code).unwrap_or(2));
        }
    };
    init_tracing(cli.debug);
    match execute(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(1)
        }
    }
}

async fn execute(mut cli: Cli) -> Result<()> {
    if let Some(command) = cli.command.take() {
        return run_command(&cli, command).await;
    }

    let base = load_base(&cli)?;
    let format: OutputFormat = cli
        .output_format
        .parse()
        .map_err(|error: String| anyhow!(error))?;

    if cli.list_sessions {
        list_sessions(&base)?;
        return Ok(());
    }
    if let Some(id) = &cli.delete_session {
        delete_session(&base, id)?;
        return Ok(());
    }

    if cli.acp {
        let (engine, _session) = build_engine(&cli, &base, Arc::new(DenyAllApprover)).await?;
        let model = engine_model(&base, &cli)?;
        let mut server = AcpServer::new(Arc::new(engine), base.workspace.clone(), model);
        let reader = tokio::io::BufReader::new(tokio::io::stdin());
        server
            .serve(reader, tokio::io::stdout())
            .await
            .context("ACP server failed")?;
        return Ok(());
    }

    let positional = cli.prompt_args.join(" ");
    let explicit_prompt = cli
        .prompt_flag
        .clone()
        .or_else(|| (!positional.trim().is_empty()).then_some(positional));
    let headless = cli.print || format != OutputFormat::Text || explicit_prompt.is_some();

    let prompt = if let Some(prompt) = explicit_prompt {
        prompt
    } else if headless {
        let mut buffer = String::new();
        use tokio::io::AsyncReadExt;
        tokio::io::stdin()
            .read_to_string(&mut buffer)
            .await
            .context("failed to read prompt from stdin")?;
        if buffer.trim().is_empty() {
            bail!("no prompt provided (pass PROMPT, --prompt, or pipe stdin)");
        }
        buffer
    } else {
        String::new()
    };

    let use_tui = !headless && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let shared_input = if headless || use_tui {
        None
    } else {
        Some(shared_stdin())
    };
    let mut approval_rx = None;
    let approver: Arc<dyn ApprovalHandler> = if use_tui {
        let (approver, receiver) = approval_channel(32);
        approval_rx = Some(receiver);
        approver
    } else if let Some(input) = &shared_input {
        Arc::new(InteractiveApprover::new(Arc::clone(input)))
    } else {
        Arc::new(DenyAllApprover)
    };

    let (engine, mut session) = build_engine(&cli, &base, approver).await?;

    if headless {
        let mut stdout = tokio::io::stdout();
        run_headless(&engine, &mut session, &prompt, format, &mut stdout)
            .await
            .context("headless execution failed")?;
    } else if use_tui {
        let settings = &base.loaded.settings;
        let model = engine_model(&base, &cli)?;
        let mut options = TuiOptions::new(model, base.workspace.clone());
        options.version = env!("CARGO_PKG_VERSION").to_string();
        options.theme = ThemeKind::parse(settings.ui.theme.as_deref());
        options.hide_banner = settings.ui.hide_banner;
        options.trusted = base.loaded.trusted;
        options.permission_mode = engine.permission_mode();
        options.yolo_disabled = settings.security.disable_yolo_mode;
        let receiver =
            approval_rx.ok_or_else(|| anyhow!("interactive approval channel unavailable"))?;
        run_tui(Arc::new(engine), &mut session, options, receiver)
            .await
            .context("interactive session failed")?;
    } else {
        let input = shared_input.ok_or_else(|| anyhow!("interactive input unavailable"))?;
        let mut stdout = tokio::io::stdout();
        run_repl(
            &engine,
            &mut session,
            input,
            &mut stdout,
            base.loaded.settings.ui.hide_banner,
        )
        .await
        .context("interactive session failed")?;
    }

    if !cli.no_session_persistence {
        session.updated_at = qwen_types::timestamp::now();
        SessionStore::new(base.config_dir.clone())
            .save(&session)
            .context("failed to save session")?;
    }
    Ok(())
}

async fn run_command(cli: &Cli, command: Command) -> Result<()> {
    match command {
        Command::Auth { action } => run_auth(cli, action),
        Command::Config { action } => run_config(cli, action),
        Command::Sessions { action } => run_sessions(cli, action),
        Command::Memory { action } => run_memory(cli, action),
        Command::Skills { action } => run_skills(cli, action),
        Command::Agents { action } => run_agents(cli, action),
        Command::Mcp { action } => run_mcp(cli, action),
        Command::Plugins { action } => run_plugins(cli, action),
        Command::Cron { action } => run_cron(cli, action).await,
        Command::Doctor(args) => run_doctor(cli, args),
        Command::Trust { action } => run_trust(cli, action),
    }
}

struct BaseContext {
    workspace: PathBuf,
    config_dir: PathBuf,
    loaded: LoadedSettings,
}

fn load_base(cli: &Cli) -> Result<BaseContext> {
    let workspace = match &cli.cwd {
        Some(path) => path.clone(),
        None => std::env::current_dir().context("failed to determine current directory")?,
    };
    let workspace = std::fs::canonicalize(&workspace)
        .with_context(|| format!("workspace does not exist: {}", workspace.display()))?;
    if !workspace.is_dir() {
        bail!("workspace is not a directory: {}", workspace.display());
    }
    let config_override = cli.config_dir.as_ref().map(|path| {
        if path.is_absolute() {
            path.clone()
        } else {
            workspace.join(path)
        }
    });
    let loaded = load_settings(&workspace, config_override.as_deref(), cli.trust)
        .context("failed to load settings")?;
    let config_dir = loaded.paths.config_dir.clone();
    for warning in &loaded.warnings {
        eprintln!("warning: {warning}");
    }
    Ok(BaseContext {
        workspace,
        config_dir,
        loaded,
    })
}

fn effective_mode(cli: &Cli, settings: &Settings) -> Result<PermissionMode> {
    if cli.yolo || cli.dangerously_skip_permissions {
        return Ok(PermissionMode::BypassPermissions);
    }
    if let Some(mode) = cli.permission_mode {
        return Ok(mode);
    }
    match settings.general.default_permission_mode.as_deref() {
        Some(name) => name
            .parse::<PermissionMode>()
            .map_err(|error| anyhow!(error.to_string())),
        None => Ok(PermissionMode::Default),
    }
}

fn build_permission_manager(cli: &Cli, base: &BaseContext) -> Result<PermissionManager> {
    let settings = &base.loaded.settings;
    let mode = effective_mode(cli, settings)?;
    let mut additional = Vec::new();
    for raw in &settings.permissions.additional_directories {
        let path = expand_tilde(raw);
        let path = if path.is_absolute() {
            path
        } else {
            base.workspace.join(path)
        };
        additional.push(path);
    }
    for path in &cli.add_dir {
        let path = expand_tilde(&path.to_string_lossy());
        let path = if path.is_absolute() {
            path
        } else {
            base.workspace.join(path)
        };
        additional.push(path);
    }
    let tool_allowlist = settings
        .tools
        .core
        .as_ref()
        .map(|list| list.iter().cloned().collect::<HashSet<_>>());
    let tool_exclude = settings.tools.exclude.iter().cloned().collect();
    let config = PermissionConfig {
        additional_directories: additional,
        tool_allowlist,
        tool_exclude,
        disable_yolo_mode: settings.security.disable_yolo_mode,
        audit_log: Some(base.config_dir.join("logs").join("audit.jsonl")),
    };
    PermissionManager::new(&base.workspace, mode, config)
        .context("failed to initialize permission manager")
}

fn resolve_model_id(cli: &Cli, base: &BaseContext) -> Result<String> {
    Ok(resolve_provider(
        &base.loaded.settings,
        cli.model.as_deref(),
        cli.provider.as_deref(),
    )?
    .model)
}

fn engine_model(base: &BaseContext, cli: &Cli) -> Result<String> {
    resolve_model_id(cli, base)
}

async fn build_engine(
    cli: &Cli,
    base: &BaseContext,
    approver: Arc<dyn ApprovalHandler>,
) -> Result<(Engine, Session)> {
    let settings = &base.loaded.settings;
    let permissions = Arc::new(build_permission_manager(cli, base)?);
    let resolved = resolve_provider(settings, cli.model.as_deref(), cli.provider.as_deref())
        .context("failed to resolve model provider")?;
    let api_key = resolve_api_key(
        &base.config_dir,
        &resolved.id,
        resolved.api_key.as_ref(),
        &resolved.api_key_env,
    )
    .context("failed to resolve API key")?;

    let mut client_config = ClientConfig::new(
        resolved.base_url.clone(),
        Some(SecretString::from(
            qwen_types::secrets::ExposeSecret::expose_secret(&api_key).to_string(),
        )),
    );
    client_config.embeddings_base_url = Some(resolved.embeddings_base_url.clone());
    client_config.embeddings_api_key = resolved.embeddings_api_key.as_ref().map(|key| {
        SecretString::from(qwen_types::secrets::ExposeSecret::expose_secret(key).to_string())
    });
    client_config.first_payload_timeout =
        std::time::Duration::from_millis(resolved.first_payload_timeout_ms.clamp(1000, 600_000));
    client_config.stream_idle_timeout =
        std::time::Duration::from_millis(resolved.stream_idle_timeout_ms.clamp(1000, 3_600_000));
    client_config.allow_private_endpoints = resolved.allow_private_endpoints;
    client_config.allow_insecure_localhost = resolved.allow_insecure_localhost;
    let client = Arc::new(LlmClient::new(client_config).context("invalid provider endpoint")?);

    let resource_options = ResourceOptions {
        user_config_dir: base.config_dir.clone(),
        workspace: base.workspace.clone(),
        trusted: base.loaded.trusted,
        load_from_agents_dir: settings.skills.load_from_agents_directory,
        home_dir: home_dir(),
    };
    let skills = SkillRuntime::load(&resource_options, &settings.skills);
    for diagnostic in skills.diagnostics() {
        tracing::warn!("skill load diagnostic: {diagnostic}");
    }

    let output_style = if let Some(name) = &cli.output_style {
        let styles = load_output_styles(&resource_options);
        styles
            .items
            .into_iter()
            .find(|style| style.name.eq_ignore_ascii_case(name))
            .map(|style| style.body)
            .ok_or_else(|| anyhow!("output style '{name}' not found"))
            .map(Some)?
    } else {
        None
    };

    let hooks = Arc::new(HookRunner::new(
        settings.hooks.clone(),
        base.workspace.clone(),
        settings.disable_all_hooks,
    ));

    let (mcp, mcp_diagnostics) =
        futures_mcp_connect(&settings.mcp_servers, &base.workspace, base.loaded.trusted).await;
    for diagnostic in mcp_diagnostics {
        tracing::warn!("{diagnostic}");
    }

    let mut engine_config = EngineConfig {
        model: resolved.model.clone(),
        system_prompt: cli.system_prompt.clone().unwrap_or_default(),
        append_system_prompt: cli.append_system_prompt.clone(),
        max_turns: cli
            .max_turns
            .or(settings.ui.max_turns)
            .unwrap_or(DEFAULT_MAX_TURNS),
        max_tokens: None,
        workspace_root: base.workspace.clone(),
        context_file_name: settings
            .context
            .file_name
            .clone()
            .unwrap_or_else(|| "QWEN.md".to_string()),
        output_style,
    };
    if engine_config.context_file_name.contains('/')
        || engine_config.context_file_name.contains('\\')
        || engine_config.context_file_name == ".."
    {
        bail!("context.fileName must be a simple file name");
    }
    engine_config.max_turns = engine_config.max_turns.max(1);

    let engine = Engine::new(
        client,
        Arc::new(ToolRegistry::new()),
        Arc::new(mcp),
        permissions,
        hooks,
        approver,
        engine_config,
        Some(&skills),
    );

    let store = SessionStore::new(base.config_dir.clone());
    let session = if let Some(id) = &cli.resume {
        store
            .load(&base.workspace, id)
            .context("failed to resume session")?
    } else if cli.continue_session {
        match store
            .latest(&base.workspace)
            .context("failed to load sessions")?
        {
            Some(mut session) => {
                session.model.clone_from(&resolved.model);
                session
            }
            None => Session::new(base.workspace.clone(), resolved.model.clone(), None),
        }
    } else {
        Session::new(base.workspace.clone(), resolved.model.clone(), None)
    };
    Ok((engine, session))
}

async fn futures_mcp_connect(
    configs: &std::collections::BTreeMap<String, qwen_config::McpServerSettings>,
    workspace: &Path,
    trusted: bool,
) -> (McpManager, Vec<String>) {
    McpManager::connect_all(configs, workspace, trusted).await
}

fn run_auth(cli: &Cli, action: AuthCommand) -> Result<()> {
    let base = load_base(cli)?;
    match action {
        AuthCommand::SetKey { provider, key } => {
            let key = match key {
                Some(value) => value,
                None => rpassword::prompt_password(format!("API key for {provider}: "))
                    .context("failed to read API key")?,
            };
            let key = key.trim().to_string();
            if key.is_empty() {
                bail!("API key must not be empty");
            }
            let mut store = AuthStore::load(&base.config_dir)?;
            store.set(&provider, SecretString::from(key))?;
            println!("Stored API key for provider '{provider}'.");
        }
        AuthCommand::RemoveKey { provider } => {
            let mut store = AuthStore::load(&base.config_dir)?;
            let removed = store.remove(&provider)?;
            if removed {
                println!("Removed API key for provider '{provider}'.");
            } else {
                println!("No stored key for provider '{provider}'.");
            }
        }
        AuthCommand::List => {
            let store = AuthStore::load(&base.config_dir)?;
            let providers = store.providers();
            if providers.is_empty() {
                println!("No stored API keys.");
            } else {
                for provider in providers {
                    println!("{provider}");
                }
            }
        }
    }
    Ok(())
}

fn run_config(cli: &Cli, action: ConfigCommand) -> Result<()> {
    let base = load_base(cli)?;
    match action {
        ConfigCommand::Paths => {
            let paths: SettingsPaths = settings_paths(&base.workspace, cli.config_dir.as_deref());
            let value = serde_json::json!({
                "configDir": paths.config_dir,
                "userSettings": paths.user_settings,
                "projectSettings": paths.project_settings,
                "projectLocalSettings": paths.project_local_settings,
                "trusted": base.loaded.trusted,
                "sources": base.loaded.sources,
            });
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        ConfigCommand::Show => {
            let value = serde_json::to_value(&base.loaded.settings)?;
            let redacted = qwen_types::redact::redact_value(&value);
            println!("{}", serde_json::to_string_pretty(&redacted)?);
        }
        ConfigCommand::Schema => {
            let schema = settings_json_schema()?;
            println!("{}", serde_json::to_string_pretty(&schema)?);
        }
    }
    Ok(())
}

fn run_sessions(cli: &Cli, action: SessionsCommand) -> Result<()> {
    let base = load_base(cli)?;
    match action {
        SessionsCommand::List => list_sessions(&base),
        SessionsCommand::Delete { id } => delete_session(&base, &id),
    }
}

fn list_sessions(base: &BaseContext) -> Result<()> {
    let store = SessionStore::new(base.config_dir.clone());
    let sessions = store
        .list(&base.workspace)
        .context("failed to list sessions")?;
    if sessions.is_empty() {
        println!("No sessions found for this workspace.");
        return Ok(());
    }
    for session in sessions {
        println!(
            "{}  {}  {}  {}",
            session.id.as_str(),
            qwen_types::timestamp::format_rfc3339(session.updated_at),
            truncate_chars(&sanitize_terminal_text(&session.model), 40),
            truncate_chars(&session_title(&session), 60),
        );
    }
    Ok(())
}

fn session_title(session: &Session) -> String {
    session
        .name
        .clone()
        .or_else(|| {
            session
                .messages
                .iter()
                .find(|message| message.role == qwen_types::Role::User)
                .and_then(|message| message.content.clone())
        })
        .unwrap_or_else(|| "(empty)".to_string())
}

fn delete_session(base: &BaseContext, id: &str) -> Result<()> {
    let store = SessionStore::new(base.config_dir.clone());
    if store
        .delete(&base.workspace, id)
        .context("failed to delete session")?
    {
        println!("Deleted session {id}.");
    } else {
        println!("Session {id} not found.");
    }
    Ok(())
}

fn run_memory(cli: &Cli, action: MemoryCommand) -> Result<()> {
    let base = load_base(cli)?;
    let store = MemoryStore::new(&base.config_dir, &base.workspace, base.loaded.trusted);
    match action {
        MemoryCommand::Add { text, scope, tags } => {
            let entry = store.add(&scope, &text, tags)?;
            println!("Stored memory entry {} (scope: {})", entry.id, entry.scope);
        }
        MemoryCommand::Search { query } => {
            print_memory_entries(&store.search(&query)?);
        }
        MemoryCommand::List => {
            print_memory_entries(&store.list()?);
        }
        MemoryCommand::Remove { id } => {
            if store.remove(&id)? {
                println!("Removed memory entry {id}.");
            } else {
                println!("Memory entry {id} not found.");
            }
        }
    }
    Ok(())
}

fn print_memory_entries(entries: &[qwen_memory::MemoryEntry]) {
    if entries.is_empty() {
        println!("(no entries)");
        return;
    }
    for entry in entries {
        println!(
            "{} [{}] {} {}",
            entry.id,
            entry.scope,
            qwen_types::timestamp::format_rfc3339(entry.created_at),
            sanitize_terminal_text(&entry.text)
        );
    }
}

fn resource_options(_cli: &Cli, base: &BaseContext) -> ResourceOptions {
    ResourceOptions {
        user_config_dir: base.config_dir.clone(),
        workspace: base.workspace.clone(),
        trusted: base.loaded.trusted,
        load_from_agents_dir: base.loaded.settings.skills.load_from_agents_directory,
        home_dir: home_dir(),
    }
}

fn run_skills(cli: &Cli, action: SkillsCommand) -> Result<()> {
    let base = load_base(cli)?;
    let options = resource_options(cli, &base);
    let snapshot = load_skills(&options);
    let runtime = SkillRuntime::load(&options, &base.loaded.settings.skills);
    for error in snapshot.errors {
        eprintln!("warning: {}: {}", error.path, error.message);
    }
    let visible = runtime.visible();
    match action {
        SkillsCommand::List => {
            if visible.is_empty() {
                println!("No skills found.");
            }
            for skill in visible {
                println!(
                    "{}  {}",
                    truncate_chars(&skill.name, 64),
                    truncate_chars(&sanitize_terminal_text(&skill.description), 200)
                );
            }
        }
        SkillsCommand::Show { name } => {
            let skill = runtime.activate(&name)?;
            println!("name: {}", skill.name);
            println!(
                "description: {}",
                sanitize_terminal_text(&skill.description)
            );
            println!("path: {}", skill.path);
            println!("\n{}", sanitize_terminal_text(&skill.body));
        }
    }
    Ok(())
}

fn run_agents(cli: &Cli, action: AgentsCommand) -> Result<()> {
    let base = load_base(cli)?;
    let options = resource_options(cli, &base);
    let snapshot = load_agents(&options);
    let registry = AgentRegistry::from_agents(snapshot.items);
    for error in snapshot.errors {
        eprintln!("warning: {}: {}", error.path, error.message);
    }
    match action {
        AgentsCommand::List => {
            let names = registry.names();
            if names.is_empty() {
                println!("No agents found.");
            }
            for name in names {
                println!("{name}");
            }
        }
        AgentsCommand::Show { name } => {
            let agent = registry.get(&name)?;
            println!("name: {}", agent.name);
            println!(
                "description: {}",
                sanitize_terminal_text(&agent.description)
            );
            println!("path: {}", agent.path);
            if let Some(model) = &agent.model {
                println!("model: {model}");
            }
            if !agent.tools.is_empty() {
                println!("tools: {}", agent.tools.join(", "));
            }
            println!("\n{}", sanitize_terminal_text(&agent.body));
        }
    }
    Ok(())
}

fn run_mcp(cli: &Cli, action: McpCommand) -> Result<()> {
    let base = load_base(cli)?;
    match action {
        McpCommand::List => {
            let servers = &base.loaded.settings.mcp_servers;
            if servers.is_empty() {
                println!("No MCP servers configured.");
            }
            for (name, server) in servers {
                let kind = if server.url.is_some() {
                    "remote (unsupported in this build)"
                } else {
                    "stdio"
                };
                let status = if server.disabled {
                    "disabled"
                } else {
                    "enabled"
                };
                println!(
                    "{}  {}  {}  command={}",
                    name,
                    kind,
                    status,
                    server
                        .command
                        .as_deref()
                        .map_or_else(|| "(none)".to_string(), sanitize_terminal_text)
                );
            }
        }
    }
    Ok(())
}

fn run_plugins(cli: &Cli, action: PluginsCommand) -> Result<()> {
    let base = load_base(cli)?;
    match action {
        PluginsCommand::List => {
            let snapshot = discover_plugins(
                &base.config_dir,
                &base.workspace,
                base.loaded.trusted,
                &base.loaded.settings.plugins,
            );
            print!("{}", render_plugin_list(&snapshot));
        }
    }
    Ok(())
}

async fn run_cron(cli: &Cli, action: CronCommand) -> Result<()> {
    let base = load_base(cli)?;
    let store = TaskStore::new(&base.config_dir);
    match action {
        CronCommand::Add { schedule, prompt } => {
            parse_schedule(&schedule)?;
            let task = store.add(&schedule, &prompt, qwen_types::timestamp::now())?;
            println!(
                "Added task {} (next run: {})",
                task.id,
                qwen_types::timestamp::format_rfc3339(task.next_run_at)
            );
        }
        CronCommand::List => {
            let tasks = store.list()?;
            if tasks.is_empty() {
                println!("No scheduled tasks.");
            }
            for task in tasks {
                println!(
                    "{}  {}  {}  enabled={}  next={}  {}",
                    task.id,
                    task.schedule,
                    task.last_run_at
                        .map_or_else(|| "-".to_string(), qwen_types::timestamp::format_rfc3339,),
                    task.enabled,
                    qwen_types::timestamp::format_rfc3339(task.next_run_at),
                    truncate_chars(&sanitize_terminal_text(&task.prompt), 80)
                );
            }
        }
        CronCommand::Remove { id } => {
            if store.remove(&id)? {
                println!("Removed task {id}.");
            } else {
                println!("Task {id} not found.");
            }
        }
        CronCommand::Tick => {
            let due = store.take_due(qwen_types::timestamp::now())?;
            if due.is_empty() {
                println!("No due tasks.");
                return Ok(());
            }
            let (engine, _) = build_engine(cli, &base, Arc::new(DenyAllApprover)).await?;
            for task in due {
                let mut session =
                    Session::new(base.workspace.clone(), engine_model(&base, cli)?, None);
                let outcome = engine
                    .run_turn(&mut session, &task.prompt, &mut |_| {})
                    .await
                    .context("scheduled task run failed")?;
                println!("[{}] {}", task.id, sanitize_terminal_text(&outcome.content));
            }
        }
    }
    Ok(())
}

fn run_doctor(cli: &Cli, args: DoctorArgs) -> Result<()> {
    let base = load_base(cli)?;
    let provider = resolve_provider(
        &base.loaded.settings,
        cli.model.as_deref(),
        cli.provider.as_deref(),
    );
    let provider_json = match &provider {
        Ok(resolved) => serde_json::json!({
            "ok": true,
            "id": resolved.id,
            "baseUrl": resolved.base_url,
            "embeddingsBaseUrl": resolved.embeddings_base_url,
            "model": resolved.model,
            "embeddingsModel": resolved.embeddings_model,
            "protocol": resolved.protocol,
            "apiKeyEnvCandidates": resolved.api_key_env,
            "allowPrivateEndpoints": resolved.allow_private_endpoints,
            "allowInsecureLocalhost": resolved.allow_insecure_localhost,
        }),
        Err(error) => serde_json::json!({"ok": false, "error": error.to_string()}),
    };
    let report = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "workspace": base.workspace,
        "configDir": base.config_dir,
        "trusted": base.loaded.trusted,
        "sources": base.loaded.sources,
        "sandbox": sandbox_report(),
        "provider": provider_json,
        "authStore": AuthStore::load(&base.config_dir).ok().map_or(0, |store| store.providers().len()),
        "permissionMode": effective_mode(cli, &base.loaded.settings)?.as_str(),
    });
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Qwen Code Rust {}", env!("CARGO_PKG_VERSION"));
        println!("Workspace: {}", base.workspace.display());
        println!("Config dir: {}", base.config_dir.display());
        println!("Trusted: {}", base.loaded.trusted);
        println!(
            "Permission mode: {}",
            effective_mode(cli, &base.loaded.settings)?
        );
        match &provider {
            Ok(resolved) => {
                println!(
                    "Provider: {} model={} protocol={} endpoint={}",
                    resolved.id, resolved.model, resolved.protocol, resolved.base_url
                );
            }
            Err(error) => println!("Provider: not ready ({error})"),
        }
        println!("Sandbox enforced: {}", sandbox_report().enforced.join("; "));
        println!(
            "Sandbox unavailable: {}",
            sandbox_report().unavailable.join("; ")
        );
    }
    Ok(())
}

fn run_trust(cli: &Cli, action: TrustCommand) -> Result<()> {
    let base = load_base(cli)?;
    match action {
        TrustCommand::Add { directory } => {
            let target = match directory {
                Some(path) => path,
                None => base.workspace.clone(),
            };
            let canonical = add_trusted_directory(&base.config_dir, &target)?;
            println!("Trusted directory: {}", canonical.display());
        }
        TrustCommand::Status => {
            if base.loaded.trusted {
                println!("Workspace is trusted: {}", base.workspace.display());
            } else {
                println!("Workspace is NOT trusted: {}", base.workspace.display());
                println!("Run `qwen trust add` or pass --trust.");
            }
        }
    }
    Ok(())
}

/// Helper to resolve the default config dir path (used by tests).
pub fn default_config_dir_path() -> PathBuf {
    default_config_dir()
}
