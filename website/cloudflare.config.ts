import { defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "sunrise-website",
    compatibilityDate: "2026-12-22",
    assets: { htmlHandling: "drop-trailing-slash", notFoundHandling: "404-page" },
    domains: ["getsunrise.dev"],
    workersDev: false,
    previewUrls: false,
  },
});
