/** The old and new values an audit row of `sotun.audit.list` holds (models with `audit_values`). */
export interface AuditChange {
  field: string;
  from: string;
  to: string;
}

const text = (v: unknown): string => {
  if (v === null || v === undefined) return "";
  return typeof v === "object" ? JSON.stringify(v) : String(v);
};

/** `data.changes` = `{ field: [old, new] }` as a list; anything else gives an empty list. */
export function auditChanges(data: unknown): AuditChange[] {
  const changes = (data as { changes?: unknown } | null | undefined)?.changes;
  if (!changes || typeof changes !== "object") return [];
  return Object.entries(changes).flatMap(([field, pair]) =>
    Array.isArray(pair) ? [{ field, from: text(pair[0]), to: text(pair[1]) }] : [],
  );
}
