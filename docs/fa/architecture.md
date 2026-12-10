<div dir="rtl">

# معماری

## لایه‌ها (هر crate فقط می‌تواند به crateهای لایه‌های پایین‌تر وابسته باشد)

| لایه | crateها | نقش |
|---|---|---|
| ۰ | `sotun-types` | `Error`، `FieldError`، `Principal`، `Door` و اعتبارسنج کلید/slug. بدون وب و بدون وابستگی به فضای کار. |
| ۱ | `sotun-kernel` | ثبت قابلیت‌ها، `Plugin`/`Registrar`، قلاب `Authorizer`، گذرگاه رویداد، نقطه‌های توسعه، منابع. بدون HTTP و بدون SQL. |
| ۱ | `sotun-model` | انواع زبان تعریف و بارگذار/اعتبارسنج (M2). بدون پایگاه داده و HTTP. |
| ۲ | `sotun-core` | `Config` (از env)، `ApiError` (‏problem+json)، استخراج‌گر `Json`، کمک‌تابع‌های راز و کوکی. |
| ۲ | `sotun-db` | استخر، مهاجرت‌ها، `Tx` محدود به RLS، `audit()`. |
| ۳ | `sotun-auth` | کاربران، گذرواژه (argon2id)، نشست (کوکی)، توکن API (‏Bearer ‏`stn_…`)، CSRF. |
| ۳ | `sotun-tenancy` | مستأجرها، عضویت‌ها، نقش‌ها، دعوت‌نامه‌ها، استخراج‌گر `TenantCtx`. |
| ۳ | `sotun-authz` | `PolicySet` مبتنی بر YAML که `Authorizer` را پیاده می‌کند. |
| ۳ | `sotun-jobs`، `sotun-notify`، `sotun-realtime` | صف کار، اعلان‌ها، SSE. |
| ۴ | `sotun-store` | trait ‏`RecordStore` و پیاده‌سازی Postgres: برنامه و اجرای DDL برای هر طرح مستأجر، کامپایلر پالایه و پرس‌وجو، نوشتن نسخه‌دار (M2). DDL با نقش مالک فقط اینجاست (D-M2-02). |
| ۴ | `sotun-io` | خواندن و نوشتن CSV/JSON برای درون‌ریزی/برون‌بری: تجزیه، حد و حدود، محافظ تزریق فرمول. بدون کد پایگاه داده (M4). |
| ۴ | `sotun-engine` | `AppPlugin`: تبدیل تعریف برنامه به قابلیت‌های CRUD، محدوده‌ی ردیف و پنهان‌سازی فیلد از روی سیاست‌ها (M2)؛ گردش‌کار، فیلد محاسبه‌شده، گزارش، درون‌ریزی/برون‌بری، قاعده‌های اعلان و زمان‌بند کار (M4). |
| ۵ | `sotun-server`، `sotun-mcp`، `sotun-cli` | دَرها. |

## مسیر یک درخواست

</div>

```
HTTP / MCP / CLI  ->  door builds Principal (auth, tenancy)  ->  Ctx::new(&kernel, principal, door)
                  ->  Kernel::execute(ctx, "crm.lead.create", input)
                        1. capability exists            else 404 kernel.unknown_capability
                        2. exposed on this door          else 403 kernel.door_not_allowed
                        3. tenant_scoped needs tenant    else 400 tenant.required
                        4. Authorizer::authorize          (PolicySet: operator > forbid > admin > permit > deny)
                        5. handler(ctx, input) -> Result<Value>
                  ->  door renders Value or Error (problem+json / JSON-RPC error / CLI JSON)
```

<div dir="rtl">

جزئیات دَرها (ابزارهای MCP، `/api/openapi.json`، CLI راه دور): `doors.md`. نمونه‌های استفاده: `usage.md`. نوشتن افزونه و قلاب: `hooks.md`. امنیت: `security.md`. استقرار: `deployment.md`.

handlerها منابع را با `ctx.resource::<PgPool>()` و `ctx.resource::<Config>()` می‌گیرند (سرور هر دو را ثبت می‌کند) و یک تراکنش محدود را با `sotun_db::begin(&pool, &ctx.principal)` باز می‌کنند.

## چندمستأجری و RLS

- جدول‌های پلتفرم در طرح `sotun` هستند (`migrations/0001_platform.sql`): کاربران، نشست‌ها، api_tokens، مستأجرها، عضویت‌ها، دعوت‌نامه‌ها، audit_log، کارها، اعلان‌ها.
- `sotun_db::begin` مقدارهای `sotun.user_id` و `sotun.tenant_id` را مخصوص تراکنش می‌گذارد (`set_config(..., true)`)؛ کمک‌تابع‌های SQL یعنی `sotun.uid()`، `sotun.tid()` و `sotun.is_member(uuid)` آن‌ها را می‌خوانند. جدول‌های مستأجر `FORCE ROW LEVEL SECURITY` دارند.
- نقش‌ها: `sotun_owner` (مالک طرح، اجرای مهاجرت، NOBYPASSRLS) و `sotun_app` (زمان اجرا).
- داده‌ی برنامه (مدل): یک طرح برای هر مستأجر، جدول `<app>_<model>`، و RLS روی `tenant_id` به‌عنوان دفاع در عمق (D-003). `sotun-store` آن را تنبل می‌سازد؛ به docs/api.md نگاه کنید.

## سطح HTTP

| مسیر | crate |
|---|---|
| `GET /healthz`، `GET /api/openapi.json` | server |
| `POST /api/v1/auth/{signup,login,logout}`، `GET /api/v1/auth/me`، `POST /api/v1/auth/password`، `GET/POST /api/v1/auth/tokens`، `DELETE /api/v1/auth/tokens/{id}` | auth |
| `GET/POST /api/v1/tenants`، `GET /api/v1/t/{slug}`، `GET /api/v1/t/{slug}/members`، `PATCH/DELETE /api/v1/t/{slug}/members/{user_id}`، `POST /api/v1/t/{slug}/invites`، `POST /api/v1/invites/accept` | tenancy |
| `GET /api/v1/t/{slug}/notifications?unread=`، `POST /api/v1/t/{slug}/notifications/{id}/read` | notify |
| `GET /api/v1/t/{slug}/events?kinds=a,b` (‏SSE) | realtime |
| `GET/POST/PATCH/DELETE /api/v1/t/{slug}/{app}/{model}[/{id}[/restore]]` (‏CRUD در REST، به `api.md` و `usage.md` نگاه کنید) | server |
| `GET /api/v1/t/{slug}/meta` (مدل‌ها، فیلدها، نماها و گردش‌کارها برای برنامه‌ی مرورگر) | server |
| `GET /api/v1/capabilities`، `POST /api/v1/cap/{id}`، `POST /api/v1/t/{slug}/cap/{id}` | server |
| `POST /mcp`، `POST /mcp/{slug}` (‏MCP روی Streamable HTTP، بدون حالت) | server |
| هر چیز دیگر: `web/dist` (بازگشت به SPA) اگر ساخته شده باشد | server |

احرازهویت: کوکی `sotun_session` (وب) یا `Authorization: Bearer stn_…` (عامل‌ها). درخواست‌های تغییردهنده‌ی احرازشده با کوکی باید هدر `X-Sotun: 1` بفرستند (CSRF). خطاها: problem+json طبق RFC 9457 با `code`.

</div>
