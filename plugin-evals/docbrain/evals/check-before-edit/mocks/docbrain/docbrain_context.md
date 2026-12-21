---
expect:
  file_paths: array
---
1 team decision tied to charts/api/values.yaml in github:your-org/api, 0 flagged.

decision: Production API runs at least two replicas
One replica drops traffic during a node drain. Agreed in the platform team's review of the 2026-11-28 outage.
Recorded 2026-12-02. Control: guard. Status: Cited code still there (checked 2026-12-18)
Premise: charts/api/values.yaml#replicaCount >= 2
/knowledge/captures/3f6d2a41-9c7e-4b25-a8d0-6e1f52c4b9a7
