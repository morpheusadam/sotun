import { describe, expect, it } from "vitest";
import { weightedDate } from "./average";
import { numberToWords } from "./words";

describe("numberToWords", () => {
  it("writes amounts in three languages", () => {
    expect(numberToWords("1250000", "fa")).toBe("یک میلیون و دویست و پنجاه هزار");
    expect(numberToWords("1021", "en")).toBe("one thousand twenty-one");
    expect(numberToWords(315n, "ckb")).toBe("سێسەد و پازدە");
    expect(numberToWords("0", "en")).toBe("zero");
  });

  it("answers nothing for what it cannot write", () => {
    expect(numberToWords("-5", "en")).toBe("");
    expect(numberToWords("1.5", "fa")).toBe("");
    expect(numberToWords("1000000000000000", "en")).toBe("");
  });
});

describe("weightedDate", () => {
  it("leans toward the larger amount", () => {
    const items = [
      { amount: "100", date: "2026-01-01" },
      { amount: "300", date: "2026-01-11" },
    ];
    expect(weightedDate(items)).toEqual({ date: "2026-01-09", total: 400n });
  });

  it("is null without amounts", () => {
    expect(weightedDate([])).toBeNull();
    expect(weightedDate([{ amount: "0", date: "2026-01-01" }])).toBeNull();
  });
});
