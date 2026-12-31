# Changelog

## 0.1.5

- `STABIA_HOME` moves settings, memory and sessions to another folder, so that a program can run Stabia for several
  people without mixing them; `stabia serve` says it in `ready`. DesireeIA server 0.6.0 uses it for the agent in its chat.
- The Linux program carries its own OpenSSL: nothing to install.
- Local inference on DesireeIA 0.5.1: on Linux it no longer slows down because free memory was read too low.

## 0.1.4

- Local inference on DesireeIA 0.5.0: Qwen4 models (text only), including ones larger than the graphics
  card, split between GPU and CPU while they run; several NVIDIA GPUs share the layers.
- Input tokens, output tokens and tokens a second are shown under the input and in the Tokens panel; the
  speed is that of writing, without the time spent reading the prompt. `/stats` averages it per model and
  project, `{speed}` puts it in a custom status line, and `-p`, `serve` and stream-json results carry
  `tokens_per_second`.
- Speculative decoding for local models: an answer that quotes code it has read is written faster (not
  inside tool calls). To guess, a local model now always takes the likeliest token instead of sampling;
  `STABIA_SPECULATION=0` brings sampling back.
- A local reply may be up to 8192 tokens when the provider sets no limit, so that a file can be written in
  one call (the automatic limit was 512 for a model larger than the card).

## 0.1.3

- New identity: the bee emblem and the STABIA wordmark replace the helmeted wasp mascot.
- New entrance: the emblem appears and glyphs fly in to form the name (`/intro` shows it again).
- A new look: dark backdrops and accents that run from yellow to blue, the white emblem top left, plain panel buttons.
- New README header, screenshots, demo animation and VS Code icons.

## 0.1.2

- A VS Code extension (`vscode-extension/`): chat with formatted answers, approvals with the
  changes shown, questions, the selection, over `stabia serve` (its `tool` and `permission` lines now carry `diff`).
- `stabia schedule` (and `/schedule`): tasks the system's scheduler runs with Stabia closed.
- `/sandbox` works on Windows, without administrator rights: the command writes only in the project and the caches
  and cannot read the credential folders. Commands run in PowerShell there; the network is not restricted.
- Microsoft Agent 365: each run is reported as OTLP spans (run, model requests, tools) to Agent 365, an OTLP
  collector or a file; message text and arguments only when asked. MCP servers governed by Agent 365.
  `stabia a365 serve` answers its messages, e-mails and document mentions. Off unless `STABIA_A365=1`.
- Pictures in the terminal (`/open`, Files, thumbnails of `@` mentions); large ones are scaled down, and a model
  that cannot see gets the request without them.
- `/export` has a window; the whole conversation includes what compaction removed, kept encrypted.
- Plugins install from a zip and take settings from `plugins-settings.json`.
- Inline `<think>` reasoning is separated for OpenAI-compatible servers too. `cleanupPeriodDays` and
  `disableAllHooks` settings. Sandboxed commands get no secret variables.
- Fixed: the sandbox did not hide `~/.docker/config.json`.
- Orchestration: the `workflow` tool and `/orchestrate` run steps that depend on one another in parallel, each
  with its own agent type and model, hand results on, and check them with a reviewer that can send them back.
- `/config`: a settings window with tabs. Choosing Free Router switches to it; after setting up a key Stabia asks.
- On leaving, the command that resumes each conversation is printed. Esc twice rewinds the last turn's files.
  Quitting with work running says what would be lost. Sessions are recorded in `logs/sessions.log`.
- `stabia mcp`: `-e`, `--cwd`, `-H`, `enable`, `disable`.
- Native plugins: a shared library with its own tools and commands, in a process of its own, run only after
  `/plugins approve`. `Plugin_Example/` is a template with its guide.
- `/git` is a panel: changes, history with its graph, branches, stashes, tags, remotes, conflicts resolved
  block by block, git flow.
- `/edit`: the project tree, files in tabs and an editor that follows what changes on disk. Docks for Git,
  Files and Sessions.
- `/advisor`: a second model that comments before the work, on repeated errors, on critical files and before
  the answer. Ctrl+B moves a running command or sub-agent to the background.
