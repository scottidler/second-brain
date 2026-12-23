#!/bin/sh
# Stand-in for the `fabric` binary in session tests: answers the
# distill-session patterns with `reply.yml` from the directory it was run
# from, and fails everything else. With no `reply.yml` it fails too. Every call
# adds a line to `calls`.
dir=$(dirname "$0")
echo "$*" >>"$dir/calls"
cat >/dev/null
case "$*" in
  *distill-session*) ;;
  *) echo "stub fabric: no reply for $*" >&2; exit 1 ;;
esac
[ ! -f "$dir/during-distill.sh" ] || . "$dir/during-distill.sh"
[ -f "$dir/reply.yml" ] || { echo "stub fabric: told to fail" >&2; exit 1; }
cat "$dir/reply.yml"
