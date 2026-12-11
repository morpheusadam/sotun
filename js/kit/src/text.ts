/**
 * Folds text for search: Arabic and Persian letter forms, Persian and Arabic
 * digits, diacritics, tatweel and the zero-width non-joiner all match.
 */
export function foldText(text: string): string {
  return text
    .normalize("NFKC")
    .toLowerCase()
    .replace(/[\u064a\u0649]/g, "\u06cc")
    .replace(/\u0643/g, "\u06a9")
    .replace(/[\u06f0-\u06f9]/g, (d) => String(d.charCodeAt(0) - 0x06f0))
    .replace(/[\u0660-\u0669]/g, (d) => String(d.charCodeAt(0) - 0x0660))
    .replace(/[\u064b-\u065f\u0670\u0640\u200c]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

/** Every word of `query` occurs somewhere in `text` (partial words). */
export function matchesText(text: string, query: string): boolean {
  const hay = foldText(text);
  return foldText(query)
    .split(" ")
    .every((word) => hay.includes(word));
}

/** The query as a document serial number to look up, or "" when it is not one (no digit, or words). */
export function serialQuery(query: string): string {
  const q = foldText(query);
  return /\d/.test(q) && !q.includes(" ") ? q : "";
}
