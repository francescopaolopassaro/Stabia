<div align="center">

# 🐝 STABIA

### The coding agent that thinks on your machine, works as a swarm, and keeps your data yours.

**Local decision models · layered CoALA memory · multi-provider teams · free models out of the box · a real browser**

[![License: MIT](https://img.shields.io/badge/license-MIT-yellow.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org)
[![Local inference](https://img.shields.io/badge/local-DesireeIA-blue.svg)](https://github.com/francescopaolopassaro/DesireeIA)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg)](CONTRIBUTING.md)

![Stabia in the terminal](docs/images/demo.gif)

[Quick start](#-quick-start) · [Features](#-features) · [Performance](#-performance) · [Commands](#-commands) · [Automate](SCRIPTING.md) · [Contribute](CONTRIBUTING.md)

⭐ **If Stabia is useful to you, star it: it is how others find it.**

</div>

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

## 🚀 Quick start

```sh
git clone https://github.com/francescopaolopassaro/Stabia.git
cd Stabia/rust
cargo install --path stabia-ui --locked
stabia
```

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

### 🛠 A full toolbox
Files and shell · `build`, `test` and `git` · images (`@shot.png`, `Alt+V`) · project sandbox copies · web search · GitHub (`gh`) · 190+ ready-made **ops** (git, Docker, Kubernetes, systemd, databases, deploys), locally or over SSH, never through a shell · notebook editing · desktop control · background jobs · MCP servers (stdio, HTTP, OAuth) · skills and a skill market · hooks · your own commands and agent types.

### 🔒 Private and careful
- European identifiers (IBAN, fiscal codes, cards, phones…) validated by check digit, masked before a cloud model sees them and restored in the answer.
- Commands and writes ask first. `Shift+Tab` cycles **ask → accept edits → plan → auto**. In **auto** nothing is asked, in any folder: use it where you accept that.
- Long tasks compact themselves between steps and keep track of the files and commands in hand.
- `/rewind` takes back a turn's file changes. `/tpm` limits each provider. A watchdog retries stalled requests.
- Keys are stored sealed.

### 💻 A terminal worth living in
Familiar layout, tabs, a menu of live panels that open full screen, mouse, three themes, vim keys, large pastes folded to one line, and a wasp that shows whether it is working or waiting for you.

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

![The Stabia mascot](STABIABOT.jpeg)

### Thank you for reading this far 🐝

If Stabia helps you, or you like where it is going, **leave a ⭐ on the repository**.
It costs a click and it is how others find it. Thank you!

</div>
