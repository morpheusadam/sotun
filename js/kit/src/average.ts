/** The amount-weighted average of several due dates (one settlement date for many cheques or invoices). */
export interface DatedAmount {
  /** Positive whole number of minor units. */
  amount: string | bigint;
  /** ISO date, YYYY-MM-DD. */
  date: string;
}

const DAY = 86_400_000;
const dayNumber = (iso: string) => BigInt(Math.round(Date.parse(`${iso}T00:00:00Z`) / DAY));

/** Rounds to the nearest day (half a day goes later). Null when there is no amount to weigh. */
export function weightedDate(items: readonly DatedAmount[]): { date: string; total: bigint } | null {
  let total = 0n;
  let weighted = 0n;
  for (const item of items) {
    const amount = BigInt(item.amount);
    if (amount <= 0n || Number.isNaN(Date.parse(item.date))) continue;
    total += amount;
    weighted += amount * dayNumber(item.date);
  }
  if (total === 0n) return null;
  // BigInt division truncates toward zero; dates after 1970 are positive.
  const day = (2n * weighted + total) / (2n * total);
  return { date: new Date(Number(day) * DAY).toISOString().slice(0, 10), total };
}
