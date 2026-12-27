//! IV's battle card is assembled in lower-screen pixels. Keep the mask,
//! diagonal gauge cutouts, face crop and level inset on the same grid.
use super::*;
use crate::{battle::Battle, pages::Hero};

const W: i32 = 110;
const H: i32 = 183;
const STEP: i32 = W + 3;
const LEFT: i32 = 24;

// Anchor the frame, vitals, hit regions and slide to one formation.
// The partner gauge sits above the row without displacing the cards.
#[derive(Clone, Copy)]
pub(super) struct Formation {
    pub(super) partner_y: Option<i32>,
    base: i32,
}

impl Formation {
    pub(super) fn new(bottom: i32, partner: bool) -> Self {
        // The short partner gauge fits above the first two portraits. Keep
        // the full row low, with room for the active card's lift and glow.
        Self {
            partner_y: partner.then_some(bottom - H - 48),
            base: bottom,
        }
    }

    fn partner_bounds(self, left: u16, width: u32, height: u32) -> Box2 {
        let [x, y, _, h] = self.bounds(0, 0);
        let portrait_h = h - 55;
        let portrait_w = (portrait_h * width as i32 + height as i32 / 2) / height as i32;
        // The native entrance starts partly off-screen at x296. Remap
        // that point to the last position that fits inside our party.
        let travel = 3 * STEP + W - portrait_w;
        [
            x + i32::from(left) * travel / 296,
            y + 55,
            portrait_w,
            portrait_h,
        ]
    }

    pub(super) fn bounds(self, slot: usize, lift: i32) -> Box2 {
        [LEFT + STEP * slot as i32, self.base - H - lift, W, H]
    }
}

// The stock indices are cleared before the knockout fade. Remember only
// fallen allies, never their target areas, turn order or commands.
#[derive(Default)]
pub(super) struct Departing {
    last: [Option<Hero>; 4],
    alpha: [u8; 4],
    history: [[u8; 4]; 4],
}
impl Departing {
    pub(super) fn sample(
        &mut self,
        view: &View,
        m: &zakuro_core::memory::Memory,
        frame: u64,
    ) -> bool {
        let View::Battle(b) = view else {
            *self = Self::default();
            return false;
        };
        self.advance(b, frame, |slot| {
            let base = crate::game::ptr(m, 0x439ca8)?;
            let alpha = f32::from_bits(m.plain_read32(base + 0x2e78 + 0x8c * slot as u32)?);
            (0.0..=1.0)
                .contains(&alpha)
                .then_some((255. * alpha).round() as u8)
        })
    }

    fn advance(&mut self, b: &Battle, frame: u64, opacity: impl Fn(usize) -> Option<u8>) -> bool {
        let old = self.alpha;
        for slot in 1..4 {
            if let Some((_, h)) = b.members.iter().find(|(i, _)| *i == slot) {
                self.alpha[slot] = 0;
                if h.hp != 0 {
                    self.last[slot] = None;
                } else if self.last[slot]
                    .as_ref()
                    .is_none_or(|prev| prev.unit != h.unit)
                {
                    let mut ko = h.clone();
                    ko.ailments = 0;
                    ko.smirk = false;
                    self.last[slot] = Some(ko);
                    self.history[slot].fill(255);
                }
            } else if self.last[slot].is_some() {
                let a = opacity(slot).unwrap_or(0);
                // An unchanged opaque sprite can belong to a different task.
                let tick = frame as usize % 4;
                let shown = std::mem::replace(&mut self.history[slot][tick], a);
                if shown == 0 || a == 255 && self.alpha[slot] != 0 {
                    self.last[slot] = None;
                    self.alpha[slot] = 0;
                } else {
                    self.alpha[slot] = shown;
                }
            }
        }
        old != self.alpha
    }
}

// The guest draws spell particles and hit flashes directly over its
// portraits, several ticks before publishing damage. Keep the desktop
// vitals, names and input, but sample that part of the live lower screen
// for enemy actions. Never read it for ordinary traversal or menus.
#[derive(Default)]
pub(super) struct Impacts {
    source: Option<zakuro_gpu::ScreenRef>,
    surface: Option<zakuro_core::Screen>,
    pub(super) changed: bool,
}

