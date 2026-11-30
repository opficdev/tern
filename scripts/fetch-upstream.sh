#!/usr/bin/env bash
# Checks out the upstream commit named in UPSTREAM_REF into upstream/, which is
# gitignored. With --bump, first moves UPSTREAM_REF to the tip of upstream's main.
#
# upstream is not a submodule on purpose: it carries gitlinks without
# .gitmodules entries, so a recursive submodule clone of this repo fails.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
url="https://github.com/opficdev/t3code.git"
dir="$root/upstream"
ref_file="$root/UPSTREAM_REF"

case "${1:-}" in
	"" | --bump) ;;
	*)
		echo "usage: $0 [--bump]" >&2
		exit 2
		;;
esac

# Without its own .git, `git -C upstream` would act on this repository instead.
if [[ ! -d "$dir/.git" ]]; then
	git init --quiet "$dir"
	git -C "$dir" remote add origin "$url"
fi

if [[ "${1:-}" == "--bump" ]]; then
	git -C "$dir" fetch --quiet --depth 1 origin main
	git -C "$dir" rev-parse FETCH_HEAD > "$ref_file"
fi

ref="$(tr -d '[:space:]' < "$ref_file")"
git -C "$dir" fetch --quiet --depth 1 origin "$ref"
git -C "$dir" checkout --quiet --detach FETCH_HEAD
git -C "$dir" log -1 --format='upstream at %h %s'
