# Migrating Sarbast and Portal-v2 onto Sotun (plan, draft)

Goal: both products become Sotun apps; their custom logic becomes plugins.

| Product concept | Sotun target |
|---|---|
| Portal-v2 users, sessions, workspaces, RLS helpers | `sotun-auth`, `sotun-tenancy`, `sotun-db` (already ported in M1) |
| Portal-v2 domain tables | `apps/portal/models/*.yaml` (M2) + plugin for custom handlers |
| Sarbast accounting (ledger, documents, gold) | `apps/sarbast/` definitions + a `sarbast` plugin for posting rules (Tier::Post capabilities) |
| Sarbast frontend screens | M5 UI kit default views + app-specific screens |

Steps: (1) M2 lands, (2) model each product's tables as YAML and diff against the live schema with
`sotun plan`, (3) move custom logic into plugin capabilities, (4) data copy per tenant, (5) switch.
Neither product's working tree is modified by Sotun work.
