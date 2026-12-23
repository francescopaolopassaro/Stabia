use std::io::{IsTerminal, Read};

use clap::{Parser, Subcommand};

/// Stabia — IA agent.
#[derive(Parser)]
#[command(name = "stabia", version)]
struct Args {
    /// A saved provider or a preset (free-router, anthropic, openai, ollama, ...)
    #[arg(long)]
    provider: Option<String>,
    /// Model; the provider's own when left out
    #[arg(long)]
    model: Option<String>,
    /// Endpoint, for OpenAI-compatible servers
    #[arg(long)]
    base_url: Option<String>,
    /// Do one task and print the answer, without the interface
    #[arg(short, long, num_args = 0..=1, default_missing_value = "")]
    prompt: Option<String>,
    /// With -p: text, json or stream-json
    #[arg(long, default_value = "text")]
    output_format: String,
    /// With -p: always-ask, accept-edits, plan or auto
    #[arg(long)]
    permission_mode: Option<String>,
    /// With -p: the most steps to take
    #[arg(long, default_value_t = 50)]
    max_turns: usize,
    /// With -p: `stream-json` reads messages from stdin, one JSON object per line.
    #[arg(long, default_value = "text")]
    input_format: String,
    /// With -p: stop once the replies cost this many US dollars (when the provider reports cost).
    #[arg(long)]
    max_budget_usd: Option<f64>,
    /// Take up the last conversation of this folder
    #[arg(short = 'c', long = "continue")]
    resume: bool,
    /// Skip the entrance of the wasp
    #[arg(long)]
    no_intro: bool,
    /// Take up this conversation, by id (see /sessions)
    #[arg(short = 'r', long = "resume")]
    session: Option<String>,
    /// With --resume: go on in a copy, leaving the original as it was
    #[arg(long)]
    fork_session: bool,
    /// Instructions in place of Stabia's own
    #[arg(long)]
    system_prompt: Option<String>,
    #[arg(long, conflicts_with = "system_prompt")]
    system_prompt_file: Option<std::path::PathBuf>,
    /// Instructions added to the system prompt
    #[arg(long)]
    append_system_prompt: Option<String>,
    #[arg(long, conflicts_with = "append_system_prompt")]
    append_system_prompt_file: Option<std::path::PathBuf>,
    /// Only these tools (comma separated; a trailing * matches the rest of a name)
    #[arg(long, value_delimiter = ',')]
    allowed_tools: Option<Vec<String>>,
    /// Never these tools
    #[arg(long, value_delimiter = ',')]
    disallowed_tools: Vec<String>,
    /// A folder besides the project that may be read
    #[arg(long)]
    add_dir: Vec<std::path::PathBuf>,
    /// MCP servers from this file instead of ~/.stabia/mcp.json
    #[arg(long)]
    mcp_config: Option<std::path::PathBuf>,
    /// A plugin folder, for this run
    #[arg(long)]
    plugin_dir: Vec<std::path::PathBuf>,
    /// Used when the model fails before answering
    #[arg(long)]
    fallback_model: Option<String>,
    #[arg(long)]
    fallback_provider: Option<String>,
    /// How much the model thinks, when it can be told
    #[arg(long)]
    effort: Option<String>,
    /// With -p: a JSON Schema the answer must match, or a file holding it
    #[arg(long)]
    json_schema: Option<String>,
    /// With -p: run apart and write the answer to a log
    #[arg(long, visible_alias = "bg", requires = "prompt")]
    background: bool,
    /// Work in another folder
    #[arg(long)]
    cwd: Option<std::path::PathBuf>,
    /// Work in a new git worktree of this name
    #[arg(long)]
    worktree: Option<String>,
    /// Trust the folder: its commands, agents and skills are loaded
    #[arg(long)]
    trust: bool,
    /// The same as --permission-mode auto: nothing is asked
    #[arg(long)]
    dangerously_skip_permissions: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

/// The text of an option, or of the file the option names.
fn text_or_file(text: Option<String>, file: Option<std::path::PathBuf>) -> anyhow::Result<Option<String>> {
    Ok(match file {
        Some(file) => Some(std::fs::read_to_string(&file).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?),
        None => text,
    })
}

/// Moves where the options say, before anything reads the folder.
fn go_to(args: &Args) -> anyhow::Result<()> {
    if let Some(folder) = &args.cwd {
        std::env::set_current_dir(folder).map_err(|e| anyhow::anyhow!("--cwd {}: {e}", folder.display()))?;
    }
    if let Some(name) = &args.worktree {
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
            anyhow::bail!("--worktree takes letters, digits, - and _");
        }
        let top = std::process::Command::new("git").args(["rev-parse", "--show-toplevel"]).output()?;
        anyhow::ensure!(top.status.success(), "--worktree needs a git repository");
        let top = std::path::PathBuf::from(String::from_utf8_lossy(&top.stdout).trim());
        let folder = top.join(".stabia").join("worktrees").join(name);
        if !folder.is_dir() {
            let branch = format!("stabia/{name}");
            let made = std::process::Command::new("git")
                .args(["worktree", "add", "-b", &branch])
                .arg(&folder)
                .status()?;
            anyhow::ensure!(made.success(), "git could not create the worktree");
        }
        std::env::set_current_dir(&folder)?;
    }
    Ok(())
}

