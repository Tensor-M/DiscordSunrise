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

export default definePlugin({
  id: "quick-css",
  name: "QuickCSS",
  version: "1.0.0",
  description: "Manages a live user-layer SunriseSS stylesheet with hot-reload and a Studio trigger.",
  authors: ["Sunrise"],
  permissions: ["STYLESHEETS", "STORAGE_KV", "UI_SLOTS", "KEYBINDS", "COMMANDS"],
  settings,

  start(ctx) {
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

    const openStudio = () => {
      ctx.slots.mount(
        "settings.page",
        "0",
        ui.column(
          { classes: ["quick-css-studio"], style: { gap: 8, padding: 10, radius: 8, bg: "#181b24" } },
          ui.row(
            { style: { gap: 8 } },
            ui.text("QuickCSS Studio", { style: { fg: "#f2f4f8", font_size: 15, font_weight: 700 } }),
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
        { intrinsicSize: { min_height: 160 }, scrollPolicy: "Reserve" },
      );
      ctx.notices.info("Opened QuickCSS Studio.", 2000);
    };

    const offKeybind = ctx.keybinds.register({
      action_id: "sunrise.quick_css.open_studio",
      label: "Open QuickCSS Studio",
      shortcut: "ctrl-shift-q",
    });

    const offCmd = ctx.commands.register(
      {
        name: "quickcss",
        description: "Edit, toggle, clear, or open QuickCSS.",
        options: [
          { name: "action", description: "set, toggle, clear, or studio", option_type: "String", required: true },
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
        openStudio();
        return { ok: true, reply_text: "QuickCSS Studio opened.", send_content: null };
      },
    );

    return () => {
      offKeybind();
      offCmd();
      ctx.styles.remove(QUICK_CSS_ID);
      ctx.slots.unmount("settings.page");
    };
  },

  onSettingChange(key, value, ctx) {
    if (key === "css" && typeof value === "string") {
      ctx.storage.set(SOURCE_KEY, value);
      ctx.styles.add(QUICK_CSS_ID, value, 2);
      ctx.styles.setEnabled(QUICK_CSS_ID, settings.store.enabled);
    } else if (key === "enabled" && typeof value === "boolean") {
      ctx.storage.set(ENABLED_KEY, value);
      ctx.styles.setEnabled(QUICK_CSS_ID, value);
    }
  },
});
