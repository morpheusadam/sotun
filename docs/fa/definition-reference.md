<div dir="rtl">

# مرجع تعریف‌ها

برنامه یک پوشه در `SOTUN_APPS_DIR` است (پیش‌فرض `./apps`). `sotun new <app>` اسکلتش را می‌سازد و `sotun validate` همه‌ی برنامه‌ها را بررسی می‌کند و همه‌ی مشکلات را یک‌جا گزارش می‌دهد، هر کدام با `code` پایدار، مسیر دقیق مثل `apps/crm/models/lead.yaml/fields/amount/type` و یک راهنمایی.

</div>

```text
apps/crm/
  app.yaml            # header (a model may also be written inline under `models:`)
  models/lead.yaml    # one model per file, file stem = model key
  policies.yaml       # permissions (sotun-authz)
  views/*.yaml        # screens: list, form, kanban, calendar
  workflows/*.yaml    # state machines, one per model (M4)
  reports/*.yaml      # group-by reports (M4)
  notifications/*.yaml  # event -> notify rules (M4)
  jobs/*.yaml         # scheduled capability runs (M4)
```

<div dir="rtl">

کلید ناشناخته با پیشنهاد «منظورتان این بود» رد می‌شود، پس غلط تایپی هیچ‌وقت بی‌صدا بی‌اثر نمی‌ماند.

## app.yaml

</div>

```yaml
app: crm                      # key: ^[a-z][a-z0-9_]{0,62}$ ; table names are <app>_<model> (max 63 chars)
version: 0.1.0
title: { en: CRM, fa: مدیریت مشتری }
depends_on: [contacts]        # apps whose models this app references; checked for cycles
```

<div dir="rtl">

## models/&lt;model&gt;.yaml

</div>

```yaml
title: { en: Lead, fa: سرنخ }
title_plural: { en: Leads, fa: سرنخ‌ها }
display: name                 # field used as the record label (default: first string field)
audit: true                   # audit every change (default true)
archive: true                 # soft delete via archived_at (default true)
sort: [-created_at]           # default list order; -field = descending
unique: [[email], [company, name]]
indexes:
  - { fields: [status, created_at] }
  - { name: lead_email_ci, fields: [email], unique: false }
constraints:                  # database CHECKs written in the filter language
  - name: amount_positive
    check: { amount: { gte: 0 } }
    message: { en: Amount cannot be negative }
renamed_from: old_model_key   # rename the table instead of drop + create
parent:                       # this model is a child of another one (lines of an entry)
  field: entry                # a required `ref` to the parent model; it cannot change later
  editable_when: { status: { eq: draft } }   # children are writable only while the parent matches
  locked_message: { en: The entry is posted }
  inherit: { date: date }     # child field: parent field, always equal to the parent's value
fields:
  name:    { type: string, required: true, max: 200, label: { en: Name, fa: نام } }
  email:   { type: email, unique: true }
  status:  { type: enum, values: [new, won, lost], default: new, index: true }
  amount:  { type: money, scale: 2, min: 0 }
  company: { type: ref, to: company, on_delete: restrict }     # many2one
  tags:    { type: many2many, to: tag }
  total:   { type: money, scale: 2, readonly: true, rollup: { from: line, via: entry, sum: amount } }
  account: { type: ref, to: account, ref_where: { active: true }, ref_message: { en: The account is closed } }
  notes:   { type: text }
```

<div dir="rtl">

### نوع فیلدها

| نوع | ذخیره‌شده به‌صورت | ورودی/خروجی JSON | گزینه‌ها |
|---|---|---|---|
| `string` ‏`text` | text | رشته | `max`، `min` (طول) |
| `email` ‏`phone` ‏`url` | text | رشته، با بررسی قالب | `max` |
| `int` | bigint | عدد | `min`، `max` |
| `decimal` ‏`money` | numeric (به تعداد `scale` رقم) | **رشته** `"1234.50"` (هرگز عدد شناور؛ عدد رد می‌شود) | `scale` (برای money برابر ۲، برای decimal برابر ۶)، `min`، `max` |
| `bool` | boolean | true / false | |
| `date` | date | `"2026-12-01"` | |
| `datetime` | timestamptz | رشته‌ی RFC 3339 | |
| `enum` | text به‌علاوه‌ی check | یکی از `values` | `values` (الزامی) |
| `ref` (هم‌نام `many2one`) | کلید خارجی uuid | رشته‌ی uuid | `to: model`، `to: app.model` یا `to: sotun.user`؛ ‏`on_delete`: ‏`restrict` (پیش‌فرض)، `set_null`، `cascade` |
| `many2many` | جدول اتصال `<app>_<model>__<field>` | آرایه‌ی uuid (در نوشتن کامل جایگزین می‌شود) | `to`؛ حداکثر ۱۰۰۰ شناسه در هر نوشتن |
| `one2many` | ندارد (فقط خواندنی) | آرایه‌ی uuid، فقط وقتی از راه `fields` خواسته شود | `to`، `inverse` (فیلد `ref` در مقصد) |
| `json` | jsonb | هر JSON | |
| `file` | jsonb | شیء JSON که بارگذاری فایل برمی‌گرداند (`id`، `name`، `size`، ...) | بخش «فایل‌ها» را ببینید؛ شناسه هنگام نوشتن بررسی نمی‌شود |

