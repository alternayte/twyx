/**
 * A stage: a sandbox with its own twyx daemon, projects and home directory,
 * and a tmux screen that shows the TUI. Nothing of this machine's user, host
 * or twyx state reaches a picture.
 */
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { DARK, LIGHT, type Sheet } from "./render";

export type Theme = "dark" | "light";

const DEMO = join(import.meta.dir, "demo");
/** Kinds the stand-in agent runs as. */
const AGENTS = ["claude", "codex", "opencode"];

export class Stage {
  readonly root: string;
  readonly env: Record<string, string>;
  readonly sheet: Sheet;
  private readonly tmuxName: string;

  constructor(readonly name: string, readonly theme: Theme, readonly out: string) {
    // A socket's path has a limit of about 100 bytes, so the root is short.
    this.root = `/private/tmp/twd/${name}-${theme}`;
    this.tmuxName = `twd-${name}-${theme}`;
    this.sheet = theme === "dark" ? DARK : LIGHT;
    this.env = {
      HOME: join(this.root, "home"),
      ZDOTDIR: join(this.root, "home"),
      XDG_RUNTIME_DIR: join(this.root, "run"),
      XDG_STATE_HOME: join(this.root, "home/.local/state"),
      XDG_CONFIG_HOME: join(this.root, "home/.config"),
      PATH: `${join(this.root, "bin")}:/usr/bin:/bin:/usr/sbin:/sbin`,
      DEMO: this.root,
      SHELL: "/bin/zsh",
      USER: "sam",
      LOGNAME: "sam",
      LANG: "en_US.UTF-8",
      TERM: "xterm-256color",
      COLORTERM: "truecolor",
    };
    this.stop();
    rmSync(this.root, { recursive: true, force: true });
    for (const dir of ["run", "bin", "home/src", "home/.local/state/twyx"]) mkdirSync(join(this.root, dir), { recursive: true, mode: 0o700 });
    cpSync(join(DEMO, "home"), join(this.root, "home"), { recursive: true });
    cpSync(join(DEMO, "bin"), join(this.root, "bin"), { recursive: true });
    for (const kind of AGENTS) symlinkSync("agent", join(this.root, "bin", kind));
    // The first run offers integrations for the agent CLIs on PATH.
    writeFileSync(join(this.root, "home/.local/state/twyx/integrations-offered"), "");
    const twyx = process.env.TWYX_BINARY ?? Bun.which("twyx");
    if (!twyx) throw new Error("twyx is not on PATH; set TWYX_BINARY");
    symlinkSync(twyx, join(this.root, "bin/twyx"));
    for (const tool of ["nvim", "node", "npm", "git", "jq"]) {
      const at = Bun.which(tool);
      if (!at) throw new Error(`${tool} is not on PATH`);
      symlinkSync(at, join(this.root, "bin", tool));
    }
  }

  get home(): string {
    return join(this.root, "home");
  }

  run(argv: string[], cwd = this.home, allowFail = false): string {
    const program = Bun.which(argv[0] as string, { PATH: this.env.PATH as string }) ?? (argv[0] as string);
    const done = spawnSync(program, argv.slice(1), { cwd, env: this.env, encoding: "utf8" });
    if (done.status !== 0 && !allowFail) throw new Error(`${this.name}: ${argv.join(" ")}: ${done.stderr}${done.stdout}`);
    return done.stdout + (allowFail ? done.stderr : "");
  }

  twyx(...args: string[]): string {
    return this.run([join(this.root, "bin/twyx"), ...args]);
  }

  twyxIn(cwd: string, ...args: string[]): string {
    return this.run([join(this.root, "bin/twyx"), ...args], cwd);
  }

  /** Copies a demo project into the home's src directory and commits it. */
  project(name: string, home = this.home): string {
    const at = join(home, "src", name);
    mkdirSync(join(home, "src"), { recursive: true });
    cpSync(join(DEMO, name), at, { recursive: true });
    for (const args of [["init", "-q"], ["add", "."], ["commit", "-qm", "The first version"]]) this.run(["git", ...args], at);
    return at;
  }

