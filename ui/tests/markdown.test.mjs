import assert from 'node:assert/strict';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';
import { server } from './workflow-test-env.mjs';

const { renderMarkdown } = await server.ssrLoadModule('/src/lib/utils/markdown.ts');

// A synchronous parser loop would also block a normal test timeout.
function render(source) {
  return runInNewContext('renderMarkdown(source)', { renderMarkdown, source }, { timeout: 500 });
}

test('long fences preserve nested examples and close on an equal or longer fence', () => {
  const example = '```ts\nconst x = 1;\n```';
  for (const closing of ['````', '`````  ']) {
    const html = render(['before', '````markdown', example, closing, 'after'].join('\r\n'));
    assert.match(html, /^<p>before<\/p>\n<div class="md-code-block">/);
    assert.ok(html.includes(`data-copy-code="${encodeURIComponent(example)}"`));
    assert.match(html, /<\/div>\n<p>after<\/p>$/);
  }
});

test('the first info word selects highlighting while a fence is still streaming', () => {
  const html = render('``` ts title="foo.ts"\nconst x = 1;');
  assert.match(html, /class="md-code-lang">ts<\/span>/);
  assert.match(html, /class="tok-kw">const<\/span>/);
  assert.doesNotMatch(html, /foo\.ts/);
  for (const lang of ['c#', 'file.ts:42', 'constructor', '__proto__', '<tag>']) {
    const code = render('```' + lang + '\nhello\n```');
    assert.ok(code.includes('data-copy-code="hello"'));
    assert.ok(code.includes(lang === '<tag>' ? '&lt;tag&gt;' : lang));
    assert.doesNotMatch(code, /<tag>/);
  }
});

test('partial headings consume their line and render when text arrives', () => {
  for (let level = 1; level <= 4; level++) {
    const prefix = 'before\n' + '#'.repeat(level) + ' ';
    assert.equal(render(prefix), '<p>before</p>');
    assert.equal(render(prefix + '\t\nafter'), '<p>before</p>\n<p>after</p>');
    assert.equal(render(prefix + 'Title'), `<p>before</p>\n<h${level}>Title</h${level}>`);
  }
  assert.equal(render('a\nb\n#literal'), '<p>a<br />b<br />#literal</p>');
});