گزینه‌های مشترک: `required`، `default`، `label`، `help`، `unique`، `index`، `readonly` (از راه API نوشتنی نیست)، `renamed_from` (به‌جای حذف و افزودن، ستون را تغییر نام می‌دهد)، `compute` (یک عبارت، فقط خواندنی؛ بخش «فیلدهای محاسبه‌شده» را ببینید) با `stored: true` برای نگه‌داشتن آن در یک ستون.

### پیوند والد، جمع‌بندی (roll-up) و `ref_where`
- `parent` (کلید مدل) مدل را فرزندِ مدل دیگری از همان اپ می‌کند. `field` باید یک `ref` با
  `required: true` به آن باشد؛ تغییر بعدی آن `422 validation.immutable` می‌دهد. `editable_when`
  فیلتری روی والد است (بدون متغیر `$`): تا وقتی والد با آن نمی‌خواند، ساختن، ویرایش، حذف یا
  بازگرداندن فرزند `409 parent.locked` همراه با `locked_message` می‌دهد. `inherit` یک فیلد فرزند را
  به فیلدی از والد با همان نوع ساده‌ی ذخیره‌شده وصل می‌کند (همان `values` برای enum؛ فرزند decimal یا
  money دست‌کم `scale` والد را لازم دارد؛ نه محاسبه‌شده، نه roll-up). اگر نیاید از والد کپی
  می‌شود؛ مقدار متفاوت `422 validation.inherited` می‌دهد (اعداد اعشاری به‌صورت عدد مقایسه می‌شوند،
  پس `1.5` با `1.50` برابر است)؛ تغییر فیلد والد مقدار را در همه‌ی فرزندان در همان تراکنش عوض می‌کند.
- `rollup: { from, via, sum }` (گزینه‌ی فیلد) یک عدد ذخیره‌شده را برابر جمعِ رکوردهای فرزندِ زنده
  (بایگانی‌نشده) نگه می‌دارد: `from` مدل فرزند، `via` فیلد `ref` آن که به این مدل اشاره می‌کند، و
  `sum` یک فیلد ذخیره‌شده‌ی `int`، `decimal` یا `money` از فرزند (اگر نیاید: شمارش فرزندان). فیلد
  باید `readonly: true` و از نوع `int`، `decimal` یا `money` باشد (شمارش `int` می‌خواهد) و نمی‌تواند
  محاسبه‌شده، اجباری یا یکتا باشد. فیلدِ جمع‌شونده نباید رقم اعشار بیشتری از roll-up داشته باشد و
  خودش نمی‌تواند roll-up یا فیلد ارث‌برده باشد. ذخیره‌ساز roll-up را در همان تراکنشِ هر نوشتنِ
  فرزند به‌روز می‌کند (اول ردیف والد قفل می‌شود) و در مهاجرت پر می‌کند؛ هر به‌روزرسانی یک واحد
  به `version` والد اضافه می‌کند.
- فیلد محاسبه‌شده‌ی ذخیره‌شده (`stored: true`) نمی‌تواند roll-up یا فیلد ارث‌برده را بخواند، نه
  مستقیم و نه از راه فیلدهای محاسبه‌شده‌ی دیگر: ذخیره‌ساز آن‌ها را بعد از محاسبه می‌نویسد.
- `ref_where` (گزینه‌ی یک `ref` به مدلی از همان اپ) فیلتری است که رکورد مقصد باید با آن بخواند
  (بدون متغیر `$`) و هنگام ساختن و هر بار نوشتن مرجع بررسی می‌شود. مقصدی که نخواند یا بایگانی
  شده باشد `422 validation.ref_rejected` همراه با `ref_message` می‌دهد.
- خطاهای تعریف: `definition.bad_parent`، `definition.bad_rollup`،
  `definition.constraint_variable` (متغیر `$` در `editable_when` یا `ref_where`)،
  `definition.not_applicable` (`locked_message` بدون `editable_when`، `ref_message` بدون
  `ref_where`)، `definition.unknown_field` و `definition.unknown_model`.
### ستون‌هایی که هر جدول دارد (تعریفشان نکنید)

`id` (‏uuid v7)، `tenant_id`، `created_at`، `created_by`، `updated_at`، `updated_by`، `archived_at`، `version` (از ۱ شروع می‌شود و با هر تغییر یکی زیاد می‌شود). این‌ها در پالایه و مرتب‌سازی قابل استفاده‌اند؛ نوشتنی نیستند.

### قابلیت‌ها

هر مدل `<app>.<model>.list|get|create|update|delete` می‌گیرد، و با `archive: true` هم `<app>.<model>.restore`. گذارهای گردش‌کار `<app>.<model>.<transition>` هستند، گزارش‌ها `<app>.report.<key>`، و هر مدل `<app>.<model>.export` و `<app>.<model>.import` هم دارد (بخش‌های M4 در ادامه). ورودی‌ها و مسیرهای REST در `docs/api.md` است.

## زبان پالایه

