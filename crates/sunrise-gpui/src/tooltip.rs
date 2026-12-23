//! Discord's own tooltips on what Sunrise draws. They belong to Discord's clickables, so an
//! element gets an empty one that covers it.

use std::ffi::c_void;
use std::sync::OnceLock;

use sunrise_abi::{
    LengthValue, LocatorTable, OFF_CLICKABLE_DIV, OFF_CLICKABLE_TAB_STOP, PositionValue,
    RVA_CLICKABLE_NEW, RVA_CLICKABLE_TOOLTIP, RVA_TOOLTIP_INTO_ANY, TaffyPatch, VisualStylePatch,
};

use crate::seams::global_seam_coordinator;
use crate::settings_shell::{PhoenixSharedString24, make_counted_shared_string_24};
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, patch_div_style_with,
    push_child_into_phoenix_div,
};

const MAX_SIZE: usize = 0x800;
/// Not one of our click areas, so it must not be named like them.
const NAME: &str = "snr-tooltip";

type FnNew = unsafe extern "C" fn(
    out: *mut Buffer,
    name: *const u8,
    name_len: usize,
    label: *mut PhoenixSharedString24,
) -> *mut c_void;
type FnAddText = unsafe extern "C" fn(
    out: *mut Buffer,
    clickable: *mut Buffer,
    text: *mut PhoenixSharedString24,
) -> *mut c_void;
type FnIntoAny =
    unsafe extern "C" fn(out: *mut PhoenixAnyElement, tooltip: *mut Buffer) -> *mut c_void;

#[repr(C, align(16))]
struct Buffer([u8; MAX_SIZE]);

#[derive(Clone, Copy)]
struct Bindings {
    new: FnNew,
    add_text: FnAddText,
    into_any: FnIntoAny,
    div_off: usize,
    tab_stop_off: usize,
}

static BINDINGS: OnceLock<Bindings> = OnceLock::new();

pub fn install_tooltips_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) {
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .map(|rva| wrap(module_base + rva as usize))
    };
    let bindings = || {
        let div_off = locators.offset(OFF_CLICKABLE_DIV)?;
        let tab_stop_off = locators.offset(OFF_CLICKABLE_TAB_STOP)?;
        Some(unsafe {
            Bindings {
                new: std::mem::transmute::<usize, FnNew>(function(RVA_CLICKABLE_NEW)?),
                add_text: std::mem::transmute::<usize, FnAddText>(function(RVA_CLICKABLE_TOOLTIP)?),
                into_any: std::mem::transmute::<usize, FnIntoAny>(function(RVA_TOOLTIP_INTO_ANY)?),
                div_off: Some(div_off).filter(|off| off + PHOENIX_DIV_SIZE <= MAX_SIZE)?,
                tab_stop_off: Some(tab_stop_off).filter(|off| *off < MAX_SIZE)?,
            }
        })
    };
    if let Some(bindings) = bindings() {
        let _ = BINDINGS.set(bindings);
    }
}

/// Whether an element only shows the tooltip of the one it covers.
pub(crate) fn is_tooltip(element_id: &str) -> bool {
    element_id == NAME
}

/// `div` needs a name. The tooltip goes in as a child that takes no room.
pub(crate) fn add_tooltip(host: &dyn PhoenixHostOps, div: &mut [u8; PHOENIX_DIV_SIZE], text: &str) {
    let Some(bindings) = BINDINGS.get() else {
        return;
    };
    if let Some(tooltip) = build(host, bindings, text) {
        if push_child_into_phoenix_div(host, div, tooltip).is_err() {
            host.release_any_element(tooltip);
        }
    }
}

fn build(host: &dyn PhoenixHostOps, bindings: &Bindings, text: &str) -> Option<PhoenixAnyElement> {
    let seams = global_seam_coordinator()?;
    let (patcher, tokens) = (seams.style_patcher.try_read()?, seams.theme_tokens.try_read()?);
    let mut clickable = Buffer([0; MAX_SIZE]);
    let mut tooltip = Buffer([0; MAX_SIZE]);
    let mut element = PhoenixAnyElement::empty();
    unsafe {
        let mut label = make_counted_shared_string_24(text);
        (bindings.new)(&mut clickable, NAME.as_ptr(), NAME.len(), &mut label);
        // The Tab key is for buttons that do something.
        clickable.0[bindings.tab_stop_off] = 0;
        let div = clickable.0.as_mut_ptr().add(bindings.div_off);
        patch_div_style_with(
            host,
            &mut *div.cast::<[u8; PHOENIX_DIV_SIZE]>(),
            &patcher,
            &tokens,
            &TaffyPatch {
                position: Some(PositionValue::Absolute),
                inset: Some([Some(LengthValue::Px(0.0)); 4]),
                ..Default::default()
            },
            &VisualStylePatch::default(),
            None,
        );
        let mut text = make_counted_shared_string_24(text);
        (bindings.add_text)(&mut tooltip, &mut clickable, &mut text);
        (bindings.into_any)(&mut element, &mut tooltip);
    }
    element.is_valid().then_some(element)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seams::{SeamCoordinator, register_global_seam_coordinator};
    use crate::settings_nav::read_phoenix_shared_string_24;
    use crate::splicer::SimulatedPhoenixHostOps;
    use parking_lot::Mutex;

    const TAB_STOP_OFF: usize = 0x300;
    static MADE: Mutex<Vec<String>> = Mutex::new(Vec::new());

    unsafe fn text_of(text: *mut PhoenixSharedString24) -> String {
        let text = unsafe { read_phoenix_shared_string_24((*text).0.as_ptr()) };
        text.unwrap_or_default().to_owned()
    }

    unsafe extern "C" fn new(
        out: *mut Buffer,
        name: *const u8,
        name_len: usize,
        label: *mut PhoenixSharedString24,
    ) -> *mut c_void {
        let name = unsafe { std::slice::from_raw_parts(name, name_len) };
        let name = std::str::from_utf8(name).unwrap();
        MADE.lock().push(format!("{name}: {}", unsafe { text_of(label) }));
        unsafe { (*out).0[TAB_STOP_OFF] = 1 };
        out.cast()
    }

    unsafe extern "C" fn add_text(
        out: *mut Buffer,
        clickable: *mut Buffer,
        text: *mut PhoenixSharedString24,
    ) -> *mut c_void {
        assert_eq!(unsafe { (*clickable).0[TAB_STOP_OFF] }, 0, "the Tab key stops there");
        MADE.lock().push(unsafe { text_of(text) });
        out.cast()
    }

    unsafe extern "C" fn into_any(
        out: *mut PhoenixAnyElement,
        _tooltip: *mut Buffer,
    ) -> *mut c_void {
        out.cast()
    }

    #[test]
    fn a_tooltip_gets_its_text_and_a_label() {
        let bindings = Bindings {
            new,
            add_text,
            into_any,
            div_off: 0x100,
            tab_stop_off: TAB_STOP_OFF,
        };
        let seams = SeamCoordinator::from_locators(&LocatorTable::default());
        register_global_seam_coordinator(std::sync::Arc::new(seams));
        let host = SimulatedPhoenixHostOps::new(64);
        // The element is not a real one, so nothing is added.
        assert!(build(&host, &bindings, "Stop sharing my activity").is_none());
        assert_eq!(
            *MADE.lock(),
            ["snr-tooltip: Stop sharing my activity", "Stop sharing my activity"]
        );
    }
}
