import { describe, expect, it } from "vitest";
import { evalExpression } from "./calc";

describe("evalExpression", () => {
  it("follows precedence, brackets and unary minus", () => {
    expect(evalExpression("2+3*4")).toBe(14);
    expect(evalExpression("(2+3)*4")).toBe(20);
    expect(evalExpression("-5+2")).toBe(-3);
    expect(evalExpression("10/4")).toBe(2.5);
    expect(evalExpression("0.1+0.2")).toBe(0.3);
  });

  it("reads Persian digits, symbols and separators", () => {
    expect(evalExpression("۱٬۲۰۰×۲")).toBe(2400);
    expect(evalExpression("٣٫٥ ÷ ٢")).toBe(1.75);
    expect(evalExpression("1,000 − 1")).toBe(999);
  });

  it("rejects incomplete or unsafe input", () => {
    expect(evalExpression("")).toBeNull();
    expect(evalExpression("2+")).toBeNull();
    expect(evalExpression("(2")).toBeNull();
    expect(evalExpression("1/0")).toBeNull();
    expect(evalExpression("alert(1)")).toBeNull();
  });
});
