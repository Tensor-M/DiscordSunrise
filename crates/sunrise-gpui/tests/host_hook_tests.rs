use sunrise_abi::{
    LocatorTable, OFF_APP_ENTITIES, OFF_APP_WINDOWS, OFF_CHAT_BOX_TEXT, OFF_CHAT_STATE, OFF_CHAT_STATE_EDIT,
    OFF_INVALIDATOR_DIRTY, OFF_WINDOW_INVALIDATOR, OFF_WINDOW_VIEW_STACK_LEN, RVA_APP_ENTITY,
    RVA_EDIT_HAS_BLANK, RVA_EDIT_PLAN, RVA_EDIT_SAVE, RVA_MANA_PALETTE_GET_TOKEN,
    RVA_WINDOW_NOTIFY_NEXT_FRAME, RVA_WINDOW_REFRESH,
};
use sunrise_gpui::GpuiSubsystem;

#[test]
fn install_host_motion_and_theme_hooks_skips_only_sub_installers_whose_wrapper_fails() {
    const BASE: usize = 0x1_4000_0000;
    const RVA_PALETTE: u64 = 0x1000;
    const RVA_REFRESH: u64 = 0x2000;
    const RVA_NOTIFY: u64 = 0x2100;
    const RVA_ENTITY: u64 = 0x3000;
    const RVA_HAS_BLANK: u64 = 0x3100;
    const RVA_SAVE: u64 = 0x3200;
    const RVA_PLAN: u64 = 0x3300;

    sunrise_gpui::redraw::clear_window_redraw_for_tests();

    let mut locators = LocatorTable::default();
    locators
        .rvas
        .insert(RVA_MANA_PALETTE_GET_TOKEN.to_owned(), RVA_PALETTE);
    locators
        .rvas
        .insert(RVA_WINDOW_REFRESH.to_owned(), RVA_REFRESH);
    locators
        .rvas
        .insert(RVA_WINDOW_NOTIFY_NEXT_FRAME.to_owned(), RVA_NOTIFY);
    locators.rvas.insert(RVA_APP_ENTITY.to_owned(), RVA_ENTITY);
    locators
        .rvas
        .insert(RVA_EDIT_HAS_BLANK.to_owned(), RVA_HAS_BLANK);
    locators.rvas.insert(RVA_EDIT_SAVE.to_owned(), RVA_SAVE);
    locators.rvas.insert(RVA_EDIT_PLAN.to_owned(), RVA_PLAN);

    for (key, off) in [
        (OFF_WINDOW_INVALIDATOR, 0x100),
        (OFF_INVALIDATOR_DIRTY, 0x10),
        (OFF_WINDOW_VIEW_STACK_LEN, 0x200),
        (OFF_APP_WINDOWS, 0x108),
        (OFF_APP_ENTITIES, 0x20),
        (OFF_CHAT_BOX_TEXT, 0x30),
        (OFF_CHAT_STATE, 0x40),
        (OFF_CHAT_STATE_EDIT, 0x50),
    ] {
        locators.struct_offsets.insert(key.to_owned(), off);
    }

    let subsystem = GpuiSubsystem::new(locators, None);
    sunrise_gpui::chat_edits::set_chat_edits_hooked(true);
    // Fail only window redraw's RVA_WINDOW_REFRESH; allow theme_tokens and chat_edits to succeed.
    subsystem.install_host_motion_and_theme_hooks(BASE, |va| {
        if va == BASE + RVA_REFRESH as usize {
            None
        } else {
            Some(va + 0x10_0000)
        }
    });

    assert!(
        !sunrise_gpui::redraw::is_window_redraw_installed(),
        "redraw installer must abort when its wrapper returns None"
    );
    assert!(
        sunrise_gpui::theme_tokens::is_mana_palette_token_resolver_installed(),
        "theme_tokens installer must remain active when another installer fails"
    );
    assert!(
        sunrise_gpui::chat_edits::is_chat_edits_hook_installed(),
        "chat_edits installer must remain active when another installer fails"
    );

    // Now fail only chat_edits's RVA_EDIT_HAS_BLANK; redraw should now install cleanly.
    subsystem.install_host_motion_and_theme_hooks(BASE, |va| {
        if va == BASE + RVA_HAS_BLANK as usize {
            None
        } else {
            Some(va + 0x20_0000)
        }
    });

    assert!(
        sunrise_gpui::redraw::is_window_redraw_installed(),
        "redraw installer must succeed when its wrapper returns Some"
    );
    assert!(
        !sunrise_gpui::chat_edits::is_chat_edits_hook_installed(),
        "chat_edits installer must clear its bindings when its wrapper returns None"
    );

    sunrise_gpui::chat_edits::set_chat_edits_hooked(false);
    sunrise_gpui::redraw::clear_window_redraw_for_tests();
}
