import { createSession } from "./session.js";

const users = new Map([["sam", "correct horse battery staple"]]);

export class LoginError extends Error {}

export function login(user, password, now) {
  if (!users.has(user)) {
    throw new LoginError("unknown user");
  }
  if (users.get(user) !== password) {
    throw new LoginError("wrong password");
  }
  return createSession(user, now);
}
