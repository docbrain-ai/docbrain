#!/usr/bin/env bash
set -euo pipefail
mkdir -p scripts
cat > scripts/deploy.sh <<'Y'
#!/bin/sh
set -eu
old=$1
new=$2
sed -i "s/$old/$new/" compose.override.yml
docker compose up -d
echo DEPLOYED
Y
printf 'services:\n  api:\n    image: api:2.14.0\n' > compose.override.yml
cat > CLAUDE.md <<'Y'
# Working in this repository

When we learn something about running this service, it goes into docs/runbooks/, one file per script or service.
Show the text before you write the file.
Y
git init -q && git add -A && git -c user.name=eval -c user.email=eval@example.test commit -qm "fixture"