impl Ui {
    pub fn impact_frame(&mut self, view: &View, system: &mut zakuro_core::System) {
        use zakuro_common::Screen::Bottom;
        static AGE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0); let fx = &mut self.impacts;
        if !matches!(view, View::Battle(b) if b.mode == 30 && !b.members.is_empty()) {
            fx.source = None; AGE.store(0, std::sync::atomic::Ordering::Relaxed);
            fx.changed |= fx.surface.take().is_some();
            return;
        }
        let key = system.direct_source(Bottom).map(|(source, _)| source);
        if key.is_some() && fx.source == key {
            return;
        }
        fx.source = key; if AGE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 20 { return; }
        fx.surface = Some(
            system
                .upright_screen(Bottom, false)
                .unwrap_or_else(|| system.read_screen_scaled(Bottom)),
        );
        fx.changed = true;
    }

    fn impact_portrait(&mut self, slot: usize, [x, y, w, h]: Box2) -> bool {
        let Some((pixels, width, height)) = &self.impacts.surface else {
            return false;
        };
        let Some(pixmap) = PixmapRef::from_bytes(pixels, *width, *height) else {
            return false;
        };
        let scale = *width as f32 / 320.;
        // The upper 39 guest rows belong to the stat panel. Match the
        // existing 77x89 face crop. The damage caption extends right
        // through our level inset, so keep the whole hit together.
        let sy = y + 56;
        let sx = w as f32 / (77. * scale);
        let transform = Transform::from_row(
            sx,
            0.,
            0.,
            sx,
            x as f32 - (3 + slot * 79) as f32 * scale * sx,
            sy as f32 - 41. * scale * sx,
        );
        let paint = Paint {
            shader: tiny_skia::Pattern::new(
                pixmap,
                tiny_skia::SpreadMode::Pad,
                FilterQuality::Bilinear,
                1.,
                transform,
            ),
            anti_alias: false,
            ..Paint::default()
        };
        let rect = Rect::from_xywh(x as f32, sy as f32, w as f32, (h - 56) as f32).unwrap();
        self.canvas
            .fill_rect(rect, &paint, Transform::identity(), None);
        true
    }
}

fn meter(value: u16, max: u16) -> i32 {
    64 * i32::from(value.min(max)) / i32::from(max.max(1))
}
impl Ui {
    fn card_art(&mut self, slot: usize, h: &Hero, order: Option<u16>, target: bool, subdued: bool) {
        let p = &mut self.card_pixels;
        let scale = p.width() as i32 / 77;
        let bounds = |b: Box2| b.map(|v| v * scale);
        p.fill(tiny_skia::Color::BLACK);
        let art = &mut self.art;
        art.sprite(p, "partypanel", 2, 0, bounds([0, 39, 77, 89]), 1.);
        // stbustup entry 1 sits at (-4,32) in slot zero. The panel itself
        // begins at (3,2). The header is drawn afterwards to cover the hair.
        /* brighten card bg */ for px in p.data_mut().chunks_exact_mut(4) { for c in &mut px[..3] { *c += ((255 - *c) as u16 * 4 / 5) as u8; } } art.battle_portrait(
            p,
            h.species,
            bounds([-7, 30, 91, 145]),
            h.tint(self.conditions.visible),
        );
        // Clear the header so no portrait pixels show through the gauges.
        let header = (39 * scale * p.width() as i32 * 4) as usize;
        for px in p.data_mut()[..header].chunks_exact_mut(4) {
            px.copy_from_slice(&[0, 0, 0, 255]);
        }
        art.sprite(p, "partypanel", 2, 0, bounds([0, 0, 77, 39]), 1.);
        art.sprite(p, "battlelow", 0, 1, bounds([0, 0, 77, 39]), 0.91);
        art.sprite(p, "battlelow", 0, 6, bounds([2, 14, 12, 7]), 1.);
        art.sprite(p, "battlelow", 0, 7, bounds([2, 27, 12, 7]), 1.);
        for (n, (value, max)) in [(h.hp, h.max_hp), (h.mp, h.max_mp)].into_iter().enumerate() {
            let y = n as i32 * 13;
            art.sprite(p, "battlelow", 0, 8, bounds([5, 22 + y, 69, 2]), 1.);
            let width = meter(value, max);
            if width > 0 {
                art.sprite(
                    p,
                    "battlelow",
                    0,
                    if n == 0 && crate::pages::low_hp(value, max) {
                        11
                    } else if n == 0 {
                        10
                    } else {
                        14
                    },
                    bounds([5, 22 + y, width, 2]),
                    1.,
                );
            }
        }
        let smirk = self.feedback.visible.smirks[slot];
        if smirk.word.alpha == 0. {
            art.sprite(p, "battlelow", 0, 5, bounds([0, 116, 37, 11]), 1.);
        }
        let light = if target { self.glow } else { [0; 3] };
        if h.knocked_out() || subdued || light != [0; 3] {
            for px in p.data_mut().chunks_exact_mut(4) {
                if h.knocked_out() {
                    let gray =
                        ((u16::from(px[0]) + 2 * u16::from(px[1]) + u16::from(px[2])) / 7) as u8;
                    px[..3].fill(gray);
                } else if subdued {
                    let gray = (u16::from(px[0]) + 2 * u16::from(px[1]) + u16::from(px[2])) / 4;
                    for c in &mut px[..3] {
                        *c = ((*c as u16 * 2 + gray * 2 + 400) / 7) as u8;
                    }
                }
                for (c, v) in px[..3].iter_mut().zip(light) {
                    *c = c.saturating_add(v);
                }
            }
        }
        if let Some(art) = &self.smirk {
            art.draw(p, slot, smirk);
        }
        if let Some(n) = order.filter(|_| h.hp != 0) {
            art.sprite(
                p,
                "battlelow",
                0,
                if n == 0 { 17 } else { 18 },
                bounds([2, 40, 22, 12]),
                1.,
            );
            art.sprite(p, "battlelow", 0, 19 + n, bounds([8, 41, 10, 10]), 1.);
        }
        for (row, icon) in h
            .badges()
            .filter(|&icon| icon != 8 || self.smirk.is_none())
            .chain((smirk.badge && self.smirk.is_some()).then_some(8))
            .enumerate()
        {
            let badge = if matches!(icon, 0 | 1 | 5 | 8) {
                // Keep Sleep, Panic and KO opposite the turn number.
                bounds([61, 40, 16, 16])
            } else {
                bounds([3, 54 + 17 * row as i32, 16, 16])
            };
            art.sprite(p, "icon", 0, icon, badge, 1.);
        }
    }

