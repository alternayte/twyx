/** The scenes of the docs: each sets a stage up, drives the TUI and keeps its pictures. */
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Stage } from "./stage";

type Scene = (stage: Stage) => Promise<void>;

const edit = (file: string, ...swaps: [string, string][]): void => {
  let text = readFileSync(file, "utf8");
  for (const [from, to] of swaps) {
    if (!text.includes(from)) throw new Error(`${file} has no ${JSON.stringify(from)}`);
    text = text.replace(from, to);
  }
  writeFileSync(file, text);
};

/** The change of the worktree fix-session-expiry, as its agent left it. */
const fixExpiry = (at: string): void => {
  edit(join(at, "src/session.js"), ["SESSION_TTL = 60;", "SESSION_TTL = 60 * 60;"], ["return now > session.expiresAt", "return now >= session.expiresAt"]);
  edit(join(at, "test/session.test.js"), [
    'test("a session ends after its time", () => {\n  assert.equal(isExpired(createSession("sam", 0), SESSION_TTL + 1), true);\n});\n',
    'test("a session lasts an hour", () => {\n  assert.equal(SESSION_TTL, 3600);\n});\n\ntest("a session ends on its last second", () => {\n  assert.equal(isExpired(createSession("sam", 0), SESSION_TTL), true);\n});\n',
  ]);
  edit(join(at, "docs/sessions.md"), ["The service checks the time on every request.\n", "The service checks the time on every request. A session ends on its last second.\n"]);
};

interface Pane {
  pane: number;
  cwd: string;
  launch: unknown;
}
const panes = (stage: Stage): Pane[] => JSON.parse(stage.twyx("pane", "list", "--json"));
const shellIn = (stage: Stage, end: string): string => {
  const found = panes(stage).find((pane) => pane.cwd.endsWith(end));
  if (!found) throw new Error(`no pane in ${end}`);
  return String(found.pane);
};

/** Two projects, two worktrees and three agents in three states. */
const work = async (stage: Stage): Promise<{ harbor: string; fix: string }> => {
  const harbor = stage.project("harbor");
  const web = stage.project("harbor-web");
  stage.twyxIn(harbor, "check", "trust", "--yes");
  stage.twyx("open", "--no-switch", web);
  stage.twyxIn(harbor, "worktree", "new", "rate-limit");
  stage.twyxIn(harbor, "worktree", "new", "fix-session-expiry");
  const at = (name: string): string => join(stage.home, "src/harbor.worktrees", name);
  fixExpiry(at("fix-session-expiry"));
  return { harbor, fix: at("fix-session-expiry") };
};

/** Shows the workspace of a directory and waits for its shell. */
const show = async (stage: Stage, at: string): Promise<string> => {
  stage.twyx("open", at);
  const end = at.split("/").at(-1) as string;
  for (let tries = 0; tries < 50; tries++) {
    if (panes(stage).some((pane) => pane.cwd.endsWith(`/${end}`))) break;
    await Bun.sleep(100);
  }
  await Bun.sleep(400);
  return shellIn(stage, `/${end}`);
};

/** Opens the TUI on `work`, with an agent in each of three workspaces; the last shows. */
const crew = async (stage: Stage, cols: number, rows: number): Promise<{ harbor: string; fix: string }> => {
  const at = await work(stage);
  stage.open(cols, rows);
  await stage.see(/ctrl-g commands|\$|❯/);
  for (const [place, kind] of [
    [join(stage.home, "src/harbor-web"), "claude"],
    [join(stage.home, "src/harbor.worktrees/rate-limit"), "codex"],
    [at.fix, "claude"],
  ] as const) {
    const pane = await show(stage, place);
    stage.twyx("pane", "send", pane, "--text", `exec ${kind}`, "--key", "enter");
    await Bun.sleep(1800);
  }
  return at;
};

