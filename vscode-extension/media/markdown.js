// The markdown models write, as DOM nodes. Text only ever goes in as text: nothing of it is read as HTML.
function renderMarkdown(source, doc) {
  const out = doc.createDocumentFragment();
  const make = (tag, parent, text) => {
    const node = doc.createElement(tag);
    if (text !== undefined) node.textContent = text;
    parent.appendChild(node);
    return node;
  };
  // Code, bold, italic (stars only: underscores belong to names), links to the web.
  const marks = /(`+)([\s\S]*?[^`])\1(?!`)|\*\*(?!\s)([\s\S]+?)\*\*|\*(?![\s*])([^*\n]*[^\s*])\*|\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)/g;
  function inline(text, parent) {
    let at = 0;
    for (const m of text.matchAll(marks)) {
      if (m.index > at) parent.appendChild(doc.createTextNode(text.slice(at, m.index)));
      if (m[1]) make('code', parent, m[2]);
      else if (m[3] !== undefined) inline(m[3], make('strong', parent));
      else if (m[4] !== undefined) inline(m[4], make('em', parent));
      else {
        const link = make('a', parent, m[5]);
        link.href = m[6];
        link.title = m[6];
      }
      at = m.index + m[0].length;
    }
    if (at < text.length) parent.appendChild(doc.createTextNode(text.slice(at)));
  }

  const lines = source.replace(/\r/g, '').split('\n');
  const fence = /^\s*(```+|~~~+)/;
  const heading = /^(#{1,6})\s+(.*)$/;
  const item = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/;
  const quote = /^>\s?(.*)$/;
  const row = /^\s*\|.*\|\s*$/;
  const rule = /^\s*\|?[\s:|-]*-[\s:|-]*\|?\s*$/;
  const cells = (line) => line.trim().replace(/^\||\|$/g, '').split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, '|'));
  const tableAt = (i) => row.test(lines[i]) && rule.test(lines[i + 1] || '');
  const starts = (i) => fence.test(lines[i]) || heading.test(lines[i]) || item.test(lines[i]) || quote.test(lines[i]) || tableAt(i);

  for (let i = 0; i < lines.length; ) {
    const line = lines[i];
    let m;
    if ((m = line.match(fence))) {
      const code = [];
      for (i++; i < lines.length && !lines[i].trim().startsWith(m[1]); i++) code.push(lines[i]);
      i++;
      make('code', make('pre', out), code.join('\n'));
    } else if ((m = line.match(heading))) {
      inline(m[2], make('h' + Math.min(m[1].length + 2, 6), out));
      i++;
    } else if (tableAt(i)) {
      const table = make('table', out);
      const head = make('tr', table);
      cells(line).forEach((c) => inline(c, make('th', head)));
      for (i += 2; i < lines.length && row.test(lines[i]); i++) {
        const tr = make('tr', table);
        cells(lines[i]).forEach((c) => inline(c, make('td', tr)));
      }
    } else if ((m = line.match(item))) {
      const list = make(/\d/.test(m[2]) ? 'ol' : 'ul', out);
      if (/\d/.test(m[2])) list.start = parseInt(m[2], 10);
      let last;
      for (; i < lines.length; i++) {
        const next = lines[i].match(item);
        if (next) {
          last = make('li', list);
          if (next[1].length > m[1].length) last.className = 'deeper';
          inline(next[3], last);
        } else if (/^\s+\S/.test(lines[i]) && !fence.test(lines[i])) {
          inline(' ' + lines[i].trim(), last);
        } else break;
      }
    } else if ((m = line.match(quote))) {
      const block = make('blockquote', out);
      const said = [];
      for (; i < lines.length && (m = lines[i].match(quote)); i++) said.push(m[1]);
      inline(said.join('\n'), block);
    } else if (!line.trim()) {
      i++;
    } else {
      const text = [line];
      for (i++; i < lines.length && lines[i].trim() && !starts(i); i++) text.push(lines[i]);
      inline(text.join('\n'), make('p', out));
    }
  }
  return out;
}

if (typeof module !== 'undefined') module.exports = renderMarkdown;
