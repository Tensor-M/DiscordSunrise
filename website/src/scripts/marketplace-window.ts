const INSTALL_MS = 1100;

type Filter = "Show All" | "Installed" | "Available";

interface State {
  /** Installed plugins, and whether each is switched on. */
  installed: Map<string, boolean>;
  installing: Set<string>;
  search: string;
  filter: Filter;
  category: string;
}

export function startMarketplaceWindow(root: HTMLElement): void {
  const cards = [...root.querySelectorAll<HTMLElement>("[data-plugin]")];
  const rows = [...root.querySelectorAll<HTMLElement>("[data-installed-plugin]")];
  const tabs = [...root.querySelectorAll<HTMLElement>("[role=tab]")];
  const status = root.querySelector<HTMLElement>("[role=status]")!;

  const state: State = {
    installed: new Map(),
    installing: new Set(),
    search: "",
    filter: "Show All",
    category: "All",
  };

  function isListed(card: HTMLElement): boolean {
    const isInstalled = state.installed.has(card.dataset.plugin!);
    return (
      (state.filter === "Show All" || (state.filter === "Installed") === isInstalled) &&
      (state.category === "All" || state.category === card.dataset.category) &&
      card.textContent!.toLowerCase().includes(state.search)
    );
  }

  function render(): void {
    for (const card of cards) {
      const id = card.dataset.plugin!;
      const isInstalled = state.installed.has(id);
      card.hidden = !isListed(card);
      card.querySelector<HTMLElement>("[data-action=install]")!.hidden = isInstalled || state.installing.has(id);
      card.querySelector<HTMLElement>(".progress")!.hidden = !state.installing.has(id);
      const toggle = card.querySelector<HTMLInputElement>(".switch")!;
      toggle.hidden = !isInstalled;
      toggle.checked = state.installed.get(id) ?? true;
    }
    for (const row of rows) {
      const id = row.dataset.installedPlugin!;
      row.hidden = !state.installed.has(id);
      row.querySelector<HTMLInputElement>(".switch")!.checked = state.installed.get(id) ?? true;
    }
    root.querySelector("[data-nothing-listed]")!.toggleAttribute("hidden", cards.some((card) => !card.hidden));
    root.querySelector("[data-nothing-installed]")!.toggleAttribute("hidden", state.installed.size > 0);
    root.querySelector("[data-count=installed]")!.textContent = String(state.installed.size);
    for (const button of root.querySelectorAll<HTMLElement>("button[data-category]")) {
      button.setAttribute("aria-pressed", String(button.dataset.category === state.category));
    }
  }

  function install(card: HTMLElement): void {
    const id = card.dataset.plugin!;
    const name = card.querySelector("strong")!.textContent;
    const percent = card.querySelector<HTMLElement>("[data-percent]")!;
    const bar = card.querySelector<HTMLProgressElement>("progress")!;
    const startedAt = performance.now();
    state.installing.add(id);
    render();
    const step = (now: number) => {
      const done = Math.min(Math.max((now - startedAt) / INSTALL_MS, 0), 1);
      bar.value = Math.round(done * 100);
      percent.textContent = `Installing ${bar.value}%`;
      if (done < 1) {
        requestAnimationFrame(step);
        return;
      }
      state.installing.delete(id);
      state.installed.set(id, true);
      status.textContent = `${name} is installed.`;
      render();
      card.querySelector<HTMLElement>(".switch")!.focus({ preventScroll: true });
    };
    requestAnimationFrame(step);
  }

  function openTab(tab: HTMLElement): void {
    for (const other of tabs) {
      const isOpen = other === tab;
      other.setAttribute("aria-selected", String(isOpen));
      other.tabIndex = isOpen ? 0 : -1;
      root.querySelector<HTMLElement>(`#${other.getAttribute("aria-controls")}`)!.hidden = !isOpen;
    }
  }

  root.addEventListener("click", (event) => {
    const target = event.target as HTMLElement;
    const tab = target.closest<HTMLElement>("[role=tab]");
    const category = target.closest<HTMLElement>("button[data-category]");
    if (tab) openTab(tab);
    if (category) {
      state.category = category.dataset.category!;
      render();
    }
    if (target.closest("[data-action=install]")) install(target.closest<HTMLElement>("[data-plugin]")!);
  });

  root.addEventListener("keydown", (event) => {
    const index = tabs.indexOf(event.target as HTMLElement);
    if (index < 0 || !["ArrowLeft", "ArrowRight"].includes(event.key)) return;
    const next = tabs[(index + (event.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length];
    openTab(next);
    next.focus();
  });

  root.addEventListener("change", (event) => {
    const input = event.target as HTMLInputElement | HTMLSelectElement;
    if (input.matches("select")) state.filter = input.value as Filter;
    if (input.matches(".switch")) {
      const owner = input.closest<HTMLElement>("[data-plugin], [data-installed-plugin]")!;
      state.installed.set(owner.dataset.plugin ?? owner.dataset.installedPlugin!, (input as HTMLInputElement).checked);
    }
    render();
  });

  root.querySelector<HTMLInputElement>("[type=search]")!.addEventListener("input", (event) => {
    state.search = (event.target as HTMLInputElement).value.trim().toLowerCase();
    render();
  });
}
