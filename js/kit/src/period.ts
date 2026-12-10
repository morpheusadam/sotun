/** Calendar periods over ISO dates (YYYY-MM-DD), Gregorian or Solar Hijri. */
export type Period = "today" | "week" | "month" | "year";

export interface PeriodCalendar {
  /** Months and years of the Solar Hijri (Persian) calendar. */
  persian: boolean;
  /** 0 = Sunday, 1 = Monday, 6 = Saturday. */
  weekStartsOn: number;
}

export function addDaysIso(iso: string, days: number): string {
  const date = new Date(`${iso}T12:00:00Z`);
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}

/** First day of the period that holds `iso`. */
export function periodStart(iso: string, period: Period, calendar: PeriodCalendar): string {
  if (period === "today") return iso;
  const date = new Date(`${iso}T12:00:00Z`);
  if (period === "week") return addDaysIso(iso, -((date.getUTCDay() - calendar.weekStartsOn + 7) % 7));
  const locale = calendar.persian ? "en-US-u-ca-persian" : "en-US";
  const parts = new Intl.DateTimeFormat(locale, { month: "numeric", day: "numeric", timeZone: "UTC" }).formatToParts(
    date,
  );
  const month = Number(parts.find((p) => p.type === "month")?.value);
  const day = Number(parts.find((p) => p.type === "day")?.value);
  if (period === "month") return addDaysIso(iso, 1 - day);
  if (!calendar.persian) return `${iso.slice(0, 4)}-01-01`;
  const dayOfYear = month <= 7 ? (month - 1) * 31 + day : 186 + (month - 7) * 30 + day;
  return addDaysIso(iso, 1 - dayOfYear);
}
