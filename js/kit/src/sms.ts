/** Text messages without a gateway: length accounting, templates and the `sms:` link. */

const GSM7 =
  "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà";
/** Characters of the GSM-7 extension table, which take two places. */
const GSM7_EXTENDED = "^{}\\[~]|€";

export interface SmsParts {
  /** Places used (UTF-16 units for Unicode, septets for GSM-7). */
  length: number;
  /** Number of messages the carrier will send. */
  parts: number;
  /** True when the text needs Unicode (Persian, Arabic, emoji...). */
  unicode: boolean;
}

export function smsParts(text: string): SmsParts {
  let septets = 0;
  let unicode = false;
  for (const ch of text) {
    if (GSM7.includes(ch)) septets += 1;
    else if (GSM7_EXTENDED.includes(ch)) septets += 2;
    else unicode = true;
  }
  const length = unicode ? text.length : septets;
  const [single, joined] = unicode ? [70, 67] : [160, 153];
  const parts = length === 0 ? 0 : length <= single ? 1 : Math.ceil(length / joined);
  return { length, parts, unicode };
}

/** Replaces `{name}` placeholders; unknown ones stay as typed. */
export function fillTemplate(template: string, values: Readonly<Record<string, string>>): string {
  return template.replace(/\{(\w+)\}/g, (whole, key: string) => (Object.hasOwn(values, key) ? values[key]! : whole));
}

/** A link that opens the device's own messaging app with the text ready. */
export function smsHref(phone: string, body: string): string {
  return `sms:${phone.replace(/[^+\d]/g, "")}?body=${encodeURIComponent(body)}`;
}
