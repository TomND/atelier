#!/usr/bin/env bash
# Keep the local test's output live and its exit status independent of diagnostics.
report=$1
shift
log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT
"$@" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
if (( status != 0 )); then
    awk -v status="$status" '
        /^  · / { step = $0 }
        !error && /^(atelier: |thread .* panicked|xvfb-run: error:)/ { error = $0 }
        /(○|■) The test port / {
            sub(/^.*(○|■) /, "")
            port = $0
            action = ""
        }
        port && match($0, /\[(Give it back|Take it for yourself)\]/) {
            action = substr($0, RSTART, RLENGTH)
        }
        END {
            print step ? step : "No local step printed"
            print error ? substr(error, 1, 1000) : "Local TUI exited with status " status
            if (port) {
                print port
                print action ? action : "No port action visible"
            }
        }
    ' "$log" > "$report"
fi
exit "$status"
