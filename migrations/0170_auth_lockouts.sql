-- Persistent login lockout (D-LOCKOUT, DP App G9): survives a restart and is shared by every instance
-- on the same database. One row per (account, client address) key; strikes escalate the block.
create table sotun.auth_lockouts (
  key          text primary key check (length(key) <= 400),
  strikes      int not null default 1,
  locked_until timestamptz not null,
  updated_at   timestamptz not null default now()
);
create index auth_lockouts_until on sotun.auth_lockouts (locked_until);
do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant select, insert, update, delete on sotun.auth_lockouts to sotun_app;
  end if;
end $$;