یک زبان کوچک میان پرس‌وجوی فهرست، محدوده‌ی ردیف سیاست‌ها (`when`)، `constraints` و نماها مشترک است. JSON یا YAML است:

</div>

```yaml
{ field: amount, op: gt, value: 100 }           # canonical
{ status: won, amount: { gt: 100, lte: 900 } }  # shorthand: keys are fields, AND-ed
{ status: [won, lost] }                         # array = in
{ email: null }                                 # is null
{ or: [ {status: won}, {amount: {gte: 1000}} ] }   # and / or / not
```

<div dir="rtl">

عملگرها: `eq ne lt lte gt gte in nin like ilike is_null`. `like` و `ilike` از `%` و `_` استفاده می‌کنند و فقط روی نوع‌های متنی کار می‌کنند. فقط فیلدهای ذخیره‌شده و ستون‌های سامانه قابل پالایه‌اند. در سیاست‌ها رشته‌ی `"$user"` یعنی شناسه‌ی کاربر فراخواننده.

## policies.yaml

</div>

```yaml
permit:
  - roles: [crm.sales]
    capabilities: [crm.lead.*, crm.company.get]
  - roles: [member]
    capabilities: [crm.lead.list, crm.lead.get, crm.lead.create, crm.lead.update]
    when: { owner: true }            # row scope: only records the caller created
    fields: { deny: [notes] }        # field mask
  - roles: [crm.viewer]
    capabilities: ["crm.*.list", "crm.*.get"]
forbid:
  - roles: [crm.intern]
    capabilities: [crm.lead.delete]
    doors: [mcp, ai]
```

<div dir="rtl">

نقش‌ها `owner`، `admin`، `member` یا `<app>.<role>` هستند (یک `viewer` تنها نقش نیست؛ از `crm.viewer` استفاده کنید). `"*"` یعنی هر کاربر واردشده و `"anyone"` یعنی ناشناس هم. ترتیب: operator > forbid > مالک/مدیر مستأجر > permit > deny.

محدوده‌ی ردیف (`when`)
: `{owner: true}` یعنی `created_by = caller`. هر پالایه‌ای کار می‌کند، مثلاً `{status: new}` یا `{created_by: "$user"}`. محدوده با AND به هر فهرست، خواندن، به‌روزرسانی، حذف و بازیابی افزوده می‌شود و پس از نوشتن دوباره بررسی می‌شود. رکورد بیرون از محدوده `404 record.not_found` می‌دهد، هرگز 403، تا شناسه‌ها نشت نکنند. وقتی چند قاعده می‌خورد، محدوده‌هایشان OR می‌شوند؛ قاعده‌ای بی `when` همه‌چیز را باز می‌کند.

پنهان‌سازی فیلد (`fields`)
: آرایه یا فهرست `allow:` یک فهرست مجاز برای خواندن و نوشتن است. `deny:` فیلدها را از پیش‌فرضِ «همه‌ی فیلدها» کم می‌کند. `read:` و `write:` فقط یک جهت را تعیین می‌کنند. پوشش‌های چند قاعده‌ی منطبق اجتماع گرفته می‌شوند. خواندن فیلد پنهان آن را از پاسخ بیرون می‌گذارد؛ نوشتنش `403 forbidden.field` است.

</div>

<div dir="rtl">

## فیلدهای محاسبه‌شده

</div>

```yaml
# models/line.yaml
fields:
  quantity:   { type: int, required: true }
  unit_price: { type: money, required: true }
  discount:   { type: decimal, default: 0 }
  total:      { type: money, compute: "round(quantity * unit_price * (1 - discount / 100), 2)", stored: true }
  age_days:   { type: int, compute: "days_between(created_at, today())" }
```

<div dir="rtl">

- `compute: "<عبارت>"` فیلد را فقط‌خواندنی می‌کند. پیش‌فرض **مجازی** است: ستونی ندارد و موتور آن را بعد از هر خواندن (فهرست، get، ساخت، به‌روزرسانی، نتیجه‌ی گردش‌کار، خروجی و اعلان) به ترتیب وابستگی حساب می‌کند. اگر فیلدی که عبارت می‌خواند در دسترس نباشد (مثلاً با پوشش فیلد پنهان شده)، فیلد مجازی از رکورد حذف می‌شود. روی فیلد مجازی نمی‌شود پالایه، مرتب‌سازی، ایندکس یا گزارش گذاشت.
- `stored: true` به فیلد یک ستون واقعی می‌دهد (نوع ستون از `type` می‌آید). موتور آن را در هر ساخت، به‌روزرسانی، گذار گردش‌کار و ردیف درون‌ریزی دوباره حساب می‌کند، پس می‌شود پالایه، مرتب و در گزارش استفاده‌اش کرد. فراخواننده نمی‌تواند آن را بنویسد (`422 validation.readonly`). عبارتی که به ساعت بستگی دارد (`today()` و `now()`) را نمی‌شود ذخیره کرد.
- نوع فیلد باید با خروجی عبارت بخواند: `decimal`/`money`/`int` برای عدد، `string`/`text`/`enum` برای متن، و `bool`، `date`، `datetime`. اعتبارسنج نوع هر عبارت را بررسی می‌کند و فیلد ناشناخته، چرخه و تعداد نادرست آرگومان را با مسیر و راهنما رد می‌کند.

