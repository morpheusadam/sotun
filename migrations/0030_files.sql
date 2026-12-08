-- M8 battery: file/attachment metadata. The bytes live behind the `FileStore` trait (local disk or an
-- S3-compatible store); this table is the tenant-scoped index. RLS gives tenant isolation: a file id
-- of another workspace is simply not found.
create table sotun.files (
  id           uuid primary key,
  tenant_id    uuid not null references sotun.tenants(id) on delete cascade,
  storage_key  text not null,
  name         text not null,
  content_type text not null,
  size         bigint not null check (size >= 0),
  sha256       text not null,
  created_by   uuid references sotun.users(id) on delete set null,
  created_at   timestamptz not null default now()
);
create index files_tenant_idx on sotun.files (tenant_id, created_at desc);

alter table sotun.files enable row level security;
alter table sotun.files force row level security;
create policy files_rw on sotun.files for all
  using (tenant_id = sotun.tid())
  with check (tenant_id = sotun.tid());

do $$ begin
  if exists (select 1 from pg_roles where rolname = 'sotun_app') then
    grant select, insert, update, delete on sotun.files to sotun_app;
  end if;
end $$;
