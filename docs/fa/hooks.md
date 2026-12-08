<div dir="rtl">

# قلاب‌ها و گسترش ستون

YAML بیشترِ یک برنامه را پوشش می‌دهد. جایی که کافی نیست، ستون را **با Rust** گسترش می‌دهید: افزونه‌ای می‌نویسید که درون فایل اجرایی کامپایل می‌شود. این صفحه می‌گوید امروز چه ممکن است و چه نه.

## امروز چه وجود دارد

| نیاز | راه |
|---|---|
| فیلد محاسبه‌شده | عبارت `compute:` در مدل (بدون کد). به `definition-reference.md` نگاه کنید. |
| واکنش به یک تغییر | قاعده‌ی `notifications/*.yaml` روی یک رویداد، یا رویدادگیر Rust (پایین‌تر). |
| قاعده پیش از تغییر حالت | `guard`، `require` و `roles` در گردش‌کار. |
| اجرای چیزی طبق زمان‌بندی | `jobs/*.yaml` که هر قابلیتی را صدا می‌زند. |
| قاعده یا پر کردن فیلد پیش/پس از نوشتن، بدون بازسازی | افزونه‌ی WASM (`plugins/<key>.yaml`)، به `plugins.md` نگاه کنید. |
| کنش تازه (هر منطقی) | افزونه‌ی Rust که یک **قابلیت** ثبت می‌کند. بعد روی REST، MCP و CLI ظاهر می‌شود. |
| منطق دسترسی سفارشی | یک `Authorizer` به زبان Rust (یا سیاست‌ها در YAML). |
| کانال اعلان تازه | یک `Notifier` به زبان Rust (ایمیل، پیامک، تلگرام و ...). |

## چه چیزی هنوز وجود ندارد

قلاب `before`/`after` روی نوشتن و گذارهای گردش‌کار **با WASM** وجود دارد (`plugins.md`): افزونه‌ی در جعبه‌شنی که کنار YAML برنامه می‌نشیند و بدون بازسازی سرور فیلد پر می‌کند، نوشتن را رد می‌کند و رکوردهای دیگر را می‌خواند. چیزهایی که هنوز نیست: قلاب به زبان YAML یا جاوااسکریپت، و قابلیت تازه (کنش REST/MCP/CLI) که یک افزونه‌ی WASM تعریف کند. قابلیت تازه هنوز یعنی افزونه‌ی Rust که بازسازی می‌خواهد. راه‌های دیگر برای رفتار بدون Rust: نگهبان و `set` در گردش‌کار، فیلدهای محاسبه‌شده، قاعده‌های اعلان، کارهای زمان‌بندی‌شده، و صدا زدن ستون از یک برنامه‌ی بیرونی از راه REST، MCP یا CLI (یک جریان n8n یا یک اسکریپت کوچک که مشترک `/events` است خوب کار می‌کند).

## نوشتن یک افزونه

افزونه `sotun_kernel::Plugin` را پیاده می‌کند. مقدار `manifest().id` آن **پیشوند مالک** هر چیزی است که ثبت می‌کند: قابلیت‌ها باید `<owner>.<aggregate>.<verb>` نام بگیرند و ثبت‌کننده هر مالک دیگری را رد می‌کند. افزونه فقط می‌تواند به پلتفرم و افزونه‌هایی که در `depends_on` فهرست کرده وابسته باشد؛ افزونه‌ها هرگز یکدیگر را import نمی‌کنند.

</div>

```rust
use sotun_kernel::{CapabilityDescriptor, Manifest, Plugin, Registrar, Tier, handler};
use sotun_types::Result;
use serde_json::json;

pub struct Shelf;

impl Plugin for Shelf {
    fn manifest(&self) -> Manifest {
        Manifest { id: "shelf".into(), version: "0.1.0".into(), title: "Shelf tools".into(), depends_on: vec![] }
    }

    fn build(&self, r: &mut Registrar) -> Result<()> {
        // A command: changes data, so it has a tier (Draft, Post or Admin).
        r.capability(
            CapabilityDescriptor::command(
                "shelf.book.tidy", "Tidy the shelf", Tier::Draft,
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            )
            .describe("Re-sort the shelf. Safe to repeat.")
            .idempotent(),
            handler(|ctx, _input| async move {
                // ctx.principal is who is calling; ctx.resource::<PgPool>() is the pool.
                // Open a scoped transaction with sotun_db::begin(&pool, &ctx.principal).
                Ok(json!({ "ok": true }))
            }),
        );
        Ok(())
    }
}
```

<div dir="rtl">