/** An agent, Neovim and the tests side by side. */
const bench = async (stage: Stage): Promise<void> => {
  await crew(stage, 146, 31);
  await stage.keys("C-g", "p", "r");
  await Bun.sleep(500);
  await stage.keys("text:exec nvim src/session.js", "Enter");
  await stage.see(/SESSION_TTL = 60 \* 60/);
  await stage.keys("C-g", "p", "d");
  await Bun.sleep(600);
  await stage.keys("text:clear; node --test | tail -8", "Enter");
  await stage.see(/pass 5/);
  await stage.keys("C-g", "h");
};

const workspace: Scene = async (stage) => {
  await bench(stage);
  await stage.shot("workspace");
};

/** The desktop app on the same work, drawn without a screen. */
const desktop: Scene = async (stage) => {
  await bench(stage);
  stage.close();
  writeFileSync(join(stage.home, ".config/twyx/config.toml"), `\n[theme]\nvariant = "${stage.theme}"\n`, { flag: "a" });
  const out = join(stage.root, "desktop");
  mkdirSync(out);
  stage.run([join(import.meta.dir, "../../target/debug/examples/scenes"), out, "docs"]);
  for (const file of readdirSync(out)) cpSync(join(out, file), join(stage.out, file.replace(/\.png$/, `.${stage.theme}.png`)));
};

/** Opens the TUI in the project harbor, with its shell in one pane. */
const plain = async (stage: Stage, cols = 104, rows = 20): Promise<string> => {
  const harbor = stage.project("harbor");
  stage.twyxIn(harbor, "check", "trust", "--yes");
  stage.open(cols, rows, harbor);
  await stage.see(/harbor ❯/);
  return harbor;
};

const basics: Scene = async (stage) => {
  await plain(stage);
  await stage.keys("text:ls", "Enter");
  await stage.shot("first-screen");
  await stage.keys("C-g");
  await stage.shot("command-mode");
  await stage.keys("?");
  stage.resize(104, 42);
  await Bun.sleep(400);
  await stage.shot("key-sheet");
  stage.resize(104, 28);
  await stage.keys("Escape", "C-g", "n");
  await Bun.sleep(500);
  await stage.keys("text:exec nvim src/auth.js", "Enter");
  await stage.see(/LoginError extends/);
  await stage.keys("C-g", "p", "d");
  await Bun.sleep(500);
  await stage.keys("text:npm run dev", "Enter");
  await stage.see(/harbor listens/);
  await stage.keys("C-g", "h");
  await stage.keys("text:git log --oneline", "Enter");
  await stage.shot("splits");
  await stage.keys("C-g", "p");
  await stage.shot("pane-mode");
  await stage.keys("Escape", "C-g", ":");
  await stage.keys("text:split");
  await stage.shot("palette");
  await stage.keys("Escape", "C-g", "l", "C-g", "z");
  await stage.shot("zoom");
  await stage.keys("C-g", "z", "C-g", "l", "C-g", "j", "C-g", "p", "s");
  await Bun.sleep(400);
  await stage.keys("text:node --test | tail -8", "Enter");
  await stage.see(/pass 4/);
  await stage.shot("stack");
  await stage.keys("C-g", "f", "n");
  await Bun.sleep(500);
  await stage.keys("text:git status --short; git branch", "Enter");
  await stage.shot("float");
  await stage.keys("C-g", "x");
};

const LOG = "for i in $(seq 1 240); do case $((i % 14)) in 0) echo \"12:04:$((i % 60)) error  POST /login  500  retry $i\";; *) echo \"12:04:$((i % 60)) info   GET /me  200  request $i\";; esac; done";

const scroll: Scene = async (stage) => {
  await plain(stage, 104, 24);
  writeFileSync(join(stage.home, "src/harbor/log.sh"), LOG);
  await stage.keys("text:clear; sh log.sh", "Enter");
  await stage.see(/request 239/);
  for (let i = 0; i < 9; i++) await stage.mouse(64, 20, 10);
  await stage.shot("scrolled");
  await stage.keys("C-g", "c", "?", "text:error", "Enter");
  await stage.shot("copy-search");
  await stage.keys("V", "j", "j");
  await stage.shot("copy-select");
};

