use rustc_hash::FxHashMap;
use smallvec::SmallVec;

pub type Rgba = [u8; 4];

const SOLID: u8 = 0xFF;
const GRAY_SPREAD: u8 = 0x20;
const DARKEST_LIGHT_BACKGROUND: f32 = 0.75;
const LIGHTEST_DARK_BACKGROUND: f32 = 0.35;
const LIGHTEST_DARK_TEXT: f32 = 0.6;
const DARKEST_LIGHT_TEXT: f32 = 0.4;
const READABLE: f32 = 4.5;
const READABLE_ON_BUTTONS: f32 = 3.0;
const TEXT_STEP: f32 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Button {
    pub background: usize,
    pub on_top: [usize; 2],
}

#[derive(Debug, Clone, Default, PartialEq)]
struct PaintIndex {
    is_background: Vec<bool>,
    can_be_followed: Vec<bool>,
    text_slots: Vec<usize>,
    follow_group: Vec<u32>,
    follow_group_count: usize,
    tint_group: Vec<Option<u32>>,
    tint_leader_group: Vec<Option<u32>>,
    tint_group_count: usize,
}

impl PaintIndex {
    fn build(themes: &[Vec<Rgba>], chat_background: usize) -> Self {
        let known = themes.iter().map(Vec::len).min().unwrap_or(0);
        if themes.is_empty() || known == 0 {
            return Self::default();
        }
        let theme_is_dark: SmallVec<[bool; 4]> =
            themes.iter().map(|theme| is_dark(theme[chat_background])).collect();

        let mut is_background = Vec::with_capacity(known);
        let mut can_be_followed = Vec::with_capacity(known);
        let mut text_slots = Vec::new();
        let mut follow_group = Vec::with_capacity(known);
        let mut follow_groups: FxHashMap<SmallVec<[Rgba; 4]>, u32> = FxHashMap::default();
        let mut tint_group = Vec::with_capacity(known);
        let mut tint_groups: FxHashMap<SmallVec<[[u8; 3]; 4]>, u32> = FxHashMap::default();

        for slot in 0..known {
            let mut all_solid = true;
            let mut all_translucent = true;
            let mut all_bg = true;
            let mut all_text = true;
            let mut same_in_all = true;
            let first = themes[0][slot];
            let mut tuple: SmallVec<[Rgba; 4]> = SmallVec::with_capacity(themes.len());

            for (theme, &dark) in themes.iter().zip(theme_is_dark.iter()) {
                let color = theme[slot];
                tuple.push(color);
                if color != first {
                    same_in_all = false;
                }
                let solid = color[3] == SOLID;
                if !solid {
                    all_solid = false;
                } else {
                    all_translucent = false;
                }
                let gray = is_gray(color);
                if !(solid && gray) {
                    all_bg = false;
                    all_text = false;
                } else {
                    let l = lightness(color);
                    let bg_fits = if dark {
                        l < LIGHTEST_DARK_BACKGROUND
                    } else {
                        l > DARKEST_LIGHT_BACKGROUND
                    };
                    let text_fits = if dark {
                        l > DARKEST_LIGHT_TEXT
                    } else {
                        l < LIGHTEST_DARK_TEXT
                    };
                    if !bg_fits {
                        all_bg = false;
                    }
                    if !text_fits {
                        all_text = false;
                    }
                }
            }

            is_background.push(all_bg && !same_in_all);
            can_be_followed.push(all_solid && !(same_in_all && is_gray(first)));
            if all_text {
                text_slots.push(slot);
            }

            let next_follow = follow_groups.len() as u32;
            let f_group = *follow_groups.entry(tuple).or_insert(next_follow);
            follow_group.push(f_group);

            if all_translucent {
                let rgb_tuple: SmallVec<[[u8; 3]; 4]> = themes
                    .iter()
                    .map(|theme| {
                        let [r, g, b, _] = theme[slot];
                        [r, g, b]
                    })
                    .collect();
                let next_tint = tint_groups.len() as u32;
                let t_group = *tint_groups.entry(rgb_tuple).or_insert(next_tint);
                tint_group.push(Some(t_group));
            } else {
                tint_group.push(None);
            }
        }

        let mut tint_leader_group = Vec::with_capacity(known);
        for slot in 0..known {
            if can_be_followed[slot] && themes.iter().all(|theme| !is_gray(theme[slot])) {
                let rgb_tuple: SmallVec<[[u8; 3]; 4]> = themes
                    .iter()
                    .map(|theme| {
                        let [r, g, b, _] = theme[slot];
                        [r, g, b]
                    })
                    .collect();
                tint_leader_group.push(tint_groups.get(&rgb_tuple).copied());
            } else {
                tint_leader_group.push(None);
            }
        }

        Self {
            is_background,
            can_be_followed,
            text_slots,
            follow_group,
            follow_group_count: follow_groups.len(),
            tint_group,
            tint_leader_group,
            tint_group_count: tint_groups.len(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiscordColors {
    pub themes: Vec<Vec<Rgba>>,
    pub chat_background: usize,
    pub buttons: Vec<Button>,
    index: PaintIndex,
}

pub fn lightness([r, g, b, _]: Rgba) -> f32 {
    f32::from(u16::from(r.max(g).max(b)) + u16::from(r.min(g).min(b))) / 510.0
}

fn luminance([r, g, b, _]: Rgba) -> f32 {
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.040_45 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

pub fn contrast(one: Rgba, other: Rgba) -> f32 {
    let (one, other) = (luminance(one) + 0.05, luminance(other) + 0.05);
    one.max(other) / one.min(other)
}

fn is_gray([r, g, b, _]: Rgba) -> bool {
    r.max(g).max(b) - r.min(g).min(b) <= GRAY_SPREAD
}

pub fn is_dark(color: Rgba) -> bool {
    lightness(color) < 0.5
}

fn mix(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    std::array::from_fn(|i| {
        let (from, to) = (f32::from(from[i]), f32::from(to[i]));
        (from + (to - from) * amount.clamp(0.0, 1.0)).round() as u8
    })
}

fn shift_lightness(color: Rgba, by: f32) -> Rgba {
    let now = lightness(color);
    let [.., alpha] = color;
    if by >= 0.0 {
        mix(color, [0xFF, 0xFF, 0xFF, alpha], by / (1.0 - now).max(0.001))
    } else {
        mix(color, [0, 0, 0, alpha], -by / now.max(0.001))
    }
}

fn solid_over(color: Rgba, below: Rgba) -> Rgba {
    let mut shown = mix(below, color, f32::from(color[3]) / 255.0);
    shown[3] = SOLID;
    shown
}

impl DiscordColors {
    pub fn new(themes: Vec<Vec<Rgba>>, chat_background: usize, buttons: Vec<Button>) -> Self {
        let index = PaintIndex::build(&themes, chat_background);
        Self { themes, chat_background, buttons, index }
    }

    fn is_background(&self, slot: usize) -> bool {
        self.index.is_background.get(slot).copied().unwrap_or(false)
    }

    fn clearest(&self, is_wanted_dark: bool, set: &[(usize, Rgba)]) -> Option<&Vec<Rgba>> {
        let distinct = |theme: &Vec<Rgba>| {
            let mut seen: Vec<Rgba> = set
                .iter()
                .filter(|(slot, _)| self.is_background(*slot))
                .map(|(slot, _)| theme[*slot])
                .collect();
            seen.sort_unstable();
            seen.dedup();
            seen.len()
        };
        self.themes
            .iter()
            .rev()
            .filter(|theme| is_dark(theme[self.chat_background]) == is_wanted_dark)
            .max_by_key(|theme| distinct(theme))
    }

    pub fn paint(&self, original: &[Rgba], set: &[(usize, Rgba)]) -> Vec<Rgba> {
        let color_of = |slot: usize| set.iter().find(|(at, _)| *at == slot).map(|&(_, color)| color);
        let was_dark = is_dark(original[self.chat_background]);
        let is_wanted_dark = color_of(self.chat_background).map_or(was_dark, |color| {
            is_dark(solid_over(color, original[self.chat_background]))
        });
        let mut base = original.to_vec();
        if is_wanted_dark != was_dark {
            if let Some(theme) = self.clearest(is_wanted_dark, &[]) {
                let tokens = theme.len().min(base.len());
                base[..tokens].copy_from_slice(&theme[..tokens]);
            }
        }
        let set = &self.with_all_button_states(&base, set)[..];
        let mut painted = base.clone();
        let mut is_set = vec![false; base.len()];
        for &(slot, color) in set {
            is_set[slot] = true;
            painted[slot] = match base[slot][3] {
                SOLID if color[3] < SOLID => solid_over(color, base[slot]),
                _ => color,
            };
        }
        if self.themes.is_empty() {
            return painted;
        }

        let known = self.index.follow_group.len();
        let mut follow_leaders: Vec<Option<usize>> = vec![None; self.index.follow_group_count];
        let mut tint_leaders: Vec<Option<usize>> = vec![None; self.index.tint_group_count];
        for &(slot, _) in set {
            if self.index.can_be_followed.get(slot).copied().unwrap_or(false) {
                follow_leaders[self.index.follow_group[slot] as usize].get_or_insert(slot);
                if let Some(group) = self.index.tint_leader_group[slot] {
                    tint_leaders[group as usize].get_or_insert(slot);
                }
            }
        }
        let steps = self.steps(is_wanted_dark, set, &painted);
        for slot in (0..known).filter(|&slot| !is_set[slot]) {
            if let Some(leader) = follow_leaders[self.index.follow_group[slot] as usize] {
                painted[slot] = painted[leader];
            } else if let Some(leader) =
                self.index.tint_group[slot].and_then(|group| tint_leaders[group as usize])
            {
                let [r, g, b, _] = painted[leader];
                painted[slot] = [r, g, b, base[slot][3]];
            } else if self.index.is_background[slot] {
                let step = steps.color_at(slot);
                painted[slot] = step.unwrap_or(painted[slot]);
            }
        }
        self.keep_text_readable(&base, &mut painted, &is_set);
        painted
    }

    fn with_all_button_states(&self, base: &[Rgba], set: &[(usize, Rgba)]) -> Vec<(usize, Rgba)> {
        let mut set = set.to_vec();
        let resting = self.buttons.first().map(|button| button.background);
        let color = resting.and_then(|at| set.iter().find(|(slot, _)| *slot == at).copied());
        if let Some((resting, color)) = color {
            for Button { background, .. } in &self.buttons {
                if set.iter().all(|(slot, _)| slot != background) {
                    let step = lightness(base[*background]) - lightness(base[resting]);
                    set.push((*background, shift_lightness(color, step)));
                }
            }
        }
        set
    }

    fn steps<'a>(
        &'a self,
        is_wanted_dark: bool,
        set: &[(usize, Rgba)],
        painted: &[Rgba],
    ) -> Steps<'a> {
        let theme = self.clearest(is_wanted_dark, set);
        let mut known: Vec<(f32, Rgba)> = theme
            .map(|theme| {
                set.iter()
                    .filter(|(slot, _)| self.is_background(*slot))
                    .map(|&(slot, _)| (lightness(theme[slot]), painted[slot]))
                    .collect()
            })
            .unwrap_or_default();
        known.sort_by(|a, b| a.0.total_cmp(&b.0));
        Steps { theme, known }
    }

    fn keep_text_readable(&self, base: &[Rgba], painted: &mut [Rgba], is_set: &[bool]) {
        let (before, now) = (base[self.chat_background], painted[self.chat_background]);
        if before != now {
            for &slot in &self.index.text_slots {
                if !is_set[slot] {
                    let wanted = contrast(base[slot], before).min(READABLE);
                    painted[slot] = push_from(painted[slot], now, wanted);
                }
            }
        }
        for button in &self.buttons {
            let background = painted[button.background];
            if background == base[button.background] {
                continue;
            }
            let ends = [[0, 0, 0, SOLID], [0xFF, 0xFF, 0xFF, SOLID]];
            let clearer = |a: &Rgba, b: &Rgba| {
                contrast(*a, background).total_cmp(&contrast(*b, background))
            };
            for slot in button.on_top.into_iter().filter(|&slot| !is_set[slot]) {
                if contrast(painted[slot], background) < READABLE_ON_BUTTONS {
                    painted[slot] = ends.into_iter().max_by(clearer).unwrap_or(painted[slot]);
                }
            }
        }
    }
}

struct Steps<'a> {
    theme: Option<&'a Vec<Rgba>>,
    known: Vec<(f32, Rgba)>,
}

impl Steps<'_> {
    fn color_at(&self, slot: usize) -> Option<Rgba> {
        let at = lightness(self.theme?[slot]);
        let above = self.known.partition_point(|(known, _)| *known < at);
        match (above.checked_sub(1).map(|i| self.known[i]), self.known.get(above)) {
            (Some((low, dark)), Some(&(high, light))) => Some(mix(dark, light, (at - low) / (high - low))),
            (None, Some(&(known, color))) | (Some((known, color)), None) => {
                Some(shift_lightness(color, at - known))
            }
            (None, None) => None,
        }
    }
}

fn push_from(color: Rgba, background: Rgba, wanted: f32) -> Rgba {
    let step = if is_dark(background) { TEXT_STEP } else { -TEXT_STEP };
    let mut pushed = color;
    while contrast(pushed, background) < wanted {
        let next = shift_lightness(pushed, step);
        if next == pushed {
            break;
        }
        pushed = next;
    }
    pushed
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: usize = 0;
    const RAIL: usize = 1;
    const FRAME: usize = 2;
    const PANEL: usize = 3;
    const MENU: usize = 4;
    const TEXT: usize = 5;
    const MUTED: usize = 6;
    const BUTTON: usize = 7;
    const BUTTON_TEXT: usize = 8;
    const BUTTON_ICON: usize = 9;
    const SWITCH: usize = 10;
    const TINT: usize = 11;
    const LINE: usize = 12;

    fn hex(color: u32) -> Rgba {
        color.to_be_bytes()
    }

    fn discord() -> DiscordColors {
        let theme = |colors: [u32; 13]| colors.map(hex).to_vec();
        let white = 0xffff_ffff;
        let brand = 0x5865_f2ff;
        DiscordColors::new(
            vec![
                theme([
                    0x1a1a_1eff, 0x1212_14ff, 0x0707_09ff, 0x1a1a_1eff, 0x2424_29ff, 0xefef_f1ff,
                    0x9697_9eff, brand, white, white, brand, 0x5865_f229, 0x9797_9f1f,
                ]),
                theme([
                    0xfbfb_fbff, 0xf3f3_f4ff, 0xe8e8_eaff, 0xfbfb_fbff, 0xffff_ffff, 0x2e2e_34ff,
                    0x6c6d_76ff, brand, white, white, brand, 0x5865_f229, 0x9797_9f47,
                ]),
            ],
            CHAT,
            vec![Button { background: BUTTON, on_top: [BUTTON_TEXT, BUTTON_ICON] }],
        )
    }

    #[test]
    fn colors_a_theme_leaves_out_go_with_the_ones_it_sets() {
        let discord = discord();
        let set = [(CHAT, hex(0x1020_30ff)), (RAIL, hex(0x0810_18ff)), (BUTTON, hex(0xaa30_50ff))];
        let painted = discord.paint(&discord.themes[0], &set);
        assert_eq!(painted[PANEL], painted[CHAT]);
        assert_eq!(painted[SWITCH], hex(0xaa30_50ff));
        assert_eq!(painted[TINT], hex(0xaa30_5029));
        assert_eq!(painted[LINE], discord.themes[0][LINE]);
        assert!(lightness(painted[FRAME]) < lightness(painted[RAIL]));
        assert!(lightness(painted[MENU]) > lightness(painted[CHAT]));
        assert_eq!(painted[TEXT], discord.themes[0][TEXT]);
        assert_eq!(painted[BUTTON_TEXT], hex(0xffff_ffff));
    }

    #[test]
    fn a_dark_theme_is_dark_when_discord_is_light_and_the_other_way_around() {
        let discord = discord();
        for (from, chat) in [(1, 0x1020_30ff), (0, 0xf4ec_d8ff)] {
            let painted = discord.paint(&discord.themes[from], &[(CHAT, hex(chat))]);
            assert_eq!(painted[TEXT], discord.themes[1 - from][TEXT]);
            for slot in [TEXT, MUTED] {
                assert!(contrast(painted[slot], painted[CHAT]) >= READABLE, "{from} {slot}");
            }
            for slot in [RAIL, FRAME, PANEL, MENU] {
                assert_eq!(is_dark(painted[slot]), is_dark(hex(chat)), "{from} {slot}");
            }
        }
    }

    #[test]
    fn text_stays_readable_on_changed_colors() {
        let discord = discord();
        let set = [(CHAT, hex(0x4a55_68ff)), (BUTTON, hex(0xf5e0_dcff))];
        let painted = discord.paint(&discord.themes[0], &set);
        assert!(contrast(painted[MUTED], painted[CHAT]) >= READABLE);
        assert!(contrast(painted[BUTTON_TEXT], painted[BUTTON]) >= READABLE);
        assert_eq!(painted[BUTTON_ICON], painted[BUTTON_TEXT]);

        let own_text = [(CHAT, hex(0x4a55_68ff)), (MUTED, hex(0x5a65_78ff))];
        assert_eq!(discord.paint(&discord.themes[0], &own_text)[MUTED], hex(0x5a65_78ff));
    }

    #[test]
    fn see_through_backgrounds_are_shown_solid() {
        let discord = discord();
        let painted = discord.paint(&discord.themes[0], &[(CHAT, [0, 0, 0xFF, 0x80])]);
        assert_eq!(painted[CHAT][3], SOLID);
        assert!(painted[CHAT][2] > 0x80);
        let line = discord.paint(&discord.themes[0], &[(LINE, [0xFF, 0, 0, 0x40])]);
        assert_eq!(line[LINE], [0xFF, 0, 0, 0x40]);
    }

    #[test]
    fn only_what_is_set_changes_without_the_built_in_themes() {
        let themes = discord().themes;
        let discord = DiscordColors::new(Vec::new(), CHAT, discord().buttons);
        let painted = discord.paint(&themes[0], &[(CHAT, hex(0x1020_30ff))]);
        assert_eq!(painted[CHAT], hex(0x1020_30ff));
        assert_eq!(painted[1..], themes[0][1..]);
    }

    #[test]
    fn multi_leader_tie_breaking_picks_first_in_set_order() {
        // Add a third brand-colored slot so two leaders share the same follow & tint group.
        let base = discord();
        let mut themes = base.themes.clone();
        let brand = hex(0x5865_f2ff);
        let brand_tint_2 = hex(0x5865_f266);
        let gray_tint = hex(0x1a1a_1e40);
        for theme in &mut themes {
            theme.push(brand); // slot 13: shares follow/tint group with BUTTON (7) and SWITCH (10)
            theme.push(brand_tint_2); // slot 14: translucent tint of brand
            theme.push(gray_tint); // slot 15: translucent gray (must NOT tint from gray leader)
        }
        let extra_brand = 13;
        let extra_tint = 14;
        let extra_gray_tint = 15;
        let colors = DiscordColors::new(themes, CHAT, base.buttons);

        // SWITCH appears before BUTTON in `set`: followers & tints must pick SWITCH's color.
        let set_switch_first =
            [(SWITCH, hex(0x11aa_22ff)), (BUTTON, hex(0xee33_44ff)), (CHAT, hex(0x1018_20ff))];
        let painted = colors.paint(&colors.themes[0], &set_switch_first);
        assert_eq!(painted[extra_brand], hex(0x11aa_22ff));
        assert_eq!(painted[TINT], hex(0x11aa_2229));
        assert_eq!(painted[extra_tint], hex(0x11aa_2266));
        // Gray leader (CHAT) must not tint a translucent gray slot.
        assert_eq!(painted[extra_gray_tint], colors.themes[0][extra_gray_tint]);

        // Reversing order: BUTTON before SWITCH must pick BUTTON's color.
        let set_button_first =
            [(BUTTON, hex(0xee33_44ff)), (SWITCH, hex(0x11aa_22ff)), (CHAT, hex(0x1018_20ff))];
        let painted_rev = colors.paint(&colors.themes[0], &set_button_first);
        assert_eq!(painted_rev[extra_brand], hex(0xee33_44ff));
        assert_eq!(painted_rev[TINT], hex(0xee33_4429));
        assert_eq!(painted_rev[extra_tint], hex(0xee33_4466));
    }

    #[test]
    fn precomputed_paint_matches_brute_force_reference() {
        fn brute_force_paint(
            discord: &DiscordColors,
            original: &[Rgba],
            set: &[(usize, Rgba)],
        ) -> Vec<Rgba> {
            let everywhere = |slot: usize, is_so: &dyn Fn(Rgba, bool) -> bool| -> bool {
                !discord.themes.is_empty()
                    && discord.themes.iter().all(|theme| {
                        let dark = is_dark(theme[discord.chat_background]);
                        theme.get(slot).is_some_and(|&color| is_so(color, dark))
                    })
            };
            let is_same_in_all = |slot: usize| -> bool {
                discord.themes.windows(2).all(|two| two[0][slot] == two[1][slot])
            };
            let is_bg = |slot: usize| -> bool {
                everywhere(slot, &|color, dark| {
                    let fits = if dark {
                        lightness(color) < LIGHTEST_DARK_BACKGROUND
                    } else {
                        lightness(color) > DARKEST_LIGHT_BACKGROUND
                    };
                    color[3] == SOLID && is_gray(color) && fits
                }) && !is_same_in_all(slot)
            };
            let is_txt = |slot: usize| -> bool {
                everywhere(slot, &|color, dark| {
                    let fits = if dark {
                        lightness(color) > DARKEST_LIGHT_TEXT
                    } else {
                        lightness(color) < LIGHTEST_DARK_TEXT
                    };
                    color[3] == SOLID && is_gray(color) && fits
                })
            };
            let can_follow = |slot: usize| -> bool {
                everywhere(slot, &|color, _| color[3] == SOLID)
                    && !(is_same_in_all(slot) && is_gray(discord.themes[0][slot]))
            };
            let follows = |slot: usize, leader: usize| -> bool {
                discord.themes.iter().all(|theme| theme[slot] == theme[leader])
            };
            let is_tint_of = |slot: usize, leader: usize| -> bool {
                discord.themes.iter().all(|theme| {
                    let ([r, g, b, alpha], leader) = (theme[slot], theme[leader]);
                    alpha < SOLID && [r, g, b] == leader[..3] && !is_gray(leader)
                })
            };
            let clearest = |is_wanted_dark: bool, set: &[(usize, Rgba)]| -> Option<&Vec<Rgba>> {
                discord
                    .themes
                    .iter()
                    .rev()
                    .filter(|theme| is_dark(theme[discord.chat_background]) == is_wanted_dark)
                    .max_by_key(|theme| {
                        let mut seen: Vec<Rgba> = set
                            .iter()
                            .filter(|(slot, _)| is_bg(*slot))
                            .map(|(slot, _)| theme[*slot])
                            .collect();
                        seen.sort_unstable();
                        seen.dedup();
                        seen.len()
                    })
            };

            let color_of = |slot: usize| set.iter().find(|(at, _)| *at == slot).map(|&(_, c)| c);
            let was_dark = is_dark(original[discord.chat_background]);
            let is_wanted_dark = color_of(discord.chat_background)
                .map_or(was_dark, |c| is_dark(solid_over(c, original[discord.chat_background])));
            let mut base = original.to_vec();
            if is_wanted_dark != was_dark {
                if let Some(theme) = clearest(is_wanted_dark, &[]) {
                    let tokens = theme.len().min(base.len());
                    base[..tokens].copy_from_slice(&theme[..tokens]);
                }
            }
            let set = discord.with_all_button_states(&base, set);
            let mut painted = base.clone();
            let mut is_set = vec![false; base.len()];
            for &(slot, color) in &set {
                is_set[slot] = true;
                painted[slot] = match base[slot][3] {
                    SOLID if color[3] < SOLID => solid_over(color, base[slot]),
                    _ => color,
                };
            }
            if discord.themes.is_empty() {
                return painted;
            }
            let known = discord.themes[0].len();
            let leaders: Vec<usize> =
                set.iter().map(|&(slot, _)| slot).filter(|&slot| can_follow(slot)).collect();
            let theme = clearest(is_wanted_dark, &set);
            let mut step_known: Vec<(f32, Rgba)> = theme
                .map(|theme| {
                    set.iter()
                        .filter(|(slot, _)| is_bg(*slot))
                        .map(|&(slot, _)| (lightness(theme[slot]), painted[slot]))
                        .collect()
                })
                .unwrap_or_default();
            step_known.sort_by(|a, b| a.0.total_cmp(&b.0));
            let steps = Steps { theme, known: step_known };
            for slot in (0..known).filter(|&slot| !is_set[slot]) {
                if let Some(&leader) = leaders.iter().find(|&&leader| follows(slot, leader)) {
                    painted[slot] = painted[leader];
                } else if let Some(&leader) =
                    leaders.iter().find(|&&leader| is_tint_of(slot, leader))
                {
                    let [r, g, b, _] = painted[leader];
                    painted[slot] = [r, g, b, base[slot][3]];
                } else if is_bg(slot) {
                    painted[slot] = steps.color_at(slot).unwrap_or(painted[slot]);
                }
            }
            let (before, now) = (base[discord.chat_background], painted[discord.chat_background]);
            if before != now {
                for slot in (0..known).filter(|&slot| !is_set[slot] && is_txt(slot)) {
                    let wanted = contrast(base[slot], before).min(READABLE);
                    painted[slot] = push_from(painted[slot], now, wanted);
                }
            }
            for button in &discord.buttons {
                let background = painted[button.background];
                if background == base[button.background] {
                    continue;
                }
                let ends = [[0, 0, 0, SOLID], [0xFF, 0xFF, 0xFF, SOLID]];
                let clearer = |a: &Rgba, b: &Rgba| {
                    contrast(*a, background).total_cmp(&contrast(*b, background))
                };
                for slot in button.on_top.into_iter().filter(|&slot| !is_set[slot]) {
                    if contrast(painted[slot], background) < READABLE_ON_BUTTONS {
                        painted[slot] = ends.into_iter().max_by(clearer).unwrap_or(painted[slot]);
                    }
                }
            }
            painted
        }

        // Build a 753-slot, 4-theme fixture with followers, tints, backgrounds, text, and accents.
        let slot_count = 753usize;
        let chat_bgs = [0xfbfb_fbffu32, 0x3133_38ff, 0x1a1a_1eff, 0x0b0b_0eff];
        let low_bgs = [0xf3f3_f4ffu32, 0x2b2d_31ff, 0x1414_17ff, 0x0808_0aff];
        let brand = [0x5865_f2ffu32; 4];
        let green = [0x23a5_5affu32; 4];
        let themes: Vec<Vec<Rgba>> = (0..4)
            .map(|t| {
                (0..slot_count)
                    .map(|slot| {
                        let word = match slot % 12 {
                            0 => chat_bgs[t],
                            1 => low_bgs[t],
                            2 => brand[t],
                            3 => (brand[t] & 0xffff_ff00) | 0x29,
                            4 => green[t],
                            5 => (green[t] & 0xffff_ff00) | 0x40,
                            6 => {
                                let v = if t == 0 {
                                    0xdcu32 + ((slot as u32) % 30)
                                } else {
                                    0x0eu32 + ((slot as u32) % 40)
                                };
                                (v << 24) | (v << 16) | (v << 8) | 0xff
                            }
                            7 => {
                                let v = if t == 0 {
                                    0x20u32 + ((slot as u32) % 50)
                                } else {
                                    0xb8u32 + ((slot as u32) % 60)
                                };
                                (v << 24) | (v << 16) | (v << 8) | 0xff
                            }
                            8 => 0xffff_ffff,
                            9 => 0x8080_8820,
                            10 => (chat_bgs[t] & 0xffff_ff00) | 0x40,
                            _ => 0x3366_99ff,
                        };
                        hex(word)
                    })
                    .collect()
            })
            .collect();
        let discord = DiscordColors::new(
            themes,
            0,
            vec![Button { background: 2, on_top: [8, 20] }],
        );

        let sets: &[&[(usize, Rgba)]] = &[
            &[(0, hex(0x0e13_22ff)), (1, hex(0x0b10_1cff)), (2, hex(0x7aa2_f7ff)), (14, hex(0xff00_88ff))],
            &[(14, hex(0xff00_88ff)), (2, hex(0x7aa2_f7ff)), (0, hex(0xf4ec_d8ff))],
            &[(0, [0x10, 0x20, 0x40, 0x80]), (4, hex(0x41d1_8aff)), (7, hex(0x5555_55ff))],
        ];
        for theme in &discord.themes {
            for set in sets {
                assert_eq!(discord.paint(theme, set), brute_force_paint(&discord, theme, set));
            }
        }
    }
}
