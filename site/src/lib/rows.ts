/**
 * Gives each table row an ID and a link to itself: the ID of the heading above it and the code in its
 * first cell, such as `theme-variant`.
 */
export const linkRows = (html: string): string => {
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
