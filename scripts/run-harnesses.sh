#!/usr/bin/env bash
# Runs tern-server's upstream differential harnesses: the `#[ignore]` tests in
# crates/server/tests that start a scratch upstream server and compare own mode
# with it. Each test runs in its own empty scratch folder, several at a time.
#
# The `measure` tests time both servers in release builds and compare nothing,
# so they stay manual (docs/ci.md), as do tests run with TERN_RECORD.
#
# Needs an installed upstream checkout at UPSTREAM_REF (TERN_UPSTREAM_DIR,
# default: upstream/ here), Node 26.13.1 (TERN_NODE, default: node on PATH),
# git and OpenSSL. TERN_HARNESS_JOBS sets how many run at once (default: 2;
# more make their timing flaky), TERN_HARNESS_ROOT where the scratch folders go (default: a
# new temporary folder), and TERN_HARNESS_SHARD=<k>/<n> runs the k-th of n
# shares of the tests, as CI's runners split them. Arguments filter the tests by
# name, as `own_turns::differential` or just `own_turns`.
#
# usage: scripts/run-harnesses.sh [filter...]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
upstream="$(cd "${TERN_UPSTREAM_DIR:-$root/upstream}" && pwd)"
node="${TERN_NODE:-$(command -v node || true)}"
baseline="$(tr -d '[:space:]' < "$root/UPSTREAM_REF")"
cargo="${CARGO:-cargo}"

if [[ "$(git -C "$upstream" rev-parse HEAD)" != "$baseline" ]]; then
	echo "$upstream is not at UPSTREAM_REF ($baseline)" >&2
	exit 1
fi
if [[ ! -d "$upstream/node_modules" ]]; then
	echo "$upstream has no packages installed (pnpm install --frozen-lockfile there)" >&2
	exit 1
fi
if [[ -z "$node" || "$("$node" --version)" != "v26.13.1" ]]; then
	echo "the harnesses run upstream with Node 26.13.1; set TERN_NODE" >&2
	exit 1
fi
node="$(cd "$(dirname "$node")" && pwd)/$(basename "$node")"

jobs="${TERN_HARNESS_JOBS:-2}"
scratch="${TERN_HARNESS_ROOT:-$(mktemp -d "${TMPDIR:-/tmp}/tern-harness.XXXXXX")}"
mkdir -p "$scratch"
scratch="$(cd "$scratch" && pwd)"

# The test binaries, built once: `<target name>\t<executable>` for each own_* test.
binaries="$scratch/binaries.txt"
"$cargo" test -p tern-server --tests --locked --no-run --message-format=json --manifest-path "$root/Cargo.toml" |
	python3 -c '
import json, sys
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    target = message.get("target") or {}
    if message.get("reason") == "compiler-artifact" and "test" in target.get("kind", []) \
            and target["name"].startswith("own") and message.get("executable"):
        print(target["name"], message["executable"], sep="\t")
' > "$binaries"

# `<target>\t<test>\t<executable>` for each ignored test the filters keep.
tests="$scratch/tests.txt"
: > "$tests"
while IFS=$'\t' read -r name executable; do
	"$executable" --list --ignored | sed -n 's/: test$//p' | while read -r test; do
		[[ "$test" == measure ]] && continue
		if [[ $# -gt 0 ]]; then
			keep=""
			for filter in "$@"; do
				[[ "$name::$test" == "$filter" || "$name" == "$filter" ]] && keep=1
			done
			[[ -z "$keep" ]] && continue
		fi
		printf '%s\t%s\t%s\n' "$name" "$test" "$executable" >> "$tests"
	done
done < "$binaries"
if [[ -n "${TERN_HARNESS_SHARD:-}" ]]; then
	shard="${TERN_HARNESS_SHARD%/*}"
	shards="${TERN_HARNESS_SHARD#*/}"
	sort -o "$tests" "$tests"
	awk -v k="$shard" -v n="$shards" '(NR - 1) % n == k - 1' "$tests" > "$tests.shard"
	mv "$tests.shard" "$tests"
fi
count="$(wc -l < "$tests" | tr -d ' ')"
if [[ "$count" -eq 0 ]]; then
	echo "no harness matches" >&2
	exit 1
fi
echo "running $count harnesses, $jobs at a time, in $scratch"

# Runs the test on line $1 of the list.
run_one() {
	local name test executable
	IFS=$'\t' read -r name test executable < <(sed -n "$1p" "$tests")
	local dir="$scratch/$name-$test"
	local log="$scratch/$name-$test.log"
	local started=$SECONDS
	mkdir -p "$dir"
	# Only what a harness needs reaches it: a runner's own environment (an Android SDK, a
	# proxy, a forge host) would reach upstream and not own mode's bridge, or the other way.
	if env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" LANG=C.UTF-8 USER="${USER:-runner}" \
		TERN_UPSTREAM_DIR="$upstream" TERN_NODE="$node" TERN_HARNESS_DIR="$dir/scratch" \
		T3CODE_PROVIDER_COMMIT_BATCHING=false TERN_KEYCHAIN=off \
		"$executable" --ignored --exact "$test" --nocapture > "$log" 2>&1; then
		echo "ok   $name::$test ($((SECONDS - started)) s)"
	else
		echo "FAIL $name::$test ($((SECONDS - started)) s)"
		return 1
	fi
}
export -f run_one
export scratch tests upstream node

started=$SECONDS
status=0
seq 1 "$count" | xargs -P "$jobs" -I{} bash -c 'run_one {}' > "$scratch/results.txt" || status=$?
sort -k2 "$scratch/results.txt"
echo "$count harnesses in $((SECONDS - started)) s"
if [[ "$status" -ne 0 ]]; then
	grep '^FAIL' "$scratch/results.txt" | while read -r _ id _; do
		echo "::group::$id"
		tail -n 200 "$scratch/${id/::/-}.log"
		echo "::endgroup::"
	done
	exit 1
fi
