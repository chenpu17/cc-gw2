#!/usr/bin/env bash
# Regenerate or verify the Linux visual baselines in the exact container CI
# uses. Baselines are platform-specific: darwin runs use `*-darwin-*`, this
# script writes `*-linux-*`. Always use --platform=linux/amd64 so arm64 Macs
# produce the same Chromium build and font rendering as the amd64 runners.
#
# Usage:
#   scripts/visual-linux.sh                           # verify (CI parity)
#   scripts/visual-linux.sh --update-snapshots=changed # rewrite only real diffs
#   scripts/visual-linux.sh --update-snapshots=all     # rewrite every baseline
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMAGE=${PLAYWRIGHT_IMAGE:-mcr.microsoft.com/playwright:v1.58.2-noble}
# Override to update a single suite, e.g. SPECS=tests/playwright/visual.data.spec.ts
SPECS=${SPECS:-"tests/playwright/visual.spec.ts tests/playwright/visual.overlays.spec.ts tests/playwright/visual.data.spec.ts"}
WORK=$(mktemp -d)
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

# Copy the working tree without host-specific install/build artifacts, so the
# container always resolves its own Linux node_modules and Rust target.
rsync -a \
  --exclude node_modules \
  --exclude target \
  --exclude .git \
  --exclude src/web/dist \
  --exclude src/cli/dist \
  --exclude test-results \
  --exclude playwright-report \
  "$ROOT"/ "$WORK"/

mkdir -p "${CARGO_HOME:-$HOME/.cargo}/registry"
docker run --rm --ipc=host --platform=linux/amd64 \
  -v "$WORK":/work \
  -v "${CARGO_HOME:-$HOME/.cargo}/registry":/root/.cargo/registry \
  -w /work \
  "$IMAGE" bash -lc "
    set -euo pipefail
    command -v pnpm >/dev/null || npm install -g pnpm@9.0.0
    command -v cargo >/dev/null || {
      curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
      source \"\$HOME/.cargo/env\"
    }
    apt-get update >/dev/null
    apt-get install -y --no-install-recommends build-essential pkg-config sqlite3 >/dev/null
    pnpm install --frozen-lockfile
    cargo build --release -p cc-gw-server
    pnpm --filter @cc-gw/web build
    pnpm --filter @cc-gw/cli build
    pnpm exec playwright test \
      $SPECS \
      $* \
      --reporter=line
  "

# Copy generated Linux snapshots (only) back into the repository.
for dir in "$WORK"/tests/playwright/*-snapshots; do
  mkdir -p "$ROOT/tests/playwright/$(basename "$dir")"
  cp "$dir"/*-linux-*.png "$ROOT/tests/playwright/$(basename "$dir")/" 2>/dev/null || true
done
