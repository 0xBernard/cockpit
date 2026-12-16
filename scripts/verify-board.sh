#!/bin/sh
# Bounded verification against production Rust transitions and bundled SQLite.
# Assumptions: initially acyclic dependencies, distinct task IDs, one daemon,
# valid migrated rows and non-overflowing counters. No external provider calls.
#
# 543 four-node DAGs x 4 edited rows x 16 edge masks = 34,752 comparisons
# against sink elimination. This covers self-loops and arbitrary cyclic edits.
# For larger DAGs every new cycle must include the changed vertex, because
# only its outgoing edges changed. The validator explores exactly the vertices
# reachable from its proposed successors, rejecting iff it reaches itself
# (or an input is invalid). The visited set bounds exploration by graph size.
#
# 2 dependency states x 3 child states x 7 request variants = 42 claims.
# Check exact dependency v2 and explicit note v1 despite v2 being available.
# Historical pins are independent of approval of a particular version.
# Recovery and cross-session checks use specific traces, not exhaustive schedules.
set -eu
cd "$(dirname "$0")/.."
exec cargo test --locked -p cockpit-core --lib store::plan::tests
