/**
 * Desk-calculator expression evaluator: + - * / ( ) and decimals, no eval.
 * Accepts Persian and Arabic-Indic digits, `×` `÷` `−`, and ignores thousands separators.
 * Returns null for anything that is not a complete, finite expression.
 */
const DIGITS: Record<string, string> = {};
for (let i = 0; i < 10; i++) {
  DIGITS[String.fromCharCode(0x06f0 + i)] = String(i);
  DIGITS[String.fromCharCode(0x0660 + i)] = String(i);
}

function normalise(text: string): string {
  return text
    .replace(/[۰-۹٠-٩]/g, (c) => DIGITS[c] ?? c)
    .replace(/[٫٬,\s]/g, (c) => (c === "٫" ? "." : ""))
    .replace(/×/g, "*")
    .replace(/÷/g, "/")
    .replace(/−/g, "-");
}

export function evalExpression(text: string): number | null {
  const s = normalise(text);
  if (!s) return null;
  let pos = 0;
  const peek = () => s[pos];

  const number = (): number | null => {
    const m = /^\d+(?:\.\d*)?|^\.\d+/.exec(s.slice(pos));
    if (!m) return null;
    pos += m[0].length;
    return Number(m[0]);
  };
  const factor = (): number | null => {
    if (peek() === "-") {
      pos++;
      const v = factor();
      return v === null ? null : -v;
    }
    if (peek() === "+") {
      pos++;
      return factor();
    }
    if (peek() === "(") {
      pos++;
      const v = sum();
      if (v === null || peek() !== ")") return null;
      pos++;
      return v;
    }
    return number();
  };
  const product = (): number | null => {
    let v = factor();
    while (v !== null && (peek() === "*" || peek() === "/")) {
      const op = s[pos++];
      const r = factor();
      if (r === null) return null;
      v = op === "*" ? v * r : v / r;
    }
    return v;
  };
  const sum = (): number | null => {
    let v = product();
    while (v !== null && (peek() === "+" || peek() === "-")) {
      const op = s[pos++];
      const r = product();
      if (r === null) return null;
      v = op === "+" ? v + r : v - r;
    }
    return v;
  };

  const value = sum();
  if (value === null || pos !== s.length || !Number.isFinite(value)) return null;
  return Math.round(value * 1e10) / 1e10;
}
