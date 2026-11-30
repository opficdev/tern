#!/usr/bin/env bash
# Fails when the app writes a color literal outside its theme module.
# Colors come from the theme (crates/app/themes/tern.json); the few that are
# not theme colors live in crates/app/src/theme.rs. See docs/ui.md.
set -euo pipefail
cd "$(dirname "$0")/.."
pattern='\brgba?\(0x|\bhsla\(|\b(gpui::)?(red|green|blue|yellow|black|white|opaque_grey)\(\)'
if found=$(grep -rnE "$pattern" crates/app/src --include='*.rs' | grep -v '^crates/app/src/theme\.rs:'); then
  echo "Color literals outside crates/app/src/theme.rs; use a theme color instead:" >&2
  echo "$found" >&2
  exit 1
fi
