//! The model picker of one pane: the models the account offers, the effort, and one button. It changes that session only.

use super::kit::{C, L, P};
use super::sheet;
use crate::model::effort_name;
use crate::{Action, ModelSheet};
use rustcanvas::text::measure;
use rustcanvas::*;

const ROW_H: f32 = 52.0;

pub(super) fn draw(p: &mut P, s: &ModelSheet, left: f32, width: f32) {
    let v = p.ui.viewport;
    let c = p.c;
    let bottom = p.ui.insets.bottom;
    let Some(list) = &s.list else {
        let y = sheet(p, left, width, 150.0 + bottom);
        p.t("Model", left + 20.0, y + 18.0, 200.0, 17.0, true, c.fg, L);
        p.t(s.error.as_deref().unwrap_or("Asking the Mac…"), left + 20.0, y + 64.0, width - 40.0, 14.0, false, c.dim, L);
        return;
    };
    let shown: Vec<usize> = (0..list.len()).filter(|i| s.more || !list[*i].more).collect();
    let has_more = list.iter().any(|m| m.more);
    let rows = shown.len() + usize::from(has_more);
    let efforts = &list[s.pick].efforts;
    let chips_h = if efforts.is_empty() { 0.0 } else { 70.0 };
    let fixed = 78.0 + chips_h + 92.0 + bottom;
    let list_h = (rows as f32 * ROW_H).min(v.h - p.ui.insets.top - 24.0 - fixed);
    let y = sheet(p, left, width, fixed + list_h);
    p.t("Model", left + 20.0, y + 18.0, 200.0, 17.0, true, c.fg, L);
    p.t("For this session only. New sessions keep your default.", left + 20.0, y + 46.0, width - 40.0, 13.0, false, c.dim, L);

    let area = Rect::new(left, y + 72.0, width, list_h);
    let body = |p: &mut P, mut y: f32| {
        for &i in &shown {
            let m = &list[i];
            let on = i == s.pick;
            if on {
                p.fill(left + 10.0, y + 2.0, width - 20.0, ROW_H - 4.0, 12.0, c.raised);
            }
            p.t(&m.name, left + 20.0, y + 8.0, width - 70.0, 15.0, true, c.fg, L);
            p.t(&m.desc, left + 20.0, y + 29.0, width - 70.0, 12.5, false, c.dim, L);
            if on {
                p.ic("check", left + width - 44.0, y + 16.0, 20.0, c.cyan);
            }
            p.hit(left, y, width, ROW_H, &m.name, Action::PickModel(i));
            y += ROW_H;
        }
        if has_more {
            let word = if s.more { "Fewer models" } else { "More models" };
            p.t(word, left + 20.0, y + 16.0, width - 40.0, 14.0, true, c.cyan, L);
            p.hit(left, y, width, ROW_H, word, Action::MoreModels);
        }
    };
    let ink = p.c;
    p.ui.scroll_area_padded("models", area, 0.0, 0.0, rows as f32 * ROW_H, |ui, rect| {
        body(&mut P { ui, c: ink, draw: true }, rect.y);
    });

    let mut y = y + 72.0 + list_h + 8.0;
    if !efforts.is_empty() {
        p.t("Effort", left + 20.0, y, 100.0, 12.5, true, c.dim, L);
        let gap = 6.0;
        let cw = (width - 32.0 - gap * (efforts.len() - 1) as f32) / efforts.len() as f32;
        for (n, e) in efforts.iter().enumerate() {
            let x = left + 16.0 + n as f32 * (cw + gap);
            let on = s.effort.as_deref() == Some(e);
            p.boxed(x, y + 22.0, cw, 36.0, 10.0, if on { c.primary } else { c.surface }, c.line2);
            p.t(effort_name(e), x, y + 31.0, cw, 13.0, on, if on { c.on_primary } else { c.fg }, C);
            p.hit(x, y + 18.0, cw, 44.0, &format!("Effort {}", effort_name(e)), Action::PickEffort(e.clone()));
        }
        y += chips_h;
    }
    let level = s.effort.as_deref().map(|e| format!(" · {}", effort_name(e))).unwrap_or_default();
    let mut label = format!("Use {}{level}", list[s.pick].name);
    if measure(&label, 16.0, true) > width - 60.0 {
        label = "Use this model".into();
    }
    p.button(&label, left + 16.0, y + 8.0, width - 32.0, 52.0, true, Action::UseModel);
}
