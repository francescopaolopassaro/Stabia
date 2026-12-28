<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/stabia-dark.svg">
  <img src="docs/brand/stabia-light.svg" alt="STABIA" width="520">
</picture>

### The coding agent that thinks on your machine, works as a swarm, and keeps your data yours.

🏢 **A Rust coding agent with [Microsoft Agent 365](#-microsoft-agent-365) built in**

**Local decision models · layered CoALA memory · multi-provider teams · free models out of the box · a real browser**

[![License: MIT](https://img.shields.io/badge/license-MIT-yellow.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org)
[![Local inference](https://img.shields.io/badge/local-DesireeIA-blue.svg)](https://github.com/francescopaolopassaro/DesireeIA)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

![Stabia in the terminal](docs/images/demo.gif)

[🔥 Hot news](#-hot-news) · [Quick start](#-quick-start) · [Features](#-features) · [Performance](#-performance) · [Agent 365](#-microsoft-agent-365) · [Compare](#-how-it-compares) · [VS Code](#-vs-code) · [Commands](#-commands) · [Automate](SCRIPTING.md) · [Contribute](CONTRIBUTING.md)

⭐ **If Stabia is useful to you, star it: it is how others find it.**

</div>

---

## 🔥 Hot news

### We're flying: Stabia 0.1.4 + DesireeIA 0.5.0 + Qwen4 🚀

[DesireeIA 0.5.0](https://github.com/francescopaolopassaro/DesireeIA), the local inference engine, is out, and
Stabia 0.1.4 runs on it: **Qwen4 35B-A3B** works as a coding agent on a laptop.

![Qwen4 running on this machine finds a bug, fixes it and runs the tests](docs/images/local-model.gif)

A real session: **Qwen4 35B-A3B** on a laptop with a 6 GB GPU and 32 GB of RAM, nothing sent to a server.
It took 66 seconds from the question to the answer, model loading included, writing at 23 to 44 tokens a
second (shown under the input, with the tokens sent and received). The recording is sped up 2.3x.

#### ⬇️ How to download the model

1. Install Stabia (`npm install -g @stabia/stabia`, or `cargo install stabia-ui --locked`) and run `stabia`. The engine for local
   models comes with the program on Windows and Linux (x64); it is not bundled for macOS.
2. Type this in Stabia:

   ```text
   /localmodels get unsloth/Qwen4-35B-A3B-GGUF UD-IQ3_XXS/Qwen4-35B-A3B-UD-IQ3_XXS-00001-of-00002.gguf
   ```

   It downloads both parts (17.2 and 11.5 GB, about 29 GB) into `~/.stabia/models`, on Windows
   `%USERPROFILE%\.stabia\models`, and checks each against its SHA-256. If it stops, run the same command
   again: a finished part is kept, the interrupted one starts over.
3. Use it:

   ```text
   /localmodels use Qwen4-35B-A3B-UD-IQ3_XXS-00001-of-00002.gguf
   ```

   Or start Stabia on it: `stabia --provider desireeia --model Qwen4-35B-A3B-UD-IQ3_XXS-00001-of-00002.gguf`.

You need about 29 GB of free disk; the recording was made with 32 GB of RAM and a 6 GB GPU. By hand: download the
two files from [Hugging Face](https://huggingface.co/unsloth/Qwen4-35B-A3B-GGUF/tree/main/UD-IQ3_XXS) into the same
folder. To free the space, delete them from there.

**Also new in 0.1.4:** tokens sent, tokens received and tokens a second on screen; speculative decoding, so
that code quoted from what the model has read comes out faster; several NVIDIA GPUs share a model. All of it
in the [changelog](CHANGELOG.md).

---

## 📸 A look

| | |
|---|---|
| ![Welcome](docs/images/welcome.png) | ![A task done](docs/images/conversation.png) |
| ![Permissions](docs/images/permissions.png) | ![PrivacyGuard](docs/images/privacy.png) |

<sub>Pictures of the interface with a made-up project; regenerate them with `docs/render.py`.</sub>

---

## Why another coding agent?

Most agents send every thought to one remote model. Stabia splits the work:

| The question | Who answers |
|---|---|
| Is this command risky? Which specialist takes this task? How bad is this error? | a **local decision model**, in milliseconds, nothing leaves the machine |
| What did we learn last time? | **layered memory** (CoALA): working, episodic, semantic, procedural |
| Who plans, who builds, who reviews? | **a team**, each role on the provider and model you choose |
| What if I have no API key? | **Free Router**, or a GGUF model on your own GPU |

## 🖥️ Kodinn and Stabia

Stabia is the Rust port of **Kodinn CLI**, its terminal version. For the desktop experience, see
**[kodinn.digitalsolutions.it](https://kodinn.digitalsolutions.it)**.

## 🆚 How it compares

| | **Stabia** | Claude Code | OpenCode | Codex CLI | Gemini CLI | Copilot CLI | Aider |
|---|:-:|:-:|:-:|:-:|:-:|:-:|:-:|
| Open-source licence | ✅ MIT | ❌ | ✅ MIT | ✅ Apache | ✅ Apache | ➖ | ✅ Apache |
| **Local and free** | | | | | | | |
| Any model provider | ✅ | ◐ Claude models | ✅ | ✅ | ➖ | ✅ | ✅ |
| Local models (Ollama and others) | ✅ | ➖ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Inference inside the program, no server | ✅ | ❌ | ➖ | ➖ | ➖ | ❌ | ❌ |
| Router over free tiers | ✅ | ➖ | ➖ | ➖ | ➖ | ➖ | ❌ |
| Local decision models | ✅ | ◐ | ➖ | ➖ | ➖ | ◐ | ❌ |
| **Agents** | | | | | | | |
| Sub-agents | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ❌ |
| Teams of agents | ✅ | ✅ | ◐ | ◐ | ◐ | ➖ | ❌ |
| Workflows of dependent, checked steps | ✅ | ◐ scripts | ➖ | ➖ | ➖ | ➖ | ❌ |
| A second model that reviews | ✅ | ◐ deprecated | ➖ | ✅ | ➖ | ➖ | ◐ |
| Memory across sessions | ✅ | ✅ | ❌ | ✅ opt-in | ✅ | ✅ | ❌ |
| **Privacy and cost** | | | | | | | |
| Masks personal data before it is sent | ✅ | ➖ | ➖ | ➖ | ➖ | ➖ | ❌ |
| Compresses tool output | ✅ | ➖ | ◐ truncates | ➖ | ➖ | ➖ | ❌ |
| Compacts long conversations | ✅ | ✅ | ✅ | ◐ | ◐ | ✅ | ❌ |
| **Working on code** | | | | | | | |
| MCP | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ❌ |
| Hooks | ✅ | ✅ | ◐ | ✅ | ✅ | ✅ | ❌ |
| Plugins | ✅ | ✅ | ✅ | ✅ | ✅ | ➖ | ❌ |
| Plan mode | ✅ | ✅ | ✅ | ➖ | ✅ | ✅ | ◐ |
| Undo of file changes | ✅ | ✅ | ✅ | ➖ | ✅ | ➖ | ◐ git |
| Language servers | ✅ | ✅ | ✅ | ➖ | ➖ | ➖ | ❌ |
| Browser control | ✅ | ✅ | ◐ desktop app | ◐ app and cloud | ➖ | ◐ preview | ❌ |
| OS sandbox | ◐ Linux, Windows | ✅ macOS, Linux | ❌ | ✅ all three | ✅ all three | ◐ | ❌ |
| **Where it runs** | | | | | | | |
| Headless, for scripts | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| IDE, desktop or web app | ◐ VS Code³ | ✅ | ✅ | ✅ | ◐ IDE | ◐ | ◐ |
| Scheduled tasks | ✅ also when closed | ✅ | ◐ background | ✅ app | ➖ | ➖ | ❌ |
| **Enterprise** | | | | | | | |
| Microsoft Agent 365 | ✅ built in¹ | ◐ governed² | ➖ | ◐ governed² | ➖ | ◐ governed² | ➖ |

✅ yes · ◐ partly · ❌ no · ➖ not found in the documentation we checked

Read from each project's public documentation in December 2026; these tools change quickly, so
[tell us](https://github.com/francescopaolopassaro/Stabia/issues) what is out of date. Privacy and compression are
off until you turn them on in Stabia.

¹ Stabia reports its own runs; not yet verified against a live tenant.
³ Stabia is the terminal program, with a [VS Code extension](vscode-extension/README.md). For a desktop application see [Kodinn](https://kodinn.digitalsolutions.it).
² Agent 365 discovers, audits or protects these from outside, per
[public reports](https://agentandcopilot.com/ai-and-copilots/agent-365-enhanced-with-granular-controls-and-governance-for-ai-agents-running-locally/).

## 🚀 Quick start

One command, on Windows, Linux and macOS (needs [Node.js](https://nodejs.org) 18 or later):

```sh
npm install -g @stabia/stabia
stabia
```

| System | How `npm install -g @stabia/stabia` gets the program |
|---|---|
| Windows x64 | in the package |
| Linux x64 (glibc 2.31 or later) | in the package |
| macOS, Apple silicon | downloaded at the first run from the GitHub release `v0.1.4` |
| Anything else | use Cargo |

With Rust, from [crates.io](https://crates.io/crates/stabia-ui):

```sh
cargo install stabia-ui --locked
```

From the sources: `git clone`, then `cargo install --path rust/stabia-ui --locked`.

[![npm](https://img.shields.io/npm/v/%40stabia%2Fstabia.svg)](https://www.npmjs.com/package/@stabia/stabia)
[![crates.io](https://img.shields.io/crates/v/stabia-ui.svg)](https://crates.io/crates/stabia-ui)

Using the VS Code extension on Windows after an npm install? Set `stabia.path` to the `stabia-windows-x86_64.exe` in
`%APPDATA%\npm\node_modules\@stabia\stabia\native`: VS Code cannot start npm's `.cmd` shortcut.

```text
/freerouter                        connect a free provider
/localmodels get qwen2.5-1.5b      or run a model on this machine
/trust yes                         this project is yours
fix the failing test and tell me why it failed
```

Details in [INSTALL.md](INSTALL.md).

## ✨ Features

### 🧠 Decisions on your machine
Small non-generative models ([Laya](https://huggingface.co/convaiinnovations/laya), run by DesireeIA) pick among options with a probability. Stabia uses them to flag risky commands, route a task to the right specialist, suggest the next tool and grade failures. They **only add caution or hints: they never approve anything**. Measured: 14 ms a decision on the GPU; 5 of 6 sample commands classified correctly, so treat it as advice, not as a guard.

```text
/decision download typed-decisions
/decision on
```

### 🗂 Memory that learns
Every task that needed work becomes an episode. Lessons seen twice become facts; steps that keep working become procedures; old unused episodes fade. What is relevant is recalled before each prompt. `/cognition` shows it.

### 🐝 Swarms, teams and colleagues

- **Orchestration with checks** (`/orchestrate`): a job becomes steps with dependencies, run in parallel by
  different roles and models; a reviewer verifies each result and sends back what fails.
- `/swarm GOAL` — named workers, a shared task board with dependencies, messages between them.
- `/team GOAL` — planner, builders, reviewer, tester.
- `/roles planner anthropic` · `/roles test ollama qwen3` — a model per role, with fallbacks.
- `/colleagues` — keep a good worker: it remembers across sessions and projects.
- `/bots` — ready-made workers. `/peers` — talk to your other open sessions.

### 🌐 A real browser
Chrome or Edge over the DevTools protocol, Firefox over WebDriver BiDi: open, read, click, fill forms, read console and network, take screenshots. Your app gets tested, not just written.

### 🔌 Free, cloud or local
Anthropic, OpenAI, OpenRouter, Gemini, DeepSeek, Groq, Mistral, any OpenAI-compatible server, Ollama, **GGUF in-process with DesireeIA** (CUDA or CPU), and Free Router. `/localmodels` searches Hugging Face and verifies every download against its SHA-256.

Qwen4 running this way on a laptop is in [Hot news](#-hot-news).

### 🛠 A full toolbox
Files and shell · `build`, `test` and `git` · images (`@shot.png`, `Alt+V`) · project sandbox copies · web search · GitHub (`gh`) · 190+ ready-made **ops** (git, Docker, Kubernetes, systemd, databases, deploys), locally or over SSH, never through a shell · notebook editing · desktop control · background jobs · MCP servers (stdio, HTTP, OAuth) · skills and a skill market · hooks · your own commands and agent types.

### 🔒 Private and careful
- European identifiers (IBAN, fiscal codes, cards, phones…) validated by check digit, masked before a cloud model sees them and restored in the answer.
- Commands and writes ask first. `Shift+Tab` cycles **ask → accept edits → plan → auto**. In **auto** nothing is asked, in any folder: use it where you accept that.
- Long tasks compact themselves between steps and keep track of the files and commands in hand.
- `/rewind` takes back a turn's file changes. `/tpm` limits each provider. A watchdog retries stalled requests.
- Keys are stored sealed.

### 💻 A terminal worth living in
Familiar layout, tabs, a menu of live panels that open full screen, mouse, three themes, vim keys, large pastes folded to one line, and a status that shows whether it is working or waiting for you.

### 🤖 Built to be driven
`stabia -p` for scripts · the Claude Code SDK line protocol (`--input-format stream-json`) · `stabia serve` (JSON lines) for editors, bots and CI · `/remote` + `stabia send` for the open window.

## ⚡ Performance

Measured on a laptop: Windows 11, NVIDIA RTX 1000 Ada (6 GB). Reproduce them:

```sh
cargo test --release -p stabia-core --test bench -- --ignored --nocapture
```

| What | Result |
|---|---|
| Start of the program | ~150 ms |
| One binary, inference engine and CUDA included | 40 MB |
| Masking personal data | 80 KB in 42 ms |
| Recall among 1,000 memories | 20 ms |
| Tool output compression: server log / test run / build log | −40% / −25% / −10%, under 1 ms |
| Local model (Qwen 2.5 0.5B Q4, CUDA): load | 0.7 s |
| Local model: first token, warm | 113 ms |
| Local model: generation | ~220 tokens/s |
| Local decision (Laya typed-decisions, CUDA) | ~14 ms |

Medians on the machine above; yours will differ.

## 🏢 Microsoft Agent 365

Stabia speaks to Agent 365 without any Microsoft SDK: telemetry goes over
[direct OTLP/HTTP](https://learn.microsoft.com/en-us/microsoft-agent-365/developer/direct-open-telemetry-integration),
governed MCP servers become tools, and Agent 365 can write to the agent. Everything is off until `STABIA_A365=1`.

> Built to Microsoft's published formats and covered by tests; **not yet verified against a live Agent 365 tenant**.

### 1. What you need

- A tenant with Agent 365 enabled, and at least one user with a **Microsoft 365 E7** or **Microsoft Agent 365**
  licence. Without it telemetry is dropped, although the service answers `200`.
- To set it up: Global Administrator, or Agent ID Developer with a Global Administrator for the consents.
- For MCP tools: a Microsoft 365 Copilot licence (Work IQ is in preview). Notifications need the Frontier preview.
- [.NET 10](https://dotnet.microsoft.com/download), only for Microsoft's setup CLI.

### 2. Create the blueprint and the agent identity

```
dotnet tool install --global Microsoft.Agents.A365.DevTools.Cli
a365 setup requirements
a365 setup all --agent-name stabia --authmode s2s
```

With `--agent-name` no Azure hosting is created: the agent runs wherever you run it. Without a Global
Administrator the command prints a consent link to send to one. It writes `a365.generated.config.json`; keep it
out of git, it holds a secret. Note from it, or from the Entra admin center:

| Value | Where | Variable |
|---|---|---|
| Tenant id | Entra → Overview | `STABIA_A365_TENANT_ID` |
| Blueprint app id | `agentBlueprintId` | `STABIA_A365_BLUEPRINT_ID` **and** `STABIA_A365_CLIENT_ID` |
| Blueprint secret | `a365 setup blueprint --show-secret` | `STABIA_A365_CLIENT_SECRET` |
| Agent identity app id | the agent identity in Entra | `STABIA_A365_AGENT_ID` |
| Your object id | Entra → Users → you | `STABIA_A365_USER_ID` |

When client and blueprint are the same and the agent id differs, Stabia gets the agent identity's token through
the blueprint by itself. A plain app registration works too: its id is both `CLIENT_ID` and `AGENT_ID`, and it needs
the `Agent365.Observability.OtelWrite` application permission with admin consent. A certificate can replace the
secret: `STABIA_A365_CLIENT_CERT_PATH` (`.pfx` or `.pem`) and `STABIA_A365_CLIENT_CERT_PASSWORD`.

### 3. Turn it on

PowerShell:

```powershell
$env:STABIA_A365 = "1"
$env:STABIA_A365_TENANT_ID = "<tenant>"
$env:STABIA_A365_BLUEPRINT_ID = "<blueprint app id>"
$env:STABIA_A365_CLIENT_ID = "<blueprint app id>"
$env:STABIA_A365_CLIENT_SECRET = "<secret>"
$env:STABIA_A365_AGENT_ID = "<agent identity app id>"
$env:STABIA_A365_USER_ID = "<your object id>"
stabia
```

On Linux and macOS use `export NAME=value`. `/a365`, or `stabia a365`, says what is on and the last problem. To try
it with no account, set `STABIA_A365=1` and `STABIA_A365_EXPORT=file`: the spans go to `~/.stabia/logs/telemetry.jsonl`.

### 4. See the activity

Run a task, then open [admin.cloud.microsoft → Agents → All agents](https://admin.cloud.microsoft/#/agents/all),
pick the agent and its **Activity** tab. The same spans reach Microsoft Defender and Purview.

### 5. MCP tools (optional)

Approve the servers under the agent's **Permissions** in the admin center, then `$env:STABIA_A365_TOOLING = "1"`.
Their tools are named `a365-…`.

### 6. Let Agent 365 write to the agent (optional)

```
stabia a365 serve
```

It listens on `http://127.0.0.1:3978/api/messages`. Publish that through an HTTPS tunnel or a reverse proxy, then:

```
a365 setup blueprint --agent-name stabia --endpoint-only --messaging-endpoint https://<your-host>/api/messages
a365 publish
```

1. In the [Teams Developer Portal](https://dev.teams.microsoft.com/tools) open
   `agent-blueprint/<blueprint id>/configuration`: **Agent Type** = *API Based*, **Notification URL** = your
   address, **Save**.
2. Upload `manifest/manifest.zip` in the admin center: **Agents → All agents → Upload custom agent**.
3. Request an instance from Teams and approve it under **Agents → Requested**.

Allow 5–10 minutes after each step. `STABIA_A365_SERVE_FOLDER` is the folder it works in, `STABIA_A365_PORT` the
port, `STABIA_A365_ALLOWED_SENDERS` who gets an answer.

> ⚠️ Actions that need a permission are refused when a message comes from outside.
> `STABIA_A365_SKIP_PERMISSIONS=1` allows them all: whoever can write to the agent can then run commands on the
> machine.

### Settings

| Variable | Effect |
|---|---|
| `STABIA_A365_EXPORT` | `agent365` (default), `otlp` (with `STABIA_A365_OTLP_ENDPOINT`) or `file` |
| `STABIA_A365_RECORD_CONTENT=1` | also send prompts, answers and tool arguments, after the privacy rules when on |
| `STABIA_A365_AGENT_NAME` | the name shown (default `Stabia`) |
| `STABIA_A365_AGENTIC_USER_ID`, `…_EMAIL` | the agent's own user, when it has one |

The `KODINNCLI_A365*` names of Kodinn CLI work too. The secret is removed from the environment at start, so
commands run by the agent do not see it.

## 🧑‍💻 VS Code

Stabia in the side bar of VS Code, with the providers, settings and memory of your terminal.

![Stabia renaming a variable in VS Code: question, permission, diff, the file changing](docs/images/vscode.gif)

![The Stabia panel in VS Code asking to write a file, with the changed lines in red and green](docs/images/vscode.png)

- **See the change before it happens:** removed lines in red, added in green, then **Allow once** or **Refuse**.
- **Formatted answers:** headings, lists, tables and code blocks.
- **Ask about the selection:** select code, right-click, *Stabia: Ask about the selection*.
- **Tool calls** open to show their output; **Stop** interrupts, **New** starts over.

Install [Stabia](#-quick-start) first, then **[Stabia Agent](https://marketplace.visualstudio.com/items?itemName=digitalsolutions-it.stabia-agent)** from the Marketplace:

```
code --install-extension digitalsolutions-it.stabia-agent
```

Or build it from the repository:

```
cd vscode-extension
npx @vscode/vsce package
code --install-extension stabia-agent-0.1.4.vsix
```

More in [vscode-extension](vscode-extension/README.md).

## 🧩 Write a plugin

Your own tools and commands as a native library, run in a separate process and only after you approve it.
Start from **[Plugin_Example](Plugin_Example/README.md)**: copy it, build it, approve it.

## ⌨️ Commands

| | |
|---|---|
| Models | `/model` `/providers` `/freerouter` `/localmodels` `/decision` `/think` `/fast` `/roles` |
| Agents | `/swarm` `/team` `/tasks` `/agents` `/bots` `/colleagues` `/peers` |
| Session | `/resume` `/sessions` `/branch` `/rewind` `/compact` `/export` `/context` `/stats` |
| Work | `/plan` `/build` `/ultraplan` `/git` `/ops` `/diff` `/failover` `/errors` |
| Control | `/mode` `/permissions` `/trust` `/privacy` `/squeeze` `/tpm` `/watchdog` |
| Extend | `/skills` `/mcp` `/hooks` `/commands` `/memory` `/cognition` |

Type `/` inside Stabia for the whole list, or read [USING.md](USING.md) and [EXTENDING.md](EXTENDING.md).

## 🧭 Where it stands

Stabia is the Rust rewrite of Kodinn CLI. It is young: Windows is where it is used and tested; Linux passes the tests in a container and has had little hand use; macOS has never been built. What is ported and what is missing is written down in [MIGRATION.md](MIGRATION.md).

## 🤝 Contributing

Issues and pull requests are welcome — start from [CONTRIBUTING.md](CONTRIBUTING.md). Security reports: [SECURITY.md](SECURITY.md).

## 📄 License

[MIT](LICENSE) © Francesco Paolo Passaro

---

<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/mark-dark.svg">
  <img src="docs/brand/mark-light.svg" alt="The Stabia emblem" width="120">
</picture>

### Thank you for reading this far

If Stabia helps you, or you like where it is going, **leave a ⭐ on the repository**.
It costs a click and it is how others find it. Thank you!

</div>
