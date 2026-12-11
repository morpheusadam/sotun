import { describe, expect, it } from "vitest";
import { fitSize, splitDataUrl } from "./photo";

describe("photo", () => {
  it("shrinks the longer side and never enlarges", () => {
    expect(fitSize(4000, 2000, 1280)).toEqual({ width: 1280, height: 640 });
    expect(fitSize(600, 1200, 1000)).toEqual({ width: 500, height: 1000 });
    expect(fitSize(300, 200, 1280)).toEqual({ width: 300, height: 200 });
  });

  it("splits a data URL", () => {
    expect(splitDataUrl("data:image/jpeg;base64,AAA=")).toEqual({
      content_type: "image/jpeg",
      data_base64: "AAA=",
    });
    expect(splitDataUrl("https://example.com/a.jpg")).toBeNull();
  });
});