### زبان عبارت

</div>

```text
round(quantity * unit_price * (1 - discount / 100), 2)
if(status == 'won', amount, 0)
days_between(created_at, today())
```

<div dir="rtl">

- عددها دهگانی‌اند، نه اعشاری شناور. مقدار ثابت‌ها: `12`، `0.15`، `'text'` یا `"text"`، `true`، `false`، `null`. شناسه‌ها کلید فیلد یا ستون سامانه‌اند (`created_at`، `created_by`، `version` و ...).
- عملگرها از شل‌ترین تا سفت‌ترین: `or ||`، `and &&`، `not !`، `== != < <= > >=`، `+ -`، `* / %`، منفی یگانی.
- `null` در محاسبه‌ی عددی پخش می‌شود. مقایسه‌ی ترتیبی با `null` «نامعلوم» است که `if`، `and`، `or` و `not` آن را نادرست حساب می‌کنند. تقسیم بر صفر `null` می‌دهد. برای آزمودن مقدار خالی `x == null` بنویسید.
- تاریخ: `date + days`، `date - days`، `date - date` (به روز). `today()` تاریخ UTC و `now()` زمان UTC است.
- تابع‌ها: `round(x, n)`، `floor`، `ceil`، `abs`، `min(a, b, ..)`، `max`، `coalesce(a, b, ..)`، `if(cond, a, b)`، `concat(a, b, ..)`، `len`، `upper`، `lower`، `trim`، `today()`، `now()`، `user()`، `days_between(a, b)`، `year`، `month`، `day`. حداکثر ۲۰۰۰ نویسه. راه دیگری برای صدا زدن چیزی نیست: ارزیاب به پایگاه داده، شبکه و سامانه‌ی پرونده دسترسی ندارد.

## workflows/&lt;key&gt;.yaml

یک ماشین حالت روی یک فیلد `enum` از یک مدل (برای هر مدل یک گردش‌کار). هر گذار در هر سه در (REST، MCP، CLI) به قابلیت `<app>.<model>.<transition>` تبدیل می‌شود و رویداد می‌فرستد.

</div>

```yaml
# workflows/deal.yaml  (file stem = workflow key)
model: deal                    # the model it drives
field: stage                   # an enum field; must be readonly: true and have a default
title: { en: Deal pipeline }
final: [won, lost]             # no transition may leave these
transitions:
  qualify:
    from: new                  # a state, a list of states, or "*"
    to: qualified
    roles: [sales]             # empty = anyone the policies allow; tenant admins and operators always pass
  win:
    title: { en: Mark as won }
    from: [qualified, proposal]
    to: won
    guard: { amount: { gt: 0 } }               # filter language, checked on the current record
    guard_message: { en: The deal needs an amount }
    require: [amount, close_date]              # must be set after the move (record or input)
    accept: [close_date, amount]               # fields the caller may send with the call
    set: { closed_by: "=user()", closed_on: "=today()", probability: 100 }   # "=expr" or a literal
    event: deal_won            # default: the target state; emitted as crm.deal.deal_won.v1
    tier: post                 # draft | post (default) | admin
```

<div dir="rtl">

ورودی قابلیت: `{ id, version?, fields? }`. `version` اختیاری است؛ اگر فرستاده شود و کهنه باشد `412 record.version_conflict` برمی‌گردد. خروجی: رکورد پس از جابه‌جایی. بررسی‌ها به این ترتیب انجام می‌شوند و در نخستین شکست می‌ایستند:

| گام | شکست |
|---|---|
| دسترسی سیاست (و محدوده‌ی ردیف فراخواننده) | 403 `authz.denied` |
| `fields` بیرون از `accept` | 422 `workflow.field_not_accepted` |
| رکورد بایگانی شده | 409 `workflow.archived` |
| رکورد در حالت `final` | 409 `workflow.final_state` |
| رکورد در `from` نیست | 409 `workflow.invalid_transition` |
| فراخواننده نقشی از `roles` ندارد | 403 `workflow.role_required` |
| `guard` نمی‌خورد | 409 `workflow.guard_failed` |
| فیلد `require` پس از `accept` و `set` و حالت تازه خالی است | 422 `workflow.required` |

جابه‌جایی یک به‌روزرسانی نسخه‌دار است (فیلدهای محاسبه‌ی ذخیره‌شده دوباره حساب می‌شوند). رویدادها بعد از commit می‌آیند: `<app>.<model>.<event>.v1` و `<app>.<model>.transitioned.v1` با `{app, model, id, version, transition, from, to}`. اعتبارسنج بررسی می‌کند فیلد وجود دارد و `enum` با مقدار پیش‌فرض است، همه‌ی حالت‌ها هستند، `set`/`require`/`accept` فیلدهای واقعی و نوشتنی را نام می‌برند، شناسه‌ی گذار با فعل استاندارد یا قابلیت مدل دیگری برخورد ندارد و از حالت‌های `final` گذاری بیرون نمی‌رود. `roles` با نقش‌های فراخواننده سنجیده می‌شود (`Principal::has_role`).

## reports/&lt;key&gt;.yaml

