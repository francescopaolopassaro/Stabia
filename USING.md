# Using Stabia

`/help` inside Stabia always has the current list. Type `/` to see the menu.

## Talking to it

Write what you want. While it works you can keep writing: the message is read at its next step.
`Esc` stops a turn. `Shift+Tab` changes when it asks: always ask, accept edits, plan, auto.
**Auto** asks for nothing, shell commands included, in trusted and untrusted folders alike.

## Many agents

| Command | |
|---|---|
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
`talk`, `rename`, `freeze`, `forget`, `distill`.

## Roles

`/roles planner PROVIDER MODEL` gives a role its own model; `/roles planner + OTHER` adds a
fallback; `/roles planner off`.

## Large pastes

A paste of 8 lines or 800 characters shows as `[Pasted text #1 +N lines]` and is sent in full.

## Plugins, schedules, sandbox

`/plugins install OWNER/REPO` adds a plugin: a repository holding `commands/`, `skills/`, `agents/` or `mcp.json`.
It can start programs, so install only what you trust.

Ask Stabia to do something later or every so often ("check the build every 10 minutes"): schedules hold while it is
open. A bot with a `cron` runs the same way.

`/sandbox on` runs the model's shell commands contained with bubblewrap (Linux only): the project and the package
caches writable, the rest read-only, credential folders empty. `/sandbox network off` cuts the network too. It does
not contain plugins, MCP servers, hooks or the file tools.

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

## Keys

The panels (tokens, tasks, swarm, privacy, models…) are the buttons under the header: click one to open it over
the conversation, click it again or press Esc to close it.

F1 help · F2 next panel · F3 agent · F4 permissions · F5 open or close the panel · F6 next tab · F7 tasks ·
F8 models · F9 new tab · F10 mode · F12 export · Shift+F8 privacy · Shift+F9 compression
