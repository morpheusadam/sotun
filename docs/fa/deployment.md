<div dir="rtl">

# استقرار

چهار راه برای اجرای ستون، از ساده‌ترین تا جداسازی‌شده‌ترین. همه‌ی آن‌ها PostgreSQL نسخه‌ی ۱۶ یا بالاتر می‌خواهند و یک پروکسی معکوس جلویشان برای TLS (انتهای همین صفحه).

| راه | کی استفاده کنیم |
|---|---|
| فایل اجرایی روی دستگاه توسعه‌دهنده | آزمودن و نوشتن برنامه. به `getting-started.md` نگاه کنید. |
| سرویس systemd ‏(`packaging/install.sh`) | یک سرور لینوکس، PostgreSQL روی همان ماشین یا نزدیک آن. |
| ایمیج کانتینر با compose | podman یا Docker دارید و پایگاه داده را می‌خواهید در همان مجموعه باشد. |
| پاد با `podman kube play` | همان، ولی به‌صورت YAML کوبرنتیز (راهی به خوشه‌ی واقعی هم هست). |

## ۱. ساخت

</div>

```bash
cargo build --release -p sotun-cli      # target/release/sotun, a single 13 MB binary
cd web && pnpm install && pnpm build    # web/dist, the browser app (optional)
```

<div dir="rtl">

پروفایل release از `opt-level = 3`، LTO نوع thin، ۴ واحد تولید کد و نمادهای حذف‌شده (strip) استفاده می‌کند. ساخت سرد روی ۴ هسته چند دقیقه طول می‌کشد و ساخت افزایشی حدود دو دقیقه. هر بار فقط یک فضای کار را بسازید، چون کامپایلر هر حافظه‌ای را که بدهید می‌گیرد.

## ۲. پایگاه داده

سرور یک پایگاه داده‌ی خالی و دو نقش ورود می‌خواهد. هیچ‌کدام نباید ابرکاربر باشند یا `BYPASSRLS` داشته باشند (به `security.md` نگاه کنید).

**روی پایگاه داده‌ای که خودتان کنترل می‌کنید** یک بار ابزار کمکی را با گذرواژه‌ی ابرکاربر روی ورودی استاندارد اجرا کنید:

</div>

```bash
tools/setup_db.sh < /path/to/superuser-password-file     # writes .env with both URLs, mode 600
```

<div dir="rtl">

> هشدار. `setup_db.sh` فقط از همان مخزنی که فایل `.env` را نوشته است بی‌خطر تکرار می‌شود. اگر آن را از رونوشتِ مخزن و بدون آن `.env` اجرا کنید، گذرواژه‌های تصادفی تازه می‌سازد و گذرواژه‌ی نقش‌های موجود را بازنشانی می‌کند، و سروری که در حال اجراست قفل می‌شود. `.env` را کنار اسکریپت نگه دارید، یا اول نشانی‌ها را جای دیگری کپی کنید.

**دستی**، با یک ابرکاربر:

</div>

```sql
create role sotun_owner with login nobypassrls password '...';
create role sotun_app   with login nobypassrls password '...';
create database sotun owner sotun_owner;
revoke all on database sotun from public;
grant connect on database sotun to sotun_app;
\c sotun
revoke create on schema public from public;
```

<div dir="rtl">

**با مجموعه‌ی کانتینر**، اسکریپت راه‌انداز `packaging/postgres-init/01-sotun-roles.sh` در اولین اجرا همین کار را با سه گذرواژه‌ی `packaging/.env` انجام می‌دهد.

بعد `sotun migrate` (که واحد systemd و ورودی کانتینر اجرایش می‌کنند) طرح `sotun` را می‌سازد، به `sotun_app` دسترسی لازم را می‌دهد، و طرح‌ها و جدول‌های مستأجر برنامه‌های شما را ایجاد می‌کند.

پشتیبان با `pg_dump`. این نسخه کامل است: جز فایل‌های بارگذاری‌شده یا تولیدشده در `SOTUN_DATA_DIR` هیچ وضعیت دیگری وجود ندارد.

</div>

```bash
pg_dump -Fc -h 127.0.0.1 -U sotun_owner sotun > sotun-$(date +%F).dump
```

<div dir="rtl">

## ۳. systemd

</div>

