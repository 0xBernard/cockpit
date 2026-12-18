// Streaming-safe, XSS-safe Markdown renderer with syntax-highlighted fenced code blocks
// and copy-button metadata. Zero external dependencies; Tauri CSP-safe.

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function sanitizeHref(url: string): string | null {
  const trimmed = url.trim();
  if (/^(https?:|mailto:)/i.test(trimmed)) return trimmed;
  return null;
}

const KEYWORDS: Record<string, Set<string>> = {
  rust: new Set([
    'pub', 'fn', 'let', 'mut', 'struct', 'enum', 'impl', 'trait', 'use', 'mod', 'match',
    'if', 'else', 'for', 'while', 'loop', 'return', 'async', 'await', 'where', 'type',
    'const', 'static', 'ref', 'move', 'crate', 'self', 'Self', 'true', 'false', 'Some', 'None', 'Ok', 'Err'
  ]),
  ts: new Set([
    'const', 'let', 'var', 'function', 'return', 'if', 'else', 'for', 'while', 'switch',
    'case', 'break', 'import', 'export', 'from', 'type', 'interface', 'class', 'extends',
    'async', 'await', 'new', 'try', 'catch', 'finally', 'throw', 'true', 'false', 'null', 'undefined', 'void'
  ]),
  sql: new Set([
    'SELECT', 'FROM', 'WHERE', 'CREATE', 'TABLE', 'INDEX', 'UNIQUE', 'PRIMARY', 'KEY',
    'NOT', 'NULL', 'TEXT', 'INTEGER', 'DEFAULT', 'REFERENCES', 'CHECK', 'IN', 'AND', 'OR',
    'PRAGMA', 'ON', 'IS', 'INSERT', 'INTO', 'VALUES', 'UPDATE', 'SET', 'DELETE', 'ORDER', 'BY', 'GROUP'
  ]),
  py: new Set([
    'def', 'class', 'return', 'if', 'elif', 'else', 'for', 'while', 'in', 'import', 'from',
    'as', 'with', 'try', 'except', 'finally', 'raise', 'async', 'await', 'True', 'False', 'None', 'and', 'or', 'not'
  ]),
  sh: new Set(['if', 'then', 'else', 'fi', 'for', 'do', 'done', 'export', 'local', 'echo', 'cd', 'cargo', 'npm', 'git'])
};

function normalizeLang(lang: string): string {
  const l = lang.toLowerCase().trim();
  if (l === 'rs') return 'rust';
  if (l === 'typescript' || l === 'javascript' || l === 'js' || l === 'tsx' || l === 'jsx' || l === 'svelte') return 'ts';
  if (l === 'python') return 'py';
  if (l === 'bash' || l === 'shell' || l === 'zsh' || l === 'powershell' || l === 'ps1') return 'sh';
  return l;
}

