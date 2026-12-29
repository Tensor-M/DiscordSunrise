use super::*;
use sunrise_data::{DataError, FETCH_TIMEOUT, FetchOptions, PluginHttp};
use sunrise_runtime::{FetchDone, TypedServer};

const TYPED_SERVERS: &str = "_sunrise_typed_servers";
const SERVER_SETTINGS: [(&str, &str); 1] = [("translate", "server")];

const HOST: &str = "network:";
const OLD_TRANSLATE_HOSTS: [&str; 4] = [
    "network:translate.googleapis.com",
    "network:translation.googleapis.com",
    "network:api-free.deepl.com",
    "network:api.deepl.com",
];

pub(super) fn is_host(permission: &str) -> bool {
    permission.starts_with(HOST)
}

pub(super) fn hosts_in(permissions: &[String]) -> impl Iterator<Item = &str> {
    permissions.iter().filter_map(|permission| permission.strip_prefix(HOST))
}

pub(super) fn read_installed_manifest(path: &Path) -> Result<DistManifestEntry, CoreError> {
    let mut manifest: DistManifestEntry = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let permissions = &mut manifest.permissions;
    if manifest.id == "translate"
        && permissions.iter().any(|permission| permission == "EXTERNAL_FETCH")
        && !permissions.iter().any(|permission| is_host(permission))
    {
        permissions.extend(OLD_TRANSLATE_HOSTS.map(str::to_owned));
    }
    Ok(manifest)
}

#[derive(Default)]
pub(super) struct TypedServers(Mutex<BTreeMap<String, TypedServer>>);

impl TypedServers {
    pub(super) fn load(storage: &SunriseStorageBundle) -> Self {
        let saved: BTreeMap<String, String> = storage
            .configs
            .get(TYPED_SERVERS)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        let servers = Self::default();
        for (plugin_id, url) in saved {
            servers.of(&plugin_id).set(&url);
        }
        servers
    }

    fn of(&self, plugin_id: &str) -> TypedServer {
        self.0.lock().entry(plugin_id.to_owned()).or_default().clone()
    }

    pub(super) fn note(&self, storage: &SunriseStorageBundle, plugin_id: &str, key: &str, json: &str) {
        if !SERVER_SETTINGS.contains(&(plugin_id, key)) {
            return;
        }
        let url: String = serde_json::from_str(json).unwrap_or_default();
        self.of(plugin_id).set(&url);
        let hosts: BTreeMap<String, String> = self
            .0
            .lock()
            .iter()
            .filter_map(|(id, server)| Some((id.clone(), format!("https://{}", server.host()?))))
            .collect();
        let saved = serde_json::to_string(&hosts)
            .map_err(DataError::from)
            .and_then(|json| storage.configs.set(TYPED_SERVERS, &json));
        if let Err(err) = saved {
            tracing::warn!(plugin_id, error = %err, "a plugin's server was not saved");
        }
    }
}

impl SunriseCoreSession {
    pub(super) fn allow_servers(
        &self,
        broker: PermissionBroker,
        permissions: &[String],
    ) -> Result<PermissionBroker, RuntimeError> {
        let server = self.typed_servers.of(broker.plugin_id());
        Ok(broker.with_allowed_hosts(hosts_in(permissions))?.with_typed_server(server))
    }

    pub(super) fn new_hosts(&self, entry: &MarketplaceEntry) -> Vec<String> {
        if !entry.permissions.iter().any(|permission| is_host(permission)) {
            return Vec::new();
        }
        let known = self.known_permissions(&entry.id);
        hosts_in(&entry.permissions)
            .filter(|host| !hosts_in(&known).any(|known| known == *host))
            .map(str::to_owned)
            .collect()
    }
}

pub(super) struct WebRequests {
    http: Option<Arc<PluginHttp>>,
    runtime: tokio::runtime::Handle,
    telemetry_blocker: Arc<sunrise_data::TelemetryBlocker>,
}

impl WebRequests {
    pub(super) fn new(
        is_on: bool,
        runtime: tokio::runtime::Handle,
        telemetry_blocker: Arc<sunrise_data::TelemetryBlocker>,
    ) -> Self {
        let http = is_on.then(|| PluginHttp::new(FETCH_TIMEOUT)).and_then(|http| {
            http.inspect_err(|err| tracing::warn!(error = %err, "plugins have no network"))
                .ok()
        });
        Self {
            http: http.map(Arc::new),
            runtime,
            telemetry_blocker,
        }
    }

    fn is_blocked(&self, url: &str) -> bool {
        let server = TypedServer::default();
        server.set(url);
        server
            .host()
            .is_some_and(|host| self.telemetry_blocker.check_connect_host(&host).is_some())
    }
}

impl ExternalFetchHandler for WebRequests {
    fn fetch(
        &self,
        _plugin_id: &str,
        url: &str,
        options_json: Option<&str>,
        allow_private_ips: bool,
        done: FetchDone,
    ) {
        let Some(http) = self.http.clone() else {
            return done(Err("there is no network here".to_owned()));
        };
        if self.is_blocked(url) {
            return done(Err("Sunrise blocks this server".to_owned()));
        }
        let options: FetchOptions = match options_json.map(serde_json::from_str).transpose() {
            Ok(options) => options.unwrap_or_default(),
            Err(err) => return done(Err(format!("invalid options: {err}"))),
        };
        let url = url.to_owned();
        self.runtime.spawn(async move {
            let reply = http.send(&url, &options, allow_private_ips).await.map_err(plain);
            done(reply.and_then(|reply| serde_json::to_string(&reply).map_err(|err| err.to_string())));
        });
    }
}

fn plain(err: DataError) -> String {
    match err {
        DataError::InvalidArgument(message)
        | DataError::DisallowedHost(message)
        | DataError::Network(message)
        | DataError::Tls(message) => message,
        other => other.to_string(),
    }
}
