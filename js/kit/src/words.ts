/** Whole numbers written out in words, as on a cheque or a voucher. */
export type WordsLocale = "en" | "fa" | "ckb";

interface Language {
  zero: string;
  ones: readonly string[]; // 1..19
  tens: readonly string[]; // 20, 30 .. 90
  hundreds: readonly string[]; // 100 .. 900
  scales: readonly string[]; // 10^3, 10^6, 10^9, 10^12
  join: string; // between hundreds, tens and ones, and between groups
  tensJoin: string;
}

const list = (text: string) => text.split(" ");

const EN_ONES = list(
  "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen",
);

const LANGUAGES: Record<WordsLocale, Language> = {
  en: {
    zero: "zero",
    ones: EN_ONES,
    tens: list("twenty thirty forty fifty sixty seventy eighty ninety"),
    hundreds: EN_ONES.slice(0, 9).map((one) => `${one} hundred`),
    scales: list("thousand million billion trillion"),
    join: " ",
    tensJoin: "-",
  },
  fa: {
    zero: "صفر",
    ones: list("یک دو سه چهار پنج شش هفت هشت نه ده یازده دوازده سیزده چهارده پانزده شانزده هفده هجده نوزده"),
    tens: list("بیست سی چهل پنجاه شصت هفتاد هشتاد نود"),
    hundreds: list("صد دویست سیصد چهارصد پانصد ششصد هفتصد هشتصد نهصد"),
    scales: list("هزار میلیون میلیارد تریلیون"),
    join: " و ",
    tensJoin: " و ",
  },
  ckb: {
    zero: "سفر",
    ones: list("یەک دوو سێ چوار پێنج شەش حەوت هەشت نۆ دە یازدە دوازدە سیازدە چواردە پازدە شازدە حەڤدە هەژدە نۆزدە"),
    tens: list("بیست سی چل پەنجا شەست حەفتا هەشتا نەوەد"),
    hundreds: list("سەد دووسەد سێسەد چوارسەد پێنجسەد شەشسەد حەوتسەد هەشتسەد نۆسەد"),
    scales: list("هەزار ملیۆن ملیار تریلیۆن"),
    join: " و ",
    tensJoin: " و ",
  },
};

function group(n: number, language: Language): string {
  const parts: string[] = [];
  const hundreds = Math.floor(n / 100);
  const rest = n % 100;
  if (hundreds) parts.push(language.hundreds[hundreds - 1] ?? "");
  if (rest >= 20) {
    const ten = language.tens[Math.floor(rest / 10) - 2] ?? "";
    const one = rest % 10;
    parts.push(one ? `${ten}${language.tensJoin}${language.ones[one - 1]}` : ten);
  } else if (rest) {
    parts.push(language.ones[rest - 1] ?? "");
  }
  return parts.join(language.join);
}

/** `value` is a whole number (digits only). Returns "" outside 0 .. 10^15 - 1. */
export function numberToWords(value: string | bigint, locale: WordsLocale): string {
  const digits = String(value);
  if (!/^\d+$/.test(digits)) return "";
  let n = BigInt(digits);
  if (n >= 1_000_000_000_000_000n) return "";
  const language = LANGUAGES[locale];
  if (n === 0n) return language.zero;
  const parts: string[] = [];
  for (let scale = 0; n > 0n; scale += 1, n /= 1000n) {
    const chunk = Number(n % 1000n);
    if (!chunk) continue;
    const words = group(chunk, language);
    parts.unshift(scale ? `${words} ${language.scales[scale - 1]}` : words);
  }
  return parts.join(language.join);
}
