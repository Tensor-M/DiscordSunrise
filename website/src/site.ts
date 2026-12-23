export const REPOSITORY_URL = "https://github.com/Tensor-M/DiscordSunrise";

/** Set this to the installer's address once there is a release. The Install page then offers it instead of the build steps. */
export const DOWNLOAD_URL: string | null = null;

export const NAV_LINKS = [
  { href: "/plugins", label: "Plugins" },
  { href: "/install", label: "Install" },
  { href: "/make-a-plugin", label: "Make a plugin" },
  { href: "/faq", label: "FAQ" },
];

export function repositoryFile(path: string): string {
  return `${REPOSITORY_URL}/tree/main/${path.replace(/^\.?\//, "")}`;
}
