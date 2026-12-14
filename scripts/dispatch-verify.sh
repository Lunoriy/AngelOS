#!/usr/bin/env bash
# Ask verify for the new main after the gate run pushed it.
#
# A push made with GITHUB_TOKEN starts no workflow run. workflow_dispatch is the
# one event the token may cause, so verify is asked for by name.
#
# Needs actions: write in the workflow permissions. Prints one line for
# build/gates.txt and one annotation.

set +e

url="https://api.github.com/repos/$GITHUB_REPOSITORY/actions/workflows/verify.yml/dispatches"
code=$(curl -sS -o /tmp/dispatch.json -w '%{http_code}' -X POST -H "Authorization: Bearer $GH_TOKEN" -H "Accept: application/vnd.github+json" "$url" -d '{"ref":"main"}')
body=$(paste -sd' ' - < /tmp/dispatch.json)
echo "verify dispatch http=$code $body"
echo "::error title=verify-dispatch::http=$code main=$(git rev-parse --short HEAD) $(printf '%s' "$body" | cut -c1-200)"
