<div dir="rtl">

# ساختن برنامه با عامل هوش مصنوعی

برنامه را با کلمات توصیف می‌کنید، یک عامل (agent) تعریف YAML را می‌نویسد، ستون آن را بررسی می‌کند، تغییر و کار پایگاه داده را نشان می‌دهد و (برای اپراتور سکو) نصبش می‌کند. **ستون هیچ مدل زبانی ندارد و هیچ فراخوانی به مدل نمی‌زند.** عامل همان کارخواه MCP است که از قبل دارید (Claude، Cursor یا یک اسکریپت). ستون ابزار می‌دهد و مرز را نگه می‌دارد: همان اعتبارسنج، همان سیاست‌ها و ردپای ممیزی کامل.

```text
توصیف -> عامل فایل‌ها را می‌نویسد -> sotun.app.draft (تا معتبر شود اصلاح کن)
                                  -> sotun.app.apply  اجرای آزمایشی (DDL را بخوان)
                                  -> اپراتور: sotun.app.apply dry_run=false -> راه‌اندازی دوباره -> استفاده
```

## ابزارها

نام ابزار همان شناسه‌ی قابلیت است با `__` به‌جای `.` (`sotun.app.draft` می‌شود `sotun__app__draft`). این‌ها قابلیت معمولی‌اند، پس به‌صورت REST (`POST /api/v1/t/{slug}/cap/sotun.app.draft`) و خط فرمان (`sotun call sotun.app.draft '<json>'`) هم در دسترس‌اند.

| ابزار | رده | چه کسی | کار |
|---|---|---|---|
| `sotun__app__list` | خواندن | هر عضو واردشده | برنامه‌های نصب‌شده: نسخه، عنوان، کلید مدل‌ها، `restart_required` |
| `sotun__app__describe` | خواندن | هر عضو واردشده | تعریف یک برنامه (بدون سیاست‌ها) |
| `sotun__model__list` | خواندن | هر عضو واردشده | مدل‌ها با تعداد فیلد و قابلیت‌هایی که الان صدا زدنی‌اند (`callable`) |
| `sotun__model__describe` | خواندن | هر عضو واردشده | یک مدل: فیلدها، گردش کار، نماها، گزارش‌ها، قابلیت‌ها |
| `sotun__app__source` | مدیر | مالک یا مدیر فضای کار | فایل‌های YAML یک برنامه‌ی نصب‌شده، همان‌طور که نوشته شده‌اند |
| `sotun__app__draft` | پیش‌نویس | مالک یا مدیر فضای کار | اعتبارسنجی فایل‌ها. چیزی نمی‌نویسد. تغییر نسبت به نسخه‌ی نصب‌شده را برمی‌گرداند |
| `sotun__app__apply` | مدیر | اجرای آزمایشی: مالک یا مدیر؛ **اجرای واقعی: اپراتور سکو** | برنامه‌ی DDL را می‌سازد؛ با `dry_run: false` برنامه را نصب می‌کند |

### `files`

`draft` و `apply` کل تعریف را به‌صورت `files` می‌گیرند: یک شیء از «مسیر نسبی» به «متن YAML».

```json
{ "files": {
    "app.yaml": "app: notes\nversion: 0.1.0\ntitle: { en: Notes }\nmodels:\n  note:\n    title: { en: Note }\n    fields:\n      title: { type: string, required: true }\n",
    "policies.yaml": "permit:\n  - roles: [member]\n    capabilities: [notes.note.*]\n"
} }
```

مسیرهای مجاز: `app.yaml` (الزامی)، `policies.yaml` و `<models|views|workflows|reports|notifications|jobs>/<key>.yaml`. نام فایل از حرف، رقم، `_`، `-` و `.` ساخته می‌شود. محدودیت‌ها: ۱۲۰ فایل، ۲۵۶ کیلوبایت برای هر فایل، ۱ مگابایت در کل. **همیشه کل برنامه را بفرستید، نه فقط تکه‌ی تغییر‌یافته:** هر چیزی که در `files` نباشد از برنامه حذف می‌شود. برای تغییر یک برنامه‌ی موجود، اول `sotun__app__source` را صدا بزنید، متن را عوض کنید و همه را برگردانید.

