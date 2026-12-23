# Writing a Stabia plugin

This folder is a complete native plugin, meant to be copied and changed. It adds one tool the model can
call (`wordcount`) and one command you can type (`/count FILE`).

A native plugin is a shared library (`.dll`, `.so`, `.dylib`) in any language that can export C
functions. Stabia runs it in a process of its own: if it crashes, Stabia does not.

> You only need a library for code of your own. Commands, skills, agent types and MCP servers are a
> plugin with no code at all: see [USING.md](../USING.md#plugins-schedules-sandbox).

## Try the example

```sh
cd Plugin_Example
cargo build --release
```

Make the folder `~/.stabia/plugins/wordcount/` and copy two files into it:

| File | From |
|---|---|
| `wordcount.dll` · `libwordcount.so` · `libwordcount.dylib` | `target/release/` |
| `wordcount.plugin.json` | this folder |

Then, in Stabia:

```text
/plugins approve wordcount
```

Open a new tab (Ctrl+T). Ask "how many words are in README.md?" or type `/count README.md`.
`stabia --plugin-dir FOLDER` loads a plugin from any other folder, which is handy while developing.

An approval is for the exact bytes of the library: after a rebuild, approve it again.

## Settings and sharing

What the user writes for your plugin in `~/.stabia/plugins-settings.json` reaches `stabia_plugin_start` as
`settings`:

```json
{ "wordcount": { "ignore": ["target"] } }
```

To hand the plugin to someone, zip the two files (a `README.md` with a `# Title` is shown when it is
installed) and they run `/plugins install path/to/wordcount.zip`, then `/plugins approve wordcount`.

## Make your own from it

1. Copy the folder and give the package a new name in `Cargo.toml`.
2. Rename `wordcount.plugin.json` to `NAME.plugin.json`. `NAME` is the library's name, with `_` where the
   package name has `-`.
3. In `src/lib.rs`, change `stabia_plugin_describe` (what you offer) and `stabia_plugin_invoke` (what
   each tool does). Change `stabia_plugin_gate` and `stabia_plugin_command` if you use them.

## The functions

Everything that crosses the boundary is UTF-8 JSON, in C strings.

| Function | Needed | It receives | It returns |
|---|---|---|---|
| `stabia_plugin_abi_version` | yes | nothing | `4` (Stabia accepts 2 to 4) |
| `stabia_plugin_describe` | yes | nothing | the manifest |
| `stabia_plugin_start` | yes | `{"workingDirectory", "settings", "hostContract"}` | `{"ok": true}` |
| `stabia_plugin_gate` | yes | tool name, arguments | null, or `{"display", "alwaysAskable"}` |
| `stabia_plugin_invoke` | yes | tool name, arguments | the result envelope |
| `stabia_plugin_stop` | yes | nothing | `{"ok": true}` |
| `stabia_plugin_free` | yes | a string you returned | nothing |
| `stabia_plugin_command` | if you declare commands | command name, what was typed after it | `{"message", "status"}` |
| `stabia_plugin_poll` | if `"client": true` | nothing | null, or `{"goal": "..."}` to ask for work |
| `stabia_plugin_attach` | no | a table of callbacks | nothing |

The same functions named `KodinnCli_plugin_*` are accepted, so a native plugin written for Kodinn CLI
loads unchanged.

### The manifest

```json
{
  "pluginContract": 4,
  "name": "wordcount",
  "version": "1.0.0",
  "instructions": "Use wordcount when asked how long a file is.",
  "tools": [
    {
      "name": "wordcount",
      "description": "Counts the lines and words of a file.",
      "inputSchema": { "type": "object", "properties": { "file": { "type": "string" } }, "required": ["file"] },
      "gated": "dynamic"
    }
  ],
  "commands": [{ "name": "count", "summary": "lines and words of a file" }]
}
```

A tool cannot take the name of one Stabia already has.

`gated` decides when the user is asked: `false` never, `true` every time, `"dynamic"` lets
`stabia_plugin_gate` answer for each call. A gate that returns null lets the call through. One that takes
more than half a second, or answers with something unreadable, asks the user. `"alwaysAskable": false`
removes the "always allow" choice.

### The result of a call

```json
{ "ok": true, "result": { "success": true, "output": "a.txt: 2 lines, 3 words" } }
{ "ok": true, "result": { "success": false, "errorMessage": "a.txt: not found" } }
{ "ok": false, "error": "what went wrong in the plugin itself" }
```

## Rules

- **Free what you allocate.** Every string you return comes back to `stabia_plugin_free`, once. Never
  return a literal.
- **Never let a panic or an exception cross the boundary.** Report failures as JSON.
- **Calls can run at the same time.** Protect shared state.
- **Return quickly from `gate`.** Look at the arguments; do not open connections.
- **A call cannot be interrupted.** After 10 minutes Stabia stops waiting for it.
- Standard output belongs to the protocol: write your logs through `attach`, not with `println!`.

## What Stabia does for safety, and what it does not

A plugin runs only after `/plugins approve`, and again after its file changes. Environment variables
whose name contains `KEY`, `TOKEN`, `SECRET` or `PASSWORD` are not passed to it. It is **not**
sandboxed: it runs your code with your rights, and `gate` is its own honest answer about its own calls.
Install only libraries you trust.
