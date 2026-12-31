use std::sync::Arc;
use std::time::Duration;
use sunrise_abi::{
    CommandDef, CommandResult, ContextMenuItemSpec, GatewayEvent, GatewayEventRef, GatewayInterceptOutcome, HostBridge,
    MenuTarget, OwnedUiEvent,
    PluginManifest, RestRequest, RestResponse, Snowflake, UiEvent,
};

use crate::commands::CommandRegistry;
use crate::error::RuntimeError;
use crate::events;
use crate::ipc_rpc::IpcRpcClient;
use crate::js_host::{ExternalFetchHandler, JsHost, JsHostConfig, PluginRuntimeStatus};
use crate::permissions::PermissionBroker;
use crate::slot_evaluator::SlotEvaluator;
use crate::template_eval::FastMetaStore;
use crate::wasm_host::{WasmHost, WasmHostConfig};

#[derive(Debug, Clone, Default)]
pub struct RuntimeConfig {
    pub js: JsHostConfig,
    pub wasm: WasmHostConfig,
}

pub struct SunriseRuntime {
    bridge: Arc<dyn HostBridge>,
    meta: Arc<FastMetaStore>,
    slots: Arc<SlotEvaluator>,
    commands: Arc<CommandRegistry>,
    rpc: Arc<IpcRpcClient>,
    js_host: JsHost,
    wasm_host: WasmHost,
}

impl SunriseRuntime {
    pub fn new(
        config: RuntimeConfig,
        bridge: Arc<dyn HostBridge>,
        rpc: Arc<IpcRpcClient>,
        external_fetch: Option<Arc<dyn ExternalFetchHandler>>,
    ) -> Result<Self, RuntimeError> {
        let meta = Arc::new(FastMetaStore::new());
        let slots = Arc::new(SlotEvaluator::new(meta.clone()));
        let commands = Arc::new(CommandRegistry::new());
        let js_host = JsHost::new(
            config.js,
            bridge.clone(),
            slots.clone(),
            commands.clone(),
            rpc.clone(),
            external_fetch.clone(),
        )?;
        let wasm_host = WasmHost::new(
            config.wasm,
            bridge.clone(),
            slots.clone(),
            commands.clone(),
            rpc.clone(),
            external_fetch,
        );
        Ok(Self {
            bridge,
            meta,
            slots,
            commands,
            rpc,
            js_host,
            wasm_host,
        })
    }

    pub fn bridge(&self) -> &Arc<dyn HostBridge> {
        &self.bridge
    }

    pub fn meta(&self) -> &Arc<FastMetaStore> {
        &self.meta
    }

    pub fn slots(&self) -> &Arc<SlotEvaluator> {
        &self.slots
    }

    pub fn commands(&self) -> &Arc<CommandRegistry> {
        &self.commands
    }

    pub fn rpc(&self) -> &Arc<IpcRpcClient> {
        &self.rpc
    }

    pub fn js_host(&self) -> &JsHost {
        &self.js_host
    }

    pub fn wasm_host(&self) -> &WasmHost {
        &self.wasm_host
    }

    pub fn load_js_plugin(
        &self,
        manifest: PluginManifest,
        source: &str,
        filename: &str,
    ) -> Result<(), RuntimeError> {
        let broker = PermissionBroker::from_manifest(&manifest);
        self.js_host.load_plugin(manifest, broker, source, filename)
    }

    pub fn load_js_plugin_with_broker(
        &self,
        manifest: PluginManifest,
        broker: PermissionBroker,
        source: &str,
        filename: &str,
    ) -> Result<(), RuntimeError> {
        self.js_host.load_plugin(manifest, broker, source, filename)
    }

    pub fn reload_js_plugin(
        &self,
        plugin_id: &str,
        source: &str,
        filename: &str,
    ) -> Result<Duration, RuntimeError> {
        self.js_host.reload_plugin(plugin_id, source, filename)
    }

    pub fn unload_plugin(&self, plugin_id: &str) -> Result<(), RuntimeError> {
        if self.js_host.unload_plugin(plugin_id).is_ok() {
            return Ok(());
        }
        self.wasm_host.unload_plugin(plugin_id)
    }

    pub fn dispatch_gateway_event(
        &self,
        event: &GatewayEvent,
    ) -> Result<GatewayInterceptOutcome, RuntimeError> {
        self.dispatch_gateway_event_ref(event.as_ref())
    }

    pub fn dispatch_gateway_event_ref(
        &self,
        event: GatewayEventRef<'_>,
    ) -> Result<GatewayInterceptOutcome, RuntimeError> {
        let mut listeners = self.js_host.gateway_listeners(event.name);
        listeners.extend(self.wasm_host.gateway_listeners(event.name));
        Ok(events::run_gateway(self.bridge.as_ref(), listeners, event))
    }