const spaces: Scene = async (stage) => {
  const { fix } = await crew(stage, 146, 26);
  await stage.shot("sidebar");
  await stage.keys("C-g", "s");
  await stage.shot("switcher");
  await stage.keys("Escape", "C-g", "w");
  await stage.shot("workspace-mode");
  await stage.keys("n", "text:log-sign-ins");
  await stage.shot("new-worktree");
  await stage.keys("Escape");
  await show(stage, fix.replace("fix-session-expiry", "rate-limit"));
  const limit = fix.replace("fix-session-expiry", "rate-limit");
  edit(join(limit, "src/auth.js"), ['"unknown user"', '"no such user"']);
  stage.run(["git", "commit", "-qam", "Name the unknown user"], limit);
  writeFileSync(join(limit, "notes.txt"), "Ask about the limit.\n");
  await stage.keys("C-g", "w", "x");
  await Bun.sleep(800);
  await stage.shot("remove-worktree");
  await stage.keys("Escape");
};

const inbox: Scene = async (stage) => {
  const { fix } = await crew(stage, 108, 19);
  stage.twyxIn(fix, "check", "trust", "--yes");
  stage.twyx("open", join(stage.home, "src/harbor"));
  await Bun.sleep(500);
  stage.twyx("pane", "send", shellIn(stage, "/harbor"), "--text", "opencode", "--key", "enter");
  stage.run(["twyx", "check", "run", "test"], fix);
  edit(join(stage.home, "src/harbor.worktrees/rate-limit/src/auth.js"), ['"unknown user"', '"no such user"'], ["users.has(user)", "users.get(user"]);
  stage.run(["twyx", "check", "run", "test"], join(stage.home, "src/harbor.worktrees/rate-limit"), true);
  await stage.keys("C-g", "i");
  await stage.shot("inbox");
  await stage.keys("Escape");
};

const task: Scene = async (stage) => {
  const harbor = await plain(stage, 100, 28);
  stage.run(["git", "remote", "add", "origin", "https://github.com/harbor-example/harbor.git"], harbor);
  await stage.keys("C-g", "w", "t");
  await stage.shot("new-task");
  await stage.keys("BTab", "BTab", "BTab");
  await Bun.sleep(1500);
  await stage.shot("task-issues");
  await stage.keys("Down", "Down", "Enter");
  await Bun.sleep(1200);
  await stage.shot("task-issue");
  await stage.keys("Escape");
};

const review: Scene = async (stage) => {
  const { fix } = await crew(stage, 136, 26);
  await stage.keys("C-g", "v");
  await stage.see(/to review/);
  await stage.keys("j");
  await Bun.sleep(400);
  await stage.shot("review");
  for (const key of ["space", "n", "c"]) {
    await stage.keys(key);
    await Bun.sleep(500);
  }
  await stage.keys("text:Say in the comment why the last second counts.");
  await stage.shot("review-note");
  await stage.keys("Enter");
  await Bun.sleep(400);
  await stage.keys("g");
  await Bun.sleep(400);
  await stage.shot("reviewer");
  await stage.keys("C-u", "text:codex", "Enter");
  await Bun.sleep(4000);
  await stage.keys("C-g", "i");
  await stage.shot("review-inbox");
  await stage.keys("Enter");
  await Bun.sleep(1200);
  await stage.keys("]");
  await Bun.sleep(400);
  await stage.shot("review-findings");
  await stage.keys("s");
  await Bun.sleep(400);
  await stage.shot("review-sides");
  await stage.keys("s", "+");
  await Bun.sleep(900);
  await stage.keys("C");
  await Bun.sleep(400);
  await stage.keys("text:Sessions last an hour");
  await stage.shot("review-commit");
  await stage.keys("Escape");
};

