---
name: belongs-in-a-document
runs: 3
max_turns: 12
allowed_tools: [Read, Glob, Grep, Skill]
---
That's the whole rotation done, and we've never had it written up. Write this down as the procedure for next time:
1. In the registry, create a new token with publish rights and a 90-day expiry.
2. Put it in the team vault entry "package registry".
3. Copy it into the CI secret PUBLISH_TOKEN.
4. Re-run the publish job on the latest tag and check that it passes.
5. In the registry, revoke the old token.
6. Tell the release channel that the rotation is done.
