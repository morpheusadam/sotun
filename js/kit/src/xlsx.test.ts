import { describe, expect, it } from "vitest";
import { toXlsx } from "./xlsx";

const text = (bytes: Uint8Array) => new TextDecoder().decode(bytes);

describe("xlsx", () => {
  it("writes a ZIP whose directory lists every part", () => {
    const out = toXlsx([["a"]]);
    const view = new DataView(out.buffer);
    expect(view.getUint32(0, true)).toBe(0x04034b50);
    const end = out.length - 22;
    expect(view.getUint32(end, true)).toBe(0x06054b50);
    expect(view.getUint16(end + 10, true)).toBe(6);
    // the directory starts where the end record says it does
    expect(view.getUint32(view.getUint32(end + 16, true), true)).toBe(0x02014b50);
  });

  it("keeps numbers numeric, formulas and long digits as text, and mirrors for RTL", () => {
    const out = text(
      toXlsx([["head"], [{ number: "-12.5" }, "=1+1", "<&>", { number: "1234567890123456" }]], {
        rtl: true,
        sheet: "a/b",
      }),
    );
    expect(out).toContain('<c r="A2"><v>-12.5</v></c>');
    expect(out).toContain('<t xml:space="preserve">=1+1</t>');
    expect(out).toContain("&lt;&amp;&gt;");
    expect(out).toContain('<t xml:space="preserve">1234567890123456</t>');
    expect(out).toContain('rightToLeft="1"');
    expect(out).toContain('<sheet name="a b"');
  });
});