گروه‌بندی، تجمیع و دسته‌بندی تاریخ. به‌صورت قابلیت پرس‌وجوی `<app>.report.<key>` در دسترس است.

</div>

```yaml
model: deal
title: { en: Pipeline by month }
filter: { stage: { ne: lost } }          # fixed; $user and $tenant are substituted
group_by:
  - owner
  - { field: close_date, bucket: month, as: month }   # day | week | month | quarter | year
measures:
  deals:  { op: count }
  value:  { op: sum, field: amount }                  # count | count_distinct | sum | avg | min | max
  biggest: { op: max, field: amount }
sort: [-value, month]                    # output columns, "-" = descending; default: group columns
limit: 500                               # default 1000, max 10000
totals: true                             # add a totals row over the whole filtered set
```

<div dir="rtl">

ورودی قابلیت: `{ filter?, limit?, include_archived? }` (پالایه‌ی فراخواننده با پالایه‌ی ثابت و محدوده‌ی ردیف سیاست AND می‌شود). خروجی: `{ rows: [{<ستون‌های گروه>, <اندازه‌ها>}], totals? }`. اندازه‌های money و decimal به‌صورت رشته با scale همان فیلد برمی‌گردند. فیلدهای گروه و اندازه باید ذخیره‌شده باشند (فیلد مجازی را نمی‌شود تجمیع کرد؛ آن را `stored: true` کنید). فیلدی که پوشش فراخواننده پنهان کرده هم قابل گروه‌بندی یا تجمیع نیست.

## notifications/&lt;key&gt;.yaml

روی گذر رویدادها اجرا می‌شود و وقتی اتفاقی می‌افتد به آدم‌ها خبر می‌دهد.

</div>

```yaml
model: deal
on: crm.deal.deal_won.v1       # exact kind, or a prefix ending in `*`: crm.deal.*
when: { amount: { gte: 10000 } }   # optional, filter language on the record ($user is not available)
to: [owner, created_by]            # a user field of the record, created_by, updated_by, or a user uuid
channel: inbox                     # default; or a registered channel: log, email, webhook
title: { en: "Deal won: {name}", fa: "معامله بسته شد: {name}" }
body:  { en: "{name} closed at {amount}" }
```

<div dir="rtl">

بعد از رویداد، رکورد با هویت سامانه خوانده می‌شود (همه‌ی فیلدها، با فیلدهای مجازی محاسبه‌شده)، پس متن همیشه مقدار فعلی را نشان می‌دهد و جاگذارهای `{field}` از آن پر می‌شوند. گیرنده‌ها بی‌تکرار می‌شوند و گیرنده‌ی خالی نادیده گرفته می‌شود. `inbox` اعلان درون‌برنامه را در یک تراکنش می‌نویسد؛ هر کانال دیگر به‌صورت کار `notify.deliver` در صف می‌رود (با تلاش دوباره و پس‌کشیدن) و `Notifier` ثبت‌شده با همان نام آن را می‌رساند. کانال ناشناخته کار را آشکارا شکست می‌دهد و پیام را بی‌سروصدا دور نمی‌ریزد. کانال‌های آماده: `inbox`، `log` (همیشه روشن)، `email` (SMTP، وقتی `SOTUN_SMTP_URL` و `SOTUN_SMTP_FROM` تنظیم شده باشند) و `webhook` (POST امضاشده‌ی HTTPS، وقتی `SOTUN_WEBHOOK_URL` و `SOTUN_WEBHOOK_SECRET` تنظیم شده باشند؛ deployment.md را ببینید). پیامک، تلگرام و push ساخته نشده‌اند.

## jobs/&lt;key&gt;.yaml

یک قابلیت که طبق زمان‌بندی، برای هر مستأجر یک بار، با هویت سامانه اجرا می‌شود.

</div>

```yaml
schedule: "0 6 * * 1-5"        # five-field cron in UTC, or @hourly @daily @weekly @monthly @yearly
capability: crm.deal.expire_stale   # any capability, e.g. a workflow transition on a filtered set, or a report
input: {}
enabled: true
title: { en: Expire stale deals }
```

<div dir="rtl">

کرون: `minute hour day-of-month month day-of-week`. هر بخش `*`، `*/n`، `a`، `a-b`، `a-b/n`، `a/n` و فهرست جداشده با ویرگول را می‌پذیرد. روز هفته ۰ تا ۷ است (۰ و ۷ یکشنبه). اگر هر دو بخش روز محدود شده باشند، زمان وقتی می‌خورد که یکی از آن‌ها بخورد. زمان‌بند هر ۳۰ ثانیه تیک می‌زند، ۱۰ دقیقه به عقب نگاه می‌کند و هر (کار، مستأجر، بازه) را فقط یک بار در `sotun.jobs` ثبت می‌کند، زیر قفل مشورتی؛ پس چند فرایند سرور هرگز یک بازه را دوبار اجرا نمی‌کنند و راه‌اندازی دوباره هم بازه‌ای را جا نمی‌اندازد. اجرا از مسیر عادی هسته (سیاست، ممیزی، رویداد) و با اصل operator همان مستأجر، روی در داخلی انجام می‌شود. کاری که تعریفش حذف شده باشد بی‌صدا کنار گذاشته می‌شود و کاری که شکست بخورد با پس‌کشیدن دوباره تلاش می‌شود.

