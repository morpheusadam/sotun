# Reference app: accounting (accounting-starter)

`apps/accounting` (v0.1.0). Chart of accounts, journals, journal entries with lines, partners, invoices,
multi-currency. All amounts are decimal strings; stored computed fields do the arithmetic server side.

| Model | Notes |
|---|---|
| `currency`, `exchange_rate` | ISO code (3 letters, unique), `decimals`, one base currency; rates as `decimal(8)`, unique per currency and date, must be > 0 |
| `account` | unique `code`, `kind` asset/liability/equity/income/expense, parent account, stored `normal_side` (debit or credit) |
| `journal` | general, sales, purchases, bank, cash, opening; default account |
| `partner` | customer, supplier or both; email, tax id, currency |
| `journal_entry` | `number`, journal, date, currency + `rate`; `state` draft, posted, reversed; control totals `total_debit/total_credit`; stored `imbalance`; CHECK `imbalance = 0` |
| `journal_line` | entry (cascade), `line_no`, account, `debit`, `credit`, stored `signed`; CHECKs: one side only, an amount > 0; `state` draft/posted; unique (entry, line_no) |
| `invoice` | sale or purchase, `state` draft, posted, paid, cancelled; `subtotal`, `tax_rate`; stored `tax`, `total`, `total_base` (in base currency), `balance` |
| `invoice_line` | quantity (4 decimals), unit price, discount %, stored `amount` |

Workflows: `journal_entry` post (guard: total debit > 0 and imbalance = 0; sets `posted_on`) and reverse;
`journal_line` post; `invoice` post (needs `due_date`), pay (needs `paid_on`; sets `amount_paid = total`), cancel.
Policies: `accounting.accountant` reads and writes, but a posted entry, posted line or non-draft invoice is
hidden from update/delete by a row scope (`when: {state: draft}`); `accounting.viewer` is read only.

Reports: `trial_balance` (posted lines by account, debit, credit, net), `ledger_monthly`, `entry_check`
(net per entry, must be 0), `invoice_lines_check`, `invoice_summary`, `receivables`, `payables`.
Notifications: entry posted, invoice paid. Job: `daily_entry_check`.

Seed: 4 currencies and 5 rates, 19 accounts, 4 journals, 6 partners, 6 entries (5 posted, 1 draft) with 12 lines,
6 invoices (3 currencies, tax) with 9 lines. After seeding the trial balance is 65,840.00 debit and credit, net 0.

Engine gaps and how the app works around them: see "Gaps" in `docs/migration-path.md` (balance across the
lines of an entry is enforced on the header totals plus the `entry_check` report; posting an invoice does not
create its journal entry; the client sends `subtotal`).
