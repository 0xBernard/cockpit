import { test } from 'node:test';
import assert from 'node:assert/strict';
import { server } from './workflow-test-env.mjs';

const { render } = await server.ssrLoadModule('svelte/server');
const { default: CodeIndexReport } = await server.ssrLoadModule('/src/lib/components/CodeIndexReport.svelte');

function panel(fields = {}) {
  const report = {
    enabled: true,
    persistent: false,
    auto_context: true,
    stats: null,
    usage: [],
    ...fields
  };
  return render(CodeIndexReport, { props: { report } }).body;
}

test('workspace code index distinguishes disabled, cold and partial scans', () => {
  const disabled = panel({ enabled: false });
  assert.match(disabled, /Off/);
  assert.doesNotMatch(disabled, /No current scan|Auto context/);
  assert.match(panel(), /No current scan/);
  const partial = panel({
    auto_context: false,
    stats: { files: 8, definitions: 31, references: 100, reused: 7, parsed: 1, elapsed_ms: 42, partial: true }
  });
  for (const label of ['8 files', '31 symbols', 'partial', 'In memory', 'Auto context off', '42ms', 'Reused 7 files', 'parsed 1']) {
    assert.ok(partial.includes(label), label);
  }
});

test('size estimates are separate from actual input averaged across reported turns only', () => {
  const row = {
    provider: 'sample',
    model: 'small',
    status: 'selected',
    turns: 3,
    reported_turns: 2,
    reported_input_tokens: 1600,
    context_tokens_estimate: 120,
    full_file_tokens_estimate: 9500,
    index_calls: 1,
    other_read_calls: 4,
    selection_ms: 12
  };
  const html = panel({ persistent: true, usage: [row] });
  for (const label of ['Local SQLite cache', 'sample', 'small', 'Context added', '3 turns', '1 index call', '4 reads or searches', '~120 tokens', '~9.5k', '800 tokens', '2 reported turns']) {
    assert.ok(html.includes(label), label);
  }
  const missing = panel({ usage: [{ ...row, status: 'off', reported_turns: 0, reported_input_tokens: null, context_tokens_estimate: 0 }] });
  assert.match(missing, /Auto context off/);
  assert.doesNotMatch(missing, /Mean input|tokens in hints|NaN|Infinity/);
});
