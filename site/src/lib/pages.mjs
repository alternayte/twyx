import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";

const ROOT = "src/content/docs";

/** The sections, in the order of the sidebar: the directory, its label, what it answers, and whether it starts closed. */
export const SECTIONS = [
  ["start", "Start here", "What twyx is, how to install it, and the first session.", false],
  ["tutorials", "Tutorials", "Whole jobs from the first command to the last.", false],
  ["learn", "How it works", "The daemon, the names of things, agent states, and what twyx never does.", false],
  ["terminal", "The terminal", "Panes, tabs, keys, the mouse, history, files and appearance.", false],
  ["projects", "Projects and worktrees", "Workspaces, worktrees, their setup, ports and recipes.", false],
  ["agents", "Agents", "Run agents, see which one needs you, start tasks and loops.", false],
  ["review", "Review and land", "Read the changes, run checks, commit, and merge the branch.", false],
  ["remote", "Other machines", "SSH, several machines in one client, and a phone.", false],
  ["automate", "Automate", "Scripts, the JSON API, events and skills for agents.", true],
  ["troubleshoot", "Fix a problem", "Start from what you see.", true],
  ["reference", "Reference", "Every command, setting, key, file and limit.", true],
];

const field = (src, key) =>
  src.match(new RegExp(`^${key}:\\s*(.+)$`, "m"))?.[1].trim().replace(/^["']|["']$/g, "") ?? "";

/** The pages of every section, in the order of the sidebar. */
export const pages = () =>
  SECTIONS.map(([dir, label, purpose]) => ({
    dir,
    label,
    purpose,
    pages: readdirSync(path.join(ROOT, dir))
      .filter((file) => /\.mdx?$/.test(file))
      .map((file) => {
        const src = readFileSync(path.join(ROOT, dir, file), "utf8");
        return {
          order: Number(src.match(/^\s+order:\s*(\d+)/m)?.[1] ?? 999),
          title: field(src, "title"),
          description: field(src, "description"),
          slug: `${dir}/${file.replace(/\.mdx?$/, "")}`,
        };
      })
      .sort((a, b) => a.order - b.order || a.title.localeCompare(b.title)),
  }));

/** llms.txt lists every page with the URL of its Markdown copy, section by section. */
export const pageIndex = (site) => {
  const out = [
    "## How to use these docs",
    "",
    "- Each page is also Markdown at its URL with `.md` in place of the last slash. Read that copy.",
    "- `twyx --version` gives the installed version. A page that says `Since x.y.z` does not apply to an older one.",
    "- An agent that works inside a twyx pane reads the skill first: run `twyx skill`.",
    `- For an exact flag, setting or key, read the reference: ${site}/reference/cli.md, ${site}/reference/config.md, ${site}/reference/keys.md.`,
    "- The source is needed only to change twyx: https://github.com/alternayte/twyx",
    "",
    "## Pages",
  ];
  for (const { label, purpose, pages: list } of pages()) {
    out.push("", `### ${label}`, "", purpose, "");
    for (const page of list) out.push(`- [${page.title}](${site}/${page.slug}.md): ${page.description}`);
  }
  return out.join("\n");
};
