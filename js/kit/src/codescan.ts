/**
 * Reading barcodes and QR codes from a camera picture with the browser's
 * `BarcodeDetector`. `watchCodes` polls a picture source and reports each new
 * code once. No dependencies.
 */

export interface DetectedCode {
  rawValue: string;
}

export interface CodeDetector {
  detect(source: unknown): Promise<DetectedCode[]>;
}

type DetectorCtor = new (options?: { formats?: string[] }) => CodeDetector;

/** The formats shop labels use, plus QR. */
const FORMATS = ["code_128", "ean_13", "ean_8", "upc_a", "upc_e", "code_39", "itf", "qr_code"];

/** The browser's detector, or null where it does not exist (Firefox, Safari, most desktops). */
export function createCodeDetector(scope: object = globalThis): CodeDetector | null {
  const Ctor = (scope as { BarcodeDetector?: DetectorCtor }).BarcodeDetector;
  if (!Ctor) return null;
  try {
    return new Ctor({ formats: FORMATS });
  } catch {
    return null;
  }
}

export interface WatchOptions {
  detector: CodeDetector;
  /** The picture to read now (a playing `<video>`), or null while none is ready. */
  source: () => unknown;
  onCode: (code: string) => void;
  /** Time between reads. Default 250 ms. */
  intervalMs?: number;
  /** The same code is not reported again within this time. Default 2000 ms. */
  repeatMs?: number;
  now?: () => number;
}

/** Start reading; the returned function stops it. */
export function watchCodes(options: WatchOptions): () => void {
  const { detector, source, onCode, intervalMs = 250, repeatMs = 2000, now = Date.now } = options;
  let stopped = false;
  let busy = false;
  let last = "";
  let lastAt = 0;
  const tick = async () => {
    if (busy || stopped) return;
    const picture = source();
    if (!picture) return;
    busy = true;
    try {
      const found = await detector.detect(picture);
      const code = found.map((f) => f.rawValue.trim()).find(Boolean);
      if (code && !stopped && (code !== last || now() - lastAt >= repeatMs)) {
        last = code;
        lastAt = now();
        onCode(code);
      }
    } catch {
      // a frame the detector cannot read: try the next one
    } finally {
      busy = false;
    }
  };
  const timer = setInterval(() => void tick(), intervalMs);
  return () => {
    stopped = true;
    clearInterval(timer);
  };
}
