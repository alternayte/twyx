/**
 * Draws each Mermaid code block of the page. The block keeps its source in the HTML, so a reader
 * with no JavaScript and an agent get the text. The library loads only on a page with a diagram.
 */
const sourceOf = (pre: HTMLElement): string =>
  [...pre.querySelectorAll<HTMLElement>(".ec-line")].map((line) => line.textContent?.replace(/\n$/, "") ?? "").join("\n");

/** Mermaid mixes colours itself and reads no `color-mix`, so the browser works each one out first. */
const colour = (name: string): string => {
  const probe = document.createElement("i");
  probe.style.color = `var(${name})`;
  document.body.append(probe);
  const canvas = document.createElement("canvas").getContext("2d")!;
  canvas.fillStyle = getComputedStyle(probe).color;
  probe.remove();
  canvas.fillRect(0, 0, 1, 1);
  const [r, g, b] = canvas.getImageData(0, 0, 1, 1).data;
  return `#${[r, g, b].map((part) => part!.toString(16).padStart(2, "0")).join("")}`;
};

const themeVariables = () => {
  const [paper, ink, sheet, rule, graphite, pencil, selection] = ["--paper", "--ink", "--sheet", "--rule", "--graphite", "--pencil", "--selection"].map(colour);
  return {
    fontFamily: "JetBrains Mono, ui-monospace, monospace",
    fontSize: "14px",
    background: paper,
    primaryColor: sheet,
    primaryTextColor: ink,
    primaryBorderColor: rule,
    secondaryColor: selection,
    tertiaryColor: paper,
    lineColor: graphite,
    textColor: ink,
    clusterBkg: paper,
    clusterBorder: rule,
    edgeLabelBackground: paper,
    noteBkgColor: selection,
    noteTextColor: ink,
    noteBorderColor: pencil,
    actorBkg: sheet,
    actorBorder: rule,
    signalColor: graphite,
    signalTextColor: ink,
    labelBoxBkgColor: selection,
    activationBkgColor: selection,
    activationBorderColor: pencil,
  };
};

const diagrams = [...document.querySelectorAll<HTMLElement>('pre[data-language="mermaid"]')].map((pre) => {
  const block = pre.closest<HTMLElement>(".expressive-code") ?? pre;
  const figure = document.createElement("div");
  figure.className = "diagram";
  return { source: sourceOf(pre), block, figure };
});

if (diagrams.length > 0) {
  const { default: mermaid } = await import("mermaid");
  let pass = 0;
  const draw = async (): Promise<void> => {
    pass += 1;
    await document.fonts.ready;
    mermaid.initialize({ startOnLoad: false, theme: "base", themeVariables: themeVariables(), securityLevel: "strict", flowchart: { curve: "linear", padding: 14 }, sequence: { mirrorActors: false } });
    for (const [index, diagram] of diagrams.entries()) {
      const { svg } = await mermaid.render(`diagram-${pass}-${index}`, diagram.source);
      diagram.figure.innerHTML = svg;
      if (diagram.figure.isConnected) continue;
      // The first code block of a page holds the style sheet and the script of all of them.
      diagram.block.before(...diagram.block.querySelectorAll(":scope > :is(link, style, script)"));
      diagram.block.replaceWith(diagram.figure);
    }
  };
  await draw();
  new MutationObserver(() => void draw()).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
}
