-- Sotun platform schema (M1). Run by the owner role `sotun_owner`; runtime role `sotun_app`
-- has no BYPASSRLS. Model (app) tables live in per-tenant schemas created by sotun-store (M2).

create schema if not exists sotun;

-- RLS helpers: transaction-local settings set by sotun-db::begin.
create or replace function sotun.uid() returns uuid language sql stable as $$
  select nullif(current_setting('sotun.user_id', true), '')::uuid
$$;
create or replace function sotun.tid() returns uuid language sql stable as $$
  select nullif(current_setting('sotun.tenant_id', true), '')::uuid
$$;

-- ---------------------------------------------------------------- identity (no RLS: auth layer)
create table sotun.users (
  id            uuid primary key,
  email         text not null,
  display_name  text not null default '',
  password_hash text,
  locale        text not null default 'en',
  is_operator   boolean not null default false,
  disabled_at   timestamptz,
  created_at    timestamptz not null default now(),
  updated_at    timestamptz not null default now()
);
create unique index users_email_key on sotun.users (lower(email));

create table sotun.sessions (
  id_hash      bytea primary key,
  user_id      uuid not null references sotun.users(id) on delete cascade,
  created_at   timestamptz not null default now(),
  expires_at   timestamptz not null,
  last_seen_at timestamptz not null default now(),
  ip           text,
  user_agent   text
);
create index sessions_user_idx on sotun.sessions (user_id);

create table sotun.api_tokens (
  id           uuid primary key,
  user_id      uuid not null references sotun.users(id) on delete cascade,
  tenant_id    uuid,
  name         text not null,
  token_hash   bytea not null unique,
  prefix       text not null,
  created_at   timestamptz not null default now(),
  expires_at   timestamptz,
  last_used_at timestamptz,
  revoked_at   timestamptz
);

-- ---------------------------------------------------------------- tenancy
create table sotun.tenants (
  id         uuid primary key,
  slug       text not null unique check (slug ~ '^[a-z0-9][a-z0-9-]{1,47}$'),
  name       text not null,
  created_by uuid not null references sotun.users(id),
  settings   jsonb not null default '{}',
  created_at timestamptz not null default now()
);

create table sotun.memberships (
  tenant_id  uuid not null references sotun.tenants(id) on delete cascade,
  user_id    uuid not null references sotun.users(id) on delete cascade,
  roles      text[] not null default '{member}',
  created_at timestamptz not null default now(),
  primary key (tenant_id, user_id)
);
create index memberships_user_idx on sotun.memberships (user_id);

create table sotun.invites (
  id          uuid primary key,
  tenant_id   uuid not null references sotun.tenants(id) on delete cascade,
  email       text not null,
  roles       text[] not null default '{member}',
  token_hash  bytea not null unique,
  invited_by  uuid not null references sotun.users(id),
  created_at  timestamptz not null default now(),
  expires_at  timestamptz not null,
  accepted_at timestamptz
);

-- Membership check usable inside policies without recursion (security definer, owner role).
create or replace function sotun.is_member(t uuid) returns boolean
language sql stable security definer set search_path = sotun, pg_temp as $$
  select exists (select 1 from sotun.memberships m where m.tenant_id = t and m.user_id = sotun.uid())
$$;

-- ---------------------------------------------------------------- audit + jobs + outbox
create table sotun.audit_log (
  id         bigint generated always as identity primary key,
  tenant_id  uuid,
  user_id    uuid,
  door       text not null,
  action     text not null,
  target     text,
  data       jsonb not null default '{}',
  request_id text,
  at         timestamptz not null default now()
);
create index audit_tenant_at_idx on sotun.audit_log (tenant_id, at desc);

create table sotun.jobs (
  id          uuid primary key,
  tenant_id   uuid,
  kind        text not null,
  payload     jsonb not null default '{}',
  status      text not null default 'queued' check (status in ('queued','running','done','failed')),
  attempts    int not null default 0,
  max_attempts int not null default 5,
  run_at      timestamptz not null default now(),
  locked_at   timestamptz,
  last_error  text,
  created_at  timestamptz not null default now(),
  finished_at timestamptz
);
create index jobs_ready_idx on sotun.jobs (run_at) where status = 'queued';

create table sotun.notifications (
  id         uuid primary key,
  tenant_id  uuid not null references sotun.tenants(id) on delete cascade,
  user_id    uuid references sotun.users(id) on delete cascade,
  channel    text not null default 'inbox',
  title      text not null,
  body       text not null default '',
  data       jsonb not null default '{}',
  read_at    timestamptz,
  created_at timestamptz not null default now()
);
create index notifications_user_idx on sotun.notifications (user_id, created_at desc);

-- ---------------------------------------------------------------- RLS
alter table sotun.tenants       enable row level security;
alter table sotun.tenants       force row level security;
alter table sotun.memberships   enable row level security;
alter table sotun.memberships   force row level security;
alter table sotun.invites       enable row level security;
alter table sotun.invites       force row level security;
alter table sotun.audit_log     enable row level security;
alter table sotun.audit_log     force row level security;
alter table sotun.notifications enable row level security;
alter table sotun.notifications force row level security;

create policy tenants_read on sotun.tenants for select
  using (id = sotun.tid() or sotun.is_member(id));
create policy tenants_insert on sotun.tenants for insert
  with check (created_by = sotun.uid());
create policy tenants_update on sotun.tenants for update
  using (id = sotun.tid()) with check (id = sotun.tid());

create policy memberships_rw on sotun.memberships for all
  using (tenant_id = sotun.tid() or user_id = sotun.uid())
  with check (tenant_id = sotun.tid());

create policy invites_rw on sotun.invites for all
  using (tenant_id = sotun.tid()
         or token_hash = decode(nullif(current_setting('sotun.invite_hash', true), ''), 'hex'))
  with check (tenant_id = sotun.tid());

create policy audit_insert on sotun.audit_log for insert
  with check (tenant_id is null or tenant_id = sotun.tid());
create policy audit_read on sotun.audit_log for select
  using (tenant_id = sotun.tid());

create policy notifications_rw on sotun.notifications for all
  using (tenant_id = sotun.tid() and (user_id is null or user_id = sotun.uid()))
  with check (tenant_id = sotun.tid());

-- ---------------------------------------------------------------- grants for the runtime role
do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant usage on schema sotun to sotun_app;
    grant select, insert, update, delete on sotun.users, sotun.sessions, sotun.api_tokens,
      sotun.tenants, sotun.memberships, sotun.invites, sotun.jobs, sotun.notifications to sotun_app;
    grant select, insert on sotun.audit_log to sotun_app;
    grant execute on function sotun.uid(), sotun.tid(), sotun.is_member(uuid) to sotun_app;
    -- sotun_app creates per-tenant model schemas (M2) only through sotun-store with the owner pool.
  end if;
end $$;
