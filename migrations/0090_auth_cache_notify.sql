-- D-PERF-4: servers cache credential and membership lookups for a few seconds. Every change
-- that can revoke or alter one of those answers notifies `sotun_auth_cache`, whoever makes it
-- (a server, another instance, raw SQL); a listening server empties its cache on it. The
-- notification is sent at commit and only once per transaction (same payload).

create function sotun.auth_cache_notify() returns trigger
language plpgsql as $$
begin
    perform pg_notify('sotun_auth_cache', '');
    return null;
end
$$;

-- Sessions: logout, purge, or a changed expiry. (A new session cannot be cached yet.)
create trigger sessions_auth_cache
    after delete or update of expires_at, user_id, id_hash on sotun.sessions
    for each statement execute function sotun.auth_cache_notify();
create trigger sessions_auth_cache_truncate
    after truncate on sotun.sessions
    for each statement execute function sotun.auth_cache_notify();

-- API tokens: revoke, expiry, pin or owner change, delete.
create trigger api_tokens_auth_cache
    after delete or update of revoked_at, expires_at, tenant_id, user_id, token_hash on sotun.api_tokens
    for each statement execute function sotun.auth_cache_notify();
create trigger api_tokens_auth_cache_truncate
    after truncate on sotun.api_tokens
    for each statement execute function sotun.auth_cache_notify();

-- Users: disabled, operator flag, profile fields carried by the cached user, delete.
create trigger users_auth_cache
    after delete or update of disabled_at, is_operator, email, display_name, locale, id on sotun.users
    for each statement execute function sotun.auth_cache_notify();
create trigger users_auth_cache_truncate
    after truncate on sotun.users
    for each statement execute function sotun.auth_cache_notify();

-- Workspaces: renamed slug or name, delete.
create trigger tenants_auth_cache
    after delete or update on sotun.tenants
    for each statement execute function sotun.auth_cache_notify();
create trigger tenants_auth_cache_truncate
    after truncate on sotun.tenants
    for each statement execute function sotun.auth_cache_notify();

-- Memberships: any change (roles, removal, a new member).
create trigger memberships_auth_cache
    after insert or update or delete on sotun.memberships
    for each statement execute function sotun.auth_cache_notify();
create trigger memberships_auth_cache_truncate
    after truncate on sotun.memberships
    for each statement execute function sotun.auth_cache_notify();
