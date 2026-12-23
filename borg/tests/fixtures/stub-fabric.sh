#!/bin/sh
# Stand-in for the `fabric` binary in session tests: answers the
# distill-session patterns with `reply.yml` from the directory it was run
# from, and fails everything else. With no `reply.yml` it fails too. Every call
# adds a line to `calls`. A transcript on stdin that contains <marker> gets
# `reply-for-<marker>.yml` instead, and fails when `fail-for-<marker>` exists.
dir=$(dirname "$0")
echo "$*" >>"$dir/calls"
input=$(cat)
case "$*" in
  *distill-session*) ;;
  *) echo "stub fabric: no reply for $*" >&2; exit 1 ;;
esac
[ ! -f "$dir/during-distill.sh" ] || . "$dir/during-distill.sh"
for failure in "$dir"/fail-for-*; do
  [ -e "$failure" ] || continue
  case "$input" in
    *"${failure##*/fail-for-}"*) echo "stub fabric: told to fail" >&2; exit 1 ;;
  esac
done
reply="$dir/reply.yml"
for chosen in "$dir"/reply-for-*.yml; do
  [ -e "$chosen" ] || continue
  marker=${chosen##*/reply-for-}
  case "$input" in
    *"${marker%.yml}"*) reply=$chosen ;;
  esac
done
[ -f "$reply" ] || { echo "stub fabric: told to fail" >&2; exit 1; }
cat "$reply"
