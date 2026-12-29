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
pub struct DiscordColors {
    pub themes: Vec<Vec<Rgba>>,
    pub chat_background: usize,
    pub buttons: Vec<Button>,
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
    fn everywhere(&self, slot: usize, is_so: impl Fn(Rgba, bool) -> bool) -> bool {
        !self.themes.is_empty()
            && self.themes.iter().all(|theme| {
                let is_dark = is_dark(theme[self.chat_background]);
                theme.get(slot).is_some_and(|&color| is_so(color, is_dark))
            })
    }

    fn is_background(&self, slot: usize) -> bool {
        self.everywhere(slot, |color, is_dark| {
            let fits = if is_dark {
                lightness(color) < LIGHTEST_DARK_BACKGROUND
            } else {
                lightness(color) > DARKEST_LIGHT_BACKGROUND
            };
            color[3] == SOLID && is_gray(color) && fits
        }) && !self.is_same_in_all_themes(slot)
    }

    fn is_text(&self, slot: usize) -> bool {
        self.everywhere(slot, |color, is_dark| {
            let fits = if is_dark {
                lightness(color) > DARKEST_LIGHT_TEXT
            } else {
                lightness(color) < LIGHTEST_DARK_TEXT
            };
            color[3] == SOLID && is_gray(color) && fits
        })
    }

    fn is_same_in_all_themes(&self, slot: usize) -> bool {
        self.themes.windows(2).all(|two| two[0][slot] == two[1][slot])
    }

    fn can_be_followed(&self, slot: usize) -> bool {
        self.everywhere(slot, |color, _| color[3] == SOLID)
            && !(self.is_same_in_all_themes(slot) && is_gray(self.themes[0][slot]))
    }

    fn follows(&self, slot: usize, leader: usize) -> bool {
        self.themes.iter().all(|theme| theme[slot] == theme[leader])
    }

    fn is_tint_of(&self, slot: usize, leader: usize) -> bool {
        self.themes.iter().all(|theme| {
            let ([r, g, b, alpha], leader) = (theme[slot], theme[leader]);
            alpha < SOLID && [r, g, b] == leader[..3] && !is_gray(leader)
        })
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

        let known = self.themes[0].len();
        let leaders: Vec<usize> =
            set.iter().map(|&(slot, _)| slot).filter(|&slot| self.can_be_followed(slot)).collect();
        let steps = self.steps(is_wanted_dark, set, &painted);
        for slot in (0..known).filter(|&slot| !is_set[slot]) {
            if let Some(&leader) = leaders.iter().find(|&&leader| self.follows(slot, leader)) {
                painted[slot] = painted[leader];
            } else if let Some(&leader) =
                leaders.iter().find(|&&leader| self.is_tint_of(slot, leader))
            {
                let [r, g, b, _] = painted[leader];
                painted[slot] = [r, g, b, base[slot][3]];
            } else if self.is_background(slot) {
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
            for slot in (0..self.themes[0].len()).filter(|&slot| !is_set[slot] && self.is_text(slot))
            {
                let wanted = contrast(base[slot], before).min(READABLE);
                painted[slot] = push_from(painted[slot], now, wanted);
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
        DiscordColors {
            themes: vec![
                theme([
                    0x1a1a_1eff, 0x1212_14ff, 0x0707_09ff, 0x1a1a_1eff, 0x2424_29ff, 0xefef_f1ff,
                    0x9697_9eff, brand, white, white, brand, 0x5865_f229, 0x9797_9f1f,
                ]),
                theme([
                    0xfbfb_fbff, 0xf3f3_f4ff, 0xe8e8_eaff, 0xfbfb_fbff, 0xffff_ffff, 0x2e2e_34ff,
                    0x6c6d_76ff, brand, white, white, brand, 0x5865_f229, 0x9797_9f47,
                ]),
            ],
            chat_background: CHAT,
            buttons: vec![Button { background: BUTTON, on_top: [BUTTON_TEXT, BUTTON_ICON] }],
        }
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
        let discord = DiscordColors { themes: Vec::new(), ..discord() };
        let painted = discord.paint(&themes[0], &[(CHAT, hex(0x1020_30ff))]);
        assert_eq!(painted[CHAT], hex(0x1020_30ff));
        assert_eq!(painted[1..], themes[0][1..]);
    }
}
