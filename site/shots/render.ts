/**
 * Draws a captured terminal screen as a picture: the ANSI text of `tmux
 * capture-pane -e` becomes HTML with one box per cell, and Chrome takes the
 * picture at two pixels per CSS pixel.
 */
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import sharp from "sharp";

export interface Sheet {
  paper: string;
  ink: string;
  ansi: string[];
}

/** The two sheets of crates/twyx-core/src/theme.rs. */
export const LIGHT: Sheet = {
  paper: "#f4f1ea",
  ink: "#2b2b2b",
  ansi: "2b2b2b b3382b 3f7a2e 8a6400 1f5fd1 8a3fa8 1a7373 d8d3c8 6b6b6b d2503f 52933d a87c10 3a78e6 a457c2 2a8c8c fffdf8".split(" ").map((c) => `#${c}`),
};
export const DARK: Sheet = {
  paper: "#1a1b1e",
  ink: "#d9d6cf",
  ansi: "1a1b1e e0675a 8dbf76 d9b35b 6fa3ef c38fd6 6cbfbf d9d6cf 5c5f66 f08578 a6d68f ebc877 92bbfa d6a9e6 8ed6d6 f4f1ea".split(" ").map((c) => `#${c}`),
};

const FONT = 14;
/** JetBrains Mono: a cell is 0.6 em wide, and its rules join at 1.32 em. */
const CELL = FONT * 0.6;
const ROW = Math.round(FONT * 1.32);
const PAD = 14;

const hex = (r: number, g: number, b: number): string => `#${[r, g, b].map((v) => v.toString(16).padStart(2, "0")).join("")}`;

const palette = (sheet: Sheet, n: number): string => {
  if (n < 16) return sheet.ansi[n] as string;
  if (n >= 232) return hex(8 + (n - 232) * 10, 8 + (n - 232) * 10, 8 + (n - 232) * 10);
  const at = [0, 95, 135, 175, 215, 255];
  const m = n - 16;
  return hex(at[Math.floor(m / 36)] as number, at[Math.floor(m / 6) % 6] as number, at[m % 6] as number);
};

const wide = (ch: string): boolean => Bun.stringWidth(ch) === 2;

interface Style {
  fg?: string;
  bg?: string;
  bold?: boolean;
  dim?: boolean;
  italic?: boolean;
  underline?: boolean;
  reverse?: boolean;
}

const escape = (text: string): string => text.replace(/&/g, "&amp;").replace(/</g, "&lt;");

const apply = (style: Style, codes: number[], sheet: Sheet): Style => {
  let s = { ...style };
  for (let i = 0; i < codes.length; i++) {
    const c = codes[i] as number;
    if (c === 0) s = {};
    else if (c === 1) s.bold = true;
    else if (c === 2) s.dim = true;
    else if (c === 3) s.italic = true;
    else if (c === 4) s.underline = true;
    else if (c === 7) s.reverse = true;
    else if (c === 22) s.bold = s.dim = false;
    else if (c === 23) s.italic = false;
    else if (c === 24) s.underline = false;
    else if (c === 27) s.reverse = false;
    else if (c === 38 || c === 48) {
      const colour = codes[i + 1] === 2 ? hex(codes[i + 2] as number, codes[i + 3] as number, codes[i + 4] as number) : palette(sheet, codes[i + 2] as number);
      if (c === 38) s.fg = colour;
      else s.bg = colour;
      i += codes[i + 1] === 2 ? 4 : 2;
    } else if (c === 39) s.fg = undefined;
    else if (c === 49) s.bg = undefined;
    else if (c >= 30 && c <= 37) s.fg = sheet.ansi[c - 30];
    else if (c >= 40 && c <= 47) s.bg = sheet.ansi[c - 40];
    else if (c >= 90 && c <= 97) s.fg = sheet.ansi[c - 82];
    else if (c >= 100 && c <= 107) s.bg = sheet.ansi[c - 92];
  }
  return s;
};

const css = (s: Style, sheet: Sheet): string => {
  const fg = s.reverse ? (s.bg ?? sheet.paper) : s.fg;
  const bg = s.reverse ? (s.fg ?? sheet.ink) : s.bg;
  return [
    fg && `color:${fg}`,
    bg && `background:${bg}`,
    s.bold && "font-weight:700",
    s.dim && "opacity:.6",
    s.italic && "font-style:italic",
    s.underline && "text-decoration:underline",
  ]
    .filter(Boolean)
    .join(";");
};

/** The HTML of a screen, and its size in CSS pixels. */
export const html = (ansi: string, sheet: Sheet, cols?: number): { page: string; width: number; height: number } => {
  let style: Style = {};
  let most = 0;
  const rows = ansi.replace(/\n+$/, "").split("\n").map((line) => {
    let out = "";
    let used = 0;
    for (const part of line.split(/(\x1b\[[0-9;:]*m|\x1b\]8;[^\x1b]*\x1b\\|\x1b\(B|\x0f)/)) {
      if (part.startsWith("\x1b[")) {
        style = apply(style, part.slice(2, -1).split(/[;:]/).map(Number), sheet);
        continue;
      }
      if (part.startsWith("\x1b") || part === "\x0f" || part === "") continue;
      const look = css(style, sheet);
      // A cell of its own for all but plain ASCII, so that a glyph from a
      // fallback font keeps the grid.
      for (const run of part.match(/[\x20-\x7e]+|\P{M}\p{M}*/gu) ?? []) {
        const cells = /^[\x20-\x7e]/.test(run) ? run.length : wide(run) ? 2 : 1;
        used += cells;
        out += `<span style="width:${cells * CELL}px;${look}">${escape(run)}</span>`;
      }
    }
    most = Math.max(most, used);
    return `<div>${out}</div>`;
  });
  const width = Math.ceil((cols ?? most) * CELL) + 2 * PAD;
  const height = rows.length * ROW + 2 * PAD;
  const page = `<!doctype html><meta charset=utf-8><style>
*{margin:0}body{box-sizing:border-box;width:${width}px;height:${height}px;padding:${PAD}px;background:${sheet.paper};color:${sheet.ink};font:${FONT}px/${ROW}px "JetBrains Mono","JetBrainsMono NFM","JetBrainsMono Nerd Font Mono",monospace;font-variant-ligatures:none}
div{height:${ROW}px;white-space:pre}span{display:inline-block;height:${ROW}px;vertical-align:top;overflow:hidden}
</style>${rows.join("")}`;
  return { page, width, height };
};

const CHROME = process.env.CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

/** Takes a picture of a page and keeps it as a small PNG. */
export const picture = async (page: string, width: number, height: number, file: string): Promise<void> => {
  const dir = mkdtempSync(join(tmpdir(), "twyx-shot-"));
  try {
    writeFileSync(join(dir, "p.html"), page);
    const raw = join(dir, "p.png");
    // The page is shorter than the window by Chrome's toolbar, so the picture is cut out of a taller one.
    const child = Bun.spawn(
      [CHROME, "--headless=new", "--disable-gpu", "--hide-scrollbars", "--force-device-scale-factor=2", `--user-data-dir=${dir}/chrome`, `--window-size=${Math.max(width, 500)},${height + 200}`, `--screenshot=${raw}`, `file://${dir}/p.html`],
      { stdout: "ignore", stderr: "ignore" },
    );
    await child.exited;
    await sharp(raw).extract({ left: 0, top: 0, width: width * 2, height: height * 2 }).png({ palette: true, colours: 128, effort: 8 }).toFile(file);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
};
