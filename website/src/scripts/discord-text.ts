const TOKEN = /<t:(-?\d+):([tTdDfFR])>|https?:\/\/\S+/g;

const DATE_STYLES: Record<string, Intl.DateTimeFormatOptions> = {
  t: { timeStyle: "short" },
  T: { timeStyle: "medium" },
  d: { dateStyle: "short" },
  D: { dateStyle: "long" },
  f: { dateStyle: "long", timeStyle: "short" },
  F: { dateStyle: "full", timeStyle: "short" },
};

const RELATIVE_UNITS: [Intl.RelativeTimeFormatUnit, number][] = [
  ["year", 31_536_000],
  ["month", 2_592_000],
  ["day", 86_400],
  ["hour", 3600],
  ["minute", 60],
  ["second", 1],
];

function formatTimestamp(unix: number, style: string): string {
  if (style !== "R") return new Intl.DateTimeFormat("en", DATE_STYLES[style]).format(unix * 1000);
  const seconds = unix - Date.now() / 1000;
  const [unit, size] =
    RELATIVE_UNITS.find(([, size]) => Math.abs(seconds) >= size * 0.99) ?? RELATIVE_UNITS.at(-1)!;
  return new Intl.RelativeTimeFormat("en").format(Math.round(seconds / size), unit);
}

function span(className: string, text: string): HTMLSpanElement {
  const element = document.createElement("span");
  element.className = className;
  element.textContent = text;
  return element;
}

/** A message's text the way Discord shows it: links and <t:...> times stand out. */
export function renderDiscordText(content: string): Node[] {
  const nodes: Node[] = [];
  let end = 0;
  for (const match of content.matchAll(TOKEN)) {
    nodes.push(document.createTextNode(content.slice(end, match.index)));
    const [token, unix, style] = match;
    nodes.push(unix ? span("timestamp", formatTimestamp(Number(unix), style)) : span("link", token));
    end = match.index + token.length;
  }
  nodes.push(document.createTextNode(content.slice(end)));
  return nodes;
}
