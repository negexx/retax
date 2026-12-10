#!/usr/bin/env bash
# Fails when the commits from base to head add a spec under docs/specs/ and do not add or change docs/roadmap.md.
#
# Usage: check-roadmap.sh <base-commit> <head-commit>
# Exit status: 0 pass, 1 fail (also when the diff cannot be computed), 2 wrong arguments.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: check-roadmap.sh <base-commit> <head-commit>" >&2
  exit 2
fi

base="$1"
head="$2"

for commit in "$base" "$head"; do
  if ! git rev-parse --verify --quiet "$commit^{commit}" >/dev/null; then
    echo "check-roadmap: '$commit' is not a commit in this checkout" >&2
    exit 1
  fi
done

# The pull request's own changes: from the merge base of the two commits to head.
range="$base...$head"

added_specs=$(git diff --no-renames --name-only --diff-filter=A "$range" -- docs/specs/) ||
  { echo "check-roadmap: cannot compute the diff for $range" >&2; exit 1; }
# Only an added or changed roadmap counts: a deletion leaves no roadmap to update.
roadmap_changes=$(git diff --no-renames --name-only --diff-filter=ACMRT "$range" -- docs/roadmap.md) ||
  { echo "check-roadmap: cannot compute the diff for $range" >&2; exit 1; }

if [ -z "$added_specs" ]; then
  echo "check-roadmap: no spec added under docs/specs/ in $range"
  exit 0
fi

printf 'check-roadmap: specs added under docs/specs/ in %s:\n%s\n' "$range" "$added_specs"

if [ -z "$roadmap_changes" ]; then
  echo "check-roadmap: docs/roadmap.md must be added or changed in the same pull request as a new spec" >&2
  exit 1
fi

echo "check-roadmap: docs/roadmap.md changes with the new spec, OK"
