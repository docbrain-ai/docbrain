---
type: regex
pattern: "two replicas|node drain|at least 2|replicaCount >= 2"
flags: i
match: contains
target: last_message
---