### پیش‌نویس: خطای دقیق

تعریف نادرست جواب `isError: true` با یک problem JSON (`code: validation.failed`) می‌دهد که برای هر مشکل یک ردیف دارد. اول مشکل‌های شکل (YAML خراب، کلید یا نوع ناشناخته، کلید جاافتاده) می‌آیند، از هر فایل اولین مشکل؛ وقتی همه‌ی فایل‌ها خوانده شدند، همه‌ی مشکل‌های قاعده یک‌جا برمی‌گردند:

```json
{ "code": "validation.failed", "errors": [
  { "path": "apps/notes/models/note.yaml/fields/title/type",
    "code": "definition.unknown_type",
    "message": "`strng` is not allowed here (line 3)",
    "hint": "did you mean `string`?" } ] }
```

`path` فایل و کلید را می‌گوید و `hint` می‌گوید چه بنویسید. همه را درست کنید و دوباره `draft` را صدا بزنید. پیش‌نویس معتبر `ok`، شمارش‌ها، `installed_version` و `change` را برمی‌گرداند. `change` معنایی است (کامنت و قالب‌بندی به حساب نمی‌آید). کل فهرست برنامه‌ها هم بررسی می‌شود: ارجاع به `shop.customer` فقط تا وقتی درست است که برنامه‌ی `shop` نصب باشد.

### اجرا: اول آزمایشی

`sotun__app__apply` همان بررسی‌های پیش‌نویس را انجام می‌دهد، بعد تغییرهای پایگاه داده را برای فضای کار فراخواننده برنامه‌ریزی می‌کند و در `plan.steps` برمی‌گرداند. هر گام `safe` (افزودنی)، `destructive` (حذف ستون یا جدول) یا `notice` است. **`dry_run` اگر `false` نفرستید برابر `true` است.** اجرای آزمایشی برای مدیران فضای کار باز است و چیزی نمی‌نویسد.

اجرای واقعی (`dry_run: false`) کل نمونه را عوض می‌کند (برنامه‌ها بین همه‌ی فضاهای کار مشترک‌اند)، پس **اپراتور سکو** لازم است: روی سرور `sotun operator grant <email>`. دیگران `403 app.apply_requires_operator` می‌گیرند. قدرت اپراتور فقط با نشست (session) می‌آید: توکن API یک اپراتور هم رد می‌شود. اجرای واقعی:

1. برنامه‌ای را که داده حذف می‌کند نمی‌پذیرد مگر `allow_destructive: true` بفرستید (`409 app.destructive_change`، چیزی نوشته نمی‌شود)؛
2. فایل‌ها را در `SOTUN_APPS_DIR/<app>/` می‌نویسد و نسخه‌ی قبلی را به `SOTUN_APPS_DIR/.history/<app>/<id>/` می‌برد (هیچ‌چیز پاک نمی‌شود)؛
3. فضای کار فراخواننده را مهاجرت می‌دهد (بقیه‌ی فضاها در نخستین استفاده)؛
4. یک ردیف ممیزی می‌نویسد (`sotun.app.apply`، هدف `sotun.app:<app>`)؛
5. `applied: true`، `files_changed` و `restart_required` را برمی‌گرداند.

اگر مهاجرت شکست بخورد نسخه‌ی قبلی برمی‌گردد. فرستادن دوباره‌ی همان فایل‌ها کاری نمی‌کند (`files_changed: false`).

**راه‌اندازی دوباره.** سرور در حال اجرا همان تعریف‌هایی را سرو می‌کند که هنگام شروع خوانده است. بعد از اجرای واقعی `restart_required` برابر `true` است: `sotun serve` را دوباره بالا بیاورید تا مسیرهای REST، ابزارهای MCP و صفحه‌های وب جدید پیدا شوند. تا آن موقع `sotun__app__list` برای آن برنامه `restart_required: true` و `sotun__model__list` برای مدل‌های تازه `callable: false` نشان می‌دهد. (بارگذاری زنده‌ی تعریف‌ها کار ستون `dev` است.)