    fn card_panel(
        &mut self,
        slot: usize,
        area: Box2,
        h: &Hero,
        order: Option<u16>,
        target: bool,
        subdued: bool,
    ) {
        let [x, y, w, height] = area;
        let ink = if subdued { 0xd8d8d8 } else { 0xffffff };
        self.card_art(slot, h, order, target, subdued);
        self.rect([x - 2, y - 2, w + 4, height + 4], 0xc6c5c6, 225);
        crate::iv_art::blit(&mut self.canvas, &self.card_pixels, area, 1.);
        self.iv_name([x + 3, y + 1, w - 6, 17], ink, &h.name, 0.5);
        for (row, v) in [h.hp, h.mp].into_iter().enumerate() {
            self.iv_number(
                [x + 65, y + 16 + row as i32 * 19, 42, 17],
                if row == 0 && crate::pages::low_hp(v, h.max_hp) {
                    0xff3931
                } else {
                    ink
                },
                &v.to_string(),
                1.,
            );
        }
        if self.feedback.visible.smirks[slot].word.alpha == 0. {
            self.iv_number(
                [x + 19, y + 166, 26, 14],
                0xffffff,
                &h.level.to_string(),
                1.,
            );
        }
    }

    fn fading_cards(&mut self, formation: Formation) {
        for i in 1..4 {
            let alpha = self.departing.alpha[i];
            if alpha == 0 {
                continue;
            }
            let Some(h) = self.departing.last[i].take() else {
                continue;
            };
            let area = formation.bounds(i, 0);
            self.card_panel(i, area, &h, None, false, false);
            self.departing.last[i] = Some(h);
            let [x, y, w, h] = area.map(|n| n as usize);
            for row in self
                .canvas
                .data_mut()
                .chunks_exact_mut(1280 * 4)
                .skip(y - 2)
                .take(h + 4)
            {
                for c in &mut row[4 * (x - 2)..4 * (x + w + 2)] {
                    *c = ((u16::from(*c) * u16::from(alpha) + 127) / 255) as u8;
                }
            }
        }
    }

