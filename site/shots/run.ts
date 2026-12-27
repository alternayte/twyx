/**
 * `just docs-shots [scene...]` takes the pictures of the docs again: every
 * scene on a light and on a dark sheet, from the twyx on PATH.
 */
import { mkdirSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import sharp from "sharp";
import { DARK, LIGHT, html, picture } from "./render";
import { SCENES } from "./scenes";
import { Stage, type Theme } from "./stage";

const OUT = join(import.meta.dir, "../src/assets/shots");
const WORK = "/private/tmp/twd/out";
/** Scenes, and then pictures, at one time. */
const PARALLEL = 6;

const inParallel = async <A>(items: A[], work: (item: A) => Promise<void>): Promise<void> => {
  let next = 0;
  await Promise.all(
    Array.from({ length: Math.min(PARALLEL, items.length) }, async () => {
      for (let index = next++; index < items.length; index = next++) await work(items[index] as A);
    }),
  );
};

const wanted = process.argv.slice(2).filter((arg) => !arg.startsWith("--"));
const names = wanted.length === 0 ? Object.keys(SCENES) : wanted;
const themes: Theme[] = process.argv.includes("--dark") ? ["dark"] : ["dark", "light"];
rmSync(WORK, { recursive: true, force: true });
mkdirSync(WORK, { recursive: true });
mkdirSync(OUT, { recursive: true });

const failures: string[] = [];
// One theme after the other: the two sandboxes of a scene give their worktrees the same ports.
for (const theme of themes)
  await inParallel(names, async (name) => {
    const scene = SCENES[name];
    if (scene === undefined) throw new Error(`no scene ${name}; there are ${Object.keys(SCENES).join(", ")}`);
    const stage = new Stage(name, theme, WORK);
    try {
      await scene(stage);
    } catch (error) {
      failures.push(`${name} (${theme}): ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      stage.stop();
    }
  });
await inParallel(readdirSync(WORK), async (file) => {
  if (file.endsWith(".png")) {
    await sharp(join(WORK, file)).png({ palette: true, colours: 128, effort: 8 }).toFile(join(OUT, file));
    return;
  }
  const sheet = file.endsWith(".dark.ansi") ? DARK : LIGHT;
  const { page, width, height } = html(readFileSync(join(WORK, file), "utf8"), sheet);
  await picture(page, width, height, join(OUT, file.replace(/\.ansi$/, ".png")));
});
// Two equal pictures are two scenes that show the same thing, such as a window that never connected.
const seen = new Map<string, string>();
for (const file of readdirSync(OUT)) {
  const hash = String(Bun.hash(readFileSync(join(OUT, file))));
  const other = seen.get(hash);
  if (other !== undefined) failures.push(`${file} and ${other} are the same picture`);
  seen.set(hash, file);
}
if (failures.length > 0) {
  console.error(failures.join("\n\n"));
  process.exit(1);
}
