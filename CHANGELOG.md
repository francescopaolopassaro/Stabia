# Changelog

## Unreleased

- Local decision models (risk, routing, next tool, triage) and `/localmodels` to download GGUF.
- Layered CoALA memory and colleagues that learn across sessions.
- A model per role (`/roles`), teams started with their members, the `workers` tool to gather results.
- Tools: sleep, web search, notify, send_file, notebook edit, GitHub, ops, desktop control.
- Peers between sessions, large pastes folded to one line (and no longer sent line by line on Windows).
- A real browser for the agent: navigate, click, type, console, network, screenshots.
- Control from outside: `stabia serve`, `/remote` with `stabia send`.
- Skill market, `/mcp`, `/hooks`.
- Teams and swarms: a shared task board, named workers that write to each other, `/swarm`, `/team`.
- Bots: ready-made workers with their own folder and memory; run one, swarm several, split a document.
- Rate limit per provider (`/tpm`), watchdog on every request, patient retries.
- Background sub-agents and agent types.
- `/think`, `/fast`, `/stats`, `/shell`, `/rewind`, `/sessions`, `/providers`, `/doctor` and more.
- PrivacyGuard with European identifiers and fewer false positives; compression can be switched off.
- Memory notes across sessions, custom commands, mid-turn steering.

## 0.1.0

- First Rust version: providers, Free Router, agent loop, permissions, terminal interface.