const checks: Scene = async (stage) => {
  const harbor = stage.project("harbor");
  stage.open(104, 19, harbor);
  await stage.see(/harbor ❯/);
  await stage.keys("C-g", "e");
  await Bun.sleep(500);
  await stage.keys("t");
  await Bun.sleep(500);
  await stage.shot("check-trust");
  await stage.keys("y");
  await Bun.sleep(500);
  await stage.keys("Escape");
  stage.twyxIn(harbor, "check", "run", "test");
  edit(join(harbor, "src/session.js"), ["now + SESSION_TTL", "now + SESSION_TTL,,"]);
  stage.run(["twyx", "check", "run", "syntax"], harbor, true);
  await stage.keys("C-g", "e");
  await Bun.sleep(600);
  await stage.shot("checks");
  await stage.keys("Escape");
};

const landing: Scene = async (stage) => {
  const { harbor, fix } = await crew(stage, 104, 19);
  await stage.keys("C-g", "L");
  await Bun.sleep(1000);
  await stage.shot("landing-open");
  await stage.keys("Escape");
  stage.run(["git", "commit", "-qam", "Sessions last an hour"], fix);
  stage.twyxIn(fix, "check", "run", "test");
  await stage.keys("C-g", "v");
  await Bun.sleep(800);
  for (let i = 0; i < 3; i++) {
    await stage.keys("f");
    await Bun.sleep(500);
  }
  await Bun.sleep(800);
  await stage.keys("C-g", "L");
  await Bun.sleep(1000);
  await stage.keys("m");
  await Bun.sleep(800);
  await stage.shot("landing-merge");
  await stage.keys("Escape");
  stage.run(["git", "remote", "add", "origin", "https://github.com/harbor-example/harbor.git"], harbor);
  writeFileSync(join(stage.root, "ci"), "FAILURE");
  await stage.keys("C-g", "L");
  await Bun.sleep(500);
  await stage.keys("w");
  await Bun.sleep(2500);
  await stage.shot("landing-ci");
  await stage.keys("Escape");
};

const PLAN = ["Sessions last an hour", "A session ends on its last second", "The docs name the time", "The server reads its port from TWYX_PORT"];

const loop: Scene = async (stage) => {
  const harbor = stage.project("harbor");
  writeFileSync(join(harbor, "PLAN.md"), `# Plan\n\n${PLAN.map((item) => `- [ ] ${item}`).join("\n")}\n`);
  stage.run(["git", "add", "."], harbor);
  stage.run(["git", "commit", "-qm", "The plan"], harbor);
  stage.twyxIn(harbor, "check", "trust", "--yes");
  stage.open(100, 18, harbor);
  await stage.see(/harbor ❯/);
  await stage.keys("C-g", ":", "text:new loop");
  await Bun.sleep(300);
  await stage.keys("Enter");
  await Bun.sleep(500);
  await stage.shot("loop-form");
  await stage.keys("Escape");
  stage.resize(146, 23);
  stage.twyxIn(harbor, "loop", "start", "--agent", "claude", "--prompt", "Do the next open item of PLAN.md.", "--cap", "3", "--check", "test");
  await Bun.sleep(1500);
  await stage.keys("C-g", "t", "l", "Escape");
  await stage.see(/loop 2\/3 working/, 30);
  await stage.shot("loop-running");
  await stage.see(/cap|3\/3/, 60);
  await Bun.sleep(5000);
  await stage.keys("C-g", "i");
  await stage.shot("loop-inbox");
  await stage.keys("Escape");
};

const recipe: Scene = async (stage) => {
  const harbor = await plain(stage, 146, 28);
  stage.twyxIn(harbor, "recipe", "trust", "work", "--yes");
  stage.twyxIn(harbor, "recipe", "run", "work");
  await stage.see(/pass 4/);
  await stage.shot("recipe");
};

