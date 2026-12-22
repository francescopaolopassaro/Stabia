# Using Stabia

`/help` inside Stabia always has the current list. Type `/` to see the menu.

## Talking to it

Write what you want. While it works you can keep writing: the message is read at its next step.
`Esc` stops a turn. `Shift+Tab` changes when it asks: always ask, accept edits, plan, auto.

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

## Keys

F1 help · F2 next panel · F3 agent · F4 permissions · F5 hide panel · F6 next tab · F7 tasks ·
F8 models · F9 new tab · F10 mode · F12 export · Shift+F8 privacy · Shift+F9 compression
