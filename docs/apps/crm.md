# Reference app: crm

`apps/crm` (v0.2.0). Companies, contacts, leads, deals and activities, with a lead pipeline workflow,
kanban and calendar views, reports, a notification and a daily job. Labels in English and Persian.

| Model | Purpose |
|---|---|
| `company` | account; unique name, industry, city/country |
| `contact` | person; unique email, company (set null on delete) |
| `lead` | `stage` new, qualified, won, lost (readonly, set by transitions); `expected_value`, `probability`, stored `weighted` |
| `activity` | call/email/meeting/task/note with `due_date`, `done`, links to lead, deal, contact, owner |
| `deal` | the earlier deal workflow (new, qualified, proposal, won, lost), now optionally linked to a contact and the lead it came from |

Lead workflow (`workflows/lead.yaml`): `qualify` (new to qualified; accepts `expected_value`, `close_date`;
sets probability 40), `win` (qualified to won; guard `expected_value > 0`; sets `closed_on`, probability 100;
event `lead_won`), `lose` (new or qualified to lost; requires `lost_reason`; sets `closed_on`, probability 0).

Reports: `crm.report.lead_pipeline` (value and weighted value by stage), `leads_by_source`,
`activity_summary`, and the older `pipeline` for deals. Views: lists and forms per model, `lead_kanban`
(group by stage), `activity_calendar` (by due date). Notification `lead_won` goes to owner and creator.
Job `daily_lead_pipeline` runs the pipeline report at `@daily`.

Roles: `member` reads, creates, edits and moves leads/deals; `crm.manager` everything; `crm.viewer` read and reports.

Seed (`apps/crm/seed`, English and Persian rows): 8 companies, 10 contacts, 10 leads moved to qualified/won/lost,
10 activities, 3 deals. Load: `SOTUN_TOKEN=... SOTUN_TENANT=demo python3 tools/seed_apps.py crm`.

Known limits: a won lead does not create a deal by itself (no write hooks); the `lead` link on `deal` is set by the client.