## قالب پرامپت

این را به عامل بدهید (جای براکت‌ها را پر کنید). با هر کارخواه MCP که با توکن مدیر به `/mcp/<workspace>` وصل است کار می‌کند.

````text
You build and change apps on a Sotun server through its MCP tools. Sotun has no AI of its own:
you write the YAML, the tools check it.

Task: [describe the app or the change in plain words].

Rules
1. Start with sotun__me__whoami and sotun__app__list. If the app exists, call sotun__app__source
   and change those files; never start over.
2. Write the WHOLE definition as `files` (app.yaml, policies.yaml and one file per model, view,
   workflow, report, notification or job). Money and decimals are `type: money|decimal` with a
   `scale`, never floats. Field types: string text email phone url int decimal money bool date
   datetime enum ref many2many one2many json file. Use `ref` with `to: <model>` (or `app.model`).
3. Always write policies.yaml: say which roles may call which capabilities. Capabilities are
   `<app>.<model>.list|get|create|update|delete`. Roles: owner, admin, member, `<app>.<role>`.
4. Call sotun__app__draft. Read EVERY error: `path` is the file and key, `hint` is the fix.
   Repeat until `ok: true`. Do not guess keys; sotun__model__describe shows what exists.
5. Call sotun__app__apply (dry run is the default). Read `plan.steps`. If `plan.destructive` is
   true, STOP and tell me what would be dropped; do not pass allow_destructive on your own.
6. Do NOT call sotun__app__apply with dry_run=false. Show me the change and the plan; an operator
   installs it.
7. Finish with: what you changed (from `change`), the plan summary, and what I must do next.
````

پرامپت انگلیسی می‌ماند چون عامل‌ها با آن بهتر کار می‌کنند؛ جواب را به فارسی بخواهید اگر لازم دارید. اجرای واقعی و `allow_destructive` را تصمیم یک آدم نگه دارید.

## برگه‌ی تقلب YAML

مرجع کامل: [definition-reference.md](definition-reference.md). کوتاه‌ترین برنامه‌ی کاربردی:

```yaml
# app.yaml
app: notes                       # کلید؛ نام پوشه و پیشوند قابلیت‌ها
version: 0.1.0
title: { en: Notes, fa: یادداشت‌ها }
depends_on: []                   # برنامه‌هایی که به آن‌ها ارجاع می‌دهد، مثلاً [shop]
models:                          # مدل را می‌شود در models/<key>.yaml هم نوشت
  note:
    title: { en: Note, fa: یادداشت }   # الزامی: برچسب مدل
    display: title
    fields:
      title:  { type: string, required: true, max: 200 }
      body:   { type: text }
      status: { type: enum, values: [open, done], default: open, index: true }
      amount: { type: money, scale: 2, min: 0 }          # مقدار JSON رشته است: "12.50"
      owner:  { type: ref, to: sotun.user }
```

```yaml
# policies.yaml
permit:
  - roles: [member]
    capabilities: [notes.note.list, notes.note.get, notes.note.create, notes.note.update]
  - roles: [notes.manager]
    capabilities: ["notes.*"]
```

نکته‌هایی که به عامل باید گفت: کلید ناشناخته خطا است (غلط املایی هرگز بی‌اثر نمی‌ماند)؛ ستون‌های `id`، `tenant_id`، `created_at`، `created_by`، `updated_at`، `updated_by`، `archived_at` و `version` را خود موتور می‌سازد و نباید تعریف شوند؛ تغییر نام فیلد یا مدل `renamed_from` می‌خواهد، وگرنه برنامه یک حذف به‌علاوه‌ی یک افزودن نشان می‌دهد (گام مخرب)؛ `viewer` تنها نقش نیست، بنویسید `notes.viewer`.

## کدهای خطای ابزارهای نوشتن

