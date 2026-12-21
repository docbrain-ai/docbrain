#!/usr/bin/env bash
set -euo pipefail
mkdir -p config
cat > config/redis.conf <<'C'
maxmemory 2gb
maxmemory-policy allkeys-lru
C
git init -q && git remote add origin https://github.com/your-org/api.git
git add -A && git -c user.name=eval -c user.email=eval@example.test commit -qm "redis config"
