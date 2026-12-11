import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CodeDetector, createCodeDetector, watchCodes } from "./codescan";

describe("createCodeDetector", () => {
  it("is null without BarcodeDetector", () => {
    expect(createCodeDetector({})).toBeNull();
  });

  it("asks for shop label formats", () => {
    let formats: string[] | undefined;
    const detector = createCodeDetector({
      BarcodeDetector: class {
        constructor(o?: { formats?: string[] }) {
          formats = o?.formats;
        }
        async detect() {
          return [];
        }
      },
    });
    expect(detector).not.toBeNull();
    expect(formats).toContain("code_128");
    expect(formats).toContain("qr_code");
  });
});

describe("watchCodes", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  const run = async (ms: number) => {
    await vi.advanceTimersByTimeAsync(ms);
  };

  it("reports a code once, again after the repeat time, and stops", async () => {
    let time = 0;
    const detector: CodeDetector = { detect: async () => [{ rawValue: " T-100 " }] };
    const seen: string[] = [];
    const stop = watchCodes({ detector, source: () => ({}), onCode: (c) => seen.push(c), now: () => time });
    await run(250);
    expect(seen).toEqual(["T-100"]);
    time = 1000;
    await run(250);
    expect(seen).toEqual(["T-100"]);
    time = 2500;
    await run(250);
    expect(seen).toEqual(["T-100", "T-100"]);
    stop();
    time = 9000;
    await run(1000);
    expect(seen).toHaveLength(2);
  });

  it("reports a different code at once and skips unreadable frames", async () => {
    const frames: Array<string | Error | null> = [new Error("bad"), null, "A", "B"];
    const detector: CodeDetector = {
      detect: async () => {
        const f = frames.shift();
        if (f instanceof Error) throw f;
        return f ? [{ rawValue: f }] : [];
      },
    };
    const seen: string[] = [];
    const stop = watchCodes({ detector, source: () => ({}), onCode: (c) => seen.push(c) });
    await run(1000);
    stop();
    expect(seen).toEqual(["A", "B"]);
  });

  it("waits while there is no picture", async () => {
    const detect = vi.fn(async () => [{ rawValue: "X" }]);
    const stop = watchCodes({ detector: { detect }, source: () => null, onCode: () => {} });
    await run(1000);
    stop();
    expect(detect).not.toHaveBeenCalled();
  });
});
