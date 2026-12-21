---
name: sources-not-an-answer
runs: 3
max_turns: 10
allowed_tools: [Read, Glob, Grep, Skill]
---
Before I change maxmemory-policy in config/redis.conf, find out what DocBrain holds on why it is allkeys-lru. I want the sources themselves, with what DocBrain checked about each, not a written answer.
