export const REPOSITORY_URL = "https://github.com/Tensor-M/DiscordSunrise";

/** Without it, the Install page shows the build steps instead. */
export const DOWNLOAD_URL: string | null =
  "https://github.com/Tensor-M/DiscordSunrise/releases/latest/download/sunrise.exe";

export const NAV_LINKS = [
  { href: "/plugins", label: "Plugins" },
  { href: "/install", label: "Install" },
  { href: "/make-a-plugin", label: "Make a plugin" },
  { href: "/faq", label: "FAQ" },
];

export function repositoryFile(path: string): string {
  return `${REPOSITORY_URL}/tree/main/${path.replace(/^\.?\//, "")}`;
}
