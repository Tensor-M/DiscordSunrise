import {
  createSunriseClient,
  getRawHost,
  hasRawHost,
  type RawSunriseHost,
  type SunriseClient,
} from "@sunrise/sdk";

let cachedHost: RawSunriseHost | null = null;
let defaultClient: SunriseClient | null = null;
let pluginClients = new Map<string, SunriseClient>();

function clearCache(): void {
  cachedHost = null;
  defaultClient = null;
  pluginClients.clear();
}

function syncHost(host: RawSunriseHost): void {
  if (host !== cachedHost) {
    cachedHost = host;
    defaultClient = null;
    pluginClients = new Map();
  }
}

export function getCompatClient(pluginId?: string): SunriseClient {
  let host: RawSunriseHost;
  try {
    host = getRawHost();
  } catch (err) {
    clearCache();
    throw err;
  }
  syncHost(host);
  if (pluginId === undefined) {
    if (!defaultClient) {
      defaultClient = createSunriseClient();
    }
    return defaultClient;
  }
  let client = pluginClients.get(pluginId);
  if (!client) {
    client = createSunriseClient(pluginId);
    pluginClients.set(pluginId, client);
  }
  return client;
}

export function getSafeCompatClient(pluginId?: string): SunriseClient | null {
  if (!hasRawHost()) {
    clearCache();
    return null;
  }
  return getCompatClient(pluginId);
}
