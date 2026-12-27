/**
 * Gives each table row an ID and a link to itself: the ID of the heading above it and the code in its
 * first cell, such as `theme-variant`.
 */
export const linkRows = (html: string): string => links(labels(html));

/** Names the column in each cell of a wide table, for a phone, where the cells of a row stand under each other. */
const labels = (html: string): string =>
  html.replace(/<table>[\s\S]*?<\/table>/g, (table) => {
    const columns = [...table.matchAll(/<th[^>]*>([\s\S]*?)<\/th>/g)].map((match) => (match[1] as string).replace(/<[^>]+>/g, "").replace(/"/g, "&quot;"));
    if (columns.length < 3) return table;
    let column = 0;
    return table.replace("<table>", '<table class="stacks">').replace(/<tr>|<td/g, (tag) => {
      if (tag === "<tr>") column = 0;
      return tag === "<tr>" ? tag : `<td data-label="${columns[column++] ?? ""}"`;
    });
  });

const links = (html: string): string => {
  const used = new Set([...html.matchAll(/\bid="([^"]+)"/g)].map((match) => match[1]));
  let heading = "";
  return html.replace(/<h[2-4][^>]*\bid="([^"]+)"|<tr>\s*<td([^>]*)>(<code[^>]*>)([^<]+)<\/code>/g, (all, id: string | undefined, cell: string, open: string, code: string) => {
    if (id !== undefined) {
      heading = id;
      return all;
    }
    const name = code.replace(/&[a-z0-9#]+;/gi, " ").replace(/[^A-Za-z0-9]+/g, "-").replace(/^-|-$/g, "");
    const row = `${heading}-${name}`;
    if (name === "" || used.has(row)) return all;
    used.add(row);
    return `<tr id="${row}"><td${cell}><a class="row-link" href="#${row}" title="Link to this row">${open}${code}</code></a>`;
  });
};
