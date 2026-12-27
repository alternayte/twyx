import type { ImageMetadata } from "astro";

const files = import.meta.glob<{ default: ImageMetadata }>("../assets/shots/*.png", { eager: true });

/** The two pictures of the scene `name`, which `just docs-shots` takes. */
export const shot = (name: string): { dark: ImageMetadata; light: ImageMetadata } => {
  const file = (theme: string): ImageMetadata => {
    const found = files[`../assets/shots/${name}.${theme}.png`];
    if (found === undefined) throw new Error(`The picture "${name}.${theme}" is not in site/src/assets/shots. Run: just docs-shots`);
    return found.default;
  };
  return { dark: file("dark"), light: file("light") };
};
