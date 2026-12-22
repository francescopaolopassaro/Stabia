# Security

## Reporting a problem

Please do not open a public issue. Use **Security → Report a vulnerability** on the GitHub
repository, with the steps to reproduce it and what an attacker would gain. You will get an answer,
and credit if you want it.

## What Stabia protects

- **Permissions.** Commands, writes outside the working folder and network access are asked about.
  Projects you have not trusted do not contribute their own commands, agents or skills.
- **Auto mode removes every prompt**, also in a folder not trusted: whatever the model decides runs.
  Text in a downloaded project can steer a model; do not use auto there unless the machine is disposable.
- **Keys and conversations** are sealed on disk. On Windows with DPAPI plus a secret of Stabia's
  own; elsewhere with ChaCha20-Poly1305 under a key tied to the machine.
- **PrivacyGuard** masks personal data before it is sent to a cloud model.

A project's own hooks run only after `/hooks review approve`, and again after any change to the file.
`/sandbox auto on` (Linux) lets contained commands run without asking: they can still read the project and, unless
`/sandbox network off`, send it somewhere. After a command changes git's files or Stabia's, they ask until
`/sandbox review`.

## What it does not protect against

- A program built on purpose, running as your user, can repeat what Stabia does to open its files.
- The agent's shell commands run with your rights. Permissions ask; they are not a sandbox.
- Masking is pattern-based and can miss data. Do not treat it as a guarantee.
