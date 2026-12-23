// node test/markdown.js
const assert = require('assert');
const render = require('../media/markdown.js');

const node = (tag) => ({
  tag,
  kids: [],
  appendChild(k) { this.kids.push(k); return k; },
  set textContent(t) { this.kids = [{ text: t }]; },
});
const doc = { createDocumentFragment: () => node(''), createElement: node, createTextNode: (text) => ({ text }) };
const show = (n) => (n.text !== undefined ? n.text : n.tag ? `<${n.tag}>${n.kids.map(show).join('')}</${n.tag}>` : n.kids.map(show).join(''));
const is = (source, want) => assert.strictEqual(show(render(source, doc)), want);

is('**Name:** `a*b` and *it*', '<p><strong>Name:</strong> <code>a*b</code> and <em>it</em></p>');
is('__init__ and 2 * 3 * 4', '<p>__init__ and 2 * 3 * 4</p>');
is('## Title\n- one\n- two\n\n3. three', '<h4>Title</h4><ul><li>one</li><li>two</li></ul><ol><li>three</li></ol>');
is('```py\n**x** <b>\n```\nafter', '<pre><code>**x** <b></code></pre><p>after</p>');
is('```\nstill streaming', '<pre><code>still streaming</code></pre>');
is('|a|b|\n|--|--|\n|1|`x\\|y`|', '<table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td><code>x|y</code></td></tr></table>');
is('<img src=x onerror=alert(1)> [bad](javascript:alert(1))', '<p><img src=x onerror=alert(1)> [bad](javascript:alert(1))</p>');
is('[site](https://example.com) > no', '<p><a>site</a> > no</p>');
is('> quoted\n> more', '<blockquote>quoted\nmore</blockquote>');
console.log('markdown: ok');
