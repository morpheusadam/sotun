-- Push device token registry (D-PUSH, DP App G5): one row per app install of a user, per workspace.
create table sotun.push_devices (
  id           uuid primary key,
  tenant_id    uuid not null references sotun.tenants(id) on delete cascade,
  user_id      uuid not null,
  platform     text not null check (platform in ('android','ios','web')),
  token        text not null check (length(token) between 8 and 4096),
  created_at   timestamptz not null default now(),
  last_seen_at timestamptz not null default now(),
  unique (tenant_id, token)
);
create index push_devices_user on sotun.push_devices (tenant_id, user_id);
alter table sotun.push_devices enable row level security;
alter table sotun.push_devices force row level security;
create policy push_devices_own on sotun.push_devices for all
  using (tenant_id = sotun.tid() and user_id = sotun.uid())
  with check (tenant_id = sotun.tid() and user_id = sotun.uid());
do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant select, insert, update, delete on sotun.push_devices to sotun_app;
  end if;
end $$;
