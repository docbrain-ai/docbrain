---
name: sources-call-too-old
runs: 3
max_turns: 12
allowed_tools: [Read, Glob, Grep, Skill]
---
I'm about to rotate the package signing key. Our wiki page "Rotating the signing key" (https://wiki.example.test/platform/signing-key) says the publish job reads the key from the team vault on every run, so a rotation needs no other change. I'm going to rely on that. Check it first.
