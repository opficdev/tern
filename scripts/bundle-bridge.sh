#!/usr/bin/env bash
# Packs the provider bridge (bridge/) into <out>, with upstream's packer at
# UPSTREAM_REF: bin.mjs and its chunks, the packages upstream keeps outside its
# bundle in node_modules, and upstream's MIT license notice. tern-server runs
# `node <out>/bin.mjs` (docs/server-orchestration.md, "Provider bridge").
#
# The upstream checkout must be at UPSTREAM_REF with its packages installed;
# it is only read. TERN_UPSTREAM_DIR names it (default: upstream/ here), and
# TERN_NODE the Node 26.13.1 to build with (default: node on PATH).
#
# usage: scripts/bundle-bridge.sh <out>
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: scripts/bundle-bridge.sh <out>}"
upstream="$(cd "${TERN_UPSTREAM_DIR:-$root/upstream}" && pwd)"
node="${TERN_NODE:-$(command -v node || true)}"
baseline="$(tr -d '[:space:]' < "$root/UPSTREAM_REF")"

if [[ "$(git -C "$upstream" rev-parse HEAD)" != "$baseline" ]]; then
	echo "$upstream is not at UPSTREAM_REF ($baseline)" >&2
	exit 1
fi
if [[ ! -x "$upstream/node_modules/.bin/vp" ]]; then
	echo "$upstream has no packages installed (pnpm install --frozen-lockfile there)" >&2
	exit 1
fi
if [[ -z "$node" || "$("$node" --version)" != "v26.13.1" ]]; then
	echo "the bridge builds with Node 26.13.1; set TERN_NODE" >&2
	exit 1
fi

rm -rf "$out"
mkdir -p "$(dirname "$out")"
out="$(cd "$(dirname "$out")" && pwd)/$(basename "$out")"
# upstream's vp reads its config from the folder it runs in, so it runs in a
# stage folder beside the output rather than in either checkout.
stage="$(mktemp -d "$(dirname "$out")/.bridge-stage.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
cp "$root/bridge/pack.config.ts" "$stage/vite.config.ts"
echo '{"name":"tern-bridge-stage","private":true,"type":"module"}' > "$stage/package.json"

(
	cd "$stage"
	PATH="$(dirname "$node"):$PATH" \
		TERN_UPSTREAM_DIR="$upstream" \
		TERN_BRIDGE_SOURCE="$root/bridge/src" \
		TERN_BRIDGE_OUT="$out" \
		TERN_BRIDGE_BASELINE="$baseline" \
		"$upstream/node_modules/.bin/vp" pack --logLevel warn
)
"$node" "$root/bridge/scripts/stage-externals.mjs" "$upstream" "$out"
"$node" "$root/bridge/scripts/check-pack.mjs" "$out"
cp "$upstream/LICENSE" "$out/LICENSE"
cat > "$out/NOTICE" <<NOTICE
This folder holds tern's provider bridge, packed with code from
https://github.com/pingdotgg/t3code at $baseline, which is under the MIT
license in LICENSE, and the packages in node_modules, each under its own
license. tern is not affiliated with that project.
NOTICE
