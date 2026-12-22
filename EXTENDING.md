# Extending Stabia

Your own files live in `~/.stabia`; a project's `.stabia` folder adds commands, agents and skills
once you trust the project.

## Commands

`commands/NAME.md` becomes `/NAME`. `$ARGUMENTS` is replaced by what follows.

```markdown
---
description: write the release notes
---
Write release notes for $ARGUMENTS from the git log.
```

## Agent types

`agents/NAME.md`:

```markdown
---
description: when to use it
tools: file_read, grep_search
---
The briefing the sub-agent gets.
```

## Skills

`skills/NAME/SKILL.md`, or `/skills market` and `/skills install NAME`. A skill is instructions the
agent follows: read what you install.

## MCP servers

`/mcp add NAME COMMAND ARGS`, kept in `mcp.json`:

```json
{"servers": {"files": {"command": ["npx", "-y", "server-package"], "env": {}}}}
```

Servers over HTTP that ask for OAuth: `/mcp add NAME https://...`, then `/mcp login NAME`. The tokens are kept
encrypted. A server that does not register clients itself needs `"client_id"` in `mcp.json`.

## Plugins

A folder (installed with `/plugins install`, or given with `--plugin-dir`) with any of `plugin.json`
(`{"description": "..."}`), `commands/*.md`, `skills/*/SKILL.md`, `agents/*.md`, `mcp.json`.

An MCP server is a program, `{"servers": {"name": {"command": ["npx", "-y", "pkg"]}}}`, or an address,
`{"servers": {"name": {"url": "https://host/mcp", "headers": {"Authorization": "Bearer ${TOKEN}"}}}}`.

## Hooks

`hooks.json`. A hook reads the event as JSON on standard input; exit code 2 refuses the call.

```json
{"PreToolUse": [{"matcher": "shell_execute", "command": "./check.sh"}], "PostToolUse": [], "Stop": []}
```
