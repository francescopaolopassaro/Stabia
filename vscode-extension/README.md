# Stabia for VS Code

A chat in the side bar that drives the [Stabia](https://github.com/francescopaolopassaro/Stabia) you have installed
(`stabia serve`), with its providers, settings and memory.

![Stabia renaming a variable in VS Code: question, permission, diff, the file changing](../docs/images/vscode.gif)

![A change to a file, shown before you allow it](../docs/images/vscode.png)

- Ask in the chat, or select code and choose **Stabia: Ask about the selection**.
- Answers are formatted; a change to a file is shown line by line, before you answer.
- What needs a permission is shown with **Allow once** and **Refuse**. The extension cannot write lasting rules.
- Tool calls open to show their output. **Stop** interrupts, **New** starts a fresh conversation.
- **Stabia: Open in a terminal** gives you the full terminal interface.

## Install

Stabia first (see the main README), then **[Stabia Agent](https://marketplace.visualstudio.com/items?itemName=digitalsolutions-it.stabia-agent)** from the Marketplace:

```
code --install-extension digitalsolutions-it.stabia-agent
```

Or build it from the repository:

```
cd vscode-extension
npx @vscode/vsce package
code --install-extension stabia-agent-0.1.3.vsix
```

If VS Code does not find `stabia`, set `stabia.path` to the full path (`~/.cargo/bin/stabia`). The extension stays
off in folders you have not trusted.
