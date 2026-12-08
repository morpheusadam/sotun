<div dir="rtl">

# شروع کار

این صفحه شما را از یک ماشین خالی به یک ستونِ در حال اجرا با برنامه‌ی نمونه‌ی CRM می‌رساند و سه راه گفت‌وگو با آن را نشان می‌دهد. حدود ۱۵ دقیقه، که بیشترش کامپایل است.

## پیش‌نیازها

- لینوکس (یا macOS) با **Rust نسخه‌ی ۱.۹۰ یا بالاتر** (edition 2024)، `git` و **PostgreSQL نسخه‌ی ۱۶ یا بالاتر** که روی همین ماشین در دسترس باشد. اگر Postgres ندارید، بخش «هنوز Postgres ندارم» را ببینید.
- Node 22 به بالا و `pnpm` فقط اگر می‌خواهید برنامه‌ی وب در پوشه‌ی `web/` را بسازید یا روی آن کار کنید.
- ۴ گیگابایت رم کافی است. خود سرور حدود ۵۰ مگابایت مصرف می‌کند.

## ۱. ساختن

</div>

```bash
git clone https://github.com/morpheusadam/sotun && cd sotun
cargo build --release -p sotun-cli -j 4          # target/release/sotun، حدود ۲ دقیقه
```

<div dir="rtl">

برای توسعه از `cargo build --workspace -j 4` و `./target/debug/sotun` استفاده کنید.

## ۲. پایگاه داده

ستون از دو نقش PostgreSQL استفاده می‌کند. این عمدی است و جداسازی مستأجرها بر آن بنا شده:

| نقش | کاربرد | دسترسی |
|---|---|---|
| `sotun_owner` | مهاجرت‌ها و ساختن جدول هر مستأجر (`sotun migrate`) | مالک طرح `sotun` و پایگاه داده است، **بدون** `BYPASSRLS` |
| `sotun_app` | هر کار دیگر در زمان اجرا | فقط ورود، نمی‌تواند طرح را تغییر دهد، **بدون** `BYPASSRLS`، تابع امنیت سطح ردیف |

اسکریپت `tools/setup_db.sh` هر دو نقش و پایگاه داده‌ی `sotun` را می‌سازد و دو نشانی اتصال را در `.env` می‌نویسد. گذرواژه‌ی ابرکاربر PostgreSQL را از ورودی استاندارد می‌خواند:

</div>

```bash
tools/setup_db.sh < /path/to/superuser-password-file
```

<div dir="rtl">

> `tools/setup_db.sh` را فقط از مخزنی اجرا کنید که می‌خواهید پیکربندی شود. گذرواژه‌ی نقش‌های موجود را از `.env` همان مخزن برمی‌دارد؛ اگر پیدا نکند گذرواژه‌ی تازه می‌سازد و دو نقش را روی آن خوشه بازنشانی می‌کند. اجرای یک رونوشت از مخزن روی خوشه‌ای که مخزن دیگری از آن استفاده می‌کند، گذرواژه‌ها را زیر دست آن عوض می‌کند.

اگر می‌خواهید دستی انجام دهید، فایل `packaging/postgres-init/01-sotun-roles.sh` همین SQL را دارد.

### هنوز Postgres ندارم

</div>

```bash
tools/dev_db.sh            # یک Postgres 16 موقت در podman بدون root روی 127.0.0.1:55432، یا یک خوشه‌ی initdb محلی
```

<div dir="rtl">

این فقط برای توسعه است. برای هر چیز واقعی از `packaging/compose.yaml` استفاده کنید ([deployment.md](deployment.md)).

## ۳. پیکربندی و راه‌اندازی

</div>

```bash
cp .env.example .env       # اگر setup_db.sh نوشته باشد لازم نیست
$EDITOR .env               # SOTUN_DATABASE_URL (sotun_app) و SOTUN_OWNER_DATABASE_URL (sotun_owner)

./target/release/sotun doctor      # پیکربندی، دسترسی به پایگاه داده و برنامه‌های بارگذاری‌شده
./target/release/sotun migrate     # طرح پلتفرم، سپس جدول‌های برنامه‌ی هر فضای کار
./target/release/sotun serve       # http://127.0.0.1:8700
```

<div dir="rtl">

