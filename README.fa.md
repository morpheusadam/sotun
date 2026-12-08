<div dir="rtl">

# ستون (Sotun)

موتوری برای ساخت نرم‌افزارهای کسب‌وکار چندمستأجری که هم برای آدم‌ها ساخته شده و هم برای عامل‌های هوش مصنوعی. برنامه را با چند فایل YAML توصیف می‌کنید (مدل، نما، گردش کار، گزارش، دسترسی) و ستون جدول‌ها و مهاجرت‌ها، REST با OpenAPI، دسترسی با امنیت سطح ردیف، ثبت رویداد (audit)، گردش کار، فیلدهای محاسباتی، گزارش، درون‌ریزی و برون‌بری، اعلان و رویداد زنده را برایتان فراهم می‌کند. هر چه YAML نتواند بگوید در یک افزونه‌ی Rust نوشته می‌شود.

هر قابلیت از سه «در» در دسترس است که همه یک بررسی دسترسی مشترک دارند: **HTTP**، **MCP** (برای عامل‌ها) و **CLI**.

> وضعیت: مرحله‌های M1 تا M7 انجام شده است: موتور، سه در، کیت رابط کاربری، برنامه‌های نمونه (CRM، حسابداری، پورتال)، بسته‌بندی و مستندات. این نسخه‌ی سرور با PostgreSQL است. بیشتر M8 هم ساخته شده است: ذخیره‌ساز SQLite توکار (در سطح ذخیره‌ساز؛ `sotun serve` هنوز PostgreSQL می‌خواهد)، نیمه‌ی سرور همگام‌سازی آفلاین، افزونه‌های WASM، ساخت برنامه از روی توضیح از راه MCP، حلقه‌ی `sotun dev` با بارگذاری دوباره، فایل‌ها، جستجوی متنی و کانال‌های ایمیل و وب‌هوک. هنوز ساخته نشده: عامل‌های تعریف‌شده در YAML، ورود با OAuth/OIDC، کانال‌های تلگرام/پیامک/پوش و کلاینت همگام‌سازی. آنچه راستی‌آزمایی شده و آنچه نشده در [docs/STATUS.md](docs/STATUS.md) آمده است. نسخه‌ی انگلیسی: [README.md](README.md).

## شروع سریع (لینوکس، PostgreSQL نسخه‌ی ۱۶ به بالا روی همین ماشین)

</div>

```bash
cargo build --release -p sotun-cli                    # Rust 1.90+، یک فایل اجرایی ۱۳ مگابایتی
tools/setup_db.sh < /path/to/pg-superuser-password    # نقش‌های sotun_owner و sotun_app، پایگاه داده، فایل .env
./target/release/sotun migrate                        # طرح پلتفرم و جدول‌های برنامه‌ها
./target/release/sotun serve                          # http://127.0.0.1:8700
curl -s localhost:8700/healthz
./target/release/sotun caps --json                    # همه‌ی قابلیت‌ها در همه‌ی درها
```

<div dir="rtl">

راهنمای کامل: [docs/fa/getting-started.md](docs/fa/getting-started.md). برای ساختن برنامه‌ی خودتان: [docs/fa/writing-an-app.md](docs/fa/writing-an-app.md).

## اجرا در محیط واقعی

| روش | دستور |
|---|---|
| systemd | `sudo packaging/install.sh` |
| کانتینر همراه Postgres | `podman compose -f packaging/compose.yaml up -d --build` |
| پاد از روی YAML کوبرنتیز | `podman kube play packaging/kube.yaml` |

پیش از باز کردن سرویس روی اینترنت [docs/fa/security.md](docs/fa/security.md) را بخوانید: TLS و محدودیت نرخ ورود کار پروکسی جلوی سرویس است.

## مستندات

فارسی: [docs/fa/README.md](docs/fa/README.md). انگلیسی: [docs/README.md](docs/README.md).

پیش از تغییر کد [AGENTS.md](AGENTS.md) را بخوانید. مجوز: MIT یا Apache-2.0، فایل [LICENSE](LICENSE).

</div>
