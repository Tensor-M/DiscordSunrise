import { OptionType, definePlugin, definePluginSettings, ui } from "@sunrise/sdk";

export const settings = definePluginSettings({
  enabled: {
    type: OptionType.BOOLEAN,
    title: "Enable QuickCSS",
    description: "Apply your custom SunriseSS stylesheet live in the user layer.",
    default: true,
  },
  css: {
    type: OptionType.STRING,
    title: "QuickCSS source",
    description: "Custom SunriseSS stylesheet applied with highest layer precedence.",
    default: "@layer user { :root { --density-gap: 2px; } }",
  },
});

const QUICK_CSS_ID = "quick-css.user";
const SOURCE_KEY = "quickcss:source";
const ENABLED_KEY = "quickcss:enabled";
const STUDIO_ID = "quick-css-studio";

let isRunning = false;

export default definePlugin({
  id: "quick-css",
  name: "QuickCSS",
  version: "1.1.0",
  description: "Manages a live user-layer SunriseSS stylesheet with hot-reload and a Studio trigger.",
  authors: ["Sunrise"],
  permissions: ["STYLESHEETS", "STORAGE_KV", "UI_SLOTS", "KEYBINDS", "COMMANDS"],
  settings,

  start(ctx) {
    isRunning = true;
    const savedCss = ctx.storage.get<string>(SOURCE_KEY);
    const savedEnabled = ctx.storage.get<boolean>(ENABLED_KEY);
    const activeCss = savedCss ?? settings.store.css;
    const isEnabled = savedEnabled ?? settings.store.enabled;
    settings.load({ css: activeCss, enabled: isEnabled });

    const applySheet = () => {
      ctx.styles.add(QUICK_CSS_ID, settings.store.css, 2);
      ctx.styles.setEnabled(QUICK_CSS_ID, settings.store.enabled);
    };
    applySheet();

    // Dialogs are part of Sunrise's page, so that is where it can be seen.
    const openStudio = () => {
      ctx.gui.openModal({
        id: STUDIO_ID,
        title: "QuickCSS Studio",
        body: ui.column(
          { style: { gap: 8 } },
          ui.row(
            { style: { gap: 8 } },
            ui.text("Use this stylesheet"),
            ui.toggle(settings.store.enabled, {
              onChange: (event) => {
                if (typeof event === "object" && "Toggle" in event) {
                  settings.set("enabled", event.Toggle);
                  ctx.storage.set(ENABLED_KEY, event.Toggle);
                  applySheet();
                }
              },
            }),
          ),
          ui.codeBlock("css", settings.store.css),
        ),
      });
      return "QuickCSS Studio is open on Sunrise's page in Discord's settings.";
    };

    const offKeybind = ctx.keybinds.register(
      {
        action_id: "sunrise.quick_css.open_studio",
        label: "Open QuickCSS Studio",
        shortcut: "ctrl-shift-q",
      },
      () => ctx.notices.info(openStudio(), 4000),
    );

    const offCmd = ctx.commands.register(
      {
        name: "quickcss",
        description: "Edit, toggle, clear, or open QuickCSS.",
        options: [
          {
            name: "action",
            description: "What to do with QuickCSS",
            option_type: "String",
            required: true,
            choices: [
              { name: "set", value: "set" },
              { name: "toggle", value: "toggle" },
              { name: "clear", value: "clear" },
              { name: "studio", value: "studio" },
            ],
          },
          { name: "css", description: "SunriseSS source for set action", option_type: "String", required: false },
        ],
      },
      (_inv, args) => {
        const action = typeof args.action === "string" ? args.action.toLowerCase() : "studio";
        if (action === "set") {
          const css = typeof args.css === "string" ? args.css : "";
          settings.set("css", css);
          ctx.storage.set(SOURCE_KEY, css);
          applySheet();
          return { ok: true, reply_text: `Applied ${css.length} bytes of QuickCSS.`, send_content: null };
        }
        if (action === "toggle") {
          const next = !settings.store.enabled;
          settings.set("enabled", next);
          ctx.storage.set(ENABLED_KEY, next);
          applySheet();
          return { ok: true, reply_text: `QuickCSS ${next ? "enabled" : "disabled"}.`, send_content: null };
        }
        if (action === "clear") {
          settings.set("css", "");
          ctx.storage.set(SOURCE_KEY, "");
          applySheet();
          return { ok: true, reply_text: "QuickCSS cleared.", send_content: null };
        }
        return { ok: true, reply_text: openStudio(), send_content: null };
      },
    );

    return () => {
      isRunning = false;
      offKeybind();
      offCmd();
      ctx.styles.remove(QUICK_CSS_ID);
      ctx.gui.closeModal(STUDIO_ID);
    };
  },

  onSettingChange(key, value, ctx) {
    if (key === "css" && typeof value === "string") {
      ctx.storage.set(SOURCE_KEY, value);
      if (!isRunning) return;
      ctx.styles.add(QUICK_CSS_ID, value, 2);
      ctx.styles.setEnabled(QUICK_CSS_ID, settings.store.enabled);
    } else if (key === "enabled" && typeof value === "boolean") {
      ctx.storage.set(ENABLED_KEY, value);
      if (!isRunning) return;
      ctx.styles.setEnabled(QUICK_CSS_ID, value);
    }
  },
});