- Hooks: the events of a session, a prompt, a tool call, a permission, a sub-agent and a compaction; five kinds
  (command, http, prompt, agent, mcp_tool); they can refuse, rewrite a call, add context or send the agent back.
- `@` completes the files and folders of the project.
- Instructions are read from the user's own `STABIA.md` and from every folder up to the repository's root.
- A project can forbid commands, files and sites (`permissions.deny`), in every mode.
- `file_replace` looks for the text itself first and survives wrong indentation; a file changed since it was
  read is not overwritten; arguments a tool does not have are named.
- A sub-agent can work in a git worktree of its own; background ones left unfinished start again on resume.
- A conversation open in another Stabia is resumed as a copy.
- `{env:NAME}` and `{file:PATH}` in the configuration; `http_get` can wait for a status.
- `stabia logs`, `stabia hooks`, `stabia mcp`; warnings go to a log file.
- Changes to files are previewed with line numbers before they are written, in the permission question and in
  the conversation; `--input-format stream-json` requests carry them in `diff`.
- `/git`, `/ops` (guided operations), `/failover`, `/errors`, `/unload`, `/decisionmodels`.
- `/plan`, `/build`, `/ultraplan`, `/install-github-app`, `/export last [N]`, `/colleagues distill`, and the
  aliases `/fork`, `/plugin`, `/caveman`.
- The header and the footer no longer cut their text on narrow windows.
- The context window, the price and the thinking levels are read from the endpoint; the cost is estimated when the
  provider does not say it.
- DesireeIA: a reply that only counts or only thinks is stopped, broken JSON calls are repaired, `/think` sets the
  reasoning budget, the window comes from the model file.
- `/reviewer PROVIDER`: a second model that can refuse actions in auto mode, without ever asking.
- Colleagues read the trusted folders they have worked in without asking.
- `/freerouter panel`, `/statusline !COMMAND`, more vim keys, colleagues in `/stats`.
- `stabia import-kodinn`: providers and Free Router keys from Kodinn CLI.
- Tests on Windows, Linux and macOS in CI.
- Rotated logs are really compressed. No compiler warnings, seven unused dependencies and two placeholder modules removed.
- Images: name one with `@shot.png`, or `Alt+V` to paste it from the clipboard.
- Tools: `build`, `test`, `git`, `revert`, `colleague`, `sandbox` (project copies, `/sandbox list|open|diff|apply|close`),
  `tool_search` on small context windows, MCP resources.
- MCP sign-in with OAuth (`/mcp login`), `/mcp NAME` to inspect, reload in place.
- Firefox, through WebDriver BiDi.
- `-p --input-format stream-json` to drive Stabia from another program; `-p` reads stdin; `--max-budget-usd`.
- The process, network and certificate operations of the ops catalogue, run by Stabia itself.
- Hooks: `/hooks add|remove`, and a project's hooks once approved (`/hooks review`).
- `/open` shows a file, `/sessions open|export N`, `/agents new|ask`, `/sandbox auto|review`, a fuller `/doctor`.
- The pasted-text label follows the language (English, Italian, Chinese).
- `install.sh` and `install.ps1`, which check the SHA-256.
- New layout: the wasp top left, a two-line header, the panels as a menu under it, each opening full screen;
  no side column. A welcome screen, and STABIA in white.
- Teams and background workers also work with `-p` and `serve`.
- Command line: `--resume`, `--fork-session`, `--system-prompt[-file]`, `--append-system-prompt[-file]`, `--allowed-tools`,
  `--disallowed-tools`, `--add-dir`, `--mcp-config`, `--plugin-dir`, `--fallback-model`, `--effort`, `--json-schema`,
  `--background`, `--cwd`, `--worktree`, `--trust`, `--dangerously-skip-permissions`.
- Tools: background commands with `monitor`, `cron_create/list/delete`, `worktree`, `lsp`, `structured_output`.
- Bots with a schedule run while Stabia is open. MCP servers over HTTP.
- Plugins (`/plugins`), sandbox with bubblewrap on Linux (`/sandbox`), `/theme`, `/vim`, `/compact FOCUS`.
- Long tasks compact themselves between steps. Auto mode asks for nothing.
- The browser starts as root on Linux (containers, CI).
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
