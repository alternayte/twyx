import { randomUUID } from "node:crypto";

/** How long a session lasts, in seconds. */
export const SESSION_TTL = 60;

export function createSession(user, now) {
  return {
    user,
    token: randomUUID(),
    expiresAt: now + SESSION_TTL,
  };
}

export function isExpired(session, now) {
  return now > session.expiresAt;
}