```bash
sudo packaging/install.sh                  # installs to /opt/sotun, user "sotun", unit sotun.service
sudo $EDITOR /etc/sotun/sotun.env          # fill in the two database URLs and SOTUN_PUBLIC_URL
sudo systemctl enable --now sotun
curl -s http://127.0.0.1:8700/healthz
sudo -u sotun /opt/sotun/bin/sotun doctor  # config, database reachability, loaded apps
```

<div dir="rtl">

چیدمان:

| مسیر | محتوا |
|---|---|
| `/opt/sotun/bin/sotun` | فایل اجرایی |
| `/opt/sotun/apps/` | تعریف برنامه‌ها؛ برنامه‌های نمونه یک بار کپی می‌شوند و بعد مال خودتان‌اند |
| `/opt/sotun/web/dist/` | برنامه‌ی مرورگر |
| `/etc/sotun/sotun.env` | پیکربندی (دسترسی 0640، مالک root:sotun) |
| `/var/lib/sotun/` | پوشه‌ی داده (دسترسی 0700) |

واحد پیش از `serve` فرمان `sotun migrate` را اجرا می‌کند (`ExecStartPre`)، پس ارتقا یعنی: ساخت، اجرای دوباره‌ی `install.sh`، و `systemctl restart sotun`. `install.sh` هرگز `sotun.env` یا پوشه‌ی `apps/` موجود را بازنویسی نمی‌کند. `--no-apps` برنامه‌های نمونه را رد می‌کند. `--uninstall` فایل اجرایی، فایل‌های وب و واحد را برمی‌دارد و پیکربندی، داده و برنامه‌ها را نگه می‌دارد.

بدون دسترسی root، `packaging/install.sh --user` یک سرویس کاربری زیر `~/.local/share/sotun` و `~/.config/sotun` نصب می‌کند. اگر می‌خواهید بدون ورود هم بالا بیاید، `loginctl enable-linger $USER` را اجرا کنید.

`DESTDIR=/tmp/stage sudo -E packaging/install.sh` یک نصب سیستمی را داخل یک پوشه آماده می‌کند، برای بسته‌بندی یا اجرای آزمایشی.

جعبه‌شنی را با `systemd-analyze security sotun` بسنجید. افزونه‌های WASM به‌طور پیش‌فرض روی مفسر اجرا می‌شوند و با این جعبه‌شنی سازگارند. فقط اگر `SOTUN_WASM_BACKEND=native` (کامپایلر JIT) گذاشتید، خط `MemoryDenyWriteExecute=yes` را بردارید.

## ۴. کانتینر

ساخت (Containerfile درون ایمیج کامپایل می‌کند، پس میزبان نه Rust لازم دارد نه Node):

</div>

```bash
podman build -f packaging/Containerfile -t localhost/sotun:latest .
```

<div dir="rtl">

مرحله‌ها: Node کار `web/dist` را می‌کند، Rust فایل اجرایی را می‌سازد، و یک زمان اجرای `debian:bookworm-slim` فایل اجرایی، برنامه‌های نمونه، فایل‌های وب و `curl` برای بررسی سلامت را نگه می‌دارد. با کاربر بدون امتیاز ۱۰۰۰۱ اجرا می‌شود. داده در حجم `/data` است. درگاه پیش‌فرض ۸۷۰۰ است.

ورودی کانتینر `SOTUN_APP_PASSWORD`، `SOTUN_OWNER_PASSWORD` و `SOTUN_DB_HOST` را به دو نشانی پایگاه داده تبدیل می‌کند (پس خودتان لازم نیست آن‌ها را URL-encode کنید؛ گذرواژه‌ی سازگار با URL مثل `openssl rand -hex 24` بگذارید)، تا ۲۰ بار منتظر آماده‌شدن پایگاه داده برای migrate می‌ماند و بعد سرور را بالا می‌آورد. هر آرگومان اول دیگری به CLI می‌رود: `podman run --rm localhost/sotun doctor`.

### Compose

</div>

```bash
cp packaging/.env.example packaging/.env        # set the three passwords: openssl rand -hex 24
podman compose -f packaging/compose.yaml up -d --build      # or: docker compose -f ...
podman compose -f packaging/compose.yaml exec sotun sotun doctor
```

<div dir="rtl">

