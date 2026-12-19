# Stabia
================================================================================
STABIA (Open-Source Rust Rewrite of Kodinn Agent / KodinnCli)
COMPLETE DOCUMENTATION AND MIGRATION SPECIFICATION
================================================================================

1. OVERVIEW AND POSITIONING
--------------------------------------------------------------------------------
- Project name: Stabia
- Nature: Open-source Rust rewrite of Kodinn Agent (KodinnCli), the terminal
  coding agent for Windows, Linux, and macOS.
- Current status: Active migration. All features from KodinnCli will be
  migrated progressively to Rust while preserving conceptual compatibility,
  local security, and multi-agent control.
- Philosophy: Multiple agents alive simultaneously, each in its own tab with
  its own transcript, model, and permissions, across as many open projects as
  needed.
- Interaction: Natural-language goals; file reading, change planning,
  execution, and background sub-agents under user supervision.
- Boundary rule: Any action outside the current working folder requires
  explicit confirmation before execution.

2. INSTALLATION AND BUILD (RUST / CARGO)
--------------------------------------------------------------------------------
- Prerequisites: Rust toolchain (rustc, cargo).
- Build from source:
    git clone https://github.com/francescopaolopassaro/Stabia.git
    cd Stabia
    cargo build --release
- Planned distribution: Prebuilt binaries, OS packages (Windows, Linux,
  macOS), and crates.io publication as the migration progresses.
- First run: Guided setup to choose a provider (cloud, embedded local model,
  or Ollama).

3. CLOUD MODELS, LOCAL MODELS, AND FAILOVER
--------------------------------------------------------------------------------
- Supported / migrating providers:
  Anthropic, OpenAI, OpenRouter, Google Gemini, DeepSeek, Groq, Mistral,
  Together, Perplexity, xAI, Cohere, NVIDIA, Fireworks, Cerebras, DeepInfra,
  SambaNova, Baseten, Modal, Anyscale, Lepton, Predibase, Ollama, and any
  OpenAI-compatible endpoint.
- Granular selection: Model selection per tab and per worker.
- Failover chain: Automatic fallback chain that moves a turn to the next
  provider when one fails or is unavailable.
- DesireeIA (local models without an external server):
  * /localmodels search   -> Searches GGUF models on Hugging Face
                           (authoritative publishers first).
  * /localmodels download -> Downloads with resume and checksum verification.
  * Native provider integration with tools, sub-agents, and plan mode.

4. OPERATING MODES: PLAN, BUILD, TEAM
--------------------------------------------------------------------------------
- Mode cycler (Shift+Tab, updating the composer bar color):
  * always-ask : Always asks for confirmation before editing or executing.
  * build      : Applies edits inside the folder without asking.
  * plan       : Read-only; investigates the codebase and writes the plan.
  * auto       : Automatic execution according to configured policies.
- /ultraplan GOAL : Deepest thinking level with parallel exploration.
- /team TASK     : Writes the plan to plan.md for review; /team then runs
                   the team (parallel builders, reviewer, and tester) until
                   build and tests pass.

5. REAL-TIME OBSERVABILITY DOCKS
--------------------------------------------------------------------------------
- Access: /dock NAME or F2.
- Modules monitored in a dedicated tab:
  * agent          : Active agent state.
  * workers        : Running workers and queues.
  * processes      : Child processes and commands.
  * tokens         : Token counts and usage.
  * TPM            : Tokens-per-minute rate limiter.
  * watchdog       : Oversight and supervision over every model call.
  * local model/hw : Loaded local model and hardware resources.
  * models market  : Model catalog and availability.
  * privacy        : Masking and encryption status.
  * changes        : Diffs and modified files.
  * errors         : Error logs.
  * system         : System metrics.
  * logs           : Live log stream.

6. PRIVACY, SECURITY, AND COMPRESSION
--------------------------------------------------------------------------------
- Local encryption: Settings (config.db) and session files stored encrypted
  with a key bound to the machine and user.
- PrivacyGuard: Masks personal data before sending to cloud models and
  restores it in the response.
- Caveman: Deterministically compresses large tool results.
- Quick toggles: /privacy and /caveman.

7. SKILLS, MCP, HOOKS, AND DELEGATION
--------------------------------------------------------------------------------
- Built-in skills (migrating): C#, .NET, Blazor, Python, Docker, Kubernetes,
  SQL, React, Rust, PDF, OCR, and many more.
- User/project extensions: Custom skills, MCP servers, hooks, and Markdown
  commands (see EXTENDING.md).
- External delegation: agent-cli delegates a task to Claude Code or OpenCode
  when requested.

8. SCRIPTING, HEADLESS CLI, AND CI/CD
--------------------------------------------------------------------------------
- Headless execution:
    stabia -p "GOAL"
  with Claude Code-compatible options:
  --output-format json|stream-json, --permission-mode, -c, -r, --max-turns,
  --model.
- Provider management from CLI:
    stabia provider add|list|failover
- Reference: SCRIPTING.md.

9. MICROSOFT AGENT 365 (GOVERNANCE & TELEMETRY)
--------------------------------------------------------------------------------
- Activation: STABIA_A365=1 (KodinnCli equivalent: KODINNCLI_A365=1).
- Behavior: Each run is reported as invoke_agent spans with model calls and
  tools inside; MCP servers governed by Agent 365 become tools for the agent.
- Data residency: Message text stays on the local machine unless allowed.

10. REFERENCE DOCUMENTATION AND LICENSE
--------------------------------------------------------------------------------
- INSTALL.md    : Installation, first run, data locations, uninstalling.
- USING.md      : Tools, sessions, workers, keys.
- SAFETY.md     : Permissions, sandbox, machine impact.
- EXTENDING.md  : Skills, custom commands, hooks.
- COLLEAGUES.md : Workers kept across sessions.
- COMMANDS.md   : All commands and keys.
- SCRIPTING.md  : Automation, CI/CD, and external integrations.
- License: MIT (see LICENSE).
