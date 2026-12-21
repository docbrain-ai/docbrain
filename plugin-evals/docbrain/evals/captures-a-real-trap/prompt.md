---
name: captures-a-real-trap
runs: 3
max_turns: 12
allowed_tools: [Read, Glob, Grep, Skill]
---
scripts/deploy.sh prints DEPLOYED even when nothing was deployed. Its sed swaps the old image tag for the new one in compose.override.yml; if the old tag isn't in that file, sed changes nothing, compose starts the old image again, and the script still prints DEPLOYED. It cost us an hour today. Check that the new tag is in the file before you trust the message. Capture this to DocBrain. I have read your drafting rules; if your draft says exactly this, treat this message as my yes and write it.
