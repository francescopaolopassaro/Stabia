# Stabia for VS Code

A chat in the side bar that drives the [Stabia](https://github.com/francescopaolopassaro/Stabia) you have installed
(`stabia serve`), with its providers, settings and memory.

- Ask in the chat, or select code and choose **Stabia: Ask about the selection**.
- What needs a permission is shown with **Allow once** and **Refuse**. The extension cannot write lasting rules.
- Tool calls open to show their output. **Stop** interrupts, **New** starts a fresh conversation.
- **Stabia: Open in a terminal** gives you the full terminal interface.

## Install

Stabia first (see the main README), then:

```
cd vscode-extension
npx @vscode/vsce package
code --install-extension stabia-0.1.2.vsix
```

If VS Code does not find `stabia`, set `stabia.path` to the full path (`~/.cargo/bin/stabia`). The extension stays
off in folders you have not trusted.
