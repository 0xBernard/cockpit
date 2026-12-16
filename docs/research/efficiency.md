# Context and correctness audit

## Measured changes from v0.1.10

Two local daemon builds served the same synthetic OpenAI-compatible fixture. It exercises automatic routing, one ordinary consultation, pinned foreground and background runs, corrections and rechecks. Each swarm has eight workers, two verifiers and deliberately long briefs. The test fixes the job counts so the comparison excludes any savings from the planner choosing fewer workers.

| Metric | Before | After |
| --- | ---: | ---: |
| HTTP requests | 48 | 48 |
| Input message text, o200k_base tokens | 66,658 | 16,798 |
| Source lines including inline tests | 61,582 | 61,194 |
| Source bytes | 2,299,907 | 2,275,567 |

Counts cover the 118 tracked files under the Rust, Tauri and UI source directories. The token count sums string message contents separately. It excludes framing, schemas, model outputs, cache discounts and provider-specific tokenization. The fixture uses local canned responses. It cannot demonstrate live model quality or billing. A 100× overall reduction and a 50% source reduction were not achieved.

To reproduce, build each checkout with `cargo build --locked -p cockpitd`. Run this revision's test against each executable. Use a different output path for each run. The optional fixture output contains only simulated requests and should stay outside the repository.

```sh
COCKPIT_TEST_DAEMON=/path/to/cockpitd COCKPIT_SWARM_BENCH=/tmp/messages.json node --test scripts/swarm.test.mjs
npm install --prefix /tmp/cockpit-count js-tiktoken@1.0.21
node <<'JS'
const enc = require('/tmp/cockpit-count/node_modules/js-tiktoken').getEncoding('o200k_base');
const messages = require('/tmp/messages.json');
const count = text => typeof text === 'string' ? enc.encode(text, [], []).length : 0;
console.log(messages.length, messages.flat().reduce((n,m) => n + count(m.content), 0));
JS
```

## What the checks establish

Run `sh scripts/verify-board.sh` for production Rust and SQLite checks. Run `python3 scripts/verify-swarm.py` with `z3-solver==5.5.0.0` for the symbolic model and actual SQL counterexample. The model checks satisfiable premises before trying to satisfy each negated claim. Changes to production control flow require reviewing the translation.

| Property | Evidence and scope |
| --- | --- |
| Dependency edits preserve acyclicity | Compared all 34,752 single-row edits of the 543 labeled four-task DAGs against independent sink elimination. For any starting DAG, a new cycle must use a changed outgoing edge. Traversal from the proposed successors detects exactly a path back to the changed task. The visited set terminates traversal. |
| Dispatch requires the current task revision, role, artifact and approved prerequisites | 42 concrete SQLite combinations. A stale model previously passed the name check and claimed a task before the consultation rejected it. The transaction now compares all role fields. Approval selects the version on a dependency edge. A manually pinned attachment can deliberately use a historical version. |
| Late completions cannot replace a recovered draft | Recovery increments the revision. Completion requires both a running task and equality with the old revision. Assumes one daemon, valid rows and no counter overflow. Restart and cross-session regression traces exercise the store. |
| Every valid planned worker has one verifier | Z3 checks disjoint checks and coverage. Assignment does not imply completion or a distinct provider. With at most 16 workers and 8 verifiers, one correction and one recheck each imply at most 48 automatic assignment calls. Driver planning, synthesis, manual wakes and internal provider calls are outside that bound. |
| Selected roles determine dispatch targets | Z3 models exact selected sets and the snapshot check. The HTTP fixture checks actual model IDs on routed workers, corrections and rechecks. |
| Work corrections need available diff evidence | Previously a positive verdict could confirm a patch omitted for size. A 13 KB regression fixture now fails closed. The model assumes a successful snapshot and a 12,000-byte combined evidence budget. A supplied diff does not establish that a provider read or understood it. |
| A reported-token threshold is a hard cap | **False.** Production SQL admits two calls while recorded usage is zero. Both report 8 against a threshold of 10. The next call is blocked at 16. |
| Tool repeat references resolve within one replay | The index starts empty. Only original successful results of at least 512 bytes are indexed. Each lookup checks full equality after hashing. The two direct HTTP adapters only append to that turn's replay array, so earlier indices remain valid. Each reference is shorter than 512 bytes and cannot itself be an indexed original. This argument assumes the provider receives the full replay. |
| A workflow input appears once per attempt | The resolver and deduplication use the same trimmed, slash-normalized key. The first occurrence adds the key and emits the input. Subsequent occurrences are skipped. A regression case repeats run.json 128 times. Distinct paths with equal contents remain distinct. |

These checks cover selected invariants. They do not verify the entire Rust or Svelte implementation, all interleavings, provider-side context truncation, external side effects, or native Windows runtime behavior.
