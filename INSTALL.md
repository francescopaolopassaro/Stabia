# Installing

## With npm or Cargo

`npm install -g @stabia/stabia` (Windows x64 and Linux x64 are in the package; macOS arm64 downloads the program from the
GitHub release of the same version) or `cargo install stabia-ui --locked`. Update the same way:
`npm update -g stabia`.

## Ready-made builds

Once a release is published: `sh install.sh` (Linux x86_64, macOS arm64) or
`powershell -ExecutionPolicy Bypass -File install.ps1` (Windows x64). Both check the SHA-256. After that,
`stabia update` keeps it current.

## Build

```sh
git clone https://github.com/francescopaolopassaro/Stabia.git
cd Stabia/rust
cargo install --path stabia-ui --locked
```

The program lands in Cargo's `bin` folder. To update a source build, pull and run the last command
again. `stabia update` downloads published releases, when there are some.

## A model

The easiest way is `/freerouter` inside Stabia. To save a provider of your own:

```sh
stabia provider add mine --model MODEL --base-url https://host/v1 --api-key-stdin --default
stabia provider test mine
```

`--api-key-stdin` reads the key from standard input, so it stays out of your shell history. A
preset also works with an environment variable: `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, …

## Where things are kept

Everything is in `~/.stabia`: `config.json` (keys sealed), sessions, permissions, memory, usage,
`mcp.json`, `hooks.json`, `skills/`, `agents/`, `commands/`, `bots.json`.

## Removing

```sh
cargo uninstall stabia-ui
```

Delete `~/.stabia` to remove your data too.

## Small local models

`STABIA_CONTEXT_WINDOW=8000 stabia` tells Stabia how large the context is, so it compacts in time.
