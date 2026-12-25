use egui::{Color32, Context, Pos2, Rect, RichText, Stroke};
use std::ffi::c_void;
use windows::Win32::Foundation::{BOOL, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

use crate::dcomp::ClipRectF;
use crate::error::GpuiError;
use crate::ffi_guard::{MAX_CLIPBOARD_UTF16_UNITS, decode_bounded_utf16_lossy};
use crate::scope_tree::{ScopeTree, ShadowLayoutNode};

const CF_UNICODETEXT_ID: u32 = 13;

#[link(name = "user32")]
unsafe extern "system" {
    fn OpenClipboard(hwnd_new_owner: HWND) -> BOOL;
    fn EmptyClipboard() -> BOOL;
    fn GetClipboardData(format: u32) -> HANDLE;
    fn SetClipboardData(format: u32, hmem: HANDLE) -> HANDLE;
    fn CloseClipboard() -> BOOL;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxModelRects {
    pub margin_rect: ClipRectF,
    pub border_rect: ClipRectF,
    pub padding_rect: ClipRectF,
    pub content_rect: ClipRectF,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PickedElementInfo {
    pub node_id: u64,
    pub element_id: Option<String>,
    pub snowflake: Option<u64>,
    pub role: Option<String>,
    pub label: Option<String>,
    pub view_tag: Option<String>,
    pub leyline_tag: Option<String>,
    pub selector: String,
    pub box_model: BoxModelRects,
    pub display_label: &'static str,
    pub logical_units: bool,
}

#[derive(Debug, Default)]
pub struct ElementPicker {
    pub active: bool,
    pub hovered: Option<PickedElementInfo>,
    pub last_copied_selector: Option<String>,
    pub history: Vec<String>,
}

impl ElementPicker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn toggle(&mut self) {
        self.active = !self.active;
        if !self.active {
            self.hovered = None;
        }
    }

    pub fn set_active(&mut self, active: bool) {
        self.active = active;
        if !active {
            self.hovered = None;
        }
    }

    pub fn update_hover(&mut self, tree: &ScopeTree, x: f32, y: f32) -> Option<&PickedElementInfo> {
        self.update_hover_scaled(tree, x, y, 1.0)
    }

    pub fn update_hover_scaled(
        &mut self,
        tree: &ScopeTree,
        logical_x: f32,
        logical_y: f32,
        pixels_per_point: f32,
    ) -> Option<&PickedElementInfo> {
        if !self.active {
            self.hovered = None;
            return None;
        }
        let scale = pixels_per_point.max(0.5);
        if let Some(live_entry) = crate::prepaint::hit_test_picker_live_element(logical_x, logical_y)
        {
            let snowflake = crate::scope_tree::extract_trailing_snowflake(&live_entry.element_id);
            let selector = if let Some(sf) = snowflake {
                let suffix = sf.to_string();
                if let Some(prefix) = live_entry.element_id.strip_suffix(&suffix) {
                    format!("[id^=\"{prefix}\"]")
                } else {
                    format!("#{}", live_entry.element_id)
                }
            } else {
                format!("#{}", live_entry.element_id)
            };
            let r = live_entry.rect;
            self.hovered = Some(PickedElementInfo {
                node_id: 0,
                element_id: Some(live_entry.element_id),
                snowflake,
                role: None,
                label: None,
                view_tag: None,
                leyline_tag: None,
                selector,
                box_model: BoxModelRects {
                    margin_rect: r,
                    border_rect: r,
                    padding_rect: r,
                    content_rect: r,
                },
                display_label: "flex",
                logical_units: true,
            });
            return self.hovered.as_ref();
        }
        let phys_x = logical_x * scale;
        let phys_y = logical_y * scale;
        let node = tree
            .hit_test_deepest(phys_x, phys_y)
            .or_else(|| tree.hit_test_deepest(logical_x, logical_y))?;
        let info = inspect_shadow_node(node, tree);
        self.hovered = Some(info);
        self.hovered.as_ref()
    }

    pub fn pick_current(&mut self, copy_to_os_clipboard: bool) -> Result<Option<String>, GpuiError> {
        let Some(info) = self.hovered.take() else {
            self.active = false;
            return Ok(None);
        };
        let selector = info.selector;
        if copy_to_os_clipboard {
            let _ = copy_text_to_windows_clipboard(&selector);
        }
        self.last_copied_selector = Some(selector.clone());
        if !self.history.contains(&selector) {
            self.history.push(selector.clone());
            if self.history.len() > 24 {
                self.history.remove(0);
            }
        }
        self.active = false;
        Ok(Some(selector))
    }

    pub fn paint_overlay(&self, ctx: &Context) {
        self.paint_overlay_scaled(ctx, 1.0);
    }

    pub fn paint_overlay_scaled(&self, ctx: &Context, pixels_per_point: f32) {
        if !self.active {
            return;
        }
        let scale = pixels_per_point.max(0.5);
        let screen_w = ctx.screen_rect().width();
        egui::Area::new(egui::Id::new("sunrise_picker_banner"))
            .fixed_pos(Pos2::new((screen_w * 0.5 - 210.0).max(12.0), 10.0))
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(Color32::from_rgba_unmultiplied(24, 25, 28, 240))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(88, 101, 242)))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Sunrise Element Picker active - click to copy selector (Esc to exit)")
                                .small()
                                .strong()
                                .color(Color32::from_rgb(242, 243, 245)),
                        );
                    });
            });

        let Some(info) = &self.hovered else {
            return;
        };
        let rect_div = if info.logical_units { 1.0 } else { scale };
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::new("sunrise_element_picker_layer"),
        ));

        let scale_rect = |r: ClipRectF| {
            ClipRectF::new(
                r.left / rect_div,
                r.top / rect_div,
                r.right / rect_div,
                r.bottom / rect_div,
            )
        };

        let draw_box = |r: ClipRectF, fill: Color32, stroke: Color32| {
            let sr = scale_rect(r);
            if !sr.is_empty() {
                let rect = Rect::from_min_max(Pos2::new(sr.left, sr.top), Pos2::new(sr.right, sr.bottom));
                painter.rect(rect, 0.0_f32, fill, Stroke::new(1.0_f32, stroke));
            }
        };

        draw_box(
            info.box_model.margin_rect,
            Color32::from_rgba_unmultiplied(246, 178, 107, 70),
            Color32::from_rgb(246, 178, 107),
        );
        draw_box(
            info.box_model.border_rect,
            Color32::from_rgba_unmultiplied(255, 229, 153, 80),
            Color32::from_rgb(255, 229, 153),
        );
        draw_box(
            info.box_model.padding_rect,
            Color32::from_rgba_unmultiplied(147, 196, 125, 85),
            Color32::from_rgb(147, 196, 125),
        );
        draw_box(
            info.box_model.content_rect,
            Color32::from_rgba_unmultiplied(111, 168, 220, 105),
            Color32::from_rgb(88, 101, 242),
        );

        let scaled_border = scale_rect(info.box_model.border_rect);
        let anchor_y = (scaled_border.top - 96.0).max(48.0);
        let anchor_x = scaled_border.left.max(8.0);
        egui::Area::new(egui::Id::new("sunrise_picker_tooltip"))
            .fixed_pos(Pos2::new(anchor_x, anchor_y))
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(Color32::from_rgba_unmultiplied(24, 25, 28, 242))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(88, 101, 242)))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(&info.selector)
                                .monospace()
                                .strong()
                                .color(Color32::from_rgb(122, 162, 247)),
                        );
                        if let Some(sf) = info.snowflake {
                            ui.label(RichText::new(format!("snowflake: {sf}")).small());
                        }
                        if let Some(role) = &info.role {
                            ui.label(RichText::new(format!("[role=\"{role}\"]")).small());
                        }
                        let b = info.box_model.border_rect;
                        ui.label(
                            RichText::new(format!(
                                "display: {} | {:.0}x{:.0} px (click to copy selector)",
                                info.display_label,
                                b.width(),
                                b.height()
                            ))
                            .small()
                            .color(Color32::from_rgb(181, 186, 193)),
                        );
                    });
            });
    }
}

