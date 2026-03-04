import { describe, expect, it } from "vitest";

describe("counter state", () => {
  it("increments counter state twice", () => {
    const counter = { value: 0 };
    counter.value += 1;
    counter.value += 1;
    expect(counter.value).toBe(2);
  });
});
