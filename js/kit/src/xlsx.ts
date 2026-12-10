/**
 * A one-sheet `.xlsx` file without any dependency: the minimal OOXML parts in an uncompressed ZIP.
 * Text is written as inline strings, so a spreadsheet never reads it as a formula.
 */

/** A text cell, or a decimal string that the spreadsheet should treat as a number. */
export type XlsxCell = string | { number: string };

export interface XlsxOptions {
  /** Sheet tab name; trimmed to what spreadsheets accept. */
  sheet?: string;
  /** Right-to-left sheet view (Persian, Arabic, Kurdish). */
  rtl?: boolean;
}

const MIME = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const MAIN = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG = "http://schemas.openxmlformats.org/package/2006";
const TYPE = "application/vnd.openxmlformats-officedocument.spreadsheetml";
const HEAD = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>';

function xml(value: string): string {
  return (
    value
      // characters XML 1.0 does not allow at all
      // biome-ignore lint/suspicious/noControlCharactersInRegex: that is what is removed
      .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f￾￿]/g, "")
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;")
  );
}

/** A spreadsheet keeps 15 digits; anything longer, or not a plain decimal, stays text. */
function isNumber(value: string): boolean {
  return /^-?\d+(\.\d+)?$/.test(value) && value.replace(/\D/g, "").length <= 15;
}

function columnName(index: number): string {
  let name = "";
  for (let n = index + 1; n > 0; n = Math.floor((n - 1) / 26)) {
    name = String.fromCharCode(65 + ((n - 1) % 26)) + name;
  }
  return name;
}

function cellXml(cell: XlsxCell, ref: string, style: string): string {
  const raw = typeof cell === "string" ? cell : cell.number;
  if (typeof cell !== "string" && isNumber(raw)) return `<c r="${ref}"${style}><v>${raw}</v></c>`;
  return `<c r="${ref}"${style} t="inlineStr"><is><t xml:space="preserve">${xml(raw)}</t></is></c>`;
}

/** The first row is the header (bold). */
function sheetXml(rows: readonly (readonly XlsxCell[])[], rtl: boolean): string {
  const body = rows
    .map((row, r) => {
      const style = r === 0 ? ' s="1"' : "";
      const cells = row.map((c, i) => cellXml(c, `${columnName(i)}${r + 1}`, style)).join("");
      return `<row r="${r + 1}">${cells}</row>`;
    })
    .join("");
  const width = Math.max(1, ...rows.map((r) => r.length));
  return (
    `${HEAD}<worksheet xmlns="${MAIN}">` +
    `<sheetViews><sheetView workbookViewId="0"${rtl ? ' rightToLeft="1"' : ""}/></sheetViews>` +
    `<cols><col min="1" max="${width}" width="18" customWidth="1"/></cols>` +
    `<sheetData>${body}</sheetData></worksheet>`
  );
}