این مجموعه Postgres 16 دارد (بدون درگاه منتشرشده) و ستون روی `127.0.0.1:8700`. کانتینر ستون با سیستم فایل ریشه‌ی فقط‌خواندنی، یک `/tmp` از نوع tmpfs، همه‌ی capabilityها حذف‌شده و `no-new-privileges` اجرا می‌شود. برای استفاده از برنامه‌های خودتان به‌جای نمونه‌ها، خط bind mount یعنی `../apps:/app/apps:ro,z` را از حالت توضیح دربیاورید.

### پاد از YAML کوبرنتیز

</div>

```bash
$EDITOR packaging/kube.yaml      # replace the three CHANGE_ME values, each with its own `openssl rand -hex 24`
podman kube play packaging/kube.yaml
podman kube down packaging/kube.yaml            # stop it; volumes are kept
```

<div dir="rtl">

`packaging/kube.yaml` یک Secret، یک ConfigMap با اسکریپت ساخت نقش‌ها، دو درخواست حجم (`sotun-pgdata` با ۱۰ گیبی‌بایت و `sotun-data` با ۵ گیبی‌بایت) و یک Pod با دو کانتینر `postgres:16` و `sotun` دارد که localhost را مشترک‌اند. فقط درگاه ۸۷۰۰ را روی 127.0.0.1 منتشر می‌کند. ایمیج `localhost/sotun:latest` باید از قبل وجود داشته باشد (`imagePullPolicy: Never`)؛ روی خوشه‌ی واقعی ایمیج را به یک رجیستری بفرستید و آن فیلد را عوض کنید. سه مقدار CHANGE_ME (‏`postgres-password`، `owner-password`، `app-password`) باید سه رمز متفاوت باشند؛ فایلی را که مقدار واقعی دارد در کنترل نسخه نگذارید.

## ۵. پیکربندی

