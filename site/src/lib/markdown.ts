/**
 * Turns the MDX source of a page into plain Markdown for the `.md` copy. A diagram keeps its Mermaid
 * source, and a screenshot becomes its alt text with the URL of the picture. A component that this
 * file does not know fails the build, because an agent would otherwise read a page with a hole in it.
 */
const attribute = (tag: string, name: string): string => {
  const match = tag.match(new RegExp(`\\b${name}=(?:"([^"]*)"|\\{\`([^\`]*)\`\\}|\\{"([^"]*)"\\})`));
  return match?.[1] ?? match?.[2] ?? match?.[3] ?? "";
};

const ASIDES: Record<string, string> = { note: "Note", tip: "Tip", caution: "Caution", danger: "Danger" };

export const toMarkdown = (body: string, id: string, shotUrl: (name: string) => string): string => {
  // Code stays as it is, so split it out first.
  const parts = body.split(/(^[ \t]*(`{3,})[^\n]*\n[\s\S]*?^[ \t]*\2[ \t]*$)/m);
  const out: string[] = [];
  for (let i = 0; i < parts.length; i += 3) {
    out.push(prose(parts[i] ?? "", id, shotUrl));
    if (parts[i + 1] !== undefined) out.push(parts[i + 1] as string);
  }
  return out.join("").replace(/\n{3,}/g, "\n\n").trim();
};

const prose = (text: string, id: string, shotUrl: (name: string) => string): string => {
  const inline: string[] = [];
  let t = text.replace(/`[^`\n]+`/g, (code) => `\u0000${inline.push(code) - 1}\u0000`);
  t = t
    .replace(/^import\s.+$/gm, "")
    .replace(/\{\/\*[\s\S]*?\*\/\}/g, "")
    .replace(/([ \t]*)<Shot\b[\s\S]*?\/>/g, (tag, indent: string) => {
      const caption = attribute(tag, "caption");
      return `${indent}![${attribute(tag, "alt")}](${shotUrl(attribute(tag, "name"))})${caption === "" ? "" : `\n\n${indent}*${caption}*`}`;
    })
    .replace(/<LinkCard\b[\s\S]*?\/>/g, (tag) => `- [${attribute(tag, "title")}](${attribute(tag, "href")}): ${attribute(tag, "description")}`)
    .replace(/<LinkButton\b([^>]*)>([\s\S]*?)<\/LinkButton>/g, (_, attrs: string, label: string) => `[${label.trim()}](${attribute(attrs, "href")})`)
    .replace(/<Card\b[^>]*>/g, (tag) => `**${attribute(tag, "title")}**\n`)
    .replace(/<TabItem\b[^>]*>/g, (tag) => `**${attribute(tag, "label")}**\n`)
    .replace(/<Aside\b[^>]*>/g, (tag) => `**${attribute(tag, "title") || ASIDES[attribute(tag, "type") || "note"]}:** `)
    .replace(/<Badge\b[^>]*\/>/g, (tag) => `(${attribute(tag, "text")})`)
    .replace(/<\/?(Steps|Tabs|TabItem|Aside|CardGrid|Card|FileTree)\b[^>]*>/g, "");
  const left = t.match(/<\/?[A-Z][A-Za-z]*/);
  if (left !== null) throw new Error(`${id}: the Markdown copy does not know the component ${left[0]}. Add it to src/lib/markdown.ts.`);
  return t.replace(/\u0000(\d+)\u0000/g, (_, n: string) => inline[Number(n)] as string);
};