بررسی کنید:

</div>

```bash
curl -s localhost:8700/healthz
curl -s -XPOST localhost:8700/api/v1/cap/sotun.system.ping
```

<div dir="rtl">

سه برنامه‌ی پوشه‌ی `apps/` (`crm`، `accounting`، `portal`) هنگام شروع بارگذاری می‌شوند. `serve` را از پوشه‌ای اجرا کنید که `apps/` دارد (و برای برنامه‌ی وب، `web/dist/`)، یا `SOTUN_APPS_DIR` را بگذارید. تعریف برنامه‌ها فقط هنگام شروع خوانده می‌شود: پس از ویرایش YAML اول `sotun validate`، بعد `sotun migrate` و در پایان راه‌اندازی دوباره.

## ۴. کاربر، فضای کار و داده

**فضای کار** (در کد و API «tenant» نام دارد) واحد جداسازی است: داده‌ی آن در طرح PostgreSQL جداگانه‌ای می‌ماند و از فضای دیگر دیده نمی‌شود.

</div>

```bash
H='Content-Type: application/json'
# ثبت‌نام (گذرواژه دست‌کم ۱۰ نویسه؛ پاسخ یک توکن نشست دارد)
curl -s -XPOST localhost:8700/api/v1/auth/signup -H "$H" \
  -d '{"email":"you@example.com","password":"a long passphrase","display_name":"You"}'

# ورود و نگه‌داشتن توکن
SESSION=$(curl -s -XPOST localhost:8700/api/v1/auth/login -H "$H" \
  -d '{"email":"you@example.com","password":"a long passphrase"}' | python3 -c 'import sys,json;print(json.load(sys.stdin)["token"])')

# ساختن فضای کار
curl -s -XPOST localhost:8700/api/v1/tenants -H "$H" -H "Authorization: Bearer $SESSION" \
  -d '{"slug":"demo","name":"Demo"}'
```

<div dir="rtl">

داده‌ی نمونه را بارگذاری کنید (هر فراخوانی از در همگانی REST می‌گذرد):

</div>

```bash
SOTUN_SERVER=http://127.0.0.1:8700 SOTUN_TOKEN=$SESSION SOTUN_TENANT=demo python3 tools/seed_apps.py crm
```

<div dir="rtl">

یک توکن API بلندمدت برای اسکریپت‌ها و عامل‌ها بسازید (به نشست ورود نیاز دارد؛ توکن API نمی‌تواند توکن بسازد):

</div>

```bash
curl -s -XPOST localhost:8700/api/v1/auth/tokens -H "$H" -H "Authorization: Bearer $SESSION" \
  -d '{"name":"laptop","expires_in_days":90}'     # مقدار stn_... فقط یک بار نمایش داده می‌شود
export SOTUN_TOKEN=stn_...
```

<div dir="rtl">

## ۵. استفاده

</div>

```bash
# REST: فهرست شرکت‌ها
curl -s -H "Authorization: Bearer $SOTUN_TOKEN" 'localhost:8700/api/v1/t/demo/crm/company?limit=5'

# CLI: هر قابلیت با شناسه‌اش
./target/release/sotun --server http://127.0.0.1:8700 call crm.company.list --tenant demo --json '{"limit":5}'

# MCP: عامل را به آن وصل کنید (usage.md)
```

<div dir="rtl">

برنامه‌ی وب: `cd web && pnpm install && pnpm dev` (درگاه ۵۱۷۳، درخواست‌های `/api` را پروکسی می‌کند) یا `web/dist/` ساخته‌شده را از همان سرور سرو کنید. با حسابی که ساخته‌اید وارد شوید.

## بعد از این

| می‌خواهم... | بخوانید |
|---|---|
| API را از کد یا عامل صدا بزنم | [usage.md](usage.md) |
| برنامه‌ی خودم را بسازم | [writing-an-app.md](writing-an-app.md) و سپس [definition-reference.md](definition-reference.md) |
| اجزا را بشناسم | [architecture.md](architecture.md) |
| در محیط واقعی اجرا کنم | [deployment.md](deployment.md) و [security.md](security.md) |
| موتور را با Rust گسترش دهم | [hooks.md](hooks.md) |
| جواب سریع بگیرم | [faq.md](faq.md) |

</div>
