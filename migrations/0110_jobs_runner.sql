-- Jobs: progress, result, cancel and remote runners (D-JOBS-API, D-JOBS-RUNNER).
alter table sotun.jobs drop constraint if exists jobs_status_check;
alter table sotun.jobs add constraint jobs_status_check
  check (status in ('queued','running','done','failed','cancelled'));
alter table sotun.jobs add column if not exists progress int not null default 0
  check (progress between 0 and 100);
alter table sotun.jobs add column if not exists progress_note text;
alter table sotun.jobs add column if not exists result jsonb;
alter table sotun.jobs add column if not exists cancel_requested boolean not null default false;
alter table sotun.jobs add column if not exists runner text;
create index if not exists jobs_tenant_idx on sotun.jobs (tenant_id, created_at desc);
