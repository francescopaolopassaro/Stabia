# Using Stabia

`/help` inside Stabia always has the current list. Type `/` to see the menu.

## Talking to it

Write what you want. While it works you can keep writing: the message is read at its next step.
`Esc` stops a turn. `Shift+Tab` changes when it asks: always ask, accept edits, plan, auto.
**Auto** asks for nothing, shell commands included, in trusted and untrusted folders alike.

## Many agents

| Command | |
|---|---|
| `/orchestrate GOAL` | the job as steps that depend on one another: run in parallel, checked, done again when they fail |
| `/swarm GOAL` | split a goal among workers with a shared task board |
| `/swarm` | who is working, on what |
| `/team GOAL` | planner, builders, reviewer, tester |
| `/tasks`, `/tasks output N`, `/tasks stop N` | background agents |
| `/agents` | the sub-agent types; add yours in `~/.stabia/agents/NAME.md` |
| `/bots` | ready-made workers: `new`, `run`, `swarm`, `split` |
| `/mode agent single` | no sub-agents in this tab |

## The browser

Ask in words: *"open http://localhost:3000, try to sign up and tell me what the console says"*.
Opening an address asks for permission. Screenshots go to `.stabia/screenshots` in the project.
`STABIA_BROWSER` chooses the program.

## Sessions and changes

`/sessions` · `/resume` · `/branch` · `/rewind` · `/export` · `/diff` · `/files`

## Cost and limits

`/stats [days|all]` · `/context` · `/think` · `/fast` · `/tpm PROVIDER CALLS TOKENS` · `/watchdog`

## Privacy and compression

`/privacy on|off` · `/privacy add NAME REGEX` · `/privacy allow VALUE` · `/squeeze on|off`

## Local models and decisions

`/localmodels` · `get NAME` · `search WORDS` · `files OWNER/REPO` · `use FILE.gguf`.
DesireeIA needs files ending in `.gguf`; not every architecture is supported (Qwen 2.5 works).
`/decision download` · `on` · `test TEXT`.

## Memory and colleagues

`/cognition` shows the layered memory. `/colleagues keep WORKER` keeps a worker; `bring`, `ask`,
`talk`, `rename`, `freeze`, `forget`, `distill NAME [from round N] [on MODEL]`.

The model can do the same by itself with the `workflow` tool: each step has its own agent type (and so its own
model), reads what the steps it `needs` found, and with `verify` is checked by a reviewer and sent back.

## Settings

`/config` opens every setting in one window, by tab: general, providers, safety, agents, extensions. Each row runs
the command that sets it. `/config files` lists where the settings are kept.

Choosing Free Router (there, in the Models panel or with `/model free-router`) switches the tab at once; after you
set up a key that works, Stabia asks whether to switch.

On leaving, Stabia prints `stabia --resume ID` for each conversation. Esc twice on an empty prompt takes back the
last turn's file changes. `stabia mcp add NAME [-e K=V] [--cwd DIR] [-H 'K: V'] COMMAND|URL`, `enable`, `disable`.

`/export` asks what and where: the whole conversation (with what compaction removed) or the last turn, to a file
or the clipboard. Pictures open with `/open` or from the Files panel; those a prompt names with `@` show as
thumbnails, and are scaled down before they are sent. Background agents and commands in the Swarm and System
panels open their output when chosen.

## Git, operations, failover

`/git` opens the Git panel (changes, history graph, branches, stashes, tags, remotes, conflicts, git flow);
`/git ARGS` runs git in the folder. `/edit [FILE]` opens the project tree and editor. `/ops` guides you through operations on
git, GitHub, servers, containers, builds, databases and clouds; `/ops list WORDS`, `/ops run ID name=value
[host=user@server]`. It asks before anything that changes. `/failover set a,b` names the saved providers
tried when the one in use fails before answering. `/errors` lists the models' last errors, `/unload`
frees the local model's memory, `/decisionmodels` is `/decision`.

## Hooks

`~/.stabia/hooks.json`, or a project's `.stabia/hooks.json` once approved with `/hooks review`:

```json
{"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "./check.sh"}]}],
 "Stop": [{"hooks": [{"type": "prompt", "prompt": "Were the tests run? $ARGUMENTS"}]}]}
```

A hook gets the event as JSON on standard input; exit code 2 refuses, and what it wrote on standard error is
said to the model. `/hooks` lists them, `stabia hooks add EVENT TOOL COMMAND` adds one from the shell.

## Files, rules and instructions

`@` followed by some letters lists the matching files: Tab or Enter writes the path, Esc closes the list.

`STABIA.md` in `~/.stabia` applies everywhere. In a trusted project the first of `STABIA.md`, `KODINN.md`,
`KODINNCLI.md`, `AGENTS.md`, `CLAUDE.md` found is read in every folder from the repository's root to here.

`permissions.deny` in `.stabia/settings.json` (or `.claude/`, `.kodinn/`) forbids in every mode:
`"Bash(git push:*)"`, `"Read(*.env)"`, `"Write(secrets/**)"`, `"WebFetch(domain:example.com)"`.

`stabia logs` shows the log; `STABIA_LOG=debug` writes more to it.

## Plans and previews

`/plan [TASK]` changes nothing until you say so; `/build` carries the plan out; `/ultraplan TASK`
works on a longer one. `/export last [N]` saves only the last turns, `/install-github-app` walks you
through the GitHub app. `/fork`, `/plugin` and `/caveman` answer like `/branch`, `/plugins`, `/squeeze`.

Before a file is written you see what changes: line numbers, removed lines in red, added in green,
both in the permission question (`PageUp`/`PageDown` to read it all) and in the conversation.

## Roles

