-- Anonymous door (DP App G11): look a workspace up by slug without being a member. Row security is
-- forced on sotun.tenants, so a definer function alone sees nothing: a second read policy admits
-- the one row whose slug equals the transaction-local setting sotun.public_slug, which only this
-- function sets (and clears). It returns id, slug and name and nothing else. The server calls it
-- only for slugs the operator listed in SOTUN_PUBLIC_TENANTS; policies still decide what an
-- anonymous caller may do inside that workspace.
create policy tenants_public_slug on sotun.tenants for select
  using (slug = nullif(current_setting('sotun.public_slug', true), ''));

create or replace function sotun.public_tenant(s text)
returns table (id uuid, slug text, name text)
language plpgsql security definer set search_path = sotun, pg_temp as $$
begin
  perform set_config('sotun.public_slug', s, true);
  return query select t.id, t.slug, t.name from sotun.tenants t where t.slug = s;
  perform set_config('sotun.public_slug', '', true);
end $$;
grant execute on function sotun.public_tenant(text) to public;
