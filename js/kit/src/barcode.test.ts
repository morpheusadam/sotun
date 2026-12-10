import { describe, expect, it } from "vitest";
import { code128Path, code128Values } from "./barcode";

describe("code128", () => {
	it("adds start, weighted checksum and stop", () => {
		// PJJ123C: checksum 54 with start A (103), so 55 with start B (104).
		expect(code128Values("PJJ123C")).toEqual([
			104, 48, 42, 42, 17, 18, 19, 35, 55, 106,
		]);
	});

	it("draws 11 modules per symbol, 13 for stop, plus quiet zones", () => {
		for (let code = 32; code < 127; code++) {
			const text = String.fromCharCode(code);
			expect(code128Path(text)?.width).toBe(20 + 3 * 11 + 13);
		}
	});

	it("refuses what code set B cannot carry", () => {
		expect(code128Values("")).toBeNull();
		expect(code128Values("طلا")).toBeNull();
		expect(code128Path("a\nb")).toBeNull();
	});
});
