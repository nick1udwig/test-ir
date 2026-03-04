import { describe, expect, it } from "vitest";

describe("counter state", () => {
  it("increments counter state twice", () => {
    const counter = { value: 0 };
    const increment = () => {
      counter.value += 1;
    };

    increment();
    increment();

    expect(counter.value).toBe(2);
  });
});
