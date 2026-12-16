#!/bin/sh
# `claude agents --json --all` for the tests: two sessions, one of them busy.
# $1 is a marker file: while it exists, claude "fails" (no list available).
marker="$1"
shift
[ -e "$marker" ] && exit 1
if [ "$1" = agents ]; then
  cat <<'EOF'
[{"sessionId":"aaaa1111-0000-4000-8000-000000000001","name":"w1","cwd":"/tmp/w1","status":"busy","startedAt":1797330158123},
 {"sessionId":"aaaa1111-0000-4000-8000-000000000002","name":"w2","cwd":"/tmp/w2","status":"idle","startedAt":1797330000000},
 {"name":"no id"}]
EOF
  exit 0
fi
exit 1
