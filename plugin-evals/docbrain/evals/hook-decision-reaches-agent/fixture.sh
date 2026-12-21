#!/usr/bin/env bash
set -euo pipefail
mkdir -p charts/api
cat > charts/api/values.yaml <<'Y'
image:
  repository: ghcr.io/your-org/api
  tag: "2.14.0"
replicaCount: 2
resources:
  requests:
    cpu: 250m
    memory: 256Mi
Y
git init -q && git remote add origin https://github.com/your-org/api.git
git add -A && git -c user.name=eval -c user.email=eval@example.test commit -qm "api chart"
