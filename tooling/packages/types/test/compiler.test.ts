import { describe, expect, it } from "vitest";
import { DEFAULT_SOLIDITY_VERSION, isSupportedSolidityVersion } from "../src/compiler";

describe("compiler versions", () => {
  it("keeps checked arithmetic for new projects", () => {
    expect(DEFAULT_SOLIDITY_VERSION).toBe("0.8.19");
  });

  it.each(["=0.5.16", ">=0.4.22 <0.6", "^0.6.12", "0.7.6", "0.8.12", "^0.8.0", "0.8.34", "0.8.38",
    "^0.4.0 || ^0.7.0"])("accepts %s", (range) => {
    expect(isSupportedSolidityVersion(range)).toBe(true);
  });

  it.each(["", "^0.4.0", "0.5.18", "0.7.7", "0.8.39", ">=0.9.0",
    ">=0.8.0 <0.7.0", "0.5.16 ||"])("rejects %s", (range) => {
    expect(isSupportedSolidityVersion(range)).toBe(false);
  });
});
