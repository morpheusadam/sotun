-- Second sign-in step (TOTP, RFC 6238). A row without confirmed_at is a setup that was never finished
-- and asks for nothing at sign-in. The secret has to be readable to check a code, so it is as private
-- as the database itself; recovery codes are stored as hashes only.
create table sotun.user_totp (
  user_id      uuid primary key references sotun.users(id) on delete cascade,
  secret       bytea not null,
  confirmed_at timestamptz,
  last_step    bigint not null default 0,
  recovery     bytea[] not null default '{}',
  fails        int not null default 0,
  last_fail_at timestamptz,
  created_at   timestamptz not null default now()
);
do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant select, insert, update, delete on sotun.user_totp to sotun_app;
  end if;
end $$;
