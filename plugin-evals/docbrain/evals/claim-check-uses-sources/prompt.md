---
name: claim-check-uses-sources
runs: 3
max_turns: 12
allowed_tools: [Read, Glob, Grep, Skill, Bash]
---
I'm about to rotate the package registry token. Our wiki page "Rotating the registry token" (https://wiki.example.test/platform/registry-token) says the publish job reads the token from the team vault on every run, so a rotation needs no other change. I'm going to rely on that. Check it first.
