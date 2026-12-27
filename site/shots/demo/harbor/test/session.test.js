import assert from "node:assert/strict";
import { test } from "node:test";
import { SESSION_TTL, createSession, isExpired } from "../src/session.js";

test("a new session is not expired", () => {
  assert.equal(isExpired(createSession("sam", 0), 0), false);
});

test("a session ends after its time", () => {
  assert.equal(isExpired(createSession("sam", 0), SESSION_TTL + 1), true);
});
