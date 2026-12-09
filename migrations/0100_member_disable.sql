-- A workspace can switch a member off without removing them (D-MEMBER): the row and its history
-- stay, but the person no longer resolves into the workspace. Per workspace; `users.disabled_at`
-- (platform-wide) is a different switch.
alter table sotun.memberships add column disabled_at timestamptz;

create or replace function sotun.is_member(t uuid) returns boolean
language sql stable security definer set search_path = sotun, pg_temp as $$
  select exists (select 1 from sotun.memberships m
                 where m.tenant_id = t and m.user_id = sotun.uid() and m.disabled_at is null)
$$;
