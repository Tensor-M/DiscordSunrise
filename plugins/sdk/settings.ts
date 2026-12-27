import type { PluginSettingDef, SettingOptionType } from "./types.ts";

export const OptionType = {
  BOOLEAN: 0,
  STRING: 1,
  NUMBER: 2,
  BIGINT: 3,
  SELECT: 4,
  SLIDER: 5,
  COMPONENT: 6,
  CUSTOM: 7,
  COLOR: 8,
  KEYBIND: 9,
  SECRET: 10,
  BUTTON: 11,
} as const;

export type OptionTypeValue = (typeof OptionType)[keyof typeof OptionType];

export interface SelectOptionDef<T = string> {
  label: string;
  value: T;
  default?: boolean;
}

export interface SettingOptionDef<T = unknown> {
  type: OptionTypeValue;
  title?: string;
  description?: string;
  default?: T;
  options?: SelectOptionDef[];
  min?: number;
  max?: number;
  step?: number;
  markers?: number[];
  restartNeeded?: boolean;
  placeholder?: string;
  onChange?: (newValue: T) => void;
}

export type SettingsDefMap = Record<string, SettingOptionDef<any>>;

type InferSettingValue<D extends SettingOptionDef<any>> = D extends { default: infer V }
  ? V
  : D["type"] extends typeof OptionType.BOOLEAN
    ? boolean
    : D["type"] extends typeof OptionType.STRING | typeof OptionType.COLOR | typeof OptionType.KEYBIND | typeof OptionType.SECRET
      ? string
      : D["type"] extends typeof OptionType.NUMBER | typeof OptionType.SLIDER
        ? number
        : unknown;

export interface PluginSettings<Def extends SettingsDefMap> {
  def: Def;
  store: { [K in keyof Def]: InferSettingValue<Def[K]> };
  plain: { [K in keyof Def]: InferSettingValue<Def[K]> };
  use: <K extends keyof Def>(keys?: K[]) => { [P in keyof Def]: InferSettingValue<Def[P]> };
  load(values: Record<string, unknown> | null | undefined): void;
  set(key: keyof Def & string, value: unknown): void;
  reset(): void;
  onChange(listener: (key: string, value: unknown) => void): () => void;
}

function defaultForOption(def: SettingOptionDef<any>): unknown {
  if ("default" in def && def.default !== undefined) return def.default;
  if (def.options && def.options.length > 0) {
    const marked = def.options.find((o) => o.default);
    return marked ? marked.value : def.options[0].value;
  }
  switch (def.type) {
    case OptionType.BOOLEAN:
      return false;
    case OptionType.STRING:
    case OptionType.COLOR:
    case OptionType.KEYBIND:
    case OptionType.SECRET:
      return "";
    case OptionType.NUMBER:
    case OptionType.SLIDER:
      return def.min ?? 0;
    default:
      return null;
  }
}

export function definePluginSettings<Def extends SettingsDefMap>(def: Def): PluginSettings<Def> {
  const backing: Record<string, unknown> = {};
  const listeners = new Set<(key: string, value: unknown) => void>();

  const initDefaults = () => {
    for (const key of Object.keys(def)) {
      backing[key] = defaultForOption(def[key]);
    }
  };
  initDefaults();

  const notify = (key: string, value: unknown) => {
    if (Object.hasOwn(def, key)) {
      def[key]?.onChange?.(value);
    }
    for (const listener of listeners) {
      listener(key, value);
    }
  };

  const store = new Proxy(backing, {
    get(target, prop) {
      if (typeof prop === "string") return target[prop];
      return undefined;
    },
    set(target, prop, value) {
      if (typeof prop !== "string") return false;
      target[prop] = value;
      notify(prop, value);
      return true;
    },
  }) as { [K in keyof Def]: InferSettingValue<Def[K]> };

  return {
    def,
    store,
    plain: backing as { [K in keyof Def]: InferSettingValue<Def[K]> },
    use() {
      return store;
    },
    load(values: Record<string, unknown> | null | undefined) {
      if (!values || typeof values !== "object" || Array.isArray(values)) return;
      for (const [key, value] of Object.entries(values)) {
        if (Object.hasOwn(def, key)) {
          backing[key] = value;
        }
      }
    },
    set(key, value) {
      backing[key] = value;
      notify(key, value);
    },
    reset() {
      initDefaults();
      for (const key of Object.keys(def)) {
        notify(key, backing[key]);
      }
    },
    onChange(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

function optionTypeName(type: OptionTypeValue): SettingOptionType {
  switch (type) {
    case OptionType.BOOLEAN:
      return "Boolean";
    case OptionType.STRING:
      return "String";
    case OptionType.NUMBER:
      return "Number";
    case OptionType.BIGINT:
      return "Integer";
    case OptionType.SELECT:
      return "Select";
    case OptionType.SLIDER:
      return "Slider";
    case OptionType.COMPONENT:
      return "Component";
    case OptionType.CUSTOM:
      return "Custom";
    case OptionType.COLOR:
      return "Color";
    case OptionType.KEYBIND:
      return "Keybind";
    case OptionType.SECRET:
      return "Secret";
    case OptionType.BUTTON:
      return "Button";
  }
}

function serializeSettingDefault(value: unknown): string {
  if (typeof value === "bigint") {
    return value.toString();
  }
  const serialized = JSON.stringify(value, (_key, nested) =>
    typeof nested === "bigint" ? nested.toString() : nested,
  );
  return serialized ?? "null";
}

export function toPluginSettingDefs(def: SettingsDefMap): PluginSettingDef[] {
  return Object.entries(def).map(([key, opt]) => ({
    key,
    label: opt.title ?? key,
    description: opt.description ?? "",
    option_type: optionTypeName(opt.type),
    default_json: serializeSettingDefault(defaultForOption(opt)),
    choices: (opt.options ?? []).map((o) => ({ label: String(o.label), value: String(o.value) })),
    min: opt.min !== undefined ? opt.min : null,
    max: opt.max !== undefined ? opt.max : null,
    step: opt.step !== undefined ? opt.step : null,
    restart_needed: Boolean(opt.restartNeeded),
  }));
}
