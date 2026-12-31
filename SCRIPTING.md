# Driving Stabia from other programs

## One task: `-p`

```sh
stabia -p "list the TODOs in this folder" --output-format json --permission-mode plan
```

Nothing is asked: whatever would need an approval is refused, unless `--permission-mode auto`,
which allows everything. Exit code 0 when the task completed.
Formats: `text`, `json`, `stream-json`.

### Options

```bash
stabia -p "Is add correct?" --json-schema '{"type":"object","required":["correct"],"properties":{"correct":{"type":"boolean"}}}'
stabia -p "..." --allowed-tools file_read,grep_search --add-dir ../shared --append-system-prompt "Be brief."
stabia -p "..." --resume SESSION_ID --fallback-model other-model
stabia -p "..." --background          # prints the log to read
stabia --worktree feature-x           # work in a new git worktree
stabia --help                         # all of them
```

## Driven by another program: `--input-format stream-json`

`stabia -p --input-format stream-json --output-format stream-json` speaks the line protocol of Claude Code's SDK.
One JSON object per line on stdin:

- `{"type":"user","message":{"role":"user","content":"..."}}` starts a turn;
- `{"type":"control_request","request_id":"1","request":{"subtype":"interrupt"}}` stops it
  (also `set_permission_mode`);
- `{"type":"control_response","response":{"request_id":"ask-1","response":{"behavior":"allow"}}}` answers a
  `can_use_tool` or `ask_user` request.

Each turn ends with a `result` line. The program ends when stdin closes. Slash commands are not read this way.

`echo "task" | stabia -p` takes the task from stdin. `--max-budget-usd 0.50` stops the work once the replies cost
that much; it counts only what the provider reports.

## A conversation: `serve`

`stabia serve` reads and writes one JSON object a line on standard input and output. It is what an
editor extension, a bot or a CI job uses.

You send:

| | |
|---|---|
| `{"type":"prompt","text":"…"}` | a request; while one runs, it is added to it |
| `{"type":"permission","id":1,"allow":true}` | answer to a permission, once only |
| `{"type":"answer","id":2,"text":"…"}` | answer to a question |
| `{"type":"interrupt"}` · `{"type":"clear"}` · `{"type":"quit"}` | |

You receive `ready`, `text`, `thinking`, `tool`, `tool_result`, `notice`, `permission`,
`question`, `result`, `error`.

```python
import json, subprocess
p = subprocess.Popen(["stabia", "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
send = lambda m: (p.stdin.write(json.dumps(m) + "\n"), p.stdin.flush())
send({"type": "prompt", "text": "run the tests and summarise the failures"})
for line in p.stdout:
    event = json.loads(line)
    if event["type"] == "permission":
        send({"type": "permission", "id": event["id"], "allow": input(event["what"] + " ? ") == "y"})
    elif event["type"] in ("result", "error"):
        print(event)
        break
send({"type": "quit"})
```

`STABIA_HOME` names the folder for settings, memory and sessions in place of `~/.stabia`: a program that serves
several people gives each their own. `ready` carries it as `home`.

## The window already open: `/remote` and `send`

Type `/remote on` in Stabia, then from another terminal:

```sh
stabia send "check why the build is failing"
stabia send /swarm
```

It listens on 127.0.0.1 only and every request needs the token in `~/.stabia/remote.json`.
Approvals stay on the screen, and commands that run programs, change permissions or touch keys are
not accepted from outside.
