-- Final review (2026-12-08): indexes for the background queries that scanned whole tables.

-- PER-9: recover_stale looks for jobs left running; the purge deletes finished jobs by age.
create index jobs_running_idx on sotun.jobs (locked_at) where status = 'running';
create index jobs_finished_idx on sotun.jobs (finished_at) where status in ('done', 'failed');
-- PER-9: the purge deletes expired sessions.
create index sessions_expires_idx on sotun.sessions (expires_at);
-- PER-1: the scheduler checks whether a cron slot of a tenant was queued already.
create index jobs_slot_idx on sotun.jobs (kind, tenant_id, (payload->>'slot'));
-- PER-4: the audit page reads one tenant's rows newest first by id.
create index audit_tenant_id_idx on sotun.audit_log (tenant_id, id desc);
