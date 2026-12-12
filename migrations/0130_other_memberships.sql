-- How many OTHER workspaces a user belongs to. Row security hides them from a workspace admin,
-- so the answer comes from a definer function that returns only a count (no ids, no names).
-- It acts as that user for the one query (the policy lets a user see their own memberships) and
-- puts the caller's setting back afterwards.
create or replace function sotun.other_memberships(u uuid, t uuid) returns bigint
language plpgsql security definer set search_path = sotun, pg_temp as $$
declare
  prev text := current_setting('sotun.user_id', true);
  n bigint;
begin
  perform set_config('sotun.user_id', u::text, true);
  select count(*) into n from sotun.memberships m where m.user_id = u and m.tenant_id <> t;
  perform set_config('sotun.user_id', coalesce(prev, ''), true);
  return n;
end $$;
grant execute on function sotun.other_memberships(uuid, uuid) to public;
