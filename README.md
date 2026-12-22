<div align="center">

# 🐝 STABIA

**An AI coding agent in your terminal that can work as a swarm, drive a real browser, and keep your private data private.**

[![License: MIT](https://img.shields.io/badge/license-MIT-yellow.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org)
[![Status](https://img.shields.io/badge/status-early%20but%20usable-blue.svg)](MIGRATION.md)

![Stabia](STABIABOT.jpeg)

[Quick start](#quick-start) · [What it does](#what-it-does) · [Using it](USING.md) · [Automating it](SCRIPTING.md) · [Contributing](CONTRIBUTING.md)

</div>

---

## Why Stabia

- **Start for free.** `/freerouter` walks you through a free provider and switches route when one is tired.
- **One agent or many.** `/swarm` splits a goal among named workers that share a task board and write to each other.
- **It checks its own work.** A real Chrome or Edge to open your app, click, type, read the console and take screenshots.
- **Your data stays yours.** Personal data is masked before it reaches a cloud model, and put back in the answer.
- **You stay in charge.** Commands and writes ask first; `/rewind` takes back a turn's file changes.
- **Built to be driven.** `stabia -p` for scripts, `stabia serve` for programs, `stabia send` for the open window.

## Quick start

Stabia is built from source for now: you need a stable [Rust toolchain](https://rustup.rs).

```sh
git clone https://github.com/francescopaolopassaro/Stabia.git
cd Stabia/rust
cargo install --path stabia-ui --locked
stabia
```

Then, inside:

```text
/freerouter                      connect a free model
/trust yes                       this project is yours
explain how this project is laid out
```

Already have a key? See [INSTALL.md](INSTALL.md).

## What it does

| | |
|---|---|
| **Models** | Anthropic, OpenAI, OpenRouter, Gemini, DeepSeek, Groq, Mistral, any OpenAI-compatible server, Ollama, local GGUF with DesireeIA, Free Router |
| **Modes** | always ask · accept edits · plan · auto (`Shift+Tab`) |
| **Teams** | background sub-agents, agent types, `/team` (plan, build, review, test), `/bots` |
| **Browser** | navigate, read and click by element number, console, network, screenshots |
| **Guard rails** | permissions, `/rewind`, rate limit per provider (`/tpm`), watchdog with patient retries |
| **Privacy** | European identifiers with check-digit validation; can be tuned or switched off |
| **Context** | tool output compression, automatic summaries, memory notes across sessions |
| **Extensions** | skills and a skill market, MCP servers, hooks, your own slash commands |
| **Interface** | tabs, live dock panels, mouse, and a wasp that knows when it is working |

## Where it stands

Stabia is the Rust rewrite of Kodinn CLI. It is usable every day on Windows; Linux and macOS
builds are wired up but have not been verified yet. What is ported and what is still missing is
written down, honestly, in [MIGRATION.md](MIGRATION.md).

## Contributing

Issues and pull requests are welcome: start from [CONTRIBUTING.md](CONTRIBUTING.md). If Stabia is
useful to you, a ⭐ helps others find it.

## License

[MIT](LICENSE) © Francesco Paolo Passaro
