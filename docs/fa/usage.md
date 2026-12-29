<div dir="rtl">

# کار با ستون: REST، MCP و CLI

ستون سه در دارد. هر سه به یک تابع می‌رسند (`Kernel::execute`)، پس با هر دری که بیایید همان مجوزها، جداسازی مستأجر، ردپای ممیزی و رویدادها اعمال می‌شود.

| در | مناسب برای | احرازهویت |
|---|---|---|
| REST روی HTTP | برنامه‌های وب، اسکریپت، یکپارچه‌سازی | کوکی نشست یا `Authorization: Bearer` |
| MCP | عامل‌های هوش مصنوعی (Claude، Cursor، هر کلاینت MCP) | `Authorization: Bearer stn_...` |
| CLI | مدیران سیستم، cron، بررسی سریع | توکن برای سرور راه دور، یا پایگاه داده برای استفاده‌ی محلی |

هر چیزی که برنامه تعریف می‌کند یک **قابلیت** (capability) با شناسه‌ی `<app>.<model>.<verb>` است، مثل `crm.deal.create`، `crm.deal.win` (یک گذار گردش‌کار)، `crm.report.pipeline` و `crm.company.import`. فهرست همه: `GET /api/v1/capabilities` یا `sotun caps`.

## احرازهویت

- **نشست**: `POST /api/v1/auth/login` مقدار `{user, token}` را برمی‌گرداند و کوکی `sotun_session` را می‌گذارد (HttpOnly، SameSite=Lax، با `SOTUN_ENV=prod` هم Secure، ۳۰ روز). همان مقدار به‌صورت `Authorization: Bearer <token>` هم کار می‌کند.
- **توکن API**: `POST /api/v1/auth/tokens` با `{name, tenant_id?, expires_in_days?, read_only?}`. مقدار `stn_...` فقط یک بار برمی‌گردد. پین‌کردن به یک فضای کار اختیاری است. ابطال با `DELETE /api/v1/auth/tokens/{id}`.
- **نوشتن با کوکی هدر می‌خواهد**: درخواستی که با کوکی احرازهویت شده و از POST، PATCH یا DELETE استفاده می‌کند باید `X-Sotun: 1` هم بفرستد (محافظ CSRF). درخواست‌های Bearer لازمش ندارند.
- `GET /api/v1/auth/me` می‌گوید شما کیستید.

## REST

پایه: `/api/v1`. خطاها از نوع `application/problem+json` با `code` پایدارند؛ خطاهای اعتبارسنجی فهرست `errors[]` با `path`، `code`، `message` و `hint` دارند.

### مسیرهای پلتفرم

| مسیر | چیست |
|---|---|
| `GET /healthz` | زنده‌بودن |
| `POST /api/v1/auth/{signup,login,logout}`، `GET /api/v1/auth/me`، `PATCH /api/v1/auth/me` (نام و ایمیل خود کاربر؛ رمز فعلی و نشست لازم است) | حساب‌ها |
| `GET/POST /api/v1/auth/tokens`، `DELETE /api/v1/auth/tokens/{id}` | توکن‌های API (فقط با نشست) |
| `GET/POST /api/v1/tenants`، `GET /api/v1/t/{slug}` | فضاهای کار |
| `GET /api/v1/t/{slug}/members`، `PATCH/DELETE .../members/{user_id}` | اعضا و نقش‌ها |
| `POST /api/v1/t/{slug}/invites`، `POST /api/v1/invites/accept` | دعوت‌نامه‌ها |
| `GET /api/v1/t/{slug}/notifications`، `POST .../notifications/{id}/read` | صندوق اعلان درون‌برنامه |
| `GET /api/v1/t/{slug}/events?kinds=crm.,sotun.` | رویدادهای زنده (Server-Sent Events)؛ `kinds` فهرستی از پیشوندهاست |
| `GET /api/v1/t/{slug}/meta` | تعریف برنامه، مدل، نما و گردش‌کار برای کلاینت‌های رابط کاربری |
| `GET /api/v1/capabilities` | همه‌ی قابلیت‌ها با JSON Schema |
| `POST /api/v1/cap/{id}` و `POST /api/v1/t/{slug}/cap/{id}` | صدا زدن هر قابلیت با شناسه |
| `GET /api/openapi.json` | OpenAPI 3.1 همه‌ی موارد بالا و هر مسیر مدل |

### مسیرهای مدل

`/api/v1/t/{slug}/{app}/{model}`

| درخواست | کار | نکته |
|---|---|---|
| `GET /` | فهرست | پارامترها: `filter` (JSON)، `q` (جست‌وجوی متن کامل؛ مدل باید `fulltext` داشته باشد)، `sort` (‏`name`، `-created_at`)، `limit` (پیش‌فرض ۵۰، حداکثر ۲۰۰)، `cursor`، `include_archived`، `fields` |
| `POST /` | ساختن | بدنه شیء فیلدهاست؛ پاسخ `201` به‌علاوه‌ی `ETag` |
| `GET /{id}` | خواندن | `ETag` نسخه‌ی رکورد است |
| `PATCH /{id}` | به‌روزرسانی | نسخه‌ای را که خوانده‌اید بفرستید: `If-Match: "3"` یا `?version=3`؛ نسخه‌ی کهنه `412 record.version_conflict` می‌شود |
| `DELETE /{id}` | حذف یا بایگانی | همان قاعده‌ی نسخه |
| `POST /{id}/restore` | بازیابی رکورد بایگانی‌شده | مدل‌هایی با `archive: true` |

</div>

