import assert from "node:assert/strict";
import { test } from "node:test";
import { LoginError, login } from "../src/auth.js";

test("a known user signs in", () => {
  assert.equal(login("sam", "correct horse battery staple", 0).user, "sam");
});

test("an unknown user is refused", () => {
  assert.throws(() => login("eve", "anything", 0), LoginError);
});