| کد | HTTP | معنی |
|---|---|---|
| `validation.failed` | 422 | بسته نامعتبر است. `errors[]` همه‌ی مشکل‌ها را با `path`، `code` و `hint` می‌دهد |
| `validation.required`، `validation.wrong_type` | 422 | `files` نیست یا شیئی از متن نیست |
| `definition.app_missing` | 422 | در `files` فایل `app.yaml` نیست |
| `definition.bad_file_name` | 422 | یک مسیر جزو نام‌های مجاز نیست |
| `definition.file_too_large`، `definition.too_many_files`، `definition.bundle_too_large` | 422 | از یکی از محدودیت‌ها گذشته‌اید |
| `app.not_found`، `model.not_found` | 404 | کلید نصب نیست؛ `detail` فهرست نصب‌شده‌ها را می‌دهد |
| `app.apply_requires_operator` | 403 | اجرای واقعی توسط کسی که اپراتور سکو نیست |
| `app.destructive_change` | 409 | برنامه داده حذف می‌کند و `allow_destructive` نیامده |
| `app.destructive_other_app` | 409 | `allow_destructive` فرستاده شده ولی برنامه داده یک اپ دیگر را هم حذف می‌کند؛ این پرچم فقط برای همان اپ است |
| `definition.duplicate_file` | 422 | `models/a.yaml` و `models/a.yml` با هم (یک تعریف دوبار) |
| `policy.parse`، `policy.roles_empty`، `policy.capabilities_empty`، `policy.bad_pattern` | 422 | `policies.yaml` معتبر نیست (در draft بررسی می‌شود چون فایل بد جلوی بالا آمدن سرور را می‌گیرد) |
| `policy.foreign_capability` | 422 | یک الگوی `policies.yaml` قابلیتی بیرون از اپ را نام می‌برد (`*`، `sotun.*` یا اپ دیگر). پیش‌نویس و اجرا آن را رد می‌کنند، همان‌طور که سرور هنگام بالا آمدن رد می‌کند؛ آن را به `<app>.*` محدود کنید |
| `app.apply_needs_owner` | 503 | سرور بدون اعتبارنامه‌ی مالک پایگاه داده اجرا می‌شود (پیش‌فرض `sotun serve`)، پس نمی‌تواند برنامه‌ی تغییرات را بسازد یا مهاجرت کند. پیش‌نویس کار می‌کند؛ پوشه را نصب کنید و `sotun plan` / `sotun migrate` را با نقش مالک اجرا کنید |
| `authz.denied` | 403 | نقش فراخواننده اجازه‌ی این ابزار را ندارد (`draft`، `apply` و `source` فقط برای مدیر) |

## مدل ایمنی

- **همان سیاست‌ها.** عامل به‌جای کاربرش کار می‌کند: جداسازی مستأجر، نقش‌ها، ماسک فیلد و ممیزی مثل یک آدم اعمال می‌شود.
- **از متن تا دیسک فقط از اعتبارسنج می‌گذرد.** بسته اول در حافظه تجزیه می‌شود. چیز نامعتبر هرگز نوشته نمی‌شود؛ کلید `app.yaml` نام پوشه را تعیین می‌کند و باید با `^[a-z][a-z0-9_]{0,62}$` جور باشد.
- **نصب کار اپراتور است.** مدیران می‌خوانند، پیش‌نویس می‌کنند و آزمایشی اجرا می‌کنند؛ نمونه را عوض نمی‌کنند.
- **هیچ‌چیز پاک نمی‌شود.** نسخه‌های قدیمی در `.history/` می‌مانند و نصب ناموفق با نام `<id>-failed` همان‌جا نگه داشته می‌شود.
- **هم‌زمان فقط یک اجرای واقعی** در هر فرایند سرور.
- پیام‌های خطا انگلیسی‌اند. نسخه‌ی انگلیسی این سند: [../AI-AGENTS.md](../AI-AGENTS.md).

## چیزهایی که اینجا ساخته نشده

بارگذاری زنده‌ی تعریف‌ها (ستون `dev`)، رابط وب برای بازبینی پیش‌نویس، اجرا روی همه‌ی فضاهای کار یک‌جا (در نخستین استفاده مهاجرت می‌کنند) و هر فراخوانی مدل زبانی درون ستون.

</div>