pub fn compute_box_model(node: &ShadowLayoutNode) -> BoxModelRects {
    let g = &node.geometry;
    let border_rect = g.bounds;
    let margin_rect = ClipRectF::new(
        border_rect.left - g.margin.left,
        border_rect.top - g.margin.top,
        border_rect.right + g.margin.right,
        border_rect.bottom + g.margin.bottom,
    );
    let padding_rect = ClipRectF::new(
        (border_rect.left + g.border.left).min(border_rect.right),
        (border_rect.top + g.border.top).min(border_rect.bottom),
        (border_rect.right - g.border.right).max(border_rect.left),
        (border_rect.bottom - g.border.bottom).max(border_rect.top),
    );
    let content_rect = ClipRectF::new(
        (padding_rect.left + g.padding.left).min(padding_rect.right),
        (padding_rect.top + g.padding.top).min(padding_rect.bottom),
        (padding_rect.right - g.padding.right).max(padding_rect.left),
        (padding_rect.bottom - g.padding.bottom).max(padding_rect.top),
    );
    BoxModelRects {
        margin_rect,
        border_rect,
        padding_rect,
        content_rect,
    }
}

pub fn build_sunrise_selector(node: &ShadowLayoutNode, tree: &ScopeTree) -> String {
    if let Some(single) = format_node_selector_part(node) {
        return single;
    }
    let mut segments: Vec<String> = Vec::new();
    let mut cursor = node.node_id;
    for _ in 0..8 {
        let Some(cur) = tree.node(cursor) else {
            break;
        };
        if let Some(anchored) = format_node_selector_part(cur) {
            segments.push(anchored);
            break;
        }
        let nth = tree.sibling_index_1based(cursor).unwrap_or(1);
        segments.push(format!("*:nth-child({nth})"));
        let Some(parent_id) = cur.parent else {
            break;
        };
        cursor = parent_id;
    }
    segments.reverse();
    if segments.is_empty() {
        "*".to_owned()
    } else {
        segments.join(" > ")
    }
}

