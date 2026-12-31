#!/usr/bin/env bash
# `cargo test` with these arguments, for a step that names a test. With a name
# that does not exist cargo runs 0 tests and is green: here that is red.
out="$(mktemp)"
cargo test "$@" 2>&1 | tee "$out"
code=${PIPESTATUS[0]}
ran=$(grep -aoE 'test result: ok\. [0-9]+ passed' "$out" | grep -oE '[0-9]+' | awk '{ n += $1 } END { print n + 0 }')
rm -f "$out"
if [ "$code" -eq 0 ] && [ "$ran" -eq 0 ]; then
  echo "error: no test ran: cargo test $*"
  exit 1
fi
exit "$code"