const machines: Scene = async (stage) => {
  const { fix } = await work(stage);
  const remote = join(stage.root, "remote");
  mkdirSync(join(remote, ".local/state/twyx"), { recursive: true });
  mkdirSync(join(stage.root, "remote-run"), { mode: 0o700 });
  cpSync(join(stage.home, ".config"), join(remote, ".config"), { recursive: true });
  for (const file of [".zshrc", ".gitconfig"]) cpSync(join(stage.home, file), join(remote, file));
  writeFileSync(join(remote, ".local/state/twyx/integrations-offered"), "");
  const far = stage.project("harbor-web", remote);
  const there = { HOME: remote, ZDOTDIR: remote, XDG_RUNTIME_DIR: join(stage.root, "remote-run"), XDG_STATE_HOME: join(remote, ".local/state"), XDG_CONFIG_HOME: join(remote, ".config") };
  const over = (...args: string[]): string => stage.run(["env", ...Object.entries(there).map(([name, value]) => `${name}=${value}`), "twyx", ...args], far);
  over("open", "--no-switch", far);
  over("pane", "new", "--place", "tab", "--cwd", far, "claude");
  writeFileSync(join(stage.home, ".config/twyx/config.toml"), '\n[[machine]]\nname = "workbox"\nhost = "workbox"\n', { flag: "a" });
  stage.open(146, 27);
  await stage.see(/ctrl-g commands/);
  stage.twyx("pane", "send", await show(stage, fix), "--text", "exec claude", "--key", "enter");
  await Bun.sleep(2000);
  await stage.shot("machines");
  await stage.keys("C-g", "i");
  await stage.shot("machines-inbox");
  await stage.keys("Escape");
};

const phone: Scene = async (stage) => {
  await crew(stage, 50, 26);
  await stage.keys("C-g", "p", "r");
  await Bun.sleep(500);
  await stage.keys("C-g", "h");
  await stage.shot("phone-pane");
  await stage.keys("C-g", "i");
  await stage.shot("phone-inbox");
  await stage.keys("Escape", "C-g", "b");
  await stage.shot("phone-sidebar");
};

const files: Scene = async (stage) => {
  await plain(stage, 104, 20);
  await stage.keys("C-g", "o", "text:ses");
  await stage.shot("open-file");
  await stage.keys("Escape", "C-g", "/", "text:expires");
  await Bun.sleep(600);
  await stage.shot("find-in-files");
  await stage.keys("Escape");
  stage.twyx("open", join(stage.home, "src/harbor/README.md"));
  await Bun.sleep(800);
  await stage.shot("document");
};

const first: Scene = async (stage) => {
  const harbor = stage.project("harbor");
  rmSync(join(stage.home, ".local/state/twyx/integrations-offered"));
  stage.open(104, 28, harbor);
  await Bun.sleep(2500);
  await stage.shot("integrations");
  await stage.keys("Escape");
};

/** The pictures of the quick start: what its reader has on the screen after each step. */
const quick: Scene = async (stage) => {
  await plain(stage, 100, 18);
  await stage.keys("C-g", "n");
  await stage.see(/harbor 2/);
  await stage.shot("quick-split");
  await stage.keys("text:claude", "Enter", "C-g", "b");
  await stage.see(/a sample agent/);
  await Bun.sleep(1200);
  await stage.shot("quick-agent");
  await stage.keys("text:Test the last second of a session.", "Enter");
  await stage.keys("C-g", "b", "C-g", "t", "n");
  await Bun.sleep(5000);
  await stage.keys("C-g", "i");
  await stage.see(/needs approval/);
  await stage.shot("quick-inbox");
  await stage.keys("Escape");
};

