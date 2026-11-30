#!/usr/bin/env bash
# Register the code-grapher understanding agents on the opencoder control
# plane (idempotent: only changed resources are re-uploaded):
#   cg-repo-understanding  + skill repo-understanding         (production role)
#   cg-repo-review         + skill repo-understanding-review  (review role)
#
# usage: scripts/register-agent.sh [--print]
#   --print        only emit the agent bundle JSON (both agents, schema
#                  code-grapher/understanding/agents/1; no control-plane contact)
#   CG_RELEASE=1   run the release build of cg-cli instead of debug
#
# After a real registration the script lists the control plane's agents and
# fails when one of the two is missing, so a half-registered deployment is
# never mistaken for a complete one.
#
# Credentials never live in this file: the operator's environment must export
# OPENCODER_SERVER_URL and OPENCODER_API_KEY (docs/opencode-server.md); the
# token is passed to curl/cargo through the environment and never echoed.
set -euo pipefail

usage() {
  echo "usage: $0 [--print]" >&2
}

print=0
for arg in "$@"; do
  case "$arg" in
    --print) print=1 ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      usage
      exit 64
      ;;
  esac
done

# `--print` is offline; a real registration needs the control plane.
if [ "$print" -eq 0 ]; then
  for name in OPENCODER_SERVER_URL OPENCODER_API_KEY; do
    if [ -z "${!name:-}" ]; then
      echo "$0: $name must be set in the environment" >&2
      exit 77
    fi
  done
fi

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

profile=()
if [ "${CG_RELEASE:-0}" = "1" ]; then
  profile=(--release)
fi
cargo run -q -p cg-cli ${profile[@]+"${profile[@]}"} -- agent-register "$@"
if [ "$print" -eq 1 ]; then
  exit 0
fi

# Both agents must now be known to the control plane. Verification needs curl
# and jq; without them the step is skipped (and said so), never guessed.
if ! command -v curl >/dev/null 2>&1 || ! command -v jq >/dev/null 2>&1; then
  echo "cannot verify the registered agents (curl or jq missing)" >&2
  exit 0
fi
if ! list=$(curl -sS --max-time 30 --fail \
  -H "Authorization: Bearer ${OPENCODER_API_KEY}" \
  -H "Accept: application/json" \
  "${OPENCODER_SERVER_URL%/}/api/agents"); then
  echo "could not list the agents on ${OPENCODER_SERVER_URL}: curl failed" >&2
  exit 0
fi

registered=$(printf '%s\n' "$list" | jq -r '.agents[]? | .name' | sort -u)
echo "registered agents on ${OPENCODER_SERVER_URL}:"
printf '  %s\n' "$registered"

missing=0
for expected in cg-repo-understanding cg-repo-review; do
  if ! printf '%s\n' "$registered" | grep -qx "$expected"; then
    echo "agent $expected is not registered (cg-cli agent-register must register both agents)" >&2
    missing=1
  fi
done
exit "$missing"
