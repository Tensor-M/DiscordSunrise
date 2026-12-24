import { createSunriseClient, getRawHost, hasRawHost, type SunriseClient } from "./host.ts";
import { toPluginSettingDefs, type PluginSettings, type SettingsDefMap } from "./settings.ts";
import type {
  CommandInvocation,
  CommandResult,
  GatewayEvent,
  GatewayInterceptOutcome,
  RestRequest,
  RestResponse,
  UiEvent,
} from "./types.ts";

export interface PluginDefinition<S extends SettingsDefMap = SettingsDefMap> {
  id?: string;
  name: string;
  version?: string;
  description: string;
  authors?: string[];
  permissions?: string[];
  subscribedEvents?: string[];
  settings?: PluginSettings<S>;
  managedStyle?: string;
  start?(ctx: SunriseClient): void | (() => void);
  stop?(): void;
  onGatewayEvent?(event: GatewayEvent, ctx: SunriseClient): GatewayInterceptOutcome | void;
  onRestRequest?(req: RestRequest, ctx: SunriseClient): RestRequest | false | null | void;
  onRestResponse?(req: RestRequest, resp: RestResponse, ctx: SunriseClient): RestResponse | null | void;
  onUiEvent?(handlerId: number, event: UiEvent, ctx: SunriseClient): void;
  onCommand?(invocation: CommandInvocation, ctx: SunriseClient): CommandResult | void;
  onSettingChange?(key: string, value: unknown, ctx: SunriseClient): void;
}

export interface SunrisePlugin<S extends SettingsDefMap = SettingsDefMap> {
  id: string;
  name: string;
  version: string;
  description: string;
  authors: string[];
  permissions: string[];
  subscribedEvents: string[];
  settings?: PluginSettings<S>;
  managedStyle?: string;
  start(ctx?: SunriseClient): void;
  stop(): void;
  onGatewayEvent?: (event: GatewayEvent, ctx?: SunriseClient) => GatewayInterceptOutcome | void;
  onRestRequest?: (req: RestRequest, ctx?: SunriseClient) => RestRequest | false | null | void;
  onRestResponse?: (req: RestRequest, resp: RestResponse, ctx?: SunriseClient) => RestResponse | null | void;
  onUiEvent?: (handlerId: number, event: UiEvent, ctx?: SunriseClient) => void;
  onCommand?: (invocation: CommandInvocation, ctx?: SunriseClient) => CommandResult | void;
  onSettingChange?: (key: string, value: unknown, ctx?: SunriseClient) => void;
}

export function slugifyPluginId(name: string): string {
  return name
    .replace(/([a-z0-9])([A-Z])/g, "$1-$2")
    .replace(/[^a-zA-Z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .toLowerCase();
}

export function definePlugin<S extends SettingsDefMap = SettingsDefMap>(
  def: PluginDefinition<S>,
): SunrisePlugin<S> {
  const id = def.id ?? slugifyPluginId(def.name);
  let cleanup: (() => void) | null = null;
  let managedStyleOff: (() => void) | null = null;
  let activeCtx: SunriseClient | null = null;
  let started = false;

  const ensureCtx = (ctx?: SunriseClient): SunriseClient => {
    if (ctx) {
      activeCtx = ctx;
      return ctx;
    }
    if (activeCtx) return activeCtx;
    activeCtx = createSunriseClient(id, id);
    return activeCtx;
  };

  const logTeardownError = (client: SunriseClient | null, step: string, error: unknown) => {
    try {
      if (client) {
        client.log("error", `${id}: ${step} failed: ${error}`);
      } else if (hasRawHost()) {
        getRawHost().log("error", `${id}: ${step} failed: ${error}`);
      }
    } catch {
      // Ignore logging errors during teardown so remaining steps still execute.
    }
  };

  const plugin: SunrisePlugin<S> = {
    id,
    name: def.name,
    version: def.version ?? "1.0.0",
    description: def.description,
    authors: def.authors ?? [],
    permissions: def.permissions ?? [],
    subscribedEvents: def.subscribedEvents ?? [],
    settings: def.settings,
    managedStyle: def.managedStyle,
    start(ctx?: SunriseClient) {
      if (started) {
        plugin.stop();
      }
      const client = ctx ?? createSunriseClient(id, id);
      activeCtx = client;
      try {
        if (def.managedStyle) {
          managedStyleOff = client.styles.add(`${id}.managed`, def.managedStyle, 1);
        }
        if (def.settings) {
          client.registerSettingsSchema?.(toPluginSettingDefs(def.settings.def));
        }
        const res = def.start?.(client);
        if (typeof res === "function") {
          cleanup = res;
        }
        started = true;
      } catch (error) {
        const removeManagedStyle = managedStyleOff;
        cleanup = null;
        managedStyleOff = null;
        started = false;
        try {
          client.dispose?.();
        } catch (disposeError) {
          logTeardownError(client, "rollback dispose", disposeError);
        }
        if (removeManagedStyle) {
          try {
            removeManagedStyle();
          } catch (styleError) {
            logTeardownError(client, "rollback managedStyle", styleError);
          }
        }
        activeCtx = null;
        throw error;
      }
    },
    stop() {
      const client = activeCtx;
      const runCleanup = cleanup;
      const removeManagedStyle = managedStyleOff;
      cleanup = null;
      managedStyleOff = null;
      started = false;

      if (runCleanup) {
        try {
          runCleanup();
        } catch (error) {
          logTeardownError(client, "cleanup", error);
        }
      }
      if (client) {
        try {
          client.dispose?.();
        } catch (error) {
          logTeardownError(client, "dispose", error);
        }
      }
      if (removeManagedStyle) {
        try {
          removeManagedStyle();
        } catch (error) {
          logTeardownError(client, "managedStyle", error);
        }
      }
      if (def.stop) {
        try {
          def.stop();
        } catch (error) {
          logTeardownError(client, "stop", error);
        }
      }
      activeCtx = null;
    },
    onGatewayEvent: def.onGatewayEvent
      ? (event, ctx) => def.onGatewayEvent!(event, ensureCtx(ctx))
      : undefined,
    onRestRequest: def.onRestRequest
      ? (req, ctx) => def.onRestRequest!(req, ensureCtx(ctx))
      : undefined,
    onRestResponse: def.onRestResponse
      ? (req, resp, ctx) => def.onRestResponse!(req, resp, ensureCtx(ctx))
      : undefined,
    onUiEvent: def.onUiEvent
      ? (handlerId, event, ctx) => def.onUiEvent!(handlerId, event, ensureCtx(ctx))
      : undefined,
    onCommand: def.onCommand
      ? (invocation, ctx) => def.onCommand!(invocation, ensureCtx(ctx))
      : undefined,
    onSettingChange(key, value, ctx) {
      if (def.settings && key in def.settings.def) {
        def.settings.set(key, value);
      }
      def.onSettingChange?.(key, value, ensureCtx(ctx));
    },
  };

  return plugin;
}