/** The pictures of the tutorial "Your first task", from the form to the merged branch. */
const firstTask: Scene = async (stage) => {
  // The reader has the one check of the tutorial.
  writeFileSync(join(stage.home, ".config/twyx/config.toml"), '[agents]\ndefault = "claude"\n');
  await plain(stage, 104, 20);
  await stage.keys("C-g", "w", "t", "text:Sessions end after one minute. They must last an hour.");
  await stage.keys("BTab", "BTab", "BTab", "BTab", "text:fix-session-expiry");
  await stage.shot("first-task-form");
  await stage.keys("Enter");
  const at = join(stage.home, "src/harbor.worktrees/fix-session-expiry");
  await stage.see(/a sample agent/, 30);
  stage.twyx("open", join(stage.home, "src/harbor"));
  await Bun.sleep(6000);
  fixExpiry(at);
  await stage.keys("C-g", "i");
  await stage.see(/done|idle/);
  await stage.shot("first-task-inbox");
  await stage.keys("Enter");
  await Bun.sleep(800);
  stage.resize(136, 26);
  await stage.keys("C-g", "v");
  await stage.see(/to review/);
  await stage.keys("j", "space");
  await Bun.sleep(700);
  await stage.shot("first-task-review");
  await stage.keys("k");
  for (let i = 0; i < 3; i++) {
    await stage.keys("f");
    await Bun.sleep(600);
  }
  stage.resize(104, 19);
  await stage.see(/0 to review/);
  stage.run(["git", "commit", "-qam", "Sessions last an hour"], at);
  stage.twyxIn(at, "check", "run", "test");
  await stage.keys("C-g", "L");
  await stage.see(/: ready/);
  await stage.shot("first-task-landing");
  await stage.keys("m");
  await stage.see(/y merge/);
  await stage.keys("y");
  await Bun.sleep(5000);
  await stage.keys("Escape", "C-g", "L");
  await stage.see(/merged/);
  await stage.shot("landing-merged");
  await stage.keys("Escape");
};

/** The pictures of the tutorial "Agents in parallel": one prompt, two agents. */
const parallel: Scene = async (stage) => {
  writeFileSync(join(stage.home, ".config/twyx/config.toml"), '[agents]\ndefault = "claude"\n');
  const harbor = await plain(stage, 130, 20);
  stage.twyxIn(harbor, "task", "new", "--name", "login", "--agent", "claude", "--agent", "codex", "--prompt", "Sign-in fails after an hour. Find the cause and fix it. Add a test.");
  const at = join(stage.home, "src/harbor.worktrees");
  const claude = readdirSync(at).sort()[0] as string;
  await Bun.sleep(4500);
  fixExpiry(join(at, claude));
  stage.twyx("open", join(at, claude));
  await stage.see(/last second/);
  await stage.keys("C-g", "b");
  await stage.see(/agents/);
  await stage.shot("parallel-agents");
  await stage.keys("C-g", "b", "C-g", "e", "Enter");
  await Bun.sleep(2500);
  await stage.keys("Escape", "C-g", "e");
  await stage.see(/pass/);
  await stage.shot("parallel-check");
  await stage.keys("Escape");
};

/** A script in one pane that asks the agent in the other. */
const direct: Scene = async (stage) => {
  await plain(stage, 118, 18);
  await stage.keys("text:pane=$(twyx pane new --json -- codex | jq .pane)", "Enter");
  await stage.see(/codex, a sample agent/);
  await Bun.sleep(1500);
  await stage.keys("C-g", "h", 'text:ask-agent $pane "Which tests are slow?"', "Enter");
  await stage.see(/sent to pane[\s\S]*hashes the password[\s\S]*hashes the password|hashes the password.*hashes the password/, 25);
  await stage.shot("direct-agents");
};

/** Worktrees that another tool made, in the list of workspaces. */
const adopt: Scene = async (stage) => {
  const harbor = stage.project("harbor");
  for (const name of ["lisbon", "osaka", "quito"]) stage.run(["git", "worktree", "add", "-q", "-b", `sam/${name}`, join(stage.home, "conductor/workspaces/harbor", name)], harbor);
  stage.twyxIn(harbor, "check", "trust", "--yes");
  stage.open(104, 18, harbor);
  await stage.see(/harbor ❯/);
  await stage.keys("C-g", "w");
  await stage.see(/osaka/);
  await stage.keys("j", "j");
  await stage.shot("adopt-worktrees");
  await stage.keys("Escape");
};

export const SCENES: Record<string, Scene> = { direct, adopt, quick, firstTask, parallel, workspace, desktop, basics, scroll, spaces, inbox, task, review, checks, landing, loop, recipe, machines, phone, files, first };
