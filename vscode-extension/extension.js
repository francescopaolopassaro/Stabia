// Stabia in VS Code: a chat that drives `stabia serve`, one JSON object a line.
const vscode = require('vscode');
const cp = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');

// Put in the page as it is, so the page loads nothing.
const markdown = fs.readFileSync(path.join(__dirname, 'media', 'markdown.js'), 'utf8');

/** The running agent and what it has said, kept while the view is closed. */
class Agent {
  constructor(folder, onLine) {
    this.folder = folder;
    this.onLine = onLine;
    this.child = undefined;
    this.buffer = '';
  }

  start() {
    const settings = vscode.workspace.getConfiguration('stabia');
    const args = [];
    for (const [flag, key] of [['--provider', 'provider'], ['--model', 'model'], ['--permission-mode', 'permissionMode']]) {
      const value = settings.get(key);
      if (value) args.push(flag, value);
    }
    args.push('serve');
    // No shell: nothing in a setting or a folder name is read as a command.
    const child = cp.spawn(settings.get('path') || 'stabia', args, { cwd: this.folder, windowsHide: true });
    this.child = child;
    this.buffer = '';
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      this.buffer += chunk;
      let end;
      while ((end = this.buffer.indexOf('\n')) >= 0) {
        const line = this.buffer.slice(0, end);
        this.buffer = this.buffer.slice(end + 1);
        try {
          this.onLine(JSON.parse(line));
        } catch {
          // Not a line of the protocol.
        }
      }
    });
    let errors = '';
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (chunk) => (errors = (errors + chunk).slice(-2000)));
    child.on('error', (e) => this.ended(child, `Stabia could not start: ${e.message}. Set "stabia.path".`));
    child.on('exit', (code) => this.ended(child, `Stabia ended (${code}). ${errors.trim()}`));
    child.stdin.on('error', () => {});
  }

  ended(child, why) {
    if (this.child !== child) return;
    this.child = undefined;
    this.onLine({ type: 'ended', message: why });
  }

  send(message) {
    if (!this.child) this.start();
    this.child?.stdin.write(JSON.stringify(message) + '\n');
  }

  dispose() {
    const child = this.child;
    this.child = undefined;
    child?.stdin.end(JSON.stringify({ type: 'quit' }) + '\n');
    if (child) setTimeout(() => child.exitCode === null && child.kill(), 3000).unref?.();
  }
}

class Chat {
  constructor() {
    this.view = undefined;
    this.log = [];
    this.agent = undefined;
  }

  folder() {
    const active = vscode.window.activeTextEditor?.document.uri;
    const found = (active && vscode.workspace.getWorkspaceFolder(active)) || vscode.workspace.workspaceFolders?.[0];
    return found?.uri.fsPath;
  }

  running() {
    if (!this.agent) {
      const folder = this.folder();
      if (!folder) {
        this.show({ type: 'error', message: 'Open a folder first: Stabia works in it.' });
        return undefined;
      }
      this.agent = new Agent(folder, (line) => this.show(line));
    }
    return this.agent;
  }

  show(line) {
    this.log.push(line);
    if (this.log.length > 2000) this.log.shift();
    this.view?.webview.postMessage(line);
  }

  ask(text) {
    const agent = this.running();
    if (!agent) return;
    this.show({ type: 'you', text });
    agent.send({ type: 'prompt', text });
  }

  /** What the page sends back. */
  receive(message) {
    if (message.type === 'prompt' && message.text?.trim()) this.ask(message.text.trim());
    else if (message.type === 'permission' || message.type === 'answer') {
      const { said, ...answer } = message;
      this.log.push({ type: 'settled', id: message.id, said });
      this.agent?.send(answer);
    } else if (message.type === 'interrupt') this.agent?.send({ type: 'interrupt' });
    else if (message.type === 'new') this.reset();
    else if (message.type === 'loaded') this.log.forEach((line) => this.view?.webview.postMessage(line));
  }

  reset() {
    this.agent?.dispose();
    this.agent = undefined;
    this.log = [];
    this.view?.webview.postMessage({ type: 'cleared' });
  }

  resolveWebviewView(view) {
    this.view = view;
    view.webview.options = { enableScripts: true, localResourceRoots: [] };
    view.webview.onDidReceiveMessage((message) => this.receive(message));
    view.onDidDispose(() => (this.view = undefined));
    view.webview.html = page(crypto.randomBytes(16).toString('base64'));
  }
}

