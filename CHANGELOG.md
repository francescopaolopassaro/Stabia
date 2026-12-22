# Changelog

## Unreleased

- Teams and swarms: a shared task board, named workers that write to each other, `/swarm`, `/team`.
- Bots: ready-made workers with their own folder and memory; run one, swarm several, split a document.
- Rate limit per provider (`/tpm`), watchdog on every request, patient retries.
- Background sub-agents and agent types.
- `/think`, `/fast`, `/stats`, `/shell`, `/rewind`, `/sessions`, `/providers`, `/doctor` and more.
- PrivacyGuard with European identifiers and fewer false positives; compression can be switched off.
- Memory notes across sessions, custom commands, mid-turn steering.

## 0.1.0

- First Rust version: providers, Free Router, agent loop, permissions, terminal interface.
