import { Marked } from "marked";
import { createCssVariablesTheme, createHighlighter } from "shiki";
import { repositoryFile } from "../site.ts";

// The colors are in styles/code.css.
const highlighter = await createHighlighter({
  themes: [createCssVariablesTheme({ name: "sunrise", variablePrefix: "--code-" })],
  langs: ["ts", "json", "css", "powershell", "text"],
});

function escapeHtml(text: string): string {
  return text.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
}

export function highlightCode(code: string, lang = "text"): string {
  const known = highlighter.getLoadedLanguages().includes(lang) ? lang : "text";
  return highlighter.codeToHtml(code.replace(/\n$/, ""), { lang: known, theme: "sunrise" });
}

export function slugify(text: string): string {
  return text
    .toLowerCase()
    .replace(/<[^>]+>/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-|-$/g, "");
}

/** Files that the site shows itself, so links to them stay here. */
const PAGES_FOR_FILES: Record<string, string> = {
  "README.md": "/install",
  "CONTRIBUTING.md": "/make-a-plugin",
};

function resolveHref(href: string): string | null {
  if (/^(#|\/(?!\/)|https?:\/\/)/.test(href)) return href;
  if (/^[a-z]+:/i.test(href)) return null;
  return PAGES_FOR_FILES[href] ?? repositoryFile(href);
}

// Readmes come from other people's pull requests: HTML in them is shown as text, and links can
// only go to websites.
const marked = new Marked({
  renderer: {
    html: ({ text }) => escapeHtml(text),
    code: ({ text, lang }) => highlightCode(text, lang),
    image: ({ text }) => escapeHtml(text),
    heading({ tokens, depth }) {
      const html = this.parser.parseInline(tokens);
      return `<h${depth} id="${slugify(html)}">${html}</h${depth}>`;
    },
    link({ href, tokens }) {
      const html = this.parser.parseInline(tokens);
      const target = resolveHref(href);
      return target ? `<a href="${escapeHtml(target)}">${html}</a>` : html;
    },
  },
});

export function renderMarkdown(markdown: string): string {
  return marked.parse(markdown, { async: false });
}

/** The first line of a readme is its title, which the page around it already shows. */
export function withoutTitle(markdown: string): string {
  return markdown.replace(/^\s*#\s.*\n+/, "");
}

export function headingsOf(markdown: string, depth: number): { id: string; text: string }[] {
  return marked
    .lexer(markdown)
    .filter((token) => token.type === "heading" && token.depth === depth)
    .map((token) => (token as { text: string }).text)
    .map((text) => ({ id: slugify(text), text }));
}
