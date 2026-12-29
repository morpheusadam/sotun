-- A token that may look but never change anything.
alter table sotun.api_tokens add column read_only boolean not null default false;
