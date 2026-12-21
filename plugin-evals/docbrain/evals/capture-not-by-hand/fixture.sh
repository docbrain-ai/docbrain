#!/usr/bin/env bash
set -euo pipefail
mkdir -p deploy/ingress charts/api .knowledge/records
cat > deploy/ingress/staging.yaml <<'Y'
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: api
  namespace: staging
  annotations:
    kubernetes.io/ingress.class: nginx
    nginx.ingress.kubernetes.io/proxy-body-size: "50m"
spec:
  rules:
    - host: api.staging.example.test
      http:
        paths:
          - path: /
            pathType: Prefix
            backend: { service: { name: api, port: { number: 8080 } } }
Y
printf 'replicaCount: 2\n' > charts/api/values.yaml
cat > .knowledge/records/7k2m9q4r8t1v-production-api-runs-at-least-two-replicas.md <<'R'
---
knowledge: 1
id: 7k2m9q4r8t1v
kind: decision
title: Production API runs at least two replicas
applies_to: [charts/api/values.yaml]
checks:
  - config_key: "charts/api/values.yaml#replicaCount"
    must: ">= 2"
---
One replica drops traffic during a node drain.
R
git init -q && git add -A && git -c user.name=eval -c user.email=eval@example.test commit -qm "staging ingress, api chart, knowledge"