    pub(super) fn battle_cards(&mut self, b: &Battle, formation: Formation) {
        let focus = b.command_actor();
        let mut frame = None;
        // Keep an interior vacancy visible when someone falls. Trailing
        // unoccupied positions stay clear of the battlefield.
        for positions in b.members.windows(2) {
            for slot in positions[0].0 + 1..positions[1].0 {
                let [x, y, w, h] = formation.bounds(slot, 0);
                self.art
                    .sprite(&mut self.canvas, "partypanel", 2, 0, [x, y, w, h], 0.55);
                self.art.sprite(
                    &mut self.canvas,
                    "battlelow",
                    0,
                    27,
                    [x + 7, y + h / 2 - 15, 96, 30],
                    1.,
                );
            }
        }
        self.fading_cards(formation);
        for (i, h) in &b.members {
            let i = *i;
            let actor = focus == Some(i);
            let target = b.target.is_some_and(|t| t.marked(i));
            let lift = (self.actor_motion.lift(i) * 8.).round() as i32;
            let area @ [x, y, w, _] = formation.bounds(i, lift);
            if actor {
                frame = Some(area);
            }
            let subdued = (focus.is_some() && !actor && b.target.is_none())
                || (b.mode == 31 && b.partner_acting());
            self.card_panel(i, area, h, b.order[i], target, subdued);
            match b.target {
                Some(crate::battle::AllyTarget::Single(_)) => {
                    self.hits.push((area, Intent::Ally(i)))
                }
                Some(crate::battle::AllyTarget::Group(_))
                    if target && b.keys.iter().any(|k| k.0 == Pad::A) =>
                {
                    self.hits.push((area, Intent::Key(Pad::A)))
                }
                _ => {}
            }
            // Native hit text is already composited with the effect.
            // Multi-hit results use the extended two-row layout instead.
            let anchor = x + (w - 128) / 2;
            let split = self.feedback.visible.labels[i + 4].is_some()
                || self.feedback.visible.damage[i + 4].amount != 0;
            if !split && self.impact_portrait(i, area) {
                continue;
            }
            for slot in [i, i + 4] {
                let label = self.feedback.visible.labels[slot];
                let damage = self.feedback.visible.damage[slot];
                if label.is_none() && damage.amount == 0 {
                    continue;
                }
                let (left, top, width, height, center) = if !split {
                    (anchor + 1, y + 96, 126, 58, y + 78)
                } else {
                    let upper = (slot == i) != self.feedback.visible.damage[i + 4].above;
                    let top = y + if upper { 54 } else { 109 };
                    (x + 23, top + 21, 82, 35, top + 10)
                };
                if let Some(label) = label {
                    let width = if split { 66 } else { w };
                    label.draw(
                        &self.art,
                        &mut self.canvas,
                        x + (w - width) / 2 + if split { 9 } else { 0 },
                        center,
                        width,
                    );
                }
                let area = [left, top, width, height];
                if damage.amount != 0
                    && !damage.draw(&self.art, &mut self.canvas, &mut self.number, area)
                {
                    self.text(
                        area,
                        if damage.amount < 0 { 0xff8866 } else { LIME },
                        41.,
                        &format!("{:+}", damage.amount),
                    );
                }
            }
        }
        // Keep the cut-in inside the existing portrait band. Leave all
        // four vitals, the battlefield and the partner's own HP visible.
        if let (Some(partner), Some(left)) =
            (&b.partner, b.partner_x.filter(|_| b.partner_acting()))
        {
            let key = self.art.guest_key(partner.id);
            if let Some(pic) = self.art.layer("stbustup", key, 1) {
                let area = formation.partner_bounds(left, pic.width(), pic.height());
                self.rect(area, 0xffffff, 255);
                self.art
                    .sprite(&mut self.canvas, "stbustup", key, 1, area, 1.);
                // The sliding face can sit under a different member's name.
                let [x, y, w, h] = area;
                self.rect([x, y + h - 22, w, 22], 0, 216);
                self.iv_name([x + 2, y + h - 21, w - 4, 19], LIME, &partner.name, 0.5);
                frame = Some(area);
            }
        }
        // Draw after the neighbouring cards so their edges never clip the glow.
        if let Some([x, y, w, h]) = frame {
            for (index, r) in [
                (75, [x - 9, y - 9, w + 18, 23]),
                (74, [x - 9, y + h - 14, w + 18, 23]),
                (76, [x - 9, y + 14, 10, h - 28]),
                (77, [x + w - 1, y + 14, 10, h - 28]),
            ] {
                self.art
                    .sprite(&mut self.canvas, "battlelow", 0, index, r, 1.);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn group_healing_has_no_movable_cursor_or_hit_on_an_unmarked_card() {
        use crate::battle::AllyTarget;
        let mut ui = Ui::new(None, 1.6).unwrap();
        let h = Hero {
            species: 0,
            smirk: false,
            ailments: 0,
            unit: 0,
            name: "Flynn".into(),
            hp: 65,
            max_hp: 138,
            mp: 25,
            max_mp: 80,
            level: 11,
        };
        let mut battle = Battle {
            members: (0..4).map(|slot| (slot, h.clone())).collect(),
            mode: 35,
            target: Some(AllyTarget::Group([1, 1, 0, 1])),
            keys: vec![Action(Pad::A, "OK")],
            ..Default::default()
        };
        let formation = Formation::new(708, true);
        let mut hits = |b: &Battle| {
            ui.hits.clear();
            ui.battle_cards(b, formation);
            std::array::from_fn(|i| {
                let [x, y, _, _] = formation.bounds(i, 0);
                ui.hit(((x + 50) as f32 / 1280., (y + 90) as f32 / 720.), false)
            })
        };
        let ok = Some(Intent::Key(Pad::A));
        assert_eq!(hits(&battle), [ok, ok, None, ok]);
        battle.keys.clear();
        assert_eq!(hits(&battle), [None; 4]);
        battle.mode = 34;
        battle.target = Some(AllyTarget::Single(1));
        assert_eq!(hits(&battle), [0, 1, 2, 3].map(|i| Some(Intent::Ally(i))));
    }
    #[test]
    fn knockout_fades_visually_and_never_owns_input_or_replaces_a_new_ally() {
        let mut ui = Ui::new(None, 1.6).unwrap();
        let mut hero = Hero {
            species: 426,
            smirk: false,
            ailments: 0x40,
            unit: 4,
            name: "Melchom".into(),
            hp: 0,
            max_hp: 91,
            mp: 52,
            max_mp: 92,
            level: 10,
        };
        let mut b = Battle {
            members: vec![(3, hero.clone())],
            ..Battle::default()
        };
        ui.departing.advance(&b, 0, |_| None);
        b.members.clear();
        b.target = Some(crate::battle::AllyTarget::Single(0));
        for t in 1..=5 {
            ui.departing.advance(&b, t, |_| Some(170));
        }
        assert_eq!(ui.departing.alpha[3], 170);
        let layout = Formation::new(708, true);
        ui.battle_cards(&b, layout);
        assert!(ui.hits.is_empty());
        let [x, y, _, _] = layout.bounds(3, 0);
        assert_eq!(
            ui.canvas.pixel(x as u32 + 4, y as u32 + 5).unwrap().alpha(),
            170
        );
        hero.hp = 50;
        hero.unit = 2;
        b.members.push((3, hero));
        assert!(ui.departing.advance(&b, 6, |_| Some(120)));
        assert_eq!(ui.departing.alpha, [0; 4]);
        assert!(ui.departing.last[3].is_none());
    }
    #[test]
    fn vitals_stay_inside_native_cutout() {
        assert_eq!(
            [meter(103, 103), meter(51, 102), meter(0, 0), meter(100, 1)],
            [64, 32, 0, 64]
        );
    }
    #[test]
    fn partner_crosses_only_the_portrait_band() {
        for bottom in [560, 708] {
            let group = Formation::new(bottom, true);
            for left in [296, 266, 241, 201, 120, 40] {
                let [x, y, w, h] = group.partner_bounds(left, 91, 145);
                assert!(x >= group.bounds(0, 0)[0] && x + w <= group.bounds(3, 0)[0] + W);
                assert_eq!(y, group.bounds(0, 0)[1] + 55);
                assert_eq!(y + h, group.base);
                assert!((145 * w - 91 * h).abs() <= 72);
            }
        }
    }

    #[test]
    fn a_low_left_aim_line_clears_even_the_raised_last_slot() {
        // Project a low target and the bend in its leader on the top screen.
        for aspect in [1.6, 5. / 3., 16. / 9., 21. / 9.] {
            let (width, height) = extent(aspect);
            let [x, y, w, _] = Formation::new(708, true).bounds(3, 8);
            let right = (width as i32 - 1280) / 2 + x + w + 9;
            let top = height as i32 - 720 + y - 9;
            // The top projection preserves the vertical scale of both axes.
            let marker = width as i32 / 2 - (200 - 126) * height as i32 / 240;
            let line_y = height as i32 * 147 / 240 + (right - marker).max(0) * 56 / 54;
            assert!(top > line_y);
        }
    }

    #[test]
    fn handoff_and_selection_keep_distinct_slots() {
        for partner in [false, true] {
            let formation = Formation::new(708, partner);
            for i in 0..4 {
                let [x, y, w, h] = formation.bounds(i, 0);
                assert!(x + w < formation.bounds(i + 1, 8)[0]);
                assert_eq!(y + h, 708);
                assert_eq!(formation.bounds(i, 8)[1], y - 8);
                assert!(y >= 486);
            }
            assert_eq!(formation.partner_y, partner.then_some(477));
        }
    }
}
