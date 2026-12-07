# Definition reference (draft; M2 owns the final language)

An app is a folder in `SOTUN_APPS_DIR` (default `./apps`):

```text
apps/crm/
  app.yaml            # header
  models/lead.yaml    # one model per file, file stem = model key
  policies.yaml       # permissions (sotun-authz)
  views/*.yaml        # M5
  workflows/*.yaml    # M4
  reports/*.yaml      # M4
```

## app.yaml

```yaml
app: crm                      # key: ^[a-z][a-z0-9_]{0,62}$
version: 0.1.0
title: { en: CRM, fa: مدیریت مشتری }
depends_on: [contacts]
```

## models/<model>.yaml

```yaml
title: { en: Lead, fa: سرنخ }
title_plural: { en: Leads, fa: سرنخ‌ها }
display: name                 # field used as record label
audit: true                   # audit every change (default true)
archive: true                 # soft delete via archived_at
unique: [[email]]
fields:
  name:   { type: string, required: true, max: 200, label: { en: Name, fa: نام } }
  email:  { type: email }
  amount: { type: money, scale: 2, min: 0 }
  stage:  { type: enum, values: [new, qualified, won, lost], default: new }
  owner:  { type: ref, to: sotun.user }
  total:  { type: decimal, compute: "amount * 1.09" }   # M4
```

Field types: `string text int decimal money bool date datetime enum ref email phone url json file`.
Reserved columns added to every table (do not declare): `id tenant_id created_at created_by
updated_at updated_by archived_at version`.

Each model gets capabilities `<app>.<model>.list|get|create|update|delete` (M2), plus workflow
transitions `<app>.<model>.<transition>` (M4).

## policies.yaml

```yaml
permit:
  - roles: [crm.sales]
    capabilities: [crm.lead.*, crm.contact.read]
forbid:
  - roles: [crm.intern]
    capabilities: [crm.lead.delete]
    doors: [mcp, ai]
```

Order: operator > forbid > tenant owner/admin > permit > deny. `roles: ["*"]` = any signed-in
user, `["anyone"]` = also anonymous. `when` / `fields` (row filters, field masks) are applied by the
engine (M2/M3).

Validation (`sotun validate`) reports every problem with a path such as
`apps/crm/models/lead.yaml/fields/amount/type` and a hint.