## درون‌ریزی و برون‌بری

هر مدل دو قابلیت دیگر هم دارد.

| قابلیت | نوع / رده | ورودی | خروجی |
|---|---|---|---|
| `<app>.<model>.export` | پرس‌وجو / خواندن | `{format: csv\|json, filter?, sort?, include_archived?, limit?, fields?}` | `{format, count, truncated, columns, data}` (برای csv متن؛ برای json آرایه‌ی `rows`) |
| `<app>.<model>.import` | فرمان / پیش‌نویس | `{format, data, mode?: create\|upsert, key?, dry_run?, on_error?: skip\|stop}` | `{dry_run, total, created, updated, failed, skipped?, ignored_columns, errors, errors_truncated?}` |

- برون‌بری از همان مسیر فهرست عادی صفحه‌به‌صفحه می‌خواند، پس محدوده‌ی ردیف و پوشش فیلد اعمال می‌شود. حداکثر ۲۰۰۰۰ ردیف برمی‌گرداند (اگر بیشتر بود `truncated: true`). ستون‌ها: `id`، هر فیلد قابل‌خواندن (محاسبه‌ای‌ها هم؛ `one2many` نه)، `created_at` و `updated_at`. مقدار `many2many` فهرست شناسه است. سلول CSV که با `=`، `+`، `-` یا `@` شروع شود یک `'` اول می‌گیرد (حفاظت در برابر تزریق فرمول صفحه‌گسترده)؛ درون‌ریزی آن را برمی‌دارد.
- درون‌ریزی با `format: csv` متن پرونده را می‌گیرد (ردیف سرستون الزامی، نقل‌قول RFC 4180، جداکننده‌ی ویرگول)؛ `json` آرایه‌ای از شیءها (یا رشته‌ی JSON چنین آرایه‌ای) می‌گیرد. حداکثر ۵۰۰۰ ردیف و ۵ مگابایت.
- `mode: create` (پیش‌فرض) همه‌ی ردیف‌ها را درج می‌کند. `mode: upsert` رکوردی را که فیلد `key` آن (پیش‌فرض `id`؛ هر فیلد ذخیره‌شده‌ی `unique`) با مقدار ردیف برابر است به‌روز می‌کند، وگرنه درج می‌کند. ردیف‌ها مثل ساخت یا به‌روزرسانی عادی اعتبارسنجی می‌شوند (نوع، الزامی، enum، وجود ref، یکتایی). ستون‌های سامانه، محاسبه‌ای و `readonly` در پرونده نادیده گرفته و در `ignored_columns` فهرست می‌شوند تا پرونده‌ی برون‌بری‌شده دوباره درون‌ریزی شود؛ هر ستون ناشناخته‌ی دیگر `import.unknown_column` است. سلول خالی CSV یعنی «داده نشده».
- `on_error: skip` (پیش‌فرض) ادامه می‌دهد و هر ردیف بد را گزارش می‌کند؛ `stop` در نخستین خطا می‌ایستد. هر ردیف جداگانه و از همان مسیر ساخت/به‌روزرسانی REST commit می‌شود، پس رویداد، ممیزی، نسخه و فیلدهای ذخیره‌شده‌ی گردش‌کار مثل نوشتن تکی رفتار می‌کنند. `dry_run: true` فقط نوع ردیف‌ها را می‌سنجد، پس نقض یکتایی و کلید خارجی در اجرای واقعی پیدا می‌شود نه در آزمایشی.
- خطای ردیف `{row, code, message, errors[]}` است (`row` جای ردیف در پرونده است: در CSV سرستون ردیف ۱ است و داده از ۲ شروع می‌شود؛ در JSON اندیس آرایه به‌علاوه‌ی ۱). حداکثر ۵۰۰ خطا برمی‌گردد. کدها: `import.not_found`، `import.ambiguous_key`، `import.missing_key`، `import.bad_value` و کدهای `validation.*`، `conflict.duplicate` و کلید خارجی نوشتن تکی. ‏422های سطح پرونده: `import.key_missing`، `import.bad_key`، `import.unknown_column`، `import.duplicate_column`، `import.too_many_rows`، `import.too_large`، `import.bad_json`، `import.bad_csv`، `import.empty`.
- یک رویداد خلاصه `<app>.<model>.imported.v1` با `{created, updated, failed, mode}` فقط یک بار فرستاده می‌شود.
- بسته‌ی `sotun-io` تجزیه و نوشتن CSV/JSON را دارد (بدون کد پایگاه داده).

## views/&lt;key&gt;.yaml

نما یک صفحه از یک مدل را برای کلاینت‌های رابط توصیف می‌کند. جدول، قابلیت یا مجوز را عوض نمی‌کند؛ فقط می‌گوید کلاینت کدام فیلدها را و چگونه نشان دهد. برنامه‌ی وب نماها را از `GET /api/v1/t/{slug}/meta` می‌خواند؛ هر کلاینت دیگری (برنامه‌ی موبایل، عامل) هم می‌تواند همین داده را بگیرد. نام پرونده کلید نماست. بدون پرونده‌ی نما هم هر مدل یک فهرست و فرم پیش‌فرض دارد.