| متغیر | پیش‌فرض | معنی |
|---|---|---|
| `SOTUN_DATABASE_URL` | ندارد | نشانی زمان اجرا، نقش `sotun_app`. الزامی. |
| `SOTUN_OWNER_DATABASE_URL` | ندارد | نشانی مهاجرت، نقش `sotun_owner`. فقط `migrate` لازمش دارد. |
| `SOTUN_BIND` | `127.0.0.1:8700` | نشانی و درگاه شنود. |
| `SOTUN_ENV` | `dev` | با `prod` کوکی نشست `Secure` می‌شود (به https یا `http://localhost` نیاز دارد). |
| `SOTUN_PUBLIC_URL` | ندارد | نشانی‌ای که کاربران باز می‌کنند. در پیوند دعوت‌نامه و اعلان و در بررسی مبدأ MCP به کار می‌رود. |
| `SOTUN_DATA_DIR` | `./data` | فایل‌هایی که موتور می‌نویسد. |
| `SOTUN_APPS_DIR` | `./apps` | جایی که پوشه‌ی برنامه‌ها خوانده می‌شود. |
| `SOTUN_DB_POOL_MAX` | `20` | بیشترین تعداد اتصال پایگاه داده در استخر. |
| `SOTUN_REQUEST_TIMEOUT_SECS` | `60` | درخواستی که بیشتر طول بکشد با `408` پاسخ داده می‌شود. |
| `SOTUN_BODY_LIMIT_BYTES` | `8388608` | بزرگ‌ترین بدنه‌ی درخواست (۸ مگابایت). بدنه‌ی بزرگ‌تر `400 request.invalid_json` می‌شود، نه 413. |
| `SOTUN_WASM_BACKEND` | `interpreter` | پس‌زمینه‌ی افزونه‌های WASM: `interpreter` (پیش‌فرض، با `MemoryDenyWriteExecute` سازگار) یا `native` (JIT سریع‌تر، آن خط را بردارید). مقدار دیگر جلوی راه‌افتادن را می‌گیرد. |
| `SOTUN_BODY_LIMIT_BYTES` | `8388608` | بزرگ‌ترین بدنه‌ی درخواست (۸ مگابایت). بدنه‌ی بزرگ‌تر `400 request.invalid_json` می‌شود، نه 413. آپلود از راه `/cap` یا MCP با base64 حدود یک‌سوم بزرگ‌تر از خود فایل است؛ اگر فایل‌های کامل (تا `SOTUN_FILES_MAX_BYTES`) باید از این درها بروند، این حد را حدود ۱٫۴ برابر کنید. |
| `SOTUN_FILES_BACKEND` | `local` | ‏`local` (دیسک) یا `s3` (هر انبار سازگار با S3، به‌سبک path). |
| `SOTUN_FILES_DIR` | `<SOTUN_DATA_DIR>/files` | پوشه‌ی انبار محلی؛ همراه پایگاه داده پشتیبان بگیرید. |
| `SOTUN_FILES_MAX_BYTES` | `10485760` | بیشترین حجم آپلود برای نوع‌هایی غیر از صدا و ویدیو (۱۰ مگابایت)؛ بزرگ‌تر از آن `413 file.too_large` است. مسیر خام فایل جریانی است و `SOTUN_BODY_LIMIT_BYTES` و مهلت درخواست را نادیده می‌گیرد (اگر ۶۰ ثانیه داده‌ای نرسد قطع می‌کند). سقف حجم proxy جلوی سرور را هم بالا ببرید. |
| `SOTUN_FILES_MAX_MEDIA_BYTES` | `209715200` | بیشترین حجم آپلود `audio/*` و `video/*` (۲۰۰ مگابایت). با backend از نوع S3 فایل اول در پوشهٔ موقت سیستم نوشته می‌شود. |
| `SOTUN_FILES_ALLOWED_TYPES` | تصویر، pdf، متن، csv، json، zip، آفیس | فهرست نوع‌های رسانه با ویرگول؛ `image/*` کار می‌کند. هر چیز دیگر `415 file.type_not_allowed` است. |
| `SOTUN_FILES_S3_ENDPOINT` و `_BUCKET` و `_ACCESS_KEY` و `_SECRET_KEY` | ندارد | با `SOTUN_FILES_BACKEND=s3` لازم‌اند؛ ‏`_REGION` (پیش‌فرض `us-east-1`) و `_PREFIX` اختیاری‌اند. |
| `SOTUN_SMTP_URL` و `SOTUN_SMTP_FROM` | خاموش | هر دو را بگذارید تا کانال اعلان `email` روشن شود. |
| `SOTUN_WEBHOOK_URL` و `SOTUN_WEBHOOK_SECRET` | خاموش | هر دو را بگذارید تا کانال `webhook` روشن شود. فقط https (برای localhost هم http)؛ راز حداقل ۱۶ نویسه است و بدنه را امضا می‌کند. |
| `RUST_LOG` | `info` | پالایه‌ی گزارش، مثلاً `info,sqlx=warn,tower_http=info`. |

فقط برای خط فرمان: `SOTUN_SERVER` (نشانی سرور)، `SOTUN_TOKEN` (توکن API) و `SOTUN_PASSWORD` (برای اسکریپت‌های `login --password-stdin`).

مقدارهای ثابت: زمان‌بر پرس‌وجو ۱۵ ثانیه، زمان‌بر گرفتن اتصال از پایگاه داده ۵ ثانیه، طول نشست ۳۰ روز.

### اندازه‌ی استخر

هر درخواستِ در حال اجرا برای تراکنشش یک اتصال نگه می‌دارد. در آزمایش ما، استخر ۲۰تایی روی ۴ هسته حدود ۶۰۰ درخواست در ثانیه از فهرست‌های ۵۰ ردیفی را پاسخ داد (`performance.md`). `SOTUN_DB_POOL_MAX` را فقط وقتی بالا ببرید که PostgreSQL جا داشته باشد: مجموع روی همه‌ی فرایندهای ستون باید زیر `max_connections` منهای حاشیه‌ای برای نشست‌های مدیر و گام مهاجرت بماند.

## ۶. TLS، محدودیت نرخ، هدرها

فایل اجرایی HTTP ساده می‌گوید. جلویش Caddy، nginx، Traefik یا متعادل‌کننده‌ی ابری بگذارید. یک Caddyfile کمینه:

</div>

```
sotun.example.com {
    encode zstd gzip
    reverse_proxy 127.0.0.1:8700
}
```

<div dir="rtl">

کارهایی که پروکسی باید بکند:

