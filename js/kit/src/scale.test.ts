import { describe, expect, it } from "vitest";
import { createScale, defaultScaleSettings, parseScaleLine, type ScalePort, type SerialLike } from "./scale";

describe("parseScaleLine", () => {
  it("reads common formats in grams", () => {
    expect(parseScaleLine("ST,GS,+  12.345 g")).toEqual({ grams: "12.345", stable: true });
    expect(parseScaleLine("US,GS,+  12.300 g")).toEqual({ grams: "12.300", stable: false });
    expect(parseScaleLine("+000001.5kg")).toEqual({ grams: "1500", stable: true });
    expect(parseScaleLine("  250 mg")).toEqual({ grams: "0.250", stable: true });
    expect(parseScaleLine("  0.002 kg ?")).toEqual({ grams: "2", stable: false });
  });

  it("ignores noise and negative weights", () => {
    expect(parseScaleLine("MODEL X-200")).toBeNull();
    expect(parseScaleLine("12.5 ct")).toBeNull();
    expect(parseScaleLine("- 1.000 g")).toBeNull();
    expect(parseScaleLine("-0.000 g")).toEqual({ grams: "0.000", stable: true });
  });
});

function fakePort(chunks: string[]): ScalePort {
  const encoder = new TextEncoder();
  return {
    open: async () => {},
    close: async () => {},
    readable: new ReadableStream<Uint8Array>({
      start(c) {
        for (const chunk of chunks) c.enqueue(encoder.encode(chunk));
      },
    }),
  };
}

describe("createScale", () => {
  it("joins split lines, keeps the latest reading and disconnects", async () => {
    const port = fakePort(["ST,GS,+ 1.0", "00 g\r\nST,GS,+ 2.500 g\r\n"]);
    const serial: SerialLike = { getPorts: async () => [port], requestPort: async () => port };
    const scale = createScale(() => serial);
    expect(await scale.connect(defaultScaleSettings)).toBe(true);
    await new Promise((r) => setTimeout(r, 10));
    expect(scale.getState()).toEqual({ status: "on", reading: { grams: "2.500", stable: true } });
    await scale.disconnect();
    expect(scale.getState()).toEqual({ status: "off", reading: null });
  });

  it("is unsupported without serial ports and quiet without an allowed one", async () => {
    expect(createScale(() => undefined).getState().status).toBe("unsupported");
    const none = createScale(() => ({ getPorts: async () => [], requestPort: () => Promise.reject() }));
    expect(await none.connect(defaultScaleSettings)).toBe(false);
    expect(none.getState().status).toBe("off");
    expect(await none.connect(defaultScaleSettings, true)).toBe(false);
    expect(none.getState().status).toBe("error");
  });
});