function parts(rows: readonly (readonly XlsxCell[])[], options: XlsxOptions): [string, string][] {
  const name = (options.sheet ?? "").replace(/[\\/?*[\]:]/g, " ").trim().slice(0, 31) || "Sheet1";
  const override = (part: string, kind: string) =>
    `<Override PartName="/xl/${part}" ContentType="${TYPE}.${kind}+xml"/>`;
  const rel = (id: number, kind: string, target: string) =>
    `<Relationship Id="rId${id}" Type="${REL}/${kind}" Target="${target}"/>`;
  return [
    [
      "[Content_Types].xml",
      `${HEAD}<Types xmlns="${PKG}/content-types">` +
        '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
        '<Default Extension="xml" ContentType="application/xml"/>' +
        override("workbook.xml", "sheet.main") +
        override("worksheets/sheet1.xml", "worksheet") +
        override("styles.xml", "styles") +
        "</Types>",
    ],
    [
      "_rels/.rels",
      `${HEAD}<Relationships xmlns="${PKG}/relationships">${rel(1, "officeDocument", "xl/workbook.xml")}</Relationships>`,
    ],
    [
      "xl/workbook.xml",
      `${HEAD}<workbook xmlns="${MAIN}" xmlns:r="${REL}"><sheets><sheet name="${xml(name)}" sheetId="1" r:id="rId1"/></sheets></workbook>`,
    ],
    [
      "xl/_rels/workbook.xml.rels",
      `${HEAD}<Relationships xmlns="${PKG}/relationships">${rel(1, "worksheet", "worksheets/sheet1.xml")}${rel(2, "styles", "styles.xml")}</Relationships>`,
    ],
    [
      "xl/styles.xml",
      `${HEAD}<styleSheet xmlns="${MAIN}">` +
        '<fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts>' +
        '<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>' +
        '<borders count="1"><border/></borders>' +
        '<cellStyleXfs count="1"><xf/></cellStyleXfs>' +
        '<cellXfs count="2"><xf xfId="0"/><xf xfId="0" fontId="1" applyFont="1"/></cellXfs>' +
        "</styleSheet>",
    ],
    ["xl/worksheets/sheet1.xml", sheetXml(rows, options.rtl ?? false)],
  ];
}

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});

function crc32(data: Uint8Array): number {
  let c = 0xffffffff;
  for (const byte of data) c = (CRC_TABLE[(c ^ byte) & 0xff] as number) ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/** Little-endian record: each field is `[value, bytes]`. */
function record(...fields: [number, 2 | 4][]): Uint8Array {
  const out = new Uint8Array(fields.reduce((n, f) => n + f[1], 0));
  const view = new DataView(out.buffer);
  let at = 0;
  for (const [value, size] of fields) {
    if (size === 2) view.setUint16(at, value, true);
    else view.setUint32(at, value, true);
    at += size;
  }
  return out;
}

function join(chunks: readonly Uint8Array[]): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const c of chunks) {
    out.set(c, at);
    at += c.length;
  }
  return out;
}

/** Files stored without compression; names are UTF-8, dates are fixed so output is repeatable. */
function zip(files: readonly [string, string][]): Uint8Array<ArrayBuffer> {
  const encode = new TextEncoder();
  const local: Uint8Array[] = [];
  const central: Uint8Array[] = [];
  let offset = 0;
  for (const [path, text] of files) {
    const name = encode.encode(path);
    const data = encode.encode(text);
    // version, flags (UTF-8), method (stored), time, date (1980-01-01), crc, sizes, name length
    const common: [number, 2 | 4][] = [
      [20, 2],
      [0x0800, 2],
      [0, 2],
      [0, 2],
      [0x21, 2],
      [crc32(data), 4],
      [data.length, 4],
      [data.length, 4],
      [name.length, 2],
      [0, 2],
    ];
    const header = record([0x04034b50, 4], ...common);
    local.push(header, name, data);
    central.push(
      record([0x02014b50, 4], [20, 2], ...common, [0, 2], [0, 2], [0, 2], [0, 4], [offset, 4]),
      name,
    );
    offset += header.length + name.length + data.length;
  }
  const directory = join(central);
  const end = record(
    [0x06054b50, 4],
    [0, 2],
    [0, 2],
    [files.length, 2],
    [files.length, 2],
    [directory.length, 4],
    [offset, 4],
    [0, 2],
  );
  return join([...local, directory, end]);
}

export function toXlsx(
  rows: readonly (readonly XlsxCell[])[],
  options: XlsxOptions = {},
): Uint8Array<ArrayBuffer> {
  return zip(parts(rows, options));
}

/** Saves rows as `<name>.xlsx`. */
export function downloadXlsx(
  name: string,
  rows: readonly (readonly XlsxCell[])[],
  options: XlsxOptions = {},
): void {
  const url = URL.createObjectURL(new Blob([toXlsx(rows, options)], { type: MIME }));
  const link = document.createElement("a");
  link.href = url;
  link.download = `${name}.xlsx`;
  link.click();
  URL.revokeObjectURL(url);
}
