import type { APIRoute, GetStaticPaths } from "astro";
import { getCollection, type CollectionEntry } from "astro:content";
import { toMarkdown } from "../lib/markdown";
import { shot } from "../lib/shots";

const LONGEST = 50_000;

// Each page is also Markdown at its URL plus `.md`, for agents and for the "Copy page" menu.
export const getStaticPaths: GetStaticPaths = async () =>
  (await getCollection("docs"))
    .filter((entry) => entry.body !== undefined)
    .map((entry) => ({ params: { slug: entry.id === "" ? "index" : entry.id }, props: { entry } }));

export const GET: APIRoute = ({ props, site }) => {
  const { entry } = props as { entry: CollectionEntry<"docs"> };
  const absolute = (path: string): string => new URL(path, site).href;
  const body = toMarkdown(entry.body ?? "", entry.id, (name) => absolute(shot(name).light.src)).replace(/\]\((\/[^)\s]*)\)/g, (_, path: string) => `](${absolute(path)})`);
  const { title, description, since, keys, clients } = entry.data;
  const facts = [
    since === undefined ? null : `Since ${since}.`,
    keys === undefined ? null : `Keys: \`${keys}\`.`,
    clients === undefined ? null : `Works in: ${clients}.`,
  ].filter((fact) => fact !== null);
  const text = [`# ${title}`, description === undefined ? null : `> ${description}`, facts.length === 0 ? null : facts.join(" "), `All pages: ${absolute("/llms.txt")}`, body]
    .filter((part) => part !== null)
    .join("\n\n");
  if (text.length > LONGEST) throw new Error(`${entry.id}.md has ${text.length} characters. Split the page: agents cut a page over ${LONGEST}.`);
  return new Response(`${text}\n`, { headers: { "Content-Type": "text/markdown; charset=utf-8" } });
};
