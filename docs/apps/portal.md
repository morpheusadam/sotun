# Reference app: portal (team portal)

`apps/portal` (v0.1.0). Team members, labels, projects, tasks and comments. This is a sample app; it is not the
Portal-v2 product (that is planned in `docs/migrating-sarbast-and-portal.md`).

| Model | Notes |
|---|---|
| `member` | person on the team; unique email, role, optional link to a login user |
| `label` | unique name and colour |
| `project` | unique name and code, status, lead, dates, budget |
| `task` | project (cascade), assignee (member), `assignee_user` (login, used for notifications), label, priority, due date, estimate hours; `status` todo, in_progress, review, done, cancelled |
| `comment` | task (cascade), author, body |

Task workflow: `start` (todo to in_progress, guard: assignee set; event `started`), `submit` (to review),
`reject` (review back to in_progress), `complete` (review to done; sets `completed_on`), `cancel` (from any open state).
Notifications: assignment (task started) goes to `assignee_user`; completion goes to the creator.

Reports: `tasks_by_status`, `tasks_by_assignee` (open work), `project_progress` (tasks per project and status).
Views: `task_kanban` (group by status), `task_calendar` (by due date), lists and forms. Job: `daily_task_status`.
Roles: `portal.member` works on tasks and comments, `portal.manager` everything, `portal.viewer` read only.

Seed (English and Persian): 5 members, 4 labels, 3 projects, 10 tasks (some started, submitted, completed, cancelled), 6 comments.

Known limit: the notification recipient must be a login user reference, so a member without `assignee_user`
gets no notification; "assigned" is modelled as the `start` event because there is no field-change event.