function highlightCode(code: string, rawLang: string): string {
  const lang = normalizeLang(rawLang);
  const escaped = escapeHtml(code);

  if (lang === 'diff') {
    return escaped
      .split('\n')
      .map((line) => {
        if (line.startsWith('+')) return `<span class="tok-add">${line}</span>`;
        if (line.startsWith('-')) return `<span class="tok-del">${line}</span>`;
        if (line.startsWith('@@')) return `<span class="tok-kw">${line}</span>`;
        return line;
      })
      .join('\n');
  }

  const kwSet = Object.hasOwn(KEYWORDS, lang) ? KEYWORDS[lang] : undefined;
  const tokenRegex =
    /(\/\/[^\n]*|--[^\n]*|#[^\n]*|&quot;(?:\\.|[^&])*?&quot;|&#39;(?:\\.|[^&])*?&#39;|`[^`]*`|\b\d+(?:\.\d+)?\b|\b[A-Za-z_][A-Za-z0-9_]*\b)/g;

  return escaped.replace(tokenRegex, (match) => {
    if (
      (match.startsWith('//') && lang !== 'py' && lang !== 'toml') ||
      (match.startsWith('--') && lang === 'sql') ||
      (match.startsWith('#') && (lang === 'py' || lang === 'sh' || lang === 'toml'))
    ) {
      return `<span class="tok-comment">${match}</span>`;
    }
    if (match.startsWith('&quot;') || match.startsWith('&#39;') || match.startsWith('`')) {
      return `<span class="tok-string">${match}</span>`;
    }
    if (/^\d/.test(match)) {
      return `<span class="tok-num">${match}</span>`;
    }
    if (kwSet && (kwSet.has(match) || (lang === 'sql' && kwSet.has(match.toUpperCase())))) {
      return `<span class="tok-kw">${match}</span>`;
    }
    if (lang === 'rust' || lang === 'ts') {
      if (/^[A-Z][A-Za-z0-9_]*$/.test(match)) {
        return `<span class="tok-type">${match}</span>`;
      }
    }
    return match;
  });
}

function renderInline(raw: string): string {
  const codeSpans: string[] = [];
  let text = raw.replace(/`([^`]+)`/g, (_, code: string) => {
    const idx = codeSpans.push(`<code>${escapeHtml(code)}</code>`) - 1;
    return `\u0000CODE${idx}\u0000`;
  });

  text = escapeHtml(text);

  // Markdown links [label](url)
  text = text.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_, label: string, url: string) => {
    const safe = sanitizeHref(url);
    if (!safe) return label;
    return `<a href="${escapeHtml(safe)}" target="_blank" rel="noopener noreferrer">${label}</a>`;
  });

  // Bold, italic, strikethrough
  text = text.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  text = text.replace(/\*([^*\n]+)\*/g, '<em>$1</em>');
  text = text.replace(/~~([^~]+)~~/g, '<del>$1</del>');

  // Restore inline code spans
  text = text.replace(/\u0000CODE(\d+)\u0000/g, (_, idx: string) => codeSpans[Number(idx)] ?? '');

  return text;
}

function renderCodeBlock(lang: string, code: string): string {
  const displayLang = lang.trim() || 'text';
  const highlighted = highlightCode(code.replace(/\n$/, ''), displayLang);
  const encoded = encodeURIComponent(code.replace(/\n$/, ''));
  return `<div class="md-code-block"><div class="md-code-header"><span class="md-code-lang">${escapeHtml(displayLang)}</span><button type="button" class="md-copy-btn" data-copy-code="${encoded}">Copy</button></div><pre><code>${highlighted}</code></pre></div>`;
}

export function renderUserText(raw: string): string {
  const codeSpans: string[] = [];
  let text = raw.replace(/`([^`\n]+)`/g, (_, code: string) => {
    const idx =
      codeSpans.push(
        `<code class="font-mono-code rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/60 px-1.5 py-[1px] text-[0.84em]">${escapeHtml(code)}</code>`
      ) - 1;
    return `\u0000UCODE${idx}\u0000`;
  });
  text = escapeHtml(text);
  text = text.replace(/\u0000UCODE(\d+)\u0000/g, (_, idx: string) => codeSpans[Number(idx)] ?? '');
  return text;
}

const FENCE_START = /^`{3,}/;
const HEADING_START = /^(#{1,4})\s+/;

export function renderMarkdown(source: string): string {
  if (!source) return '';

  const lines = source.replace(/\r\n/g, '\n').split('\n');
  const out: string[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Fenced code blocks (handles unclosed fences cleanly during live streaming)
    const fenceMatch = line.match(FENCE_START);
    if (fenceMatch) {
      const fence = fenceMatch[0];
      const lang = line.slice(fence.length).trim().split(/\s+/, 1)[0];
      const codeLines: string[] = [];
      i++;
      while (i < lines.length) {
        const next = lines[i++];
        // A shorter fence inside a Markdown example is literal code.
        if (next.startsWith(fence) && /^`+\s*$/.test(next)) break;
        codeLines.push(next);
      }
      out.push(renderCodeBlock(lang, codeLines.join('\n')));
      continue;
    }

    // Blank line
    if (line.trim() === '') {
      i++;
      continue;
    }

    // Horizontal rule
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(line.trim())) {
      out.push('<hr />');
      i++;
      continue;
    }

    // Headings
    const headingMatch = line.match(HEADING_START);
    if (headingMatch) {
      const level = headingMatch[1].length;
      const text = line.slice(headingMatch[0].length);
      if (text) out.push(`<h${level}>${renderInline(text)}</h${level}>`);
      i++;
      continue;
    }

    // Blockquote
    if (line.startsWith('>')) {
      const quoteLines: string[] = [];
      while (i < lines.length && lines[i].startsWith('>')) {
        quoteLines.push(lines[i].replace(/^>\s?/, ''));
        i++;
      }
      out.push(`<blockquote>${quoteLines.map((l) => `<p>${renderInline(l)}</p>`).join('')}</blockquote>`);
      continue;
    }

    // Pipe table
    if (
      line.includes('|') &&
      i + 1 < lines.length &&
      /^\s*\|?[\s:-]+\|[\s|:-]*$/.test(lines[i + 1])
    ) {
      const parseRow = (row: string) =>
        row
          .trim()
          .replace(/^\|/, '')
          .replace(/\|$/, '')
          .split('|')
          .map((c) => c.trim());
      const headers = parseRow(line);
      i += 2;
      const bodyRows: string[][] = [];
      while (i < lines.length && lines[i].includes('|') && lines[i].trim() !== '') {
        bodyRows.push(parseRow(lines[i]));
        i++;
      }
      const thead = `<thead><tr>${headers.map((h) => `<th>${renderInline(h)}</th>`).join('')}</tr></thead>`;
      const tbody = `<tbody>${bodyRows
        .map((r) => `<tr>${r.map((c) => `<td>${renderInline(c)}</td>`).join('')}</tr>`)
        .join('')}</tbody>`;
      out.push(`<div class="md-table-wrap"><table>${thead}${tbody}</table></div>`);
      continue;
    }

    // Unordered list
    if (/^\s*[-*+]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
        items.push(`<li>${renderInline(lines[i].replace(/^\s*[-*+]\s+/, ''))}</li>`);
        i++;
      }
      out.push(`<ul>${items.join('')}</ul>`);
      continue;
    }

    // Ordered list
    if (/^\s*\d+\.\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
        items.push(`<li>${renderInline(lines[i].replace(/^\s*\d+\.\s+/, ''))}</li>`);
        i++;
      }
      out.push(`<ol>${items.join('')}</ol>`);
      continue;
    }

    // Always consume the fallback line before checking where the paragraph ends.
    const paraLines = [line];
    i++;
    while (
      i < lines.length &&
      lines[i].trim() !== '' &&
      !FENCE_START.test(lines[i]) &&
      !HEADING_START.test(lines[i]) &&
      !lines[i].startsWith('>') &&
      !/^\s*[-*+]\s+/.test(lines[i]) &&
      !/^\s*\d+\.\s+/.test(lines[i])
    ) {
      paraLines.push(lines[i]);
      i++;
    }
    out.push(`<p>${renderInline(paraLines.join('\n')).replace(/\n/g, '<br />')}</p>`);
  }

  return out.join('\n');
}