/// The same command without `--background`, apart from this terminal.
fn in_background() -> anyhow::Result<()> {
    let folder = std::env::temp_dir().join("stabia-background");
    std::fs::create_dir_all(&folder)?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
    let log = folder.join(format!("{stamp}.log"));
    let out = std::fs::File::create(&log)?;
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command
        .args(std::env::args_os().skip(1).filter(|a| a != "--background" && a != "--bg"))
        .stdin(std::process::Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command.spawn()?;
    println!("Running apart (process {}). Output: {}", child.id(), log.display());
    Ok(())
}

#[derive(Subcommand)]
enum Command {
    /// Saved providers
    #[command(subcommand)]
    Provider(ProviderCommand),
    /// Install the latest released version
    Update,
    /// Take providers and Free Router keys from Kodinn CLI (piped from tools/kodinn-export)
    ImportKodinn,
    /// Be driven by another program: JSON lines on standard input and output
    Serve,
    /// The last lines of the log (STABIA_LOG=debug logs more)
    Logs {
        #[arg(default_value_t = 50)]
        lines: usize,
    },
    /// The hooks: list, add EVENT TOOL|* COMMAND, remove EVENT N
    Hooks {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<String>,
    },
    /// MCP servers: list, add NAME COMMAND|URL, remove NAME
    Mcp {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<String>,
    },
    /// Microsoft Agent 365: status, or `serve` to answer its messages and notifications
    A365 { words: Vec<String> },
    /// Tasks that run with Stabia closed: list, add "CRON" "TASK", remove ID, run ID
    Schedule {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        words: Vec<String>,
    },
    /// Send a prompt or command to the open interface (after /remote on there)
    Send { text: Vec<String> },
}

#[derive(Subcommand)]
enum ProviderCommand {
    /// Add or replace a provider
    Add {
        name: String,
        #[arg(long, default_value = "openai-compatible")]
        kind: String,
        #[arg(long)]
        model: String,
        #[arg(long, default_value = "")]
        base_url: String,
        /// Read the API key from standard input
        #[arg(long)]
        api_key_stdin: bool,
        /// Use it when --provider is left out
        #[arg(long)]
        default: bool,
    },
    List,
    /// Send a very short request
    Test { name: String },
}

async fn provider(command: ProviderCommand) -> Result<String, String> {
    match command {
        ProviderCommand::Add { name, kind, model, base_url, api_key_stdin, default } => {
            let api_key = if api_key_stdin {
                let mut key = String::new();
                std::io::stdin().read_to_string(&mut key).map_err(|e| e.to_string())?;
                Some(key.trim().to_string())
            } else {
                None
            };
            stabia_ui::add_provider(stabia_ui::NewProvider { name, kind, model, base_url, api_key, default })
        }
        ProviderCommand::List => stabia_ui::list_providers_text(),
        ProviderCommand::Test { name } => stabia_ui::test_provider(&name).await,
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The process of one native plugin: nothing else of Stabia starts in it.
    if let Some(library) = std::env::args().nth(1).filter(|a| a == stabia_core::plugins::HOST_ARGUMENT).and_then(|_| std::env::args().nth(2)) {
        let input = std::io::stdin().lock();
        return stabia_core::plugins::serve(library.as_ref(), input, Box::new(std::io::stdout())).map_err(anyhow::Error::msg);
    }
    // A contained command on Windows: this process lowers itself and runs it.
    #[cfg(windows)]
    if std::env::args_os().nth(1).is_some_and(|a| a == stabia_core::tools::sandbox::RUN_ARGUMENT) {
        let rest: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
        match stabia_core::tools::sandbox::run_contained(&rest) {
            Ok(code) => std::process::exit(code),
            Err(why) => {
                eprintln!("sandbox: {why}");
                std::process::exit(126);
            }
        }
    }
    let mut args = Args::parse();
    if args.background {
        return in_background();
    }
    go_to(&args)?;
    stabia_ui::start_log();
    stabia_ui::start_a365();
    if args.trust {
        stabia_ui::trust_folder().map_err(anyhow::Error::msg)?;
    }
    if args.dangerously_skip_permissions {
        args.permission_mode = Some("auto".into());
    }
    stabia_ui::set_overrides(stabia_ui::Overrides {
        system_prompt: text_or_file(args.system_prompt.take(), args.system_prompt_file.take())?,
        append_system_prompt: text_or_file(args.append_system_prompt.take(), args.append_system_prompt_file.take())?,
        allowed_tools: args.allowed_tools.take(),
        disallowed_tools: std::mem::take(&mut args.disallowed_tools),
        add_dirs: std::mem::take(&mut args.add_dir),
        mcp_config: args.mcp_config.take().map(std::path::absolute).transpose()?,
        fallback_provider: args.fallback_provider.take(),
        fallback_model: args.fallback_model.take(),
        effort: args.effort.take(),
        plugin_dirs: std::mem::take(&mut args.plugin_dir),
    });
    let json_schema = match args.json_schema.take() {
        Some(text) if std::path::Path::new(&text).is_file() => Some(std::fs::read_to_string(text)?),
        other => other,
    };
    match args.command {
        Some(Command::Provider(command)) => {
            println!("{}", provider(command).await.map_err(anyhow::Error::msg)?);
            return Ok(());
        }
        Some(Command::ImportKodinn) => {
            println!("{}", stabia_ui::import_kodinn().map_err(anyhow::Error::msg)?);
            return Ok(());
        }
        Some(Command::Update) => {
            match stabia_ui::update().await.map_err(anyhow::Error::msg)? {
                Some(version) => println!("Stabia {version} installed."),
                None => println!("This is the latest version."),
            }
            return Ok(());
        }
        Some(Command::A365 { words }) => return stabia_ui::a365(&words).await.map_err(anyhow::Error::msg),
        Some(Command::Schedule { words }) => {
            let said = stabia_ui::schedule(&words).await.map_err(anyhow::Error::msg)?;
            if !said.is_empty() {
                println!("{said}");
            }
            return Ok(());
        }
        Some(Command::Send { text }) => {
            println!("{}", stabia_ui::send_remote(&text.join(" ")).await.map_err(anyhow::Error::msg)?);
            return Ok(());
        }
        Some(Command::Logs { lines }) => {
            println!("{}", stabia_ui::logs(lines));
            return Ok(());
        }
        Some(Command::Hooks { words }) => {
            println!("{}", stabia_ui::hooks_listing(&words).map_err(anyhow::Error::msg)?.trim_end());
            return Ok(());
        }
        Some(Command::Mcp { words }) => {
            println!("{}", stabia_ui::mcp_command(&words).map_err(anyhow::Error::msg)?);
            return Ok(());
        }
        Some(Command::Serve) => {
            let job = stabia_ui::Headless {
                prompt: String::new(),
                provider: args.provider,
                model: args.model,
                base_url: args.base_url,
                format: "stream-json".into(),
                mode: args.permission_mode,
                max_turns: args.max_turns,
                json_schema: None,
                resume: args.session,
                input_format: "text".into(),
                max_budget: args.max_budget_usd,
            };
            let served = stabia_ui::serve(job).await;
            stabia_ui::flush_a365().await;
            return served.map_err(anyhow::Error::msg);
        }
        None => {}
    }
    // `-p` alone takes the task from stdin; with stream-json the messages arrive there one by one.
    let mut prompt = args.prompt.or_else(|| (args.input_format == "stream-json").then(String::new));
    if args.input_format == "text" && prompt.as_deref() == Some("") && !std::io::stdin().is_terminal() {
        let mut piped = String::new();
        std::io::stdin().read_to_string(&mut piped)?;
        prompt = Some(piped.trim().to_string());
    }
    if args.input_format == "text" && prompt.as_deref() == Some("") {
        anyhow::bail!("-p needs a task, on the command line or on stdin");
    }
    if let Some(prompt) = prompt {
        let job = stabia_ui::Headless {
            prompt,
            provider: args.provider,
            model: args.model,
            base_url: args.base_url,
            format: args.output_format,
            mode: args.permission_mode,
            max_turns: args.max_turns,
            json_schema,
            resume: args.session,
            input_format: args.input_format,
            max_budget: args.max_budget_usd,
        };
        let completed = stabia_ui::run_headless(job).await;
        stabia_ui::flush_a365().await;
        let completed = completed.map_err(anyhow::Error::msg)?;
        std::process::exit(i32::from(!completed));
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        anyhow::bail!("stabia needs an interactive terminal (or -p for a single task)");
    }
    let ran = stabia_ui::run(stabia_ui::Options {
        provider: args.provider,
        model: args.model,
        base_url: args.base_url,
        intro: !args.no_intro,
        resume_last: args.resume,
        resume: args.session,
        fork: args.fork_session,
    })
    .await;
    stabia_ui::flush_a365().await;
    ran
}