/** Everything the agent says is put in the page as text, never as markup. */
function page(nonce) {
  return `<!DOCTYPE html>
<html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}'">
<style nonce="${nonce}">
  body { display: flex; flex-direction: column; height: 100vh; margin: 0; padding: 0 8px; box-sizing: border-box;
         font-family: var(--vscode-font-family); font-size: var(--vscode-font-size); }
  #log { flex: 1; overflow-y: auto; padding: 8px 0; }
  .row { white-space: pre-wrap; word-break: break-word; margin: 0 0 8px; }
  .md { white-space: normal; }
  .md p, .md blockquote { white-space: pre-wrap; }
  .md p, .md ul, .md ol, .md pre, .md table, .md blockquote { margin: 0 0 8px; }
  .md h3, .md h4, .md h5, .md h6 { margin: 10px 0 6px; font-size: 1.05em; }
  .md ul, .md ol { padding-left: 20px; } .md li.deeper { margin-left: 16px; }
  .md code { font-family: var(--vscode-editor-font-family); background: var(--vscode-textCodeBlock-background); border-radius: 3px; padding: 0 3px; }
  .md pre { background: var(--vscode-textCodeBlock-background); padding: 8px; overflow-x: auto; white-space: pre; }
  .md pre code { background: none; padding: 0; }
  .md blockquote { border-left: 3px solid var(--vscode-textBlockQuote-border); padding-left: 8px; }
  .md table { border-collapse: collapse; display: block; overflow-x: auto; }
  .md th, .md td { border: 1px solid var(--vscode-widget-border, gray); padding: 2px 6px; text-align: left; }
  .diff { max-height: 320px; overflow: auto; margin: 6px 0 0; font-family: var(--vscode-editor-font-family); white-space: pre; }
  .diff div { width: max-content; min-width: 100%; }
  .diff .plus { background: var(--vscode-diffEditor-insertedTextBackground, rgba(0,160,0,.2)); }
  .diff .minus { background: var(--vscode-diffEditor-removedTextBackground, rgba(200,0,0,.2)); }
  .you { border-left: 3px solid var(--vscode-focusBorder); padding-left: 8px; }
  .dim { opacity: .65; } .bad { color: var(--vscode-errorForeground); }
  .ask { border: 1px solid var(--vscode-focusBorder); border-radius: 4px; padding: 8px; }
  button { background: var(--vscode-button-background); color: var(--vscode-button-foreground); border: 0; border-radius: 3px;
           padding: 4px 10px; margin: 6px 6px 0 0; cursor: pointer; }
  details pre { max-height: 200px; overflow: auto; white-space: pre-wrap; }
  textarea { resize: vertical; min-height: 56px; width: 100%; box-sizing: border-box; background: var(--vscode-input-background);
             color: var(--vscode-input-foreground); border: 1px solid var(--vscode-input-border, transparent); padding: 6px; }
  #bar { display: flex; justify-content: flex-end; padding-bottom: 8px; }
</style></head><body>
<div id="log"></div>
<textarea id="box" placeholder="Ask Stabia… (Enter sends, Shift+Enter a new line)"></textarea>
<div id="bar"><button id="stop">Stop</button><button id="new">New</button></div>
<script nonce="${nonce}">
  const vscode = acquireVsCodeApi();
  const log = document.getElementById('log');
  const box = document.getElementById('box');
  ${markdown}
  let open = null;   // the block streamed text goes into
  const tools = new Map(), asks = new Map();

  function add(kind, text) {
    const row = document.createElement('div');
    row.className = 'row ' + kind;
    row.textContent = text || '';
    log.appendChild(row);
    log.scrollTop = log.scrollHeight;
    return row;
  }
  function stream(kind, text) {
    if (!open || open.dataset.kind !== kind) { open = add(kind === 'thinking' ? 'dim' : '', ''); open.dataset.kind = kind; }
    open.raw = (open.raw || '') + text;
    if (kind === 'thinking') open.textContent = open.raw;
    else draw(open);
    log.scrollTop = log.scrollHeight;
  }
  // Redrawn at most every 50 ms while it streams.
  const waiting = new Set();
  function draw(row) {
    if (!waiting.size) setTimeout(() => {
      const atEnd = log.scrollHeight - log.scrollTop - log.clientHeight < 40;
      waiting.forEach((r) => { r.classList.add('md'); r.replaceChildren(renderMarkdown(r.raw, document)); });
      waiting.clear();
      if (atEnd) log.scrollTop = log.scrollHeight;
    }, 50);
    waiting.add(row);
  }
  function diff(lines) {
    const box = document.createElement('div');
    box.className = 'diff';
    for (const text of lines) {
      const line = document.createElement('div');
      line.className = text[0] === '+' ? 'plus' : text[0] === '-' ? 'minus' : 'dim';
      line.textContent = text;
      box.appendChild(line);
    }
    return box;
  }
  function button(row, label, act) {
    const b = document.createElement('button');
    b.textContent = label;
    b.onclick = act;
    row.appendChild(b);
  }
  function settle(id, said) {
    const row = asks.get(id);
    if (!row) return;
    row.querySelectorAll('button').forEach((b) => b.remove());
    if (said) row.appendChild(document.createTextNode(said));
    asks.delete(id);
  }

  window.addEventListener('message', ({ data: m }) => {
    if (m.type === 'text' || m.type === 'thinking') return stream(m.type, m.text);
    open = null;
    if (m.type === 'you') add('you', m.text);
    else if (m.type === 'notice') add('dim', m.text);
    else if (m.type === 'tool') {
      const d = document.createElement('details');
      d.className = 'row dim';
      const s = document.createElement('summary');
      const a = m.arguments || {};
      s.textContent = m.name + ' ' + String(a.command || a.path || a.file_path || a.pattern || '').slice(0, 120);
      const pre = document.createElement('pre');
      d.append(s);
      if (m.diff && m.diff.length) d.append(diff(m.diff));
      d.append(pre);
      log.appendChild(d);
      tools.set(m.call, d);
    } else if (m.type === 'tool_result') {
      const d = tools.get(m.call);
      if (d) { d.querySelector('pre').textContent = m.output; if (!m.ok) d.classList.add('bad'); }
    } else if (m.type === 'permission') {
      const command = m.command && m.command !== m.what ? '\\n' + m.command : '';
      const verbs = { FileRead: 'read', FileWrite: 'write', Shell: 'run', Http: 'reach', Mcp: 'call' };
      const row = add('ask', 'Stabia wants to ' + (verbs[m.kind] || 'use') + ': ' + m.what + command);
      if (m.diff && m.diff.length) row.appendChild(diff(m.diff));
      row.appendChild(document.createElement('br'));
      asks.set(m.id, row);
      const decide = (allow) => {
        const said = allow ? 'Allowed.' : 'Refused.';
        vscode.postMessage({ type: 'permission', id: m.id, allow, said });
        settle(m.id, said);
      };
      button(row, 'Allow once', () => decide(true));
      button(row, 'Refuse', () => decide(false));
      log.scrollTop = log.scrollHeight;
    } else if (m.type === 'question') {
      const row = add('ask', m.question + '\\n');
      asks.set(m.id, row);
      const reply = (text) => { vscode.postMessage({ type: 'answer', id: m.id, text }); settle(m.id); };
      (m.options || []).forEach((o) => button(row, o, () => reply(o)));
      setTimeout(() => (log.scrollTop = log.scrollHeight));
      button(row, 'Answer with what I typed', () => { if (box.value.trim()) { reply(box.value.trim()); box.value = ''; } });
    } else if (m.type === 'settled') settle(m.id, m.said);
    else if (m.type === 'error' || m.type === 'ended') add('bad', m.message);
    else if (m.type === 'cleared') { log.textContent = ''; tools.clear(); asks.clear(); }
  });

  box.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      if (box.value.trim()) { vscode.postMessage({ type: 'prompt', text: box.value }); box.value = ''; }
    }
  });
  document.getElementById('stop').onclick = () => vscode.postMessage({ type: 'interrupt' });
  document.getElementById('new').onclick = () => vscode.postMessage({ type: 'new' });
  vscode.postMessage({ type: 'loaded' });
</script></body></html>`;
}