- TLS را پایان دهد و http را به https ببرد. `SOTUN_ENV=prod` و `SOTUN_PUBLIC_URL=https://...` را بگذارید.
- `POST /api/v1/auth/login` و `/api/v1/auth/signup` را محدود کند (موتور شکست‌ها را نمی‌شمارد). مثلاً در nginx: `limit_req_zone $binary_remote_addr zone=login:10m rate=10r/m;` و `limit_req zone=login burst=5 nodelay;` روی آن دو مسیر.
- `Host` و `X-Forwarded-For` را بدون تغییر رد کند. جریان رویدادهای سرور (`GET /api/v1/t/{slug}/events`) را بافر نکند: در nginx برای آن مسیر `proxy_buffering off;`.
- زمان‌بر درخواست پروکسی را برابر یا بیشتر از `SOTUN_REQUEST_TIMEOUT_SECS` نگه دارید.

خط فرمان مثل هر کلاینت دیگری روی https کار می‌کند: `sotun --server https://sotun.example.com ...`.

## ۷. بهره‌برداری

| کار | فرمان |
|---|---|
| زنده است؟ | `curl -s http://127.0.0.1:8700/healthz` |
| بررسی سریع (پیکربندی، دسترسی به پایگاه داده، بارگذاری برنامه‌ها) | `sotun doctor` |
| نقش‌ها امن‌اند؟ | `psql -c "select rolname, rolsuper, rolbypassrls from pg_roles where rolname like 'sotun_%'"` باید `f` و `f` نشان بدهد |
| اعتبارسنجی تعریف‌ها پیش از استقرار | `sotun validate apps/` |
| دیدن DDL یک فضای کار یا فضای کار تازه | `sotun plan --tenant <workspace uuid>` یا `sotun plan --fresh` |
| اعمال مهاجرت‌ها | `sotun migrate` (برای یک فضای کار `--tenant <uuid>`، برای نادیده‌گرفتن برنامه‌ها `--platform-only`، و `--allow-destructive` فقط پس از خواندن برنامه) |
| گزارش‌ها | `journalctl -u sotun -f` یا `podman logs -f <container>` |
| ارتقا | ساخت، `install.sh` یا `podman build`، راه‌اندازی مجدد؛ مهاجرت‌ها در شروع اجرا می‌شوند |
| پشتیبان | `pg_dump -Fc` به‌علاوه‌ی رونوشت `SOTUN_DATA_DIR` |
| بازیابی | `pg_restore -d sotun --clean --if-exists --no-owner`، بعد `sotun migrate` و `sotun doctor` |

`sotun plan --fresh` را از داخل مخزن (یا پوشه‌ای که `apps/` دارد) اجرا کنید: از پوشه‌ی کاری دیگر ممکن است برنامه‌ها را پیدا نکند.

حذف‌ها (جدول، ستون، قید) را `migrate` اجرا نمی‌کند: در برنامه می‌مانند تا `--allow-destructive` بدهید. پیش از آن یک نسخه‌ی پشتیبان بگیرید.

## چه چیزی راستی‌آزمایی شده و چه چیزی نه

روی Fedora (چهار هسته، podman بدون root) با PostgreSQL 18 آزموده شده: فایل اجرایی release، واحدهای systemd سیستمی و کاربری، `install.sh` (به‌صورت staged) و بارسنجی `performance.md`. همچنین بررسی شده است: `cargo build --locked` (Containerfile با `--locked` می‌سازد) موفق است، `entrypoint.sh` از `sh -n` می‌گذرد و `compose.yaml` و `kube.yaml` به‌عنوان YAML درست خوانده می‌شوند.

**راستی‌آزمایی نشده: تصویر کانتینر هرگز ساخته نشد و فایل‌های compose و kube هرگز اجرا نشدند.** ماشینی که این نسخه را ساخت فقط از راه یک پروکسی کند به Docker Hub می‌رسد و تصویرهای پایه‌ی `node` و `rust` کامل دانلود نشدند. فایل‌های کانتینر با همان طراحی نصب بومیِ آزموده‌شده نوشته شده‌اند، اما نخستین `podman build` روی ماشین خودتان را آزمون واقعی بدانید و اگر چیزی شکست گزارش کنید. compose و kube به PostgreSQL 16 قفل شده‌اند؛ آزمون‌های بومی روی PostgreSQL 18 بود.

</div>
