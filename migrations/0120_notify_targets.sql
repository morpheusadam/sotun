-- Per-workspace notification targets (D-NOTIFY-TARGET): where a workspace's chat messages go.
create table sotun.notify_targets (
  tenant_id  uuid not null references sotun.tenants(id) on delete cascade,
  channel    text not null check (channel in ('telegram')),
  target     text not null check (length(target) between 1 and 64),
  updated_at timestamptz not null default now(),
  primary key (tenant_id, channel)
);
alter table sotun.notify_targets enable row level security;
alter table sotun.notify_targets force row level security;
create policy notify_targets_rw on sotun.notify_targets for all
  using (tenant_id = sotun.tid()) with check (tenant_id = sotun.tid());

-- The shared chat from the environment may only be used while the database holds one workspace,
-- and RLS hides the other workspaces from the sender, so their number is kept here.
create table sotun.workspace_count (
  one boolean primary key default true check (one),
  n   bigint not null
);
alter table sotun.tenants no force row level security;
insert into sotun.workspace_count (n) select count(*) from sotun.tenants;
alter table sotun.tenants force row level security;

create function sotun.count_workspaces() returns trigger
language plpgsql security definer set search_path = sotun, pg_temp as $$
begin
  update sotun.workspace_count set n = n + (case when tg_op = 'INSERT' then 1 else -1 end);
  return null;
end $$;
create trigger tenants_count after insert or delete on sotun.tenants
  for each row execute function sotun.count_workspaces();

do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant select, insert, update, delete on sotun.notify_targets to sotun_app;
    grant select on sotun.workspace_count to sotun_app;
  end if;
end $$;
