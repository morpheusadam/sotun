/**
 * Weighing scales on a serial port (Web Serial). `parseScaleLine` reads the
 * ASCII line most shop and lab scales send; `createScale` keeps one connection
 * and the latest reading. No dependencies.
 */

export interface ScaleReading {
  /** Weight in grams as a decimal string ("12.345"). */
  grams: string;
  /** False while the scale says the pan is still moving. */
  stable: boolean;
}

/** Power of ten that turns the unit into grams. */
const UNIT_SHIFT: Record<string, number> = { kg: 3, g: 0, gr: 0, mg: -3 };

/** Move the decimal point without going through floating point. */
function shift(digits: string, by: number): string {
  const [int = "0", frac = ""] = digits.split(".");
  let all = int + frac;
  let point = int.length + by;
  if (point < 1) {
    all = "0".repeat(1 - point) + all;
    point = 1;
  } else {
    all += "0".repeat(Math.max(0, point - all.length));
  }
  const head = all.slice(0, point).replace(/^0+(?=\d)/, "");
  const tail = all.slice(point);
  return tail ? `${head}.${tail}` : head;
}

/**
 * "ST,GS,+  12.345 g" (A&D, CAS), "US,..." while moving, "  12.345 g" or
 * "+000012.345kg" (generic), "?" after the value (unstable).
 * Returns null for lines without a weight in a mass unit and for negatives.
 */
export function parseScaleLine(line: string): ScaleReading | null {
  const text = line.trim();
  const match = /([+-])?\s*(\d+(?:\.\d+)?)\s*(kg|mg|gr|g)\b\s*(\?)?/i.exec(text);
  if (!match) return null;
  const [, sign, digits = "0", unit = "g", moving] = match;
  const grams = shift(digits, UNIT_SHIFT[unit.toLowerCase()] ?? 0);
  if (sign === "-" && /[1-9]/.test(grams)) return null;
  return { grams, stable: !moving && !/^(US|SD)\b/i.test(text) };
}

export interface ScaleSettings {
  baudRate: number;
  dataBits: 7 | 8;
  parity: "none" | "even" | "odd";
}

export const defaultScaleSettings: ScaleSettings = { baudRate: 9600, dataBits: 8, parity: "none" };

export interface ScalePort {
  open(options: ScaleSettings): Promise<void>;
  close(): Promise<void>;
  readable: ReadableStream<Uint8Array> | null;
}

/** The part of `navigator.serial` used here. */
export interface SerialLike {
  getPorts(): Promise<ScalePort[]>;
  requestPort(): Promise<ScalePort>;
}

export type ScaleStatus = "unsupported" | "off" | "on" | "error";

export interface ScaleState {
  status: ScaleStatus;
  reading: ScaleReading | null;
}

export interface Scale {
  getState(): ScaleState;
  subscribe(listener: () => void): () => void;
  /** `ask` opens the browser port picker; without it only an already allowed port is used. */
  connect(settings: ScaleSettings, ask?: boolean): Promise<boolean>;
  disconnect(): Promise<void>;
}

export function createScale(serial: () => SerialLike | undefined): Scale {
  let state: ScaleState = { status: serial() ? "off" : "unsupported", reading: null };
  const listeners = new Set<() => void>();
  let port: ScalePort | null = null;
  let reader: ReadableStreamDefaultReader<Uint8Array> | null = null;
  let loop: Promise<void> | null = null;
  let pending: Promise<boolean> | null = null;

  const set = (next: Partial<ScaleState>) => {
    state = { ...state, ...next };
    for (const l of listeners) l();
  };

  async function read(from: ReadableStreamDefaultReader<Uint8Array>): Promise<void> {
    const decoder = new TextDecoder();
    let buffer = "";
    try {
      for (;;) {
        const { value, done } = await from.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        const lines = buffer.split(/[\r\n]+/);
        buffer = (lines.pop() ?? "").slice(-200);
        for (const line of lines) {
          const reading = parseScaleLine(line);
          if (!reading) continue;
          const last = state.reading;
          if (last?.grams !== reading.grams || last.stable !== reading.stable) set({ reading });
        }
      }
    } catch {
      // unplugged: reported below
    }
    from.releaseLock();
    // Still the current reader means nobody asked to stop.
    if (reader === from) set({ status: "error", reading: null });
  }

  async function disconnect(): Promise<void> {
    const r = reader;
    const p = port;
    reader = null;
    port = null;
    try {
      await r?.cancel();
      await loop;
      await p?.close();
    } catch {
      // the device is already gone
    }
    if (state.status !== "unsupported") set({ status: "off", reading: null });
  }

  async function open(settings: ScaleSettings, ask: boolean): Promise<boolean> {
    const api = serial();
    if (!api) return false;
    await disconnect();
    try {
      const next = ask ? await api.requestPort() : (await api.getPorts())[0];
      if (!next) return false;
      await next.open(settings);
      if (!next.readable) throw new Error("port not readable");
      port = next;
      reader = next.readable.getReader();
      set({ status: "on", reading: null });
      loop = read(reader);
      return true;
    } catch {
      set({ status: "error", reading: null });
      return false;
    }
  }

  return {
    getState: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    connect(settings, ask = false) {
      pending ??= open(settings, ask).finally(() => {
        pending = null;
      });
      return pending;
    },
    disconnect,
  };
}

const KEY = "kit.scale";

/** Per-device choice: null while the scale is switched off. */
export function loadScaleSettings(): ScaleSettings | null {
  try {
    const raw = globalThis.localStorage?.getItem(KEY);
    return raw ? { ...defaultScaleSettings, ...(JSON.parse(raw) as Partial<ScaleSettings>) } : null;
  } catch {
    return null;
  }
}

export function saveScaleSettings(settings: ScaleSettings | null): void {
  try {
    if (settings) globalThis.localStorage?.setItem(KEY, JSON.stringify(settings));
    else globalThis.localStorage?.removeItem(KEY);
  } catch {
    // storage blocked: the choice lasts for this visit only
  }
}

/** The one scale of this browser tab. */
export const scale: Scale = createScale(() =>
  typeof navigator === "undefined" ? undefined : (navigator as { serial?: SerialLike }).serial,
);
