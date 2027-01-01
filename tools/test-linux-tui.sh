#!/usr/bin/env bash
# Replay the local failure with the port already free on the last screen.
set -eu
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
status=0
bash tools/linux-tui.sh "$dir/failure.txt" bash -c 'cat >&2; exit 23' <<'LOG' || status=$?
  · previous step
  · the controls of a real factory
artifacts kept in /tmp/example
atelier: "Give it back" is not on the page
--- screen ---
   │ This page follows the file │▎○ The test port                  free
   │ [Disconnect this factory]  │▎  [Take it for yourself]
atelier: later error
LOG
test "$status" = 23
diff -u - "$dir/failure.txt" <<'EXPECTED'
  · the controls of a real factory
atelier: "Give it back" is not on the page
The test port                  free
[Take it for yourself]
EXPECTED

bash tools/linux-tui.sh "$dir/pass.txt" true
test ! -e "$dir/pass.txt"
