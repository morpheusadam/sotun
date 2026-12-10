/** One CSV cell: quoted, and never read as a formula by a spreadsheet. */
function csvCell(value: string): string {
  const risky = /^[=+\-@\t\r]/.test(value) && !/^[+-]?[\d.,\s]+$/.test(value);
  return `"${(risky ? `'${value}` : value).replaceAll('"', '""')}"`;
}

export function toCsv(rows: readonly (readonly string[])[]): string {
  return rows.map((r) => r.map(csvCell).join(",")).join("\r\n");
}

/** Saves rows as a UTF-8 file (with BOM, so Persian text opens correctly in Excel). */
export function downloadCsv(name: string, rows: readonly (readonly string[])[]): void {
  const url = URL.createObjectURL(
    new Blob([String.fromCharCode(0xfeff), toCsv(rows)], { type: "text/csv;charset=utf-8" }),
  );
  const link = document.createElement("a");
  link.href = url;
  link.download = `${name}.csv`;
  link.click();
  URL.revokeObjectURL(url);
}
