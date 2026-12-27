# Docs site

## What it does
A static site at twyx-docs.pages.dev holds all user docs of twyx: how to start, how each feature works, tutorials, fixes for problems, and the reference. A person finds an answer by search or by the sidebar. An agent reads the same pages as Markdown.

## Decisions
- Astro Starlight in `site/`, built with Bun — the same base as the maintainer's other docs sites.
- The site is the only home of the user docs; the README has the pitch and the install, and a moved page leaves a short pointer in `docs/` — two copies drift apart.
- `docs/skill.md` and `docs/skill-setup.md` stay, because the binary embeds them.
- The look follows `crates/twyx-core/src/theme.rs`: the same paper, ink and pencil colours, ruled lines and square corners — the pictures and the page are one sheet.
- `just docs-shots` takes each picture from the real product, in light and dark, with an invented repository and sample agents in a sandbox — a picture is never drawn by hand and never shows a person's data.
- Each page also exists as Markdown at its address with `.md`, and `/llms.txt` lists them — an agent reads text.
- The CLI reference comes from clap. Tests compare it, the key tables, each `twyx` command and each TOML sample with the code — the docs fail `just check` when the code moves.
- The build fails on a dead link, a missing picture and an alt text over 155 characters.

## Out
- No versions of the docs; a page says since which release a feature exists.
- No comments, no analytics.

## How I know it works
- `just docs` builds the site with no dead link.
- Change the name of a flag in `cli.rs`: `just check` fails until `just docs-cli` runs.
- Open a page and use "Copy page": the clipboard has its Markdown.
- `just docs-shots inbox` replaces the two pictures of the inbox.
