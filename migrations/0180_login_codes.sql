-- Email one-time login codes (D-EMAIL-CODE, DP App item 11): passwordless sign-in. One live code per email.
create table sotun.login_codes (
  email      text primary key check (length(email) <= 254),
  code_hash  bytea not null,
  attempts   int not null default 0,
  expires_at timestamptz not null,
  created_at timestamptz not null default now()
);
do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant select, insert, update, delete on sotun.login_codes to sotun_app;
  end if;
end $$;
