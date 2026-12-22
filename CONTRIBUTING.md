# Contributing to Stabia

Thanks for looking. Bug reports, ideas, documentation fixes and code are all welcome.

## Before you start

- **A bug**: open an issue with what you did, what you expected, what happened, your system and
  `stabia --version`. A transcript saved with `/export` helps: read it first and remove what is private.
- **A feature**: open an issue before writing a large change, so we agree on the shape.
- **A security problem**: do not open an issue, see [SECURITY.md](SECURITY.md).

## Build and test

You need a stable Rust toolchain.

```sh
git clone https://github.com/francescopaolopassaro/Stabia.git
cd Stabia/rust
cargo test
cargo run -p stabia-ui
```

The tests need no API key and no network: the models in them are scripted.

## Where things are

| Path | What it holds |
|---|---|
| `rust/stabia-core` | providers, Free Router, agent loop, permissions, privacy, compression |
| `rust/stabia-ui` | the terminal interface and the `stabia` binary |
| `catalog/` | the free-provider catalog, updated independently of the program |
| `MIGRATION.md` | what has been ported from Kodinn CLI and what has not |

## Style

- Keep files short and focused; prefer a plain function to a new abstraction.
- A comment says why, not what.
- A change in behaviour comes with a test that fails without it.
- Anything that runs a command, writes a file or reaches the network goes through the permission
  policy. Do not add a path around it.
- Never log, print or commit keys or personal data. Test data must be invented.

## Pull requests

One subject each. Say what changes, why, and how you checked it. Update the documentation the
change makes stale. By contributing you agree your work is released under the [MIT license](LICENSE).
