import { OptionType, definePlugin, definePluginSettings } from "@sunrise/sdk";

export const settings = definePluginSettings({
  blockScience: {
    type: OptionType.BOOLEAN,
    title: "Block science telemetry",
    description: "Drop POST requests to /science and /track endpoints.",
    default: true,
  },
  blockMetrics: {
    type: OptionType.BOOLEAN,
    title: "Block metrics reporting",
    description: "Drop client metrics and performance beacons.",
    default: true,
  },
  blockErrorReporting: {
    type: OptionType.BOOLEAN,
    title: "Block crash analytics endpoints",
    description: "Drop Sentry and automated telemetry error posts.",
    default: true,
  },
});

const SCIENCE_RE = /\/(api\/v\d+\/)?(science|track)(\/|\?|$)/i;
const METRICS_RE = /\/(api\/v\d+\/)?(metrics|client-metrics|reporting)(\/|\?|$)/i;
const SENTRY_RE = /(sentry\.io|\/error-reporting|\/ingest\/)/i;

let blockedTotal = 0;

export function shouldBlockTelemetryPath(path: string): boolean {
  if (settings.store.blockScience && SCIENCE_RE.test(path)) return true;
  if (settings.store.blockMetrics && METRICS_RE.test(path)) return true;
  if (settings.store.blockErrorReporting && SENTRY_RE.test(path)) return true;
  return false;
}

export function getBlockedTelemetryCount(): number {
  return blockedTotal;
}

export default definePlugin({
  id: "no-track",
  name: "NoTrack",
  version: "1.0.0",
  description: "Blocks Discord analytics, metrics, and telemetry beacons before they leave the client.",
  authors: ["Sunrise"],
  permissions: ["REST_INTERCEPT", "STORAGE_KV", "COMMANDS"],
  settings,

  start(ctx) {
    blockedTotal = ctx.storage.get<number>("stats:blocked") ?? 0;

    const offRest = ctx.rest.onRequest((req) => {
      if (shouldBlockTelemetryPath(req.path)) {
        blockedTotal += 1;
        ctx.storage.set("stats:blocked", blockedTotal);
        return false;
      }
      return null;
    });

    const offCmd = ctx.commands.register(
      {
        name: "notrack",
        description: "Show how many telemetry requests NoTrack has blocked.",
        options: [],
      },
      () => ({
        ok: true,
        reply_text: `NoTrack blocked ${blockedTotal} telemetry request(s).`,
        send_content: null,
      }),
    );

    return () => {
      offRest();
      offCmd();
    };
  },
});
