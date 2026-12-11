import { describe, expect, it } from "vitest";
import { fillTemplate, smsHref, smsParts } from "./sms";

describe("sms", () => {
  it("counts GSM-7 and Unicode parts", () => {
    expect(smsParts("")).toEqual({ length: 0, parts: 0, unicode: false });
    expect(smsParts("a".repeat(160)).parts).toBe(1);
    expect(smsParts("a".repeat(161)).parts).toBe(2);
    expect(smsParts("[€]")).toMatchObject({ length: 6, unicode: false });
    expect(smsParts("س".repeat(70))).toMatchObject({ parts: 1, unicode: true });
    expect(smsParts("س".repeat(71)).parts).toBe(2);
  });
  it("fills known placeholders only", () => {
    expect(fillTemplate("{name}: {balance} {x}", { name: "Ali", balance: "10" })).toBe("Ali: 10 {x}");
  });
  it("builds a link", () => {
    expect(smsHref("+964 (750) 11-22", "hi & bye")).toBe("sms:+9647501122?body=hi%20%26%20bye");
  });
});
