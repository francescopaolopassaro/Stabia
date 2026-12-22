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
    #[arg(short, long)]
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
    /// Take up the last conversation of this folder
    #[arg(short = 'c', long = "continue")]
    resume: bool,
    /// Skip the entrance of the wasp
    #[arg(long)]
    no_intro: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Saved providers
    #[command(subcommand)]
    Provider(ProviderCommand),
    /// Install the latest released version
    Update,
    /// Be driven by another program: JSON lines on standard input and output
    Serve,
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
    let args = Args::parse();
    match args.command {
        Some(Command::Provider(command)) => {
            println!("{}", provider(command).await.map_err(anyhow::Error::msg)?);
            return Ok(());
        }
        Some(Command::Update) => {
            match stabia_ui::update().await.map_err(anyhow::Error::msg)? {
                Some(version) => println!("Stabia {version} installed."),
                None => println!("This is the latest version."),
            }
            return Ok(());
        }
        Some(Command::Send { text }) => {
            println!("{}", stabia_ui::send_remote(&text.join(" ")).await.map_err(anyhow::Error::msg)?);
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
            };
            return stabia_ui::serve(job).await.map_err(anyhow::Error::msg);
        }
        None => {}
    }
    if let Some(prompt) = args.prompt {
        let job = stabia_ui::Headless {
            prompt,
            provider: args.provider,
            model: args.model,
            base_url: args.base_url,
            format: args.output_format,
            mode: args.permission_mode,
            max_turns: args.max_turns,
        };
        let completed = stabia_ui::run_headless(job).await.map_err(anyhow::Error::msg)?;
        std::process::exit(i32::from(!completed));
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        anyhow::bail!("stabia needs an interactive terminal (or -p for a single task)");
    }
    stabia_ui::run(stabia_ui::Options {
        provider: args.provider,
        model: args.model,
        base_url: args.base_url,
        intro: !args.no_intro,
        resume_last: args.resume,
    })
    .await
}
