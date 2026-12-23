import { defineConfig } from "astro/config";
import { fileURLToPath } from "node:url";

const pluginsDir = fileURLToPath(new URL("../plugins", import.meta.url));

export default defineConfig({
  // The address the site is served from. Link previews need it.
  site: "https://getsunrise.dev",
  trailingSlash: "never",
  vite: {
    resolve: {
      alias: {
        "@sunrise/sdk": `${pluginsDir}/sdk/index.ts`,
        "@plugins": `${pluginsDir}/builtin`,
      },
    },
    server: { fs: { allow: [".."] } },
  },
});
