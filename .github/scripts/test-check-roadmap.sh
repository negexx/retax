#!/usr/bin/env bash
# Tests check-roadmap.sh on throwaway git repositories. Each case expects one exit status, and
# the script exits 1 when a case gets another. The repositories ignore the machine's git
# configuration: no global or system file is read, and the identity, hooks and signing are set here.
#
# Usage: test-check-roadmap.sh [check script]
#   The check script defaults to check-roadmap.sh beside this file.
set -euo pipefail

unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE

here=$(cd "$(dirname "$0")" && pwd)
script="${1:-$here/check-roadmap.sh}"
if [ ! -f "$script" ]; then
  echo "test-check-roadmap: no such check script: $script" >&2
  exit 1
fi
script="$(cd "$(dirname "$script")" && pwd)/$(basename "$script")"
echo "test-check-roadmap: testing $script"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

: > "$work/gitconfig"
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$work/gitconfig" GIT_PAGER=cat
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
mkdir "$work/no-hooks"

# commit_all <repo> <message>: commits every change and prints the new commit id.
commit_all() {
  git -C "$1" add -A
  git -C "$1" -c core.hooksPath="$work/no-hooks" -c commit.gpgsign=false commit -q -m "$2"
  git -C "$1" rev-parse HEAD
}

# start <repo>: a new repository with one commit that has one file; prints that commit id.
start() {
  git init -q "$1"
  printf 'readme\n' > "$1/README.md"
  commit_all "$1" base
}

# expect <status> <case> <repo> [check arguments...]: runs the check in <repo> and compares its status.
failures=0
expect() {
  local want="$1" name="$2" repo="$3" code=0 out
  shift 3
  out=$(cd "$repo" && bash "$script" "$@" 2>&1) || code=$?
  if [ "$code" -eq "$want" ]; then
    echo "ok    $name: exit $code"
  else
    echo "FAIL  $name: exit $code, want $want"
    printf '%s\n' "$out" | sed 's/^/        /'
    failures=$((failures + 1))
  fi
}

r="$work/spec-and-roadmap"; base=$(start "$r")
mkdir -p "$r/docs/specs"; printf 'spec\n' > "$r/docs/specs/2026-01-01-a.md"
printf 'roadmap\n' > "$r/docs/roadmap.md"; tip=$(commit_all "$r" "spec and roadmap")
expect 0 "spec added with the roadmap changed" "$r" "$base" "$tip"

r="$work/spec-and-roadmap-deleted"; git init -q "$r"
mkdir -p "$r/docs"; printf 'roadmap\n' > "$r/docs/roadmap.md"; base=$(commit_all "$r" "roadmap")
mkdir -p "$r/docs/specs"; printf 'spec\n' > "$r/docs/specs/2026-01-01-a.md"
git -C "$r" rm -q docs/roadmap.md; tip=$(commit_all "$r" "spec added and roadmap deleted")
expect 1 "spec added and roadmap deleted" "$r" "$base" "$tip"

r="$work/spec-alone"; base=$(start "$r")
mkdir -p "$r/docs/specs"; printf 'spec\n' > "$r/docs/specs/2026-01-01-a.md"
tip=$(commit_all "$r" "spec alone")
expect 1 "spec added alone" "$r" "$base" "$tip"

r="$work/spec-in-subfolder"; base=$(start "$r")
mkdir -p "$r/docs/specs/archive"; printf 'spec\n' > "$r/docs/specs/archive/2026-01-01-a.md"
tip=$(commit_all "$r" "spec in a subfolder")
expect 1 "spec in a subfolder added alone" "$r" "$base" "$tip"

r="$work/spec-modified"; git init -q "$r"
mkdir -p "$r/docs/specs"; printf 'spec\n' > "$r/docs/specs/2026-01-01-a.md"
base=$(commit_all "$r" "spec")
printf 'spec, changed\n' > "$r/docs/specs/2026-01-01-a.md"
tip=$(commit_all "$r" "change the spec")
expect 0 "spec only modified" "$r" "$base" "$tip"

r="$work/other-under-docs"; base=$(start "$r")
mkdir -p "$r/docs"; printf 'notes\n' > "$r/docs/notes.md"
tip=$(commit_all "$r" "notes under docs")
expect 0 "other file added under docs" "$r" "$base" "$tip"

# The base removes a spec after the branch point; the head adds only another file. The pull request adds no spec, so
# the check must pass. A two-dot range compares the two tips instead, and sees the spec as added.
r="$work/spec-removed-on-base"; git init -q "$r"
mkdir -p "$r/docs/specs"; printf 'spec\n' > "$r/docs/specs/2026-01-01-a.md"
fork=$(commit_all "$r" "spec")
git -C "$r" rm -q docs/specs/2026-01-01-a.md; base=$(commit_all "$r" "base removes the spec")
git -C "$r" checkout -q -b topic "$fork"
printf 'notes\n' > "$r/docs/notes.md"; tip=$(commit_all "$r" "head adds an unrelated file")
expect 0 "spec removed on base after the branch point, head adds another file" "$r" "$base" "$tip"

r="$work/renamed-into-specs"; git init -q "$r"
mkdir -p "$r/docs/drafts"; printf 'spec\n' > "$r/docs/drafts/a.md"
base=$(commit_all "$r" "draft")
mkdir -p "$r/docs/specs"; git -C "$r" mv docs/drafts/a.md docs/specs/2026-01-01-a.md
tip=$(commit_all "$r" "move the draft into specs")
expect 1 "file renamed into docs/specs" "$r" "$base" "$tip"

r="$work/renamed-inside-specs"; git init -q "$r"
mkdir -p "$r/docs/specs"; printf 'spec\n' > "$r/docs/specs/a.md"
base=$(commit_all "$r" "spec")
git -C "$r" mv docs/specs/a.md docs/specs/2026-01-01-a.md
tip=$(commit_all "$r" "rename the spec")
expect 1 "spec renamed inside docs/specs" "$r" "$base" "$tip"

r="$work/unknown-id"; tip=$(start "$r")
expect 1 "unknown commit id" "$r" 0123456789abcdef0123456789abcdef01234567 "$tip"

r="$work/unrelated"; git init -q "$r"
root=$(git -C "$r" commit-tree "$(git -C "$r" mktree </dev/null)" -m "unrelated root")
printf 'readme\n' > "$r/README.md"
tip=$(commit_all "$r" "second root")
expect 1 "unrelated histories, no merge base" "$r" "$root" "$tip"

r="$work/arguments"; base=$(start "$r")
expect 2 "no arguments" "$r"
expect 2 "one argument" "$r" "$base"
expect 2 "three arguments" "$r" "$base" "$base" "$base"

if [ "$failures" -ne 0 ]; then
  echo "test-check-roadmap: $failures case(s) failed"
  exit 1
fi
echo "test-check-roadmap: all cases passed"
