import { OptionType, definePlugin, definePluginSettings, ui, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  targetLanguage: {
    type: OptionType.SELECT,
    title: "Target language",
    description: "Language code messages are translated into.",
    default: "en",
    options: [
      { label: "English", value: "en", default: true },
      { label: "Spanish", value: "es" },
      { label: "French", value: "fr" },
      { label: "German", value: "de" },
      { label: "Japanese", value: "ja" },
      { label: "Korean", value: "ko" },
      { label: "Chinese", value: "zh" },
      { label: "Portuguese", value: "pt" },
    ],
  },
  endpoint: {
    type: OptionType.STRING,
    title: "Translation endpoint",
    description: "HTTP JSON endpoint supporting { q, source, target }.",
    default: "https://libretranslate.com/translate",
  },
  apiKey: {
    type: OptionType.SECRET,
    title: "API key",
    description: "Stored securely in the OS credential vault.",
    default: "",
  },
});

const CACHE_PREFIX = "tr:cache:";
const API_KEY_SECRET = "translate.apiKey";

interface TranslationResult {
  translatedText: string;
  detectedLanguage?: string;
}

function parseTranslationPayload(body: string): TranslationResult | null {
  try {
    const data = JSON.parse(body) as Record<string, any>;
    if (typeof data.translatedText === "string") {
      return {
        translatedText: data.translatedText,
        detectedLanguage: data.detectedLanguage?.language,
      };
    }
    if (Array.isArray(data.translations) && typeof data.translations[0]?.text === "string") {
      return {
        translatedText: data.translations[0].text,
        detectedLanguage: data.translations[0].detected_source_language,
      };
    }
    if (Array.isArray(data) && Array.isArray(data[0])) {
      const joined = data[0].map((chunk: any) => String(chunk?.[0] ?? "")).join("");
      if (joined) {
        return { translatedText: joined, detectedLanguage: typeof data[2] === "string" ? data[2] : undefined };
      }
    }
    return null;
  } catch {
    return null;
  }
}

export async function translateWithHost(
  ctx: SunriseClient,
  text: string,
  targetLang: string,
  messageId?: string,
): Promise<TranslationResult | null> {
  const cacheKey = `${CACHE_PREFIX}${targetLang}:${text.slice(0, 64)}:${text.length}`;
  const cached = ctx.storage.get<TranslationResult>(cacheKey);
  const result = cached ?? await (async () => {
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    const apiKey = ctx.secrets.get(API_KEY_SECRET);
    const bodyObj: Record<string, string> = {
      q: text,
      source: "auto",
      target: targetLang,
      format: "text",
    };
    if (apiKey) {
      bodyObj.api_key = apiKey;
    }
    const resp = await ctx.fetch(settings.store.endpoint, {
      method: "POST",
      headers,
      body: JSON.stringify(bodyObj),
    });
    if (resp.status < 200 || resp.status >= 300) return null;
    const parsed = parseTranslationPayload(resp.body);
    if (parsed) {
      ctx.storage.set(cacheKey, parsed, 3600);
    }
    return parsed;
  })();

  if (result && messageId) {
    ctx.slots.mount(
      "message.accessory",
      messageId,
      ui.column(
        {
          classes: ["sunrise-translate-card"],
          style: {
            gap: 4,
            padding: [6, 8],
            radius: 6,
            bg: "rgba(38, 42, 54, 0.9)",
            border_width: 1,
            border_color: "#5865f2",
          },
        },
        ui.row(
          { style: { gap: 6 } },
          ui.badge(
            result.detectedLanguage
              ? `${result.detectedLanguage.toUpperCase()} -> ${targetLang.toUpperCase()}`
              : `-> ${targetLang.toUpperCase()}`,
            { style: { fg: "#9bb3ff", font_size: 11, font_weight: 600 } },
          ),
          ui.button("Dismiss", {
            variant: "secondary",
            onClick: () => ctx.slots.unmount("message.accessory"),
          }),
        ),
        ui.text(result.translatedText, { style: { fg: "#eef1f7", font_size: 13 } }),
      ),
      { intrinsicSize: { min_height: 44 }, scrollPolicy: "Reserve" },
    );
  }
  return result;
}

export default definePlugin({
  id: "translate",
  name: "Translate",
  version: "1.0.0",
  description: "Translates messages on demand using a configurable external translation service and vault-stored API key.",
  authors: ["Sunrise"],
  permissions: ["EXTERNAL_FETCH", "STORE_READ", "UI_SLOTS", "STORAGE_KV", "STORAGE_SECRETS", "COMMANDS"],
  settings,

  start(ctx) {
    const offCmd = ctx.commands.register(
      {
        name: "translate",
        description: "Translate text or a cached message ID.",
        options: [
          {
            name: "text",
            description: "Text to translate",
            option_type: "String",
            required: false,
          },
          {
            name: "message_id",
            description: "Snowflake ID of a cached message",
            option_type: "String",
            required: false,
          },
          {
            name: "target",
            description: "Target language code",
            option_type: "String",
            required: false,
          },
        ],
      },
      (_inv, args) => {
        const target = typeof args.target === "string" && args.target ? args.target : settings.store.targetLanguage;
        const messageId = typeof args.message_id === "string" && args.message_id ? args.message_id : undefined;
        let text = typeof args.text === "string" ? args.text : "";
        if (!text && messageId) {
          const msg = ctx.store.getMessage(messageId);
          text = msg?.content ?? "";
        }
        if (!text) {
          return { ok: false, reply_text: "Provide text or a valid cached message_id.", send_content: null };
        }
        void translateWithHost(ctx, text, target, messageId).catch(() => null).then((res) => {
          if (res) ctx.notices.info(res.translatedText);
          else ctx.notices.error("Translation request failed.");
        });
        return { ok: true, reply_text: null, send_content: null };
      },
    );

    return () => {
      offCmd();
      ctx.slots.unmount("message.accessory");
    };
  },

  onSettingChange(key, value, ctx) {
    if (key === "apiKey" && typeof value === "string") {
      if (value) {
        ctx.secrets.set(API_KEY_SECRET, value);
      } else {
        ctx.secrets.delete(API_KEY_SECRET);
      }
    }
  },
});