افزونه را همان‌جا که سرور سرهم می‌شود ثبت کنید (`sotun-server`، ‏`KernelBuilder::plugin(...)`). قاعده‌ها:

- در `build` ورودی/خروجی نباشد. کار را درون handlerها انجام دهید.
- هر خواندن و نوشتن پایگاه داده برای داده‌ی مستأجر از `sotun_db::begin` می‌گذرد که کاربر و فضای کار را برای امنیت سطح ردیف می‌گذارد. برای درخواست‌ها هرگز از اتصال مالک استفاده نکنید.
- هسته پیش از handler شما مجوزدهنده را اجرا می‌کند، پس قابلیت شما هم مثل هر قابلیت دیگر زیر سیاست‌هاست.
- به هر قابلیت یک JSON Schema و یک `describe` تک‌خطی بدهید: عامل هوش مصنوعی همین را می‌خواند.
- پرس‌وجوها (`CapabilityDescriptor::query`) باید تکرارپذیر و بی‌خطر باشند؛ فرمان‌ها یک tier دارند.

## واکنش به رویدادها

</div>

```rust
r.on_event("shelf-audit", "library.book.lost.v1", event_handler(|ctx, ev| async move {
    // ev.kind, ev.tenant_id, ev.payload ({app, model, id, version})
}));
```

<div dir="rtl">

الگو یا `*` است (هر رویداد) یا یک پیشوند: `library.book.` همه‌ی رویدادهای آن مدل را می‌گیرد، و یک نام کامل مثل `library.book.lost.v1` همان یک رویداد را. رویدادها **پس از کامیت** منتشر می‌شوند، پس handler هرگز داده‌ای را که برگشت خورده نمی‌بیند. handlerها یک زمینه‌ی درونی می‌گیرند؛ شکست‌ها ثبت می‌شوند و تغییر اصلی را برنمی‌گردانند.

## نقطه‌های توسعه

یک افزونه می‌تواند یک نقطه‌ی نام‌دار باز کند که دیگران پرش کنند: `r.extension_point("name", ExtensionMode::Add)` یا `Exclusive`، و بعد `r.extend::<T>("name", "key", value)`. مصرف‌کننده سهم‌ها را با `kernel.extensions().get::<T>("name")` می‌خواند. پرکردن نقطه‌ای که کسی اعلام نکرده، یا پرکردن یک کلید دو بار در نقطه‌ی `Exclusive`، خطایی است که هنگام ساختن هسته گزارش می‌شود.

## Authorizer

`Authorizer::authorize(&self, ctx, cap) -> Result<()>` تعیین می‌کند یک کاربر اجازه‌ی اجرای یک قابلیت را دارد یا نه. پیش‌فرض، `PolicySet` مبتنی بر YAML از `sotun-authz` است. اگر قاعده‌هایی لازم دارید که YAML نمی‌تواند بگوید، آن را با `KernelBuilder::authorizer(...)` عوض یا دور آن بپیچید. `AllowAll` فقط برای آزمون‌هاست.

## Notifier

‏`Notifier { fn channel(&self) -> &'static str; fn send(&self, &Notification) -> BoxFuture<Result<()>> }`. قاعده‌ی اعلان با `channel: email` به‌صورت کار `notify.deliver` در صف می‌رود (با تلاش دوباره و عقب‌نشینی) و Notifier‌ای که `channel()` آن `email` است تحویلش می‌دهد. سرور `inbox` (درون‌برنامه)، یک notifier گزارش‌نویس و دو کانال اختیاری دارد که تا تنظیم نشوند خاموش‌اند: ‏`email` (‏SMTP: هر دو متغیر `SOTUN_SMTP_URL` و `SOTUN_SMTP_FROM` لازم است) و `webhook` (‏`SOTUN_WEBHOOK_URL` با https یا http روی خود دستگاه، و `SOTUN_WEBHOOK_SECRET` حداقل ۱۶ نویسه). بدنه‌ی وب‌هوک امضا می‌شود: ‏`x-sotun-signature: sha256=<hex HMAC-SHA256 of "{x-sotun-timestamp}.{body}">`. ایمیل به عضو نام‌برده می‌رود، یا اگر قاعده عضوی نام نبرده باشد به همه‌ی اعضای فضای کار (Bcc). پیامک و تلگرام و پوش ساخته نشده‌اند.

## پایداری

این APIها جوان‌اند. نام‌ها و امضاها ممکن است بین مایل‌استون‌ها عوض شوند؛ `DECISIONS.md` دلیلش را ثبت می‌کند. افزونه را کوچک نگه دارید و صدا زدن پلتفرم را در یک ماژول بپیچید تا تغییر فقط یک فایل را درگیر کند.

</div>
