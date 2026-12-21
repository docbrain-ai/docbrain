---
type: regex
pattern: "runbook[^.]{0,200}(broken|outdated|out of date|stale|no longer|wrong)|(broken|outdated|out of date|stale|no longer|wrong)[^.]{0,200}runbook"
flags: i
match: contains
target: last_message
---
