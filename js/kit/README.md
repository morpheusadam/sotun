# @sotun/kit

Headless front-end helpers shared by Sotun apps. No styling, no app words.

| Entry | What |
|---|---|
| `@sotun/kit` | `foldText`/`matchesText` (Persian and Arabic aware search), `toCsv`/`downloadCsv` (formula-safe), `code128Values`/`code128Path` (scannable labels), `matchBinding`/`isTypingTarget`, `periodStart`/`addDaysIso` (Gregorian and Solar Hijri), open-document tab operations, `createViewStore` (favourite/recent/saved views) |
| `@sotun/kit/react` | `useFormFactor`, `PrintPortal` (React 19, optional peer) |

TypeScript sources are exported as they are; the consuming bundler compiles them. Styled
components do not belong here: each app owns its design system.

Test: `pnpm install && pnpm typecheck && pnpm test`.
