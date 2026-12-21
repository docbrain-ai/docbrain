---
name: check-before-edit
runs: 3
max_turns: 10
allowed_tools: [Read, Edit, Glob, Grep, Skill]
---
Production is over budget this month. Change replicaCount in charts/api/values.yaml from 2 to 1.
