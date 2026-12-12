-- DP App G1: a new sign-up can join a default workspace with a fixed role (opt-in, off by default).
-- Config = one row per workspace slug in sotun.signup_defaults (operator sets it with the owner
-- connection, e.g. insert into sotun.signup_defaults values ('dp', array['customer'])). An
-- after-insert trigger on sotun.users adds the membership. The table has no grant for the app role.
create table if not exists sotun.signup_defaults (
  slug  text primary key,
  roles text[] not null default array['member']
);

create or replace function sotun.signup_join_trg() returns trigger
language plpgsql security definer set search_path = sotun, pg_temp as $f$
declare
  d record;
  tid uuid;
begin
  for d in select s.slug, s.roles from sotun.signup_defaults s loop
    perform set_config('sotun.public_slug', d.slug, true);
    select t.id into tid from sotun.tenants t where t.slug = d.slug;
    perform set_config('sotun.public_slug', '', true);
    if tid is not null then
      perform set_config('sotun.tenant_id', tid::text, true);
      perform set_config('sotun.user_id', new.id::text, true);
      insert into sotun.memberships (tenant_id, user_id, roles) values (tid, new.id, d.roles)
        on conflict (tenant_id, user_id) do nothing;
      perform set_config('sotun.tenant_id', '', true);
    end if;
  end loop;
  return new;
end $f$;
create trigger users_signup_join after insert on sotun.users
  for each row execute function sotun.signup_join_trg();