```bash
T="Authorization: Bearer $SOTUN_TOKEN"; B=http://127.0.0.1:8700/api/v1/t/demo
curl -s -H "$T" "$B/crm/company?limit=5&sort=-created_at"
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST "$B/crm/company" -d '{"name":"Acme Ltd"}'
curl -s -G -H "$T" "$B/crm/deal" --data-urlencode 'filter={"stage":"won","amount":{"gte":"1000"}}'
```

<div dir="rtl">

پول و اعداد اعشاری در JSON **رشته** هستند (`"1234.50"`)، هرگز عدد اعشاری شناور نیستند. زبان پالایه در `definition-reference.md` آمده است.

### صدا زدن قابلیت با شناسه

برای هر چیزی که CRUD ساده نیست: گذارهای گردش‌کار، گزارش، درون‌ریزی و برون‌بری. بدنه همان ورودی قابلیت است. توجه کنید که فعل‌های CRUD در اینجا `{fields: {...}}` می‌گیرند، برخلاف مسیر REST که بدنه خودِ فیلدهاست.

</div>

```bash
C="$B/cap"
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.company.create -d '{"fields":{"name":"Acme Ltd"}}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.company.list -d '{"limit":10}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.report.pipeline -d '{}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.deal.win -d '{"id":"<uuid>","fields":{"amount":"5000.00"}}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST $C/crm.company.import \
  -d '{"format":"json","data":[{"name":"A"},{"name":"B"}],"mode":"upsert","key":"name"}'
```

<div dir="rtl">

برای اینکه تکرار یک فرمان بی‌خطر باشد، `Idempotency-Key: <string>` را روی آن بفرستید.

### رویدادهای زنده

</div>

```bash
curl -N -H "$T" "$B/events?kinds=crm.deal."
```

<div dir="rtl">

نام رویدادها شبیه `crm.deal.created.v1`، `crm.deal.deal_won.v1` و `crm.deal.transitioned.v1` است.

## MCP (برای عامل‌ها)

ستون یک سرور MCP است. هر قابلیتی که روی در MCP عرضه شده باشد یک ابزار می‌شود که نامش شناسه‌ی قابلیت است با `.` تبدیل‌شده به `__` (`crm__deal__create`) و JSON Schema آن، شمای ورودی ابزار است. عامل منابعی هم می‌گیرد: `sotun://apps`، `sotun://apps/{app}`، `sotun://capabilities` و `sotun://docs/agent-guide`.

**Streamable HTTP** (بدون حالت): `POST /mcp` (سراسری) یا `POST /mcp/{slug}` (داخل یک فضای کار).

</div>

```bash
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST http://127.0.0.1:8700/mcp/demo \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
curl -s -H "$T" -H 'Content-Type: application/json' -XPOST http://127.0.0.1:8700/mcp/demo \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"crm__company__list","arguments":{"limit":3}}}'
```

<div dir="rtl">

فراخوانی ناموفق ابزار یک نتیجه‌ی عادی با `isError: true` برمی‌گرداند و problem+json به‌صورت متن در آن است، تا عامل دلیل را بخواند و ورودی‌اش را درست کند.

**پل stdio** برای کلاینت‌هایی که یک فرمان را اجرا می‌کنند (Claude Desktop، Cursor، Claude Code):

</div>

```json
{ "mcpServers": { "sotun": {
    "command": "sotun",
    "args": ["--server", "http://127.0.0.1:8700", "mcp", "--tenant", "demo"],
    "env": { "SOTUN_TOKEN": "stn_..." } } } }
```

<div dir="rtl">

پل درخواست‌ها را به سرور در حال اجرا می‌فرستد، پس عامل هرگز به پایگاه داده دسترسی ندارد. عامل با دسترسی‌های صاحب توکن کار می‌کند: به عامل توکنِ جدا برای کاربری با نقش محدود بدهید (سیاست‌ها می‌توانند قابلیت‌ها را روی دَرهای `mcp` و `ai` هم `forbid` کنند). نقطه‌ی MCP هدر `Origin` را با میزبان درخواست یا `SOTUN_PUBLIC_URL` می‌سنجد تا یک صفحه‌ی وب نتواند آن را هدایت کند.

`docs/agent-guide.md` را بخوانید (به‌صورت `sotun://docs/agent-guide` هم ارائه می‌شود): برای خودِ عامل نوشته شده است.

## CLI

</div>

```text
sotun serve | migrate | doctor            run and maintain the server
sotun validate [dir]                      check app definitions, every problem at once
sotun new <app>                           scaffold an app folder
sotun plan [--tenant uuid | --fresh]      print the DDL a migration would run
sotun gen openapi [-o file]               OpenAPI without a database
sotun caps                                list capabilities
sotun call <capability> [--tenant t] --json '{...}'
sotun login --email you@x.com             prints a session token (password: SOTUN_PASSWORD or --password-stdin)
sotun token create|list|revoke            API tokens
sotun mcp [--tenant ...]                  MCP over stdio
```

<div dir="rtl">

حالت محلی (بدون `--server`) مستقیم با پایگاه داده و در نقش اپراتور کار می‌کند و هر دو نشانی پایگاه داده را لازم دارد. حالت راه دور (`--server URL` یا `SOTUN_SERVER` به‌همراه `--token` یا `SOTUN_TOKEN`) از راه HTTP و با هویت کاربرِ توکن کار می‌کند. `--json` هر فرمانی را وادار می‌کند JSON چاپ کند.

سرورهای `https://` با `curl` سیستم صدا زده می‌شوند (کتابخانه‌ی TLS درون فایل اجرایی نیست).

</div>
