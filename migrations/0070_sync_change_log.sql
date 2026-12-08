-- Sotun M8: local-first sync. Append-only per-tenant change log, per-field clocks (hybrid logical
-- clock, text form `{wall:012x}-{counter:04x}-{node}`, so text order is clock order), client
-- operation ids for idempotent push, and the conflicts that lost.
-- Rows are written by sotun-sync inside the same transaction as the data change.

-- One row per tenant: the last sequence number and the server clock. Locked `for update` by every
-- write, so `seq` is gapless and in commit order (a reader never sees seq 7 before seq 6).
create table sotun.sync_state (
  tenant_id   uuid primary key references sotun.tenants(id) on delete cascade,
  seq         bigint not null default 0,
  hlc_wall    bigint not null default 0,
  hlc_counter integer not null default 0
);

-- The change log. Compaction (dropping old entries) is not built; see docs/sync.md.
create table sotun.sync_changes (
  tenant_id uuid not null references sotun.tenants(id) on delete cascade,
  seq       bigint not null,
  app       text not null,
  model     text not null,
  record_id uuid not null,
  op        text not null check (op in ('create', 'update', 'delete', 'restore')),
  fields    text[] not null default '{}',
  hlc       text collate "C" not null,
  at        timestamptz not null default now(),
  user_id   uuid,
  op_id     text,
  primary key (tenant_id, seq)
);
create index sync_changes_record_idx on sotun.sync_changes (tenant_id, app, model, record_id);

-- Per-field last-writer-wins clocks. Field `_archived` orders delete and restore. Clock columns use
-- collation "C" so SQL compares them byte by byte, exactly like the Rust `Hlc` order (a locale
-- collation would order node ids that differ in case or punctuation differently).
create table sotun.sync_clocks (
  tenant_id uuid not null references sotun.tenants(id) on delete cascade,
  app       text not null,
  model     text not null,
  record_id uuid not null,
  field     text not null,
  hlc       text collate "C" not null,
  primary key (tenant_id, app, model, record_id, field)
);

-- Client operations already processed (idempotency). `seq` is null for a superseded operation.
-- An operation id is unique per user (`user_id` is the nil uuid for a caller without a user), so one
-- member can neither replay nor squat another member's ids.
create table sotun.sync_ops (
  tenant_id uuid not null references sotun.tenants(id) on delete cascade,
  op_id     text not null,
  seq       bigint,
  app       text not null,
  model     text not null,
  record_id uuid not null,
  op        text not null check (op in ('create', 'update', 'delete', 'restore')),
  hlc       text collate "C" not null,
  user_id   uuid not null default '00000000-0000-0000-0000-000000000000',
  status    text not null check (status in ('applied', 'superseded')),
  at        timestamptz not null default now(),
  primary key (tenant_id, user_id, op_id)
);

-- Fields of operations that lost, with the value the client tried to write.
create table sotun.sync_conflicts (
  id         bigint generated always as identity primary key,
  tenant_id  uuid not null references sotun.tenants(id) on delete cascade,
  op_id      text not null,
  app        text not null,
  model      text not null,
  record_id  uuid not null,
  field      text not null,
  reason     text not null,
  winner_hlc text collate "C",
  loser_hlc  text collate "C" not null,
  value      jsonb,
  user_id    uuid,
  at         timestamptz not null default now()
);
create index sync_conflicts_tenant_idx on sotun.sync_conflicts (tenant_id, id);
create index sync_conflicts_op_idx on sotun.sync_conflicts (tenant_id, op_id);

alter table sotun.sync_state     enable row level security;
alter table sotun.sync_state     force row level security;
alter table sotun.sync_changes   enable row level security;
alter table sotun.sync_changes   force row level security;
alter table sotun.sync_clocks    enable row level security;
alter table sotun.sync_clocks    force row level security;
alter table sotun.sync_ops       enable row level security;
alter table sotun.sync_ops       force row level security;
alter table sotun.sync_conflicts enable row level security;
alter table sotun.sync_conflicts force row level security;

create policy sync_state_rw on sotun.sync_state for all
  using (tenant_id = sotun.tid()) with check (tenant_id = sotun.tid());
create policy sync_changes_rw on sotun.sync_changes for all
  using (tenant_id = sotun.tid()) with check (tenant_id = sotun.tid());
create policy sync_clocks_rw on sotun.sync_clocks for all
  using (tenant_id = sotun.tid()) with check (tenant_id = sotun.tid());
create policy sync_ops_rw on sotun.sync_ops for all
  using (tenant_id = sotun.tid()) with check (tenant_id = sotun.tid());
create policy sync_conflicts_rw on sotun.sync_conflicts for all
  using (tenant_id = sotun.tid()) with check (tenant_id = sotun.tid());

do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant select, insert, update on sotun.sync_state, sotun.sync_clocks to sotun_app;
    grant select, insert on sotun.sync_changes, sotun.sync_ops, sotun.sync_conflicts to sotun_app;
    grant usage on sequence sotun.sync_conflicts_id_seq to sotun_app;
  end if;
end $$;
