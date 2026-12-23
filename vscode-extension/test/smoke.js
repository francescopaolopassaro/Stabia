// Runs the extension against a real `stabia`, with a stand-in for VS Code:
//   node test/smoke.js PATH_TO_STABIA FOLDER
const Module = require('module');
const [, , program = 'stabia', folder = process.cwd()] = process.argv;

const commands = {};
let provider;
const vscode = {
  workspace: {
    getConfiguration: () => ({ get: (key) => (key === 'path' ? program : '') }),
    workspaceFolders: [{ uri: { fsPath: folder } }],
    getWorkspaceFolder: () => undefined,
  },
  window: { registerWebviewViewProvider: (_, p) => ((provider = p), { dispose() {} }), activeTextEditor: undefined },
  commands: { registerCommand: (name, run) => ((commands[name] = run), { dispose() {} }) },
};
const load = Module._load;
Module._load = (request, ...rest) => (request === 'vscode' ? vscode : load(request, ...rest));

const seen = [];
let toPage;
const view = {
  webview: { postMessage: (m) => (seen.push(m), toPage?.(m)), onDidReceiveMessage: (f) => (view.send = f) },
  onDidDispose: () => {},
};
require('../extension.js').activate({ subscriptions: [] });
provider.resolveWebviewView(view);

// The script of the page must at least parse.
const script = view.webview.html.split(/<script nonce="[^"]+">/)[1].split('</script>')[0];
new Function(script);

const done = new Promise((resolve, reject) => {
  setTimeout(() => reject(new Error('no result in 2 minutes: ' + JSON.stringify(seen))), 120000).unref();
  toPage = (m) => ['result', 'ended', 'error'].includes(m.type) && resolve(m);
});
view.send({ type: 'prompt', text: 'Answer with the single word PRONTO. Do not use tools.' });
done.then((m) => {
  provider.agent.dispose();
  console.log(seen.map((s) => s.type).join(' '));
  console.log(m.type, JSON.stringify(m.result ?? m.message));
  process.exit(m.type === 'result' && /PRONTO/i.test(m.result) ? 0 : 1);
});