</div>

```yaml
# views/lead_list.yaml
model: lead                     # required: a model of this app
type: list                      # required: list | form | kanban | calendar
title: { en: Leads, fa: سرنخ‌ها }
columns: [name, company, stage, expected_value]
sort: [-created_at]             # -field = descending
filter: { stage: { ne: lost } } # filter language; fixed part of the screen
search: [name, email]           # text fields the search box looks in
```

<div dir="rtl">

| کلید | کاربرد | معنی |
|---|---|---|
| `model` | همه | کلید مدل. الزامی. |
| `type` | همه | `list`، `form`، `kanban` یا `calendar`. الزامی. |
| `title` | همه | عنوان صفحه، رشته یا نقشه‌ی زبان. |
| `columns` | list، kanban، calendar | فیلدهای نمایش (ستون‌های فهرست، فیلدهای کارت کانبان، برچسب رویداد تقویم). ستون‌های سامانه مثل `created_at` مجازند. |
| `sort` | list | کلید فیلدها، با `-field` برای نزولی. فیلدها باید ذخیره‌شده باشند (نه محاسبه‌ی مجازی). |
| `filter` | همه | زبان پالایه، روی پالایه‌هایی که کاربر می‌گذارد اعمال می‌شود. با مدل سنجیده می‌شود. |
| `group_by` | kanban (الزامی)، list | فیلدی که ستون‌ها را می‌سازد: برای کانبان `enum` یا `ref`، در جاهای دیگر `enum`، `ref` یا `bool`. |
| `sections` | form | فهرست بلوک‌های `{title, fields}`؛ هر بلوک گروهی از فیلدها روی فرم است. |
| `search` | list | فیلدهای متن‌مانند و ذخیره‌شده که جعبه‌ی جست‌وجو با آن‌ها می‌خواند. |
| `date` | calendar (الزامی) | فیلد `date` یا `datetime` که رویدادها روی آن می‌نشینند. |

</div>

```yaml
# views/deal_kanban.yaml
model: deal
type: kanban
group_by: stage
columns: [name, company, amount]
```

```yaml
# views/lead_form.yaml
model: lead
type: form
sections:
  - { title: { en: Lead }, fields: [name, company, source] }
  - { title: { en: Value }, fields: [expected_value, close_date] }
```

<div dir="rtl">

قاعده‌هایی که اعتبارسنج (`sotun validate`) اجرا می‌کند: `model` باید وجود داشته باشد؛ هر فیلدی که در `columns`، `sort`، `search`، `sections`، `group_by` و `date` نام برده شود باید باشد (`definition.unknown_field`، با «منظورتان این بود»)؛ فیلدهای `sort` باید قابل‌مرتب‌سازی باشند (`definition.bad_sort`)؛ فیلدهای `search` باید متنی باشند (`definition.bad_search`)؛ `group_by` باید نوع مجاز باشد (`definition.bad_group_by`)؛ کانبان بی `group_by` یا تقویم بی `date` خطای `definition.view_requires` است؛ `date` باید فیلد تاریخ یا تاریخ‌زمان باشد (`definition.bad_date_field`)؛ کلید ناشناخته رد می‌شود.

در پاسخ `meta` نخستین نمای هر نوع برای یک مدل جای پیش‌فرض داخلی را می‌گیرد (`<model>.list`، `<model>.form`، `<model>.kanban`)؛ نماهای بعدیِ همان نوع با کلید `<model>.<view key>` می‌آیند. نمای فهرست به نمای فرم مدل پیوند می‌خورد، اگر باشد. نماهای تقویم اعتبارسنجی و ذخیره می‌شوند، ولی هنوز در پاسخ `meta` نیستند.

## plugins/&lt;key&gt;.yaml (M8)

افزونه‌ی WASM در جعبه‌شنی که پیش یا پس از نوشتن روی مدل یا گذار گردش‌کار اجرا می‌شود. کلیدها: `title`، `module` (فایل `.wasm` یا `.wat` در همان پوشه‌ی `plugins/`)، `abi` (فقط `1`)، `on_failure` (`abort` یا `skip`)، `limits` (`fuel`، `timeout_ms`، `memory_mb`، `max_reads`)، `reads` (مدل‌های همین برنامه)، `errors` (کد `plugin.*` با ترجمه) و `hooks` (هر کدام `model`، `on`، `phase`، `run`، `writes`). شرح کامل، ABI و نمونه در `plugins.md`.

## پرونده‌های رفتار: کجا می‌نشینند و چطور بررسی می‌شوند

`workflows/`، `reports/`، `notifications/` و `jobs/` برای هر تعریف یک پرونده دارند (نام پرونده کلید است). همین نقشه‌ها را می‌شود درون‌خطی در `app.yaml` زیر `workflows:`، `reports:`، `notifications:` و `jobs:` هم نوشت؛ کلیدی که در هر دو جا باشد `definition.duplicate_<kind>` است. `sotun validate` همه‌ی مشکل‌ها را یک‌جا با مسیر پرونده و راهنما گزارش می‌کند. کدها بر اساس حوزه:

