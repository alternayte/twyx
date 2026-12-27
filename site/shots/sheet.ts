/** `bun shots/sheet.ts OUT NAME...` puts pictures on one sheet, to look at them together. */
import sharp from "sharp";
const [out, ...names] = process.argv.slice(2);
const WIDTH = 1200;
const parts = await Promise.all(names.map(async (name) => sharp(`src/assets/shots/${name}.png`).resize({ width: WIDTH, withoutEnlargement: true }).png().toBuffer({ resolveWithObject: true })));
let top = 0;
const layers = parts.map(({ data, info }) => ({ input: data, left: 0, top: (top += info.height + 14) - info.height - 14 }));
await sharp({ create: { width: WIDTH, height: top, channels: 3, background: "#c00" } }).composite(layers).png().toFile(out as string);
