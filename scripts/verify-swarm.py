"""Run with python3 scripts/verify-swarm.py after pip install z3-solver==5.5.0.0.

These are proofs of a hand-transcribed control-flow model, not a Rust verifier.
Assumptions: successful deserialization, distinct job names, immutable snapshots,
atomic DB transactions, exact string equality, nonnegative representable usage.
No claims about provider truthfulness, pricing, cancellations, or actual file contents.
See scripts/swarm.test.mjs for the complementary live-daemon fixture tests.
"""
from pathlib import Path
import re
import sqlite3

from z3 import And, Bools, If, Ints, Not, Or, Solver, Sum, sat, unsat


def require(ok, message):
    if not ok:
        raise AssertionError(message)


def prove(label, constraints, claim):
    solver = Solver()
    solver.add(*constraints)
    require(solver.check() == sat, f"{label}: inconsistent premises")
    solver.add(Not(claim))
    result = solver.check()
    if result != unsat:
        raise AssertionError((label, result, solver.model() if result == sat else None))
    print("UNSAT (negated claim)", label)


# team.rs Team::parse and swarm. By symmetry take an arbitrary worker name.
# The name is either in a verifier's checks or absent. A successful insert
# into covered means it was absent from all previous checks. Each of the
# other names is also inserted once, hence sum of verifier lengths = workers.
workers, limit = Ints("workers limit")
lengths = Ints(" ".join(f"len{i}" for i in range(8)))
contains = Bools(" ".join(f"checks{i}" for i in range(8)))
seen = False
premises = [workers >= 2, workers <= 16, workers <= limit, Sum(lengths) == workers]
for length, hit in zip(lengths, contains):
    premises.extend([length >= If(hit, 1, 0), length <= 4, Not(And(seen, hit))])
    seen = Or(seen, hit)
premises.append(seen)  # covered == workers
verifiers = Sum([If(n > 0, 1, 0) for n in lengths])
prove("exactly one verifier assigned per worker, sufficient review slots",
      premises, And(Sum([If(c, 1, 0) for c in contains]) == 1,
                    verifiers <= workers, workers <= 4 * verifiers))
# At most one correction per worker and one recheck per verifier. Automatic
# dispatches only, excludes user wakes, retries inside providers and tool calls.
fixes, rechecks = Ints("fixes rechecks")
prove("at most 48 automatic assignment dispatches before synthesis",
      premises + [fixes <= workers, rechecks <= verifiers],
      workers + verifiers + fixes + rechecks <= 48)

# Team::parse compares role sets, separately for each nonempty stage selection.
# Project equality onto one arbitrary role name. DriverTeam::ask and consult_inner
# resolve its (provider, model) pair, represented by an opaque identity here.
# Index 0 is @driver. The other 16 names are arbitrary. More than 16
# different selected names cannot be valid in either stage.
roles = Ints(" ".join(f"role{i}" for i in range(16)))
pins = Bools(" ".join(f"pin{i}" for i in range(17)))
count, index, chosen, primary, saved, current = Ints("count index chosen primary saved current")
stage = [count >= 1, count <= 16, Or(*pins), index >= 0, index < count]
for i, role in enumerate(roles):
    stage.extend([role >= 0, role <= 16, Or(index != i, chosen == role)])
for i in range(len(pins)):
    stage.append(pins[i] == Or(*[And(j < count, value == i) for j, value in enumerate(roles)]))
driver = chosen == 0
route = If(driver, primary, saved)
accepted = Or(driver, saved == current)
prove("each dispatched role belongs to the pinned set and uses its current target",
      stage + [accepted],
      And(Or(*[And(chosen == i, pin) for i, pin in enumerate(pins)]),
          route == If(driver, primary, current)))

# confirmed() intersects a verifier's checks with successful corrections
# and the server-computed evidence allowlist before accepting its verdict.
ok, requested, corrected, valid, listed = Bools("worker_ok requested corrected valid listed")
work, checkout, patch_ok, joined = Bools("writable_workspace checkout patch_ok joined")
prior, size, name = Ints("prior size name")
eligible = Or(Not(work), And(checkout, patch_ok, joined, prior + size + name + 3 <= 12000))
votes = [And(c, ok, requested, corrected, valid, listed, eligible) for c in contains]
prove("failed or omitted Work corrections cannot be confirmed",
      premises + [Or(*votes), prior >= 0, size >= 0, name >= 1, work],
      And(ok, corrected, checkout, patch_ok, joined, size < 12000))


# Concrete counterexample using the actual migration and actual SQL statements
# from CockpitDb::{begin_assignment,end_assignment}. Fail if SQL extraction drifts.
core = Path(__file__).resolve().parents[1] / "crates/cockpit-core"
source = (core / "src/store/collaboration.rs").read_text()


def sql(prefix):
    return re.search('"' + re.escape(prefix) + '[^"]*"', source).group()[1:-1]


db = sqlite3.connect(":memory:")
db.executescript("CREATE TABLE sessions(id TEXT PRIMARY KEY); INSERT INTO sessions VALUES('s');")
db.executescript((core / "migrations/009_collaboration.sql").read_text())
db.execute("INSERT INTO branches VALUES('s',NULL,2,10)")


def begin(name):
    with db:
        allowed, = db.execute(sql("SELECT coalesce((SELECT tokens"), ("s", "r")).fetchone()
        state = "running" if allowed else "budget"
        change = db.execute(sql("INSERT INTO assignments("), ("s", "r", name, "{}", state, "now", False))
        return bool(allowed and change.rowcount)


require(begin("a") and begin("b"), "both workers must start")
require(not begin("a"), "duplicate dispatch accepted")
for name in ("a", "b"):
    with db:
        db.execute(sql("UPDATE assignments SET status=CASE"), ("s", "r", name, "done", 8, "now"))
total, = db.execute("SELECT sum(used) FROM assignments").fetchone()
require(total == 16 and not begin("review"), "reported usage threshold semantics changed")
print("COUNTEREXAMPLE hard cap: two concurrent workers each report 8, limit 10, total 16.")
print("Actual SQL blocks the next verifier. Assigned coverage does not guarantee completed review.")
