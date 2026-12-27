// @ts-check
import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";
import starlightImageZoom from "starlight-image-zoom";
import starlightLinksValidator from "starlight-links-validator";
import starlightLlmsTxt from "starlight-llms-txt";
import { SECTIONS, pageIndex } from "./src/lib/pages.mjs";

const site = process.env.DOCS_SITE ?? "https://twyx-docs.pages.dev";

export default defineConfig({
  site,
  trailingSlash: "always",
  integrations: [
    starlight({
      title: "twyx",
      description:
        "twyx is a developer workspace: a terminal multiplexer and a native desktop app over one local daemon that keeps your panes, Git worktrees, agent sessions and reviews.",
      logo: { light: "./src/assets/logo-light.svg", dark: "./src/assets/logo-dark.svg", replacesTitle: false },
      favicon: "/favicon.svg",
      social: [{ icon: "github", label: "GitHub", href: "https://github.com/alternayte/twyx" }],
      editLink: { baseUrl: "https://github.com/alternayte/twyx/edit/main/site/" },
      lastUpdated: false,
      customCss: [
        "@fontsource/barlow/400.css",
        "@fontsource/barlow/400-italic.css",
        "@fontsource/barlow/600.css",
        "@fontsource/jetbrains-mono/400.css",
        "@fontsource/jetbrains-mono/600.css",
        "./src/styles/theme.css",
      ],
      components: {
        PageTitle: "./src/components/PageTitle.astro",
        Hero: "./src/components/Hero.astro",
        MarkdownContent: "./src/components/MarkdownContent.astro",
      },
      expressiveCode: {
        themes: ["github-dark-default", "github-light-default"],
        styleOverrides: { borderRadius: "0", borderColor: "var(--rule)", codeBackground: "var(--sheet)", frames: { shadowColor: "transparent", editorTabBarBackground: "var(--sheet)", terminalBackground: "var(--sheet)", terminalTitlebarBackground: "var(--sheet)", terminalTitlebarBorderBottomColor: "var(--rule)", terminalTitlebarDotsOpacity: "0" } },
      },
      sidebar: SECTIONS.map(([directory, label, , collapsed]) => ({ label, collapsed, items: [{ autogenerate: { directory } }] })),
      plugins: [
        starlightImageZoom({ showCaptions: true }),
        starlightLlmsTxt({
          projectName: "twyx",
          description:
            "twyx is a developer workspace for macOS and Linux: a terminal multiplexer TUI (`twyx`) and a native desktop app (`twyx-desktop`), both clients of one per-user daemon that keeps panes, Git worktrees, agent sessions, reviews, checks and loops. It runs shells, Neovim and agent CLIs unmodified. It needs no account and no model.",
          details: pageIndex(site),
        }),
        starlightLinksValidator({ exclude: ["/llms.txt", "/llms-full.txt"] }),
      ],
    }),
  ],
});
