<div dir="rtl">

# نوشتن یک برنامه

برنامه یک پوشه از فایل‌های YAML است. شما SQL، مسیر، فرم یا بررسی دسترسی نمی‌نویسید: ستون از روی پوشه جدول، قابلیت، مسیر REST، ابزار MCP، OpenAPI و صفحه‌ها را می‌سازد. این راهنمای گام‌به‌گام یک برنامه‌ی کوچک **کتابخانه** می‌سازد. همه‌ی فایل‌های زیر از `sotun validate` رد می‌شوند.

## ۱. ساخت اسکلت

</div>

```bash
sotun new library            # creates apps/library/ (or: sotun new library --dir /path)
```

<div dir="rtl">

یا پوشه را با دست بسازید. چیدمان:

</div>

```text
apps/library/
  app.yaml
  models/book.yaml
  workflows/book.yaml
  views/book_list.yaml  book_form.yaml  book_kanban.yaml
  reports/by_status.yaml
  notifications/lost.yaml
  jobs/            (optional)
  policies.yaml
  seed/            (optional sample data, loaded by tools/seed_apps.py)
```

<div dir="rtl">

هر چیز یک فایل؛ نام فایل (بدون `.yaml`) کلیدش است. همه‌ی این‌ها را می‌شود درون‌خطی در `app.yaml` هم نوشت.

## ۲. برنامه و مدلش

</div>

```yaml
# app.yaml
app: library
version: 0.1.0
title: { en: Library, fa: کتابخانه }
```

```yaml
# models/book.yaml
title: { en: Book, fa: کتاب }
title_plural: { en: Books, fa: کتاب‌ها }
display: title                 # the field that names a record in lists and links
sort: [title]
fields:
  title:  { type: string, required: true, max: 200, label: { en: Title, fa: عنوان } }
  isbn:   { type: string, unique: true, max: 20 }
  price:  { type: money, min: 0 }
  copies: { type: int, default: 1, min: 0 }
  status: { type: enum, values: [available, lent, lost], default: available, readonly: true, index: true }
  value:  { type: money, compute: "round(price * copies, 2)" }     # read only, calculated on read
  notes:  { type: text }
```

<div dir="rtl">

فقط از همین یک فایل این‌ها را می‌گیرید: جدول `library_book` برای هر فضای کار، با ستون‌های `id`، `tenant_id`، `created_at/by`، `updated_at/by`، `archived_at` و `version` که خودکار اضافه می‌شوند، امنیت سطح ردیف، ممیزی، حذف نرم (`archive` به‌طور پیش‌فرض روشن است)، قفل خوش‌بینانه، و قابلیت‌های `library.book.list/get/create/update/delete/restore/export/import` روی REST، MCP و CLI.

نوع فیلدها: `string text email phone url int decimal money bool date datetime enum ref many2many one2many json file`. پول و اعشاری‌ها دقیق‌اند (در JSON رشته). به `definition-reference.md` نگاه کنید.

پیوند میان مدل‌ها با `ref`:

</div>

```yaml
member: { type: ref, to: member, on_delete: restrict }     # many2one
tags:   { type: many2many, to: tag }
```

<div dir="rtl">

## ۳. گردش‌کار

گردش‌کار یک فیلد `enum` را به ماشین حالت تبدیل می‌کند. آن فیلد باید `readonly` باشد (کسی با دست مقدارش را نگذارد) و مقدار پیش‌فرض داشته باشد.

</div>

```yaml
# workflows/book.yaml
model: book
field: status
final: [lost]
transitions:
  lend:      { from: available, to: lent }
  give_back: { from: lent, to: available }
  lose:      { from: [available, lent], to: lost }
```

<div dir="rtl">

هر گذار یک قابلیت است: `library.book.lend`، `library.book.give_back`، `library.book.lose`. هر وقت لازم شد `guard`، `require`، `accept`، `set`، `roles` و `tier` را اضافه کنید (به مرجع نگاه کنید).

## ۴. نماها

نماها به رابط کاربری می‌گویند مدل را چطور نشان بدهد. هرگز آنچه API اجازه می‌دهد را تغییر نمی‌دهند.

</div>

```yaml
# views/book_list.yaml
model: book
type: list
columns: [title, isbn, status, price, copies]
sort: [title]
search: [title, isbn]
```

```yaml
# views/book_form.yaml
model: book
type: form
sections:
  - { title: { en: Book }, fields: [title, isbn, status] }
  - { title: { en: Stock }, fields: [price, copies, notes] }
```

```yaml
# views/book_kanban.yaml
model: book
type: kanban
group_by: status
columns: [title, isbn]
```

<div dir="rtl">

## ۵. گزارش

</div>

```yaml
# reports/by_status.yaml
model: book
title: { en: Books by status }
group_by: [status]
measures:
  books:  { op: count }
  copies: { op: sum, field: copies }
totals: true
```

<div dir="rtl">

این فایل قابلیت `library.report.by_status` می‌شود (از هر دری صدایش بزنید).

## ۶. اعلان و کار زمان‌بندی‌شده

</div>

```yaml
# notifications/lost.yaml
model: book
on: library.book.lost.v1        # a workflow transition emits an event named after its target state
to: [created_by]
title: { en: "Book lost: {title}" }
body:  { en: "{title} was marked lost" }
```

`to` می‌تواند `created_by`، `updated_by`، یک فیلد کاربر یا شناسه‌ی کاربر باشد؛ برای `inbox` و `email` همچنین `members` (همه‌ی اعضای فعال) یا `others` (همه جز سازنده).


```yaml
# jobs/nightly_report.yaml
schedule: "0 6 * * *"            # cron in UTC
capability: library.report.by_status
```

<div dir="rtl">

## ۷. دسترسی‌ها