  private tmux(...args: string[]): string {
    const env = { ...this.env, PATH: `${this.env.PATH}:/opt/homebrew/bin:/usr/local/bin` };
    const done = spawnSync(Bun.which("tmux") ?? "tmux", ["-L", this.tmuxName, ...args], { env, encoding: "utf8" });
    if (done.status !== 0) throw new Error(`${this.name}: tmux ${args.join(" ")}: ${done.stderr}`);
    return done.stdout;
  }

  /** Opens the TUI, or another command, in a screen of this size. */
  open(cols: number, rows: number, cwd = this.home, command = "twyx"): void {
    const conf = join(this.root, "tmux.conf");
    writeFileSync(
      conf,
      [
        "set -g status off",
        "set -g escape-time 0",
        'set -g default-terminal "tmux-256color"',
        'set -ga terminal-overrides ",*:RGB"',
        `set -g window-style "fg=${this.sheet.ink},bg=${this.sheet.paper}"`,
      ].join("\n"),
    );
    this.tmux("-f", conf, "new-session", "-d", "-s", "s", "-x", String(cols), "-y", String(rows), "-c", cwd, command);
  }

  resize(cols: number, rows: number): void {
    this.tmux("resize-window", "-t", "s", "-x", String(cols), "-y", String(rows));
  }

  /** Closes the screen; the daemon and its panes stay. */
  close(): void {
    this.tmux("kill-server");
  }

  /** Presses keys by tmux's names; `text:` types what follows. */
  async keys(...keys: string[]): Promise<void> {
    for (const key of keys) {
      if (key.startsWith("text:")) this.tmux("send-keys", "-t", "s", "-l", key.slice(5));
      else this.tmux("send-keys", "-t", "s", key === ";" ? "\\;" : key);
      await Bun.sleep(90);
    }
  }

  /** A mouse report, as a terminal sends it. */
  async mouse(button: number, col: number, row: number, press = true): Promise<void> {
    this.tmux("send-keys", "-t", "s", "-l", `\x1b[<${button};${col};${row}${press ? "M" : "m"}`);
    await Bun.sleep(40);
  }

  screen(): string {
    return this.tmux("capture-pane", "-p", "-t", "s");
  }

  async see(pattern: RegExp, seconds = 15): Promise<void> {
    const deadline = Date.now() + seconds * 1000;
    while (!pattern.test(this.screen())) {
      if (Date.now() > deadline) throw new Error(`${this.name}: the screen never showed ${pattern}:\n${this.screen()}`);
      await Bun.sleep(80);
    }
  }

  /** Waits until the screen is still, then keeps it as the picture `name`. */
  async shot(name: string): Promise<void> {
    let last = "";
    for (let still = 0, tries = 0; still < 4 && tries < 40; tries++) {
      const now = this.tmux("capture-pane", "-p", "-e", "-t", "s");
      still = now === last ? still + 1 : 0;
      last = now;
      await Bun.sleep(100);
    }
    // The sandbox's home reads as the home of the user it names, and the row keeps its width.
    const shown = last.replace(/(\/private)?\/tmp\/twd\/[\w-]+\/home(\S*)/g, (path, _, rest: string) => `/Users/${this.env.USER}${rest}`.padEnd(path.length));
    writeFileSync(join(this.out, `${name}.${this.theme}.ansi`), shown);
  }

  stop(): void {
    spawnSync(Bun.which("tmux") ?? "tmux", ["-L", this.tmuxName, "kill-server"]);
    for (const run of ["run", "remote-run"]) {
      const lock = join(this.root, run, "twyx/twyx.lock");
      if (!existsSync(lock)) continue;
      const env = { ...this.env, XDG_RUNTIME_DIR: join(this.root, run) };
      const list = spawnSync(join(this.root, "bin/twyx"), ["pane", "list", "--json"], { env, encoding: "utf8" });
      for (const pane of JSON.parse(list.stdout || "[]") as { pane: number }[]) spawnSync(join(this.root, "bin/twyx"), ["pane", "kill", String(pane.pane)], { env });
      spawnSync(join(this.root, "bin/twyx"), ["daemon", "stop"], { env });
    }
  }
}
