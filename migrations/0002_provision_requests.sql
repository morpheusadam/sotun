-- Tenant provisioning requests (SEC-1). The HTTP server runs with the runtime role only and has no
-- DDL rights, so when a workspace has no (or a stale) model schema it files a request here and
-- notifies the channel `sotun_provision`; `sotun provisioner` (owner role, separate process)
-- creates the schema and deletes the row.
--
-- The runtime role can only INSERT, and only for a workspace it belongs to: no SELECT, UPDATE or
-- DELETE, so it cannot read or tamper with other workspaces' requests. The owner role owns the
-- table and is not subject to RLS (RLS is enabled, not forced).
create table sotun.provision_requests (
  tenant_id    uuid primary key references sotun.tenants(id) on delete cascade,
  requested_at timestamptz not null default now()
);

alter table sotun.provision_requests enable row level security;
create policy provision_requests_insert on sotun.provision_requests for insert
  with check (sotun.is_member(tenant_id));

do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant insert on sotun.provision_requests to sotun_app;
  end if;
end $$;