`/roles planner PROVIDER MODEL` gives a role its own model; `/roles planner + OTHER` adds a
fallback; `/roles planner off`.

## Large pastes

A paste of 8 lines or 800 characters shows as `[Pasted text #1 +N lines]` and is sent in full.

## Plugins, schedules, sandbox

Native plugins (a shared library with tools and commands of your own) go in `~/.stabia/plugins/NAME/` and run
after `/plugins approve NAME`. A zipped plugin installs with `/plugins install FILE.zip`. [Plugin_Example](Plugin_Example/README.md) is a template and the guide.

`/plugins install OWNER/REPO` adds a plugin: a repository holding `commands/`, `skills/`, `agents/` or `mcp.json`.
It can start programs, so install only what you trust.

Ask Stabia to do something later or every so often ("check the build every 10 minutes"): schedules hold while it is
open. A bot with a `cron` runs the same way.

To run a task with Stabia closed, in the current folder:

```
stabia schedule add "0 7 * * 1-5" "run the tests and report only failures"
stabia schedule            # list · remove ID · run ID
```

The system's scheduler (Task Scheduler, or `crontab`) looks every minute; a run missed while the computer is off is
not made up. Answers go to `~/.stabia/logs/schedules`. Actions needing a permission are refused unless you add
`accept-edits` or `auto` after the task. Only you can add these: the model cannot. `/schedule` does the same.

`/sandbox on` runs the model's shell commands contained: the project and the package caches writable, credential
folders closed. On Linux (bubblewrap) the rest is read-only and `/sandbox network off` cuts the network. On Windows
(integrity levels, no administrator needed) commands run in PowerShell, the network is not restricted, files they
create stay low integrity, and `/sandbox off` gives the folders back. macOS has none yet. The sandbox does not contain
plugins, MCP servers, hooks or the file tools.

`/theme light|mono`, `/vim`.

## Images

Write `@shot.png` (or `@"a folder/shot.png"`) in a prompt, or press `Alt+V` to paste the clipboard's image. PNG,
JPEG, GIF and WebP up to 5 MB. A model that cannot see them is told so.

## Sandbox copies

`/sandbox create NAME` copies the project; agents there change nothing in the real one. `/sandbox open NAME` starts a
tab in it, `/sandbox diff NAME` lists what changed, `/sandbox apply NAME [--removals]` brings it back,
`/sandbox close NAME` deletes it.

## Firefox

Say `firefox` to the browser tool, or set `STABIA_FIREFOX` to its path. Without a Chrome-family browser, Firefox is
used by itself.

## Microsoft Agent 365

Off unless `STABIA_A365=1` (the `KODINNCLI_A365*` names work too). Set `STABIA_A365_TENANT_ID`,
`STABIA_A365_AGENT_ID`, `STABIA_A365_CLIENT_ID`, one of `STABIA_A365_CLIENT_SECRET` or
`STABIA_A365_CLIENT_CERT_PATH` (`.pfx` or `.pem`), and `STABIA_A365_USER_ID`, your Entra object id. The secret is
taken out of the environment at start, so commands the agent runs do not see it. `/a365` and `stabia a365` say what
is on and the last problem.

| Variable | Effect |
|---|---|
| `STABIA_A365_EXPORT` | `agent365` (default), `otlp` with `STABIA_A365_OTLP_ENDPOINT`, or `file` (`logs/telemetry.jsonl`) |
| `STABIA_A365_RECORD_CONTENT=1` | send prompts, answers and tool arguments, after the privacy rules when they are on |
| `STABIA_A365_TOOLING=1` | add the MCP servers Agent 365 governs for this agent |
| `STABIA_A365_BLUEPRINT_ID` | the blueprint; give it as `CLIENT_ID` too to get tokens for an agent identity |
| `STABIA_A365_AGENTIC_USER_ID`, `_EMAIL`, `STABIA_A365_AGENT_NAME` | who the agent is |

`stabia a365 serve` listens on `127.0.0.1:3978/api/messages` (`STABIA_A365_PORT`, `_SERVE_FOLDER`,
`_ALLOWED_SENDERS`); put a tunnel or a reverse proxy in front. A request without a valid Microsoft token for this
agent is refused. Each message is a headless run in that folder, where actions needing a permission are refused:
`STABIA_A365_SKIP_PERMISSIONS=1` lets them all through, which means whoever can write to the agent can run commands
on this machine.

## Coming from Kodinn CLI

With the Kodinn sources next to this folder and .NET 10:

```text
dotnet run --project tools/kodinn-export | stabia import-kodinn
```

It takes the providers, the default one, the reviewer and the Free Router keys; what Stabia already has is left as it
is. The keys cross a pipe and are sealed on arrival: they are never written in clear or shown. In Windows PowerShell
run the line in `cmd`. `--project` takes `-p:KodinnRoot=FOLDER` when Kodinn is elsewhere.

## Auto mode with a reviewer

`/reviewer PROVIDER` names a model that looks at each command, write and request in auto mode and can refuse it. It
never asks you: when it is unsure or does not answer, the action goes on and a notice says so. It is a second opinion,
not a security boundary.

`/advisor PROVIDER` names a second model that comments before the work, on repeated errors, on critical files and
before the answer. It never refuses anything. While a command or sub-agent runs, Ctrl+B moves it to the background.

## Keys

The panels (tokens, tasks, swarm, privacy, models…) are the buttons under the header: click one to open it over
the conversation, click it again or press Esc to close it.

F1 help · F2 next panel · F3 agent · F4 permissions · F5 open or close the panel · F6 next tab · F7 tasks ·
F8 models · F9 new tab · F10 mode · F12 export · Shift+F8 privacy · Shift+F9 compression