async function askSelection(chat) {
  const editor = vscode.window.activeTextEditor;
  if (!editor || editor.selection.isEmpty) return;
  const question = await vscode.window.showInputBox({ prompt: 'What about the selection?', value: 'Explain this code' });
  if (!question) return;
  const file = vscode.workspace.asRelativePath(editor.document.uri, false);
  const { start, end } = editor.selection;
  await vscode.commands.executeCommand('stabia.chat.focus');
  chat.ask(`${question}\n\n${file}, lines ${start.line + 1}-${end.line + 1}:\n\`\`\`\n${editor.document.getText(editor.selection)}\n\`\`\``);
}

function activate(context) {
  const chat = new Chat();
  context.subscriptions.push(
    vscode.window.registerWebviewViewProvider('stabia.chat', chat),
    vscode.commands.registerCommand('stabia.askSelection', () => askSelection(chat)),
    vscode.commands.registerCommand('stabia.newConversation', () => chat.reset()),
    vscode.commands.registerCommand('stabia.stop', () => chat.agent?.send({ type: 'interrupt' })),
    vscode.commands.registerCommand('stabia.terminal', () => {
      const path = vscode.workspace.getConfiguration('stabia').get('path') || 'stabia';
      vscode.window.createTerminal({ name: 'Stabia', shellPath: path, cwd: chat.folder() }).show();
    }),
    { dispose: () => chat.agent?.dispose() },
  );
}

module.exports = { activate, deactivate() {} };
