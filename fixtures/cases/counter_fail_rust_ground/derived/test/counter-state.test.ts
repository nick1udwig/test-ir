import { describe, expect, it } from "vitest";

describe("counter state", () => {
  it("increments counter state twice", () => {
    let counter = 0;
    counter += 1;
    counter += 1;
    expect(counter).toBe(3);
  });
});
