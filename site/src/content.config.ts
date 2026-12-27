import { defineCollection } from "astro:content";
import { docsLoader } from "@astrojs/starlight/loaders";
import { docsSchema } from "@astrojs/starlight/schema";
import { z } from "astro/zod";

export const collections = {
  docs: defineCollection({
    loader: docsLoader(),
    schema: docsSchema({
      extend: z.object({
        // The release that added the feature of the page.
        since: z.string().regex(/^\d+\.\d+\.\d+$/).optional(),
        // The keys that open the feature, for the title block.
        keys: z.string().optional(),
        // The clients that have the feature. Both, when left out of a feature page.
        clients: z.enum(["TUI and desktop", "TUI", "desktop", "shell"]).optional(),
      }),
    }),
  }),
};
