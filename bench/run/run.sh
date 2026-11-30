#!/usr/bin/env bash
# Script-mode benchmark (see docs/RUN.md): the same multi-step tasks as separate tool calls vs one
# `cortex run`, on the public repositories of bench/public/ (commits pinned in <name>.json).
#
# Usage: bench/run/run.sh
# Environment:
#   CORTEX        cortex binary to use (default: `cortex` on PATH)
#   CORTEX_HOME   where the benchmark atlases go (default: bench/run/.cortex-home, so your own
#                 ~/.cortex is never touched)
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PUBLIC="$HERE/../public"
REPOS="$HERE/.repos"
CORTEX="${CORTEX:-cortex}"
export CORTEX_HOME="${CORTEX_HOME:-$HERE/.cortex-home}"
mkdir -p "$REPOS" "$CORTEX_HOME"

json_field() { # json_field <file> <field> : first "field": "value" of a flat JSON field
  sed -n "s/^[[:space:]]*\"$2\"[[:space:]]*:[[:space:]]*\"\([^\"]*\)\".*/\1/p" "$1" | head -n 1
}

fetch() { # fetch <dir> <url> <commit>
  local dir="$1" url="$2" commit="$3"
  if [ -d "$dir/.git" ] && [ "$(git -C "$dir" rev-parse HEAD 2>/dev/null)" = "$commit" ]; then
    return
  fi
  rm -rf "$dir"
  git init -q "$dir"
  git -C "$dir" remote add origin "$url"
  git -C "$dir" -c advice.detachedHead=false fetch -q --depth 1 origin "$commit"
  git -C "$dir" -c advice.detachedHead=false checkout -q FETCH_HEAD
  [ "$(git -C "$dir" rev-parse HEAD)" = "$commit" ] || { echo "commit mismatch for $url" >&2; exit 1; }
}

"$CORTEX" --version
for name in hono flask ripgrep; do
  file="$PUBLIC/$name.json"
  url="$(json_field "$file" repo)"
  commit="$(json_field "$file" commit)"
  project="$(json_field "$file" project)"
  echo "=== $name — $url @ ${commit:0:12}"
  fetch "$REPOS/$name" "$url" "$commit"
  "$CORTEX" index "$REPOS/$name" --name "$project"
done
"$CORTEX" bench-run --tasks "$HERE/tasks.json" --out "$HERE/../results-run"