برای اعضای عادی هیچ چیز به‌طور پیش‌فرض مجاز نیست: شما اجازه می‌دهید.

</div>

```yaml
# policies.yaml
permit:
  - roles: [library.librarian]
    capabilities: [library.*]
  - roles: [member]
    capabilities: ["library.*.list", "library.*.get", library.report.by_status]
forbid:
  - roles: [member]
    capabilities: [library.book.lose]
```

<div dir="rtl">

مالکان و مدیران فضای کار همه‌کاره‌اند. نقش‌ها `owner`، `admin`، `member` یا `<app>.<role>` هستند و با `PATCH /api/v1/t/{slug}/members/{user_id}` و بدنه‌ی `{"roles":["library.librarian"]}` تعیین می‌شوند. سیاست‌ها می‌توانند ردیف‌ها را هم محدود کنند (`when: {owner: true}`) و فیلدها را پنهان (`fields: {deny: [notes]}`).

## ۸. بررسی، مهاجرت، اجرا

</div>

```bash
sotun validate                 # every problem at once, with file path, code and a hint
sotun plan --fresh             # the SQL a new workspace would get
sotun migrate                  # apply it to every existing workspace
sotun serve
```

<div dir="rtl">

اگر اشتباه کرده باشید، اعتبارسنج می‌گوید کجا. غلط تایپی مثل `colums:` با پیشنهاد «منظورتان این بود» رد می‌شود. مهاجرت‌ها به‌طور پیش‌فرض بی‌خطرند: ساختن جدول، افزودن ستون یا شاخص و پهن‌کردن نوع خودکار اجرا می‌شوند؛ حذف‌ها و تغییرهای همراه با از دست رفتن داده برنامه‌ریزی می‌شوند ولی انجام نمی‌شوند، مگر `sotun migrate --allow-destructive` بدهید. برای تغییر نام، روی مدل یا فیلد `renamed_from: old_key` بگذارید تا داده بماند.

### ویرایش با بارگذاری مجدد زنده

</div>

```bash
sotun dev apps/library          # one app folder, or a folder of apps
```

<div dir="rtl">

`sotun dev` سرور را روی `127.0.0.1:8700` بالا می‌آورد، یک فضای کار `dev` می‌سازد (ورود با `dev@sotun.local` و رمز هنگام شروع چاپ می‌شود)، آن را مهاجرت می‌دهد و برنامه‌ی وب را سرو می‌کند. بعد فایل‌های تعریف را زیر نظر می‌گیرد. هر ذخیره دوباره اعتبارسنجی و بدون راه‌اندازی مجدد اعمال می‌شود: مدل‌ها و فیلدهای تازه در سرور در حال اجرا ظاهر می‌شوند و صفحه‌ی بازِ مرورگر خودش دوباره بارگذاری می‌شود.

اگر ذخیره اشتباه باشد، ترمینال و مرورگر همه‌ی مشکل‌ها را یک‌جا نشان می‌دهند (مسیر فایل، کد خطا، راهنما) و تعریف‌های قبلی همچنان سرویس می‌دهند. فایل را درست کنید و دوباره ذخیره کنید. تغییرهای مخرب (حذف فیلد یا مدل) در حالت dev اجرا نمی‌شوند: فقط هشدار می‌گیرید و راه صریحش `sotun migrate --allow-destructive` است. گزینه‌ها: `--bind` (فقط loopback)، `--web <dir>`، `--lang en|fa`، `--poll` (یا `SOTUN_DEV_POLL=1`، برای پوشه‌های شبکه‌ای و کانتینر). با `SOTUN_ENV=prod` اجرا نمی‌شود. هوک‌های Rust داخل برنامه کامپایل شده‌اند و دوباره بارگذاری نمی‌شوند، فقط YAML.

همچنین با پایگاه‌دادهٔ روی دستگاه دیگر شروع نمی‌شود (فقط اگر واقعاً می‌خواهید، `SOTUN_DEV_ALLOW_REMOTE_DB=1`) و فقط به درخواست‌هایی پاسخ می‌دهد که آدرسشان `localhost` یا یک IP حلقهٔ محلی است. Ctrl-C حتی با تب‌های باز مرورگر متوقفش می‌کند و تبی که پیش از راه‌اندازی مجدد باز شده خودش دوباره بارگذاری می‌شود.
## ۹. امتحانش کنید

</div>

```bash
sotun call library.book.create --tenant demo --json '{"fields":{"title":"Dune","price":"9.99"}}'
sotun call library.book.lend   --tenant demo --json '{"id":"<uuid>"}'
sotun call library.report.by_status --tenant demo --json '{}'
```

<div dir="rtl">

برنامه‌ی وب را باز کنید: صفحه‌های تازه آنجاست، به انگلیسی و فارسی هر جا که هر دو برچسب را نوشته باشید.

## نکته‌ها

- کلید مدل و برنامه با حروف کوچک و زیرخط است (`^[a-z][a-z0-9_]{0,62}$`). جدول `<app>_<model>` می‌شود و باید در ۶۳ نویسه جا شود.
- ستون‌های سامانه (`id`، `created_at` و ...) را تعریف نکنید: رزرو شده‌اند.
- گذار گردش‌کار را به ویرایش آزادانه‌ی فیلد وضعیت ترجیح دهید. گذار ممیزی می‌شود، نگهبان دارد و رویداد منتشر می‌کند.
- `stored: true` را روی فیلد محاسبه‌شده فقط وقتی بگذارید که لازم است روی آن پالایه، مرتب‌سازی یا گزارش بگیرید.
- `apps/crm`، `apps/accounting` و `apps/portal` را برای نمونه‌های بزرگ‌تر و کارا ببینید.
- برای منطقی که YAML نمی‌تواند بیان کند، `hooks.md` را ببینید.

</div>
