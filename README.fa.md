<div dir="rtl">

# ستون (Sotun)

موتوری برای ساخت نرم‌افزارهای کسب‌وکار چندمستأجری (هم‌رده‌ی Odoo و ERPNext) که از اول برای
عامل‌های هوش مصنوعی طراحی شده است. برنامه را با فایل‌های YAML تعریف می‌کنید (مدل‌ها، دسترسی‌ها،
گردش کار، نماها، گزارش‌ها) و ستون جدول‌ها، مهاجرت پایگاه داده، REST و OpenAPI، دسترسی، ثبت
رویداد (audit)، گردش کار، نماها، گزارش‌ها، ورود و خروج داده، اعلان‌ها و رویدادهای زنده را می‌سازد.
هر قابلیت از سه در قابل دسترسی است: **HTTP**، **MCP** (برای عامل‌ها) و **CLI**.

> وضعیت: **مرحله‌ی M1 تمام شده** (اسکلت، هسته، ماژول‌های پلتفرم، سرور، CLI، پوسته‌ی وب).
> مراحل M2 تا M7 در [docs/ROADMAP.md](docs/ROADMAP.md) آمده است.

## شروع سریع

</div>

```bash
cargo build --workspace -j 4
tools/setup_db.sh < /path/to/pg-superuser-password
./target/debug/sotun migrate
./target/debug/sotun serve        # http://127.0.0.1:8700
```

<div dir="rtl">

رابط وب از اول دو زبانه است (انگلیسی و فارسی راست‌به‌چپ). جزئیات معماری در
[docs/architecture.md](docs/architecture.md) و قواعد کار در [AGENTS.md](AGENTS.md) است.

</div>
