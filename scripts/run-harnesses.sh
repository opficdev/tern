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
# more make their timing flaky), TERN_HARNESS_ROOT where the scratch folders go
# (default: a new temporary folder), and TERN_HARNESS_SHARD=<k>/<n> runs the
# k-th of n shares of the tests, as CI's runners split them. Arguments filter
# the tests by name, as `own_turns::differential` or just `own_turns`; a known
# broken test runs only when named.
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
		# Known broken, skipped unless asked for by name; docs/ci.md says why.
		if [[ $# -eq 0 ]]; then
			case "$name::$test" in
			own_commands::differential) continue ;;
			own_workspace::terminals) [[ "$(uname)" == Linux ]] && continue ;;
			esac
		fi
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
# A shard takes the tests the longest first, each to the share with the least
# time so far, by how long each took on CI's runners two at a time (seconds; a
# test not listed counts 30).
if [[ -n "${TERN_HARNESS_SHARD:-}" ]]; then
	python3 - "$TERN_HARNESS_SHARD" "$tests" <<'PY'
import sys

TAKES = {
    "own_agent_threads::differential": 77, "own_thread_reads::differential": 74,
    "own_limit_stop::differential": 72, "own_requests::differential": 63,
    "own_scheduled_tasks::differential": 62,
    # Counted as a whole runner's share, so it runs alone: it steers a turn before the
    # Replay agent's next frame, 250 ms later, which a busy runner misses.
    "own_steering::differential": 140,
    "own_forks::differential": 50, "own_turns::differential": 50,
    "own_restart_note::differential": 49, "own_shell_reads::differential": 49,
    "own_recovery::differential": 37, "own_background_work::differential": 35,
    "own_workspace::terminals": 35, "own_manual_continuation::differential": 33,
    "own_rendered_files::differential": 33, "own_tracked_folders::differential": 31,
    "own_composer_context::differential": 29, "own_source_control::differential": 27,
    "own_imports::differential": 26, "own_legacy_import::differential": 26,
    "own_mcp_sessions::differential": 25, "own_devices::differential": 24,
    "own_agent_tools::differential": 23, "own_fresh::differential": 23,
    "own_projects::differential": 23, "own_threads::differential": 22,
    "own_subagents::differential": 20, "own_vcs::differential": 20,
    "own_git_actions::differential": 19, "own_switch::differential": 19,
    "own_checkpoints::differential": 18, "own_attachments::differential": 17,
    "own_rollback::differential": 16, "own_workspace::automatic_settlement": 10,
    "own_turns::launch_titles": 9, "own_turns::idle_release": 6,
    "own_workspace::worktree_launches": 4,
}
shard, shards = (int(part) for part in sys.argv[1].split("/"))
lines = sorted(open(sys.argv[2]).read().splitlines())
takes = lambda line: TAKES.get("::".join(line.split("\t")[:2]), 30)
loads = [0] * shards
mine = []
for line in sorted(lines, key=takes, reverse=True):
    share = loads.index(min(loads))
    loads[share] += takes(line)
    if share == shard - 1:
        mine.append(line)
open(sys.argv[2], "w").write("".join(f"{line}\n" for line in mine))
PY
fi
count="$(wc -l < "$tests" | tr -d ' ')"
if [[ "$count" -eq 0 ]]; then
	echo "no harness matches" >&2
	exit 1
fi
echo "running $count harnesses, $jobs at a time, in $scratch"

# Runs the test on line $1 of the list, in an empty scratch folder of its own.
attempt() {
	local name="$1" test="$2" executable="$3" dir="$4" log="$5"
	rm -rf "$dir"
	mkdir -p "$dir"
	# Only what a harness needs reaches it: a runner's own environment (an Android SDK, a
	# proxy, a forge host, its time zone's name) would reach upstream and not own mode's
	# bridge, or the other way.
	env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" LANG=C.UTF-8 TZ=Asia/Seoul \
		USER="${USER:-runner}" TERN_UPSTREAM_DIR="$upstream" TERN_NODE="$node" \
		TERN_HARNESS_DIR="$dir/scratch" T3CODE_PROVIDER_COMMIT_BATCHING=false TERN_KEYCHAIN=off \
		"$executable" --ignored --exact "$test" --nocapture > "$log" 2>&1
}

# A test that fails is run once more: one that passes then is reported as flaky, and
# fails nothing, since its failure says more about the runner's timing than about own
# mode (docs/ci.md lists the known ones); one that fails twice fails the run.
run_one() {
	local name test executable
	IFS=$'\t' read -r name test executable < <(sed -n "$1p" "$tests")
	local dir="$scratch/$name-$test"
	local log="$scratch/$name-$test.log"
	local started=$SECONDS
	if attempt "$name" "$test" "$executable" "$dir" "$log"; then
		echo "ok    $name::$test ($((SECONDS - started)) s)"
	elif mv "$log" "$log.first" && attempt "$name" "$test" "$executable" "$dir" "$log"; then
		echo "FLAKY $name::$test ($((SECONDS - started)) s)"
	else
		echo "FAIL  $name::$test ($((SECONDS - started)) s)"
		return 1
	fi
}
export -f attempt run_one
export scratch tests upstream node

started=$SECONDS
status=0
seq 1 "$count" | xargs -P "$jobs" -I{} bash -c 'run_one {}' > "$scratch/results.txt" || status=$?
sort -k2 "$scratch/results.txt"
echo "$count harnesses in $((SECONDS - started)) s"
# What a flaky test's first run said, as a warning on the run.
{ grep '^FLAKY' "$scratch/results.txt" || true; } | while read -r _ id _; do
	echo "::warning title=Flaky harness::$id failed once and passed on its second run"
	echo "::group::$id, first run"
	tail -n 60 "$scratch/${id/::/-}.log.first"
	echo "::endgroup::"
done
if [[ "$status" -ne 0 ]]; then
	grep '^FAIL' "$scratch/results.txt" | while read -r _ id _; do
		echo "::group::$id"
		tail -n 200 "$scratch/${id/::/-}.log"
		echo "::endgroup::"
	done
	exit 1
fi