| حوزه | کدها |
|---|---|
| محاسبه‌شده | `definition.bad_compute`، `definition.compute_cycle`، `definition.not_applicable`، `definition.unknown_field` |
| گردش‌کار | `workflow.bad_field`، `bad_state_field`، `state_not_readonly`، `no_initial_state`، `no_transitions`، `unknown_state`، `bad_from`، `bad_role`، `bad_value`، `bad_expression`، `leaves_final`، `reserved_verb`، `reserved_event`، `duplicate` |
| گزارش | `report.bad_field`، `bad_group`، `bad_bucket`، `bad_sort`، `bad_limit`، `no_measures`، `missing_field`، `duplicate_column`، `model_named_report` |
| اعلان | `notification.bad_event`، `bad_recipient`، `no_recipients`، `bad_placeholder` |
| کار زمان‌بندی‌شده | `job.bad_schedule`، `bad_capability`، `unknown_capability`، `bad_input` |
| افزونه | `plugin.bad_abi`، `bad_module_path`، `module_invalid`، `bad_limit`، `unknown_model`، `duplicate_read`، `bad_error_code`، `empty_message`، `no_hooks`، `too_many_hooks`، `duplicate_hook`، `bad_export`، `unknown_event`، `unknown_field`، `field_not_writable`، `writes_after`، `writes_unsupported`، `duplicate_write` |

</div>

## جست‌وجوی متن کامل

برای هر مدل با کلید `fulltext` روشنش می‌کنید: فهرستی از فیلدهای ذخیره‌شده‌ی `string`، `text`، `email`، `phone`، `url` یا `enum` (هر فیلد حداکثر یک بار؛ غیر از این `definition.bad_fulltext` می‌شود):

```yaml
models:
  customer:
    fulltext: [name, notes]
```

‏`sotun migrate` یک شاخص GIN روی `to_tsvector('simple', ...)` همین فیلدها می‌سازد. بعد `GET .../customer?q=alice wonder` و ورودی `q` در `<app>.<model>.list` و `.export` (روی MCP هم) در آن جست‌وجو می‌کنند و با `filter` AND می‌شوند.

- نحو مثل جست‌وجوی وب است: واژه‌ها AND می‌شوند، `"یک عبارت"`، `a or b`، و `-حذف`. حروف بزرگ و کوچک فرقی ندارند.
- پیکربندی `simple` ریشه‌یابی و واژه‌ی توقف ندارد، پس فارسی و انگلیسی یکسان رفتار می‌کنند. جست‌وجوی پیشوندی نیست (`alic` متن `Alice` را پیدا نمی‌کند) و رتبه‌بندی ارتباط هم نیست: ردیف‌ها به ترتیب عادی فهرست می‌آیند.
- ‏`q` خالی نادیده گرفته می‌شود. بیش از ۲۰۰ نویسه `400 query.bad_search` است. مدلی که `fulltext` ندارد `400 query.no_fulltext` می‌دهد.
- اگر فراخواننده اجازه‌ی خواندن بعضی از این فیلدها را نداشته باشد، فقط روی فیلدهای قابل‌خواندنش جست‌وجو می‌شود (هیچ‌کدام قابل‌خواندن نباشد: هیچ ردیفی)، تا فیلد پوشانده‌شده را نشود حدس زد. این مسیر به‌جای شاخص، اسکن می‌کند.

## فایل‌ها

فایل‌ها بیرون از پایگاه داده نگه داشته می‌شوند، پشت یک انبار که سرور انتخاب می‌کند (`SOTUN_FILES_BACKEND`: دیسک `local` یا یک انبار سازگار با S3 به نام `s3`؛ [deployment.md](deployment.md) را ببینید). هر فایل مال یک فضای کار است، با همان امنیت سطح ردیف رکوردها خوانده می‌شود و در لاگ ممیزی ثبت می‌شود (`files.file.upload` و `.delete`).

| قابلیت | REST | توضیح |
|---|---|---|
| `files.file.upload` | ‏`POST /api/v1/t/{slug}/files?name=report.pdf` با بایت‌های خام و `Content-Type` | ‏`201` و `{id, name, content_type, size, sha256, created_at}` |
| `files.file.list` | ‏`GET .../files?limit=&before_id=` | ‏`{items, next_before_id}` |
| `files.file.get` | فراخوانی قابلیت (MCP، CLI) | فقط فراداده؛ ‏`GET .../files/{id}` همان دانلود است |
| `files.file.download` | ‏`GET .../files/{id}` | پیوست؛ ‏`?inline` فقط برای png و jpeg و gif و webp؛ ابزار MCP نیست |
| `files.file.delete` | ‏`DELETE .../files/{id}` | |

خطاها: ‏`file.too_large` ‏413، ‏`file.type_not_allowed` و `file.type_mismatch` ‏415، ‏`file.empty` ‏400، ‏`file.not_found` ‏404. شیء برگشتی را در یک فیلد `file` بگذارید تا به رکورد وصل شود. شناسه هنگام ذخیره‌ی رکورد بررسی نمی‌شود و حذف فایل رکوردهایی که به آن اشاره دارند را ویرایش نمی‌کند.
