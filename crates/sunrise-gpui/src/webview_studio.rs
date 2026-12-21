use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use sunrise_abi::is_sandbox_isolated;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_COLOR, COREWEBVIEW2_MOUSE_EVENT_KIND, COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS,
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2CompositionController,
    ICoreWebView2Controller, ICoreWebView2Controller2, ICoreWebView2Environment,
    ICoreWebView2Environment3, ICoreWebView2EnvironmentOptions,
};
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2CompositionControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, WebMessageReceivedEventHandler,
    take_pwstr,
};
use windows::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_TERMINATE, TerminateProcess,
};
use windows::Win32::UI::WindowsAndMessaging::{
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
};
use windows::core::{HSTRING, IUnknown, Interface, PCWSTR};

use crate::dcomp::ClipRectF;
use crate::error::GpuiError;

pub const STUDIO_HTML: &str = r##"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<title>DiscordSunrise Studio</title>
<style>
html, body { margin: 0; padding: 0; height: 100%; background: rgba(30,31,34,0.96); color: #f2f3f5; font-family: system-ui, sans-serif; }
.bar { display: flex; align-items: center; justify-content: space-between; padding: 10px 14px; background: #2b2d31; border-bottom: 1px solid #3f4147; }
textarea { width: 100%; height: calc(100vh - 54px); box-sizing: border-box; background: #1e1f22; color: #dbdee1; border: 0; padding: 14px; font-family: Consolas, monospace; font-size: 13px; outline: none; resize: none; }
button { background: #5865f2; color: #fff; border: 0; border-radius: 4px; padding: 6px 12px; cursor: pointer; margin-left: 8px; }
button.close { background: #da373c; }
</style>
</head>
<body>
<div class="bar">
  <strong>DiscordSunrise Studio — QuickCSS</strong>
  <div>
    <button id="apply">Apply CSS</button>
    <button id="close" class="close">Close (0 MB Idle)</button>
  </div>
</div>
<textarea id="editor" spellcheck="false" placeholder="#channel-sidebar-resize { width: 2px; }"></textarea>
<script>
const ed = document.getElementById('editor');
document.getElementById('apply').onclick = () => {
  window.chrome && window.chrome.webview && window.chrome.webview.postMessage(JSON.stringify({ op_type: 'apply_css', css: ed.value }));
};
document.getElementById('close').onclick = () => {
  window.chrome && window.chrome.webview && window.chrome.webview.postMessage(JSON.stringify({ op_type: 'close' }));
};
if (window.chrome && window.chrome.webview) {
  window.chrome.webview.addEventListener('message', (ev) => {
    try {
      const msg = typeof ev.data === 'string' ? JSON.parse(ev.data) : ev.data;
      if (msg && msg.op_type === 'load_css') ed.value = msg.css || '';
    } catch (_) {}
  });
}
</script>
</body>
</html>"##;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op_type", rename_all = "snake_case")]
pub enum StudioInboundMessage {
    ApplyCss { css: String },
    TogglePlugin { plugin_id: String, enabled: bool },
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op_type", rename_all = "snake_case")]
pub enum StudioOutboundMessage {
    LoadCss { css: String },
    Status { message: String },
}

pub fn resolve_studio_user_data_dir() -> PathBuf {
    if let Ok(explicit) = std::env::var("SUNRISE_WEBVIEW_DATA_DIR") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    if is_sandbox_isolated() {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let p = PathBuf::from(local);
            if let Some(parent) = p.parent() {
                return parent.join("sunrise-webview");
            }
            return p.join("sunrise-webview");
        }
        return PathBuf::from(".sandbox").join("sunrise-webview");
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local)
            .join("DiscordSunrise")
            .join("webview");
    }
    std::env::temp_dir()
        .join("DiscordSunrise")
        .join("webview")
}

struct ActiveStudioSession {
    environment: ICoreWebView2Environment,
    composition_controller: ICoreWebView2CompositionController,
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
    browser_pid: u32,
}

unsafe impl Send for ActiveStudioSession {}

pub struct WebViewStudioHost {
    user_data_dir: PathBuf,
    bounds: ClipRectF,
    active: Option<ActiveStudioSession>,
    inbound_tx: Sender<StudioInboundMessage>,
    inbound_rx: Receiver<StudioInboundMessage>,
    open_count: u64,
    close_count: u64,
}

impl Default for WebViewStudioHost {
    fn default() -> Self {
        Self::new(resolve_studio_user_data_dir())
    }
}

impl WebViewStudioHost {
    pub fn new(user_data_dir: PathBuf) -> Self {
        let (inbound_tx, inbound_rx) = unbounded();
        Self {
            user_data_dir,
            bounds: ClipRectF::new(120.0, 80.0, 1080.0, 680.0),
            active: None,
            inbound_tx,
            inbound_rx,
            open_count: 0,
            close_count: 0,
        }
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub fn user_data_dir(&self) -> &PathBuf {
        &self.user_data_dir
    }

    pub fn bounds(&self) -> ClipRectF {
        self.bounds
    }

    pub fn open_count(&self) -> u64 {
        self.open_count
    }

    pub fn close_count(&self) -> u64 {
        self.close_count
    }

    pub fn browser_pid(&self) -> Option<u32> {
        self.active.as_ref().map(|s| s.browser_pid)
    }

    pub fn drain_messages(&self) -> Vec<StudioInboundMessage> {
        self.inbound_rx.try_iter().collect()
    }

    pub fn open(
        &mut self,
        hwnd: HWND,
        root_visual: IDCompositionVisual,
        bounds: ClipRectF,
        initial_css: &str,
    ) -> Result<(), GpuiError> {
        if self.active.is_some() {
            self.set_bounds(bounds)?;
            return Ok(());
        }
        std::fs::create_dir_all(&self.user_data_dir)
            .map_err(|e| GpuiError::WebView2(format!("mkdir webview profile: {e}")))?;

        self.bounds = bounds;
        let user_data_wide = HSTRING::from(self.user_data_dir.to_string_lossy().as_ref());
        let env_options_impl = CoreWebView2EnvironmentOptions::default();
        unsafe {
            env_options_impl.set_additional_browser_arguments(
                "--disable-background-networking --disable-sync --no-first-run".to_owned(),
            );
        }
        let env_options: ICoreWebView2EnvironmentOptions = env_options_impl.into();

        let (env_tx, env_rx) = std::sync::mpsc::channel();
        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |hr, env| {
                let _ = env_tx.send((hr, env));
                Ok(())
            },
        ));

        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(user_data_wide.as_ptr()),
                &env_options,
                &env_handler,
            )
            .map_err(|e| GpuiError::WebView2(e.to_string()))?;
        }

        let (err_res, env_opt) = webview2_com::wait_with_pump(env_rx)
            .map_err(|e| GpuiError::WebView2(e.to_string()))?;
        err_res.map_err(|e| GpuiError::WebView2(e.to_string()))?;
        let environment = env_opt
            .ok_or_else(|| GpuiError::WebView2("missing webview2 environment".to_owned()))?;

        let env3: ICoreWebView2Environment3 = environment
            .cast()
            .map_err(|e| GpuiError::WebView2(e.to_string()))?;

        let (ctrl_tx, ctrl_rx) = std::sync::mpsc::channel();
        let ctrl_handler =
            CreateCoreWebView2CompositionControllerCompletedHandler::create(Box::new(
                move |hr, comp_ctrl| {
                    let _ = ctrl_tx.send((hr, comp_ctrl));
                    Ok(())
                },
            ));

        unsafe {
            env3.CreateCoreWebView2CompositionController(hwnd, &ctrl_handler)
                .map_err(|e| GpuiError::WebView2(e.to_string()))?;
        }

        let (err_res, comp_opt) = webview2_com::wait_with_pump(ctrl_rx)
            .map_err(|e| GpuiError::WebView2(e.to_string()))?;
        err_res.map_err(|e| GpuiError::WebView2(e.to_string()))?;
        let composition_controller = comp_opt.ok_or_else(|| {
            GpuiError::WebView2("missing composition controller".to_owned())
        })?;

        let controller: ICoreWebView2Controller = composition_controller
            .cast()
            .map_err(|e| GpuiError::WebView2(e.to_string()))?;

        if let Ok(controller2) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = unsafe {
                controller2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                    A: 0,
                    R: 0,
                    G: 0,
                    B: 0,
                })
            };
        }

        let visual_unk: IUnknown = root_visual
            .cast()
            .map_err(|e| GpuiError::WebView2(e.to_string()))?;
        unsafe {
            composition_controller
                .SetRootVisualTarget(&visual_unk)
                .map_err(|e| GpuiError::WebView2(e.to_string()))?;
            controller
                .SetBounds(RECT {
                    left: bounds.left as i32,
                    top: bounds.top as i32,
                    right: bounds.right as i32,
                    bottom: bounds.bottom as i32,
                })
                .map_err(|e| GpuiError::WebView2(e.to_string()))?;
            controller
                .SetIsVisible(true)
                .map_err(|e| GpuiError::WebView2(e.to_string()))?;
        }

        let webview = unsafe {
            controller
                .CoreWebView2()
                .map_err(|e| GpuiError::WebView2(e.to_string()))?
        };
        let mut browser_pid = 0u32;
        let _ = unsafe { webview.BrowserProcessId(&mut browser_pid) };

        let tx_clone = self.inbound_tx.clone();
        let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut raw = windows::core::PWSTR::null();
                if unsafe { args.TryGetWebMessageAsString(&mut raw) }.is_ok() {
                    let text = take_pwstr(raw);
                    if let Ok(parsed) = serde_json::from_str::<StudioInboundMessage>(&text) {
                        let _ = tx_clone.send(parsed);
                    }
                }
            }
            Ok(())
        }));
        let mut token = windows::Win32::System::WinRT::EventRegistrationToken::default();
        let _ = unsafe { webview.add_WebMessageReceived(&msg_handler, &mut token) };

        let html_wide = HSTRING::from(STUDIO_HTML);
        unsafe {
            webview
                .NavigateToString(PCWSTR(html_wide.as_ptr()))
                .map_err(|e| GpuiError::WebView2(e.to_string()))?;
        }

        self.active = Some(ActiveStudioSession {
            environment,
            composition_controller,
            controller,
            webview,
            browser_pid,
        });
        self.open_count += 1;
        let _ = self.post_message(&StudioOutboundMessage::LoadCss {
            css: initial_css.to_owned(),
        });
        Ok(())
    }

    pub fn set_bounds(&mut self, bounds: ClipRectF) -> Result<(), GpuiError> {
        self.bounds = bounds;
        if let Some(session) = &self.active {
            unsafe {
                session
                    .controller
                    .SetBounds(RECT {
                        left: bounds.left as i32,
                        top: bounds.top as i32,
                        right: bounds.right as i32,
                        bottom: bounds.bottom as i32,
                    })
                    .map_err(|e| GpuiError::WebView2(e.to_string()))?;
            }
        }
        Ok(())
    }

    pub fn post_message(&self, msg: &StudioOutboundMessage) -> Result<(), GpuiError> {
        let Some(session) = &self.active else {
            return Ok(());
        };
        let json = serde_json::to_string(msg)
            .map_err(|e| GpuiError::WebView2(e.to_string()))?;
        let wide = HSTRING::from(json.as_str());
        unsafe {
            session
                .webview
                .PostWebMessageAsJson(PCWSTR(wide.as_ptr()))
                .map_err(|e| GpuiError::WebView2(e.to_string()))
        }
    }

    pub fn forward_mouse_message(&self, msg: u32, x: f32, y: f32, wheel_delta: i16) {
        let Some(session) = &self.active else {
            return;
        };
        let event_type: COREWEBVIEW2_MOUSE_EVENT_KIND = match msg {
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
            | WM_MOUSEWHEEL => COREWEBVIEW2_MOUSE_EVENT_KIND(msg as i32),
            _ => return,
        };
        let pt = POINT {
            x: (x - self.bounds.left) as i32,
            y: (y - self.bounds.top) as i32,
        };
        let _ = unsafe {
            session.composition_controller.SendMouseInput(
                event_type,
                COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS(0),
                wheel_delta as u16 as u32,
                pt,
            )
        };
    }

    pub fn close(&mut self) {
        let Some(session) = self.active.take() else {
            return;
        };
        let browser_pid = session.browser_pid;
        unsafe {
            let _ = session.controller.SetIsVisible(false);
            let _ = session.composition_controller.SetRootVisualTarget(None);
            let _ = session.controller.Close();
        }
        drop(session.webview);
        drop(session.controller);
        drop(session.composition_controller);
        drop(session.environment);

        let current_pid = unsafe { GetCurrentProcessId() };
        if browser_pid != 0 && browser_pid != current_pid {
            if let Ok(handle) = unsafe { OpenProcess(PROCESS_TERMINATE, false, browser_pid) } {
                let _ = unsafe { TerminateProcess(handle, 0) };
                let _ = unsafe { CloseHandle(handle) };
            }
        }
        self.close_count += 1;
    }
}

impl Drop for WebViewStudioHost {
    fn drop(&mut self) {
        self.close();
    }
}
