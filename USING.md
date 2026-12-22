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

## Keys

F1 help · F2 next panel · F3 agent · F4 permissions · F5 hide panel · F6 next tab · F7 tasks ·
F8 models · F9 new tab · F10 mode · F12 export · Shift+F8 privacy · Shift+F9 compression
