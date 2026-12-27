# harbor

The sign-in service. It checks a password, makes a session and says when the session ends.

## Run

```sh
npm run dev
```

The server listens on `PORT`, or on 8080.

## Sessions

A session lasts one hour. [How sessions work](docs/sessions.md) describes the token.

- `POST /login` makes a session.
- `GET /me` reads it.
- `POST /logout` ends it.
