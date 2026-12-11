import { describe, expect, it } from "vitest";
import { auditChanges } from "./audit";

describe("auditChanges", () => {
  it("lists old and new values as text", () => {
    expect(auditChanges({ fields: ["name", "n"], changes: { name: ["Jo", "Joe"], n: [null, 2] } })).toEqual([
      { field: "name", from: "Jo", to: "Joe" },
      { field: "n", from: "", to: "2" },
    ]);
  });

  it("gives nothing for rows without values", () => {
    expect(auditChanges({ fields: ["name"] })).toEqual([]);
    expect(auditChanges(null)).toEqual([]);
  });
});