    pub fn dispatch_rest_request(
        &self,
        req: &RestRequest,
    ) -> Result<Option<RestRequest>, RuntimeError> {
        let mut listeners = self.js_host.request_listeners();
        listeners.extend(self.wasm_host.request_listeners());
        Ok(events::run_request(self.bridge.as_ref(), listeners, req))
    }

    pub fn dispatch_rest_response(
        &self,
        req: &RestRequest,
        resp: &RestResponse,
    ) -> Result<RestResponse, RuntimeError> {
        self.dispatch_rest_response_of("", req, resp)
    }

    pub fn dispatch_rest_response_of(
        &self,
        sender: &str,
        req: &RestRequest,
        resp: &RestResponse,
    ) -> Result<RestResponse, RuntimeError> {
        let mut listeners = self.js_host.response_listeners(sender);
        listeners.extend(self.wasm_host.response_listeners(sender));
        Ok(events::run_response(self.bridge.as_ref(), listeners, req, resp))
    }

    pub fn dispatch_ui_event(
        &self,
        plugin_id: &str,
        handler_id: u32,
        event: UiEvent,
    ) -> Result<(), RuntimeError> {
        if self.slots.dispatch_ui_event(plugin_id, handler_id, event.clone())? {
            while let Some(evt) = self.slots.try_recv_ui_event() {
                if self.js_host.loaded_plugin_ids().contains(&evt.plugin_id) {
                    self.js_host
                        .dispatch_ui_event(&evt.plugin_id, evt.handler_id, &evt.event)?;
                } else if self.wasm_host.loaded_plugin_ids().contains(&evt.plugin_id) {
                    self.wasm_host
                        .dispatch_ui_event(&evt.plugin_id, evt.handler_id, &evt.event)?;
                }
            }
        } else if self.js_host.loaded_plugin_ids().contains(&plugin_id.to_owned()) {
            self.js_host
                .dispatch_ui_event(plugin_id, handler_id, &event)?;
        } else if self.wasm_host.loaded_plugin_ids().contains(&plugin_id.to_owned()) {
            self.wasm_host
                .dispatch_ui_event(plugin_id, handler_id, &event)?;
        }
        Ok(())
    }

    pub fn fit_menu_item(
        &self,
        item: ContextMenuItemSpec,
        target: MenuTarget,
    ) -> Result<Option<ContextMenuItemSpec>, RuntimeError> {
        if self.wasm_host.is_loaded(&item.plugin_id) {
            return self.wasm_host.fit_menu_item(item, target);
        }
        self.js_host.fit_menu_item(item, target)
    }

    pub fn fit_menu_items(
        &self,
        plugin_id: &str,
        items: Vec<ContextMenuItemSpec>,
        target: MenuTarget,
        target_json: &str,
        deadline: std::time::Instant,
    ) -> Result<Vec<Result<Option<ContextMenuItemSpec>, RuntimeError>>, RuntimeError> {
        if self.wasm_host.is_loaded(plugin_id) {
            return self.wasm_host.fit_menu_items(plugin_id, items, target, deadline);
        }
        self.js_host.fit_menu_items(plugin_id, items, target_json)
    }

    pub fn dispatch_owned_ui_event(&self, evt: &OwnedUiEvent) -> Result<(), RuntimeError> {
        self.dispatch_ui_event(&evt.plugin_id, evt.handler_id, evt.event.clone())
    }

    pub fn notify_setting_change(
        &self,
        plugin_id: &str,
        key: &str,
        value_json: &str,
    ) -> Result<(), RuntimeError> {
        if self.js_host.loaded_plugin_ids().contains(&plugin_id.to_owned()) {
            return self.js_host.notify_setting_change(plugin_id, key, value_json);
        }
        if self.wasm_host.loaded_plugin_ids().contains(&plugin_id.to_owned()) {
            return self.wasm_host.on_setting_change(plugin_id, key, value_json);
        }
        Err(RuntimeError::PluginNotFound(plugin_id.to_owned()))
    }

    pub fn execute_command(
        &self,
        input: &str,
        channel_id: Option<Snowflake>,
        guild_id: Option<Snowflake>,
    ) -> Result<Option<CommandResult>, RuntimeError> {
        self.commands.parse_and_dispatch(input, channel_id, guild_id)
    }

    pub fn find_command(&self, input: &str) -> Option<CommandDef> {
        self.commands.find(input)
    }

    pub fn is_command_complete(&self, input: &str) -> bool {
        self.commands.is_complete(input)
    }

    pub fn list_commands(&self) -> Vec<CommandDef> {
        self.commands.list()
    }

    pub fn js_statuses(&self) -> Vec<PluginRuntimeStatus> {
        self.js_host.plugin_statuses()
    }
}
