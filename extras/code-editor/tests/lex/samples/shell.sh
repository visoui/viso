#!/usr/bin/env bash
# A script.
set -euo pipefail

NAME="world"
count=0
for f in "$@"; do
  if [[ -f "$f" ]]; then
    echo "file: ${f} in $(pwd)" | grep -v --color=never x
    count=$((count + 1))
  fi
done

cat <<EOF
heredoc $NAME
EOF

msg='single
quoted'
ls -la /tmp && exit 0