fn format_node_selector_part(node: &ShadowLayoutNode) -> Option<String> {
    if let Some(id) = &node.owner_element_id {
        if let Some(sf) = node.snowflake {
            let suffix = sf.to_string();
            if let Some(prefix) = id.strip_suffix(&suffix) {
                return Some(format!("[id^=\"{prefix}\"]"));
            }
        }
        return Some(format!("#{id}"));
    }
    if let Some(view) = &node.view_tag {
        return Some(format!("view({view})"));
    }
    if let Some(leyline) = &node.leyline_tag {
        return Some(format!("leyline({leyline})"));
    }
    if let Some(a11y) = &node.a11y {
        if let Some(role) = &a11y.role {
            if let Some(label) = &a11y.label {
                return Some(format!("[role=\"{role}\"][label=\"{label}\"]"));
            }
            return Some(format!("[role=\"{role}\"]"));
        }
    }
    None
}

pub fn inspect_shadow_node(node: &ShadowLayoutNode, tree: &ScopeTree) -> PickedElementInfo {
    let display_label = match node.geometry.display_byte {
        0 => "block",
        2 => "flex",
        3 => "grid",
        4 => "none",
        _ => "flex",
    };
    PickedElementInfo {
        node_id: node.node_id,
        element_id: node.owner_element_id.clone(),
        snowflake: node.snowflake,
        role: node.a11y.as_ref().and_then(|a| a.role.clone()),
        label: node.a11y.as_ref().and_then(|a| a.label.clone()),
        view_tag: node.view_tag.clone(),
        leyline_tag: node.leyline_tag.clone(),
        selector: build_sunrise_selector(node, tree),
        box_model: compute_box_model(node),
        display_label,
        logical_units: false,
    }
}

pub fn copy_text_to_windows_clipboard(text: &str) -> Result<(), GpuiError> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        if !OpenClipboard(HWND(std::ptr::null_mut())).as_bool() {
            return Err(GpuiError::Clipboard("OpenClipboard failed".to_owned()));
        }
        let _ = EmptyClipboard();
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, byte_len).map_err(|e| {
            let _ = CloseClipboard();
            GpuiError::Clipboard(e.to_string())
        })?;
        let locked = GlobalLock(hglobal) as *mut u16;
        if locked.is_null() {
            let _ = CloseClipboard();
            return Err(GpuiError::Clipboard("GlobalLock returned null".to_owned()));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), locked, wide.len());
        let _ = GlobalUnlock(hglobal);
        let res = SetClipboardData(CF_UNICODETEXT_ID, HANDLE(hglobal.0 as *mut c_void));
        let _ = CloseClipboard();
        if res.0.is_null() {
            return Err(GpuiError::Clipboard("SetClipboardData failed".to_owned()));
        }
    }
    Ok(())
}

pub fn read_text_from_windows_clipboard() -> Option<String> {
    unsafe {
        if !OpenClipboard(HWND(std::ptr::null_mut())).as_bool() {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT_ID);
        if handle.0.is_null() {
            let _ = CloseClipboard();
            return None;
        }
        let hglobal = HGLOBAL(handle.0);
        let byte_size = GlobalSize(hglobal);
        if byte_size == 0 {
            let _ = CloseClipboard();
            return None;
        }
        let locked = GlobalLock(hglobal) as *const u16;
        if locked.is_null() {
            let _ = CloseClipboard();
            return None;
        }
        let text = decode_bounded_utf16_lossy(locked, byte_size, MAX_CLIPBOARD_UTF16_UNITS);
        let _ = GlobalUnlock(hglobal);
        let _ = CloseClipboard();
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_utf16_decode_stops_at_global_size_without_nul() {
        let buf: [u16; 6] = [
            b'a' as u16,
            b'b' as u16,
            b'c' as u16,
            b'd' as u16,
            b'e' as u16,
            b'f' as u16,
        ];
        // GlobalSize = 6 bytes => stops after 3 UTF-16 units even with no NUL terminator.
        let decoded =
            unsafe { decode_bounded_utf16_lossy(buf.as_ptr(), 6, MAX_CLIPBOARD_UTF16_UNITS) };
        assert_eq!(decoded.as_deref(), Some("abc"));

        // GlobalSize = 7 bytes (odd) => floors to 3 UTF-16 units.
        let decoded_odd =
            unsafe { decode_bounded_utf16_lossy(buf.as_ptr(), 7, MAX_CLIPBOARD_UTF16_UNITS) };
        assert_eq!(decoded_odd.as_deref(), Some("abc"));

        // Stops at MAX_CLIPBOARD_UTF16_UNITS cap when smaller than GlobalSize / 2.
        let decoded_capped = unsafe { decode_bounded_utf16_lossy(buf.as_ptr(), 12, 2) };
        assert_eq!(decoded_capped.as_deref(), Some("ab"));
    }
}
