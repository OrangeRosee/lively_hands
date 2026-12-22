// SPDX-License-Identifier: MIT
//! The mod's page on Options > Mods.

use crate::motion::Style;
use mod_api::*;

const STRENGTH: &str = "strength";

fn text(key: &str) -> (String, String) {
    (format!("option.lively_hands.{key}"), format!("option.lively_hands.{key}.tooltip"))
}

pub fn register(r: &mut dyn Registrar) {
    let toggle = |key: &str| {
        let (label, tooltip) = text(key);
        SettingSpec::toggle(key, label, true).tooltip(tooltip)
    };
    let (label, tooltip) = text(STRENGTH);
    let mut specs = vec![
        toggle("enabled"),
        SettingSpec::range(STRENGTH, label, 0.1, 2.0, 0.1, 1.0).tooltip(tooltip),
    ];
    specs.extend(["arms", "sway", "attack", "use", "draw", "consume", "travel", "walk", "jump", "sneak", "idle"].map(toggle));
    for spec in specs {
        // Refused only for a key or a range the mod itself got wrong.
        let _ = r.register_setting(spec);
    }
}

/// `None` while the mod is switched off on its page.
pub fn read(host: &dyn ClientHost) -> Option<Style> {
    let on = |key: &str| host.setting_bool(key).unwrap_or(true);
    on("enabled").then(|| Style {
        strength: host.setting_f64(STRENGTH).filter(|v| v.is_finite()).unwrap_or(1.0) as f32,
        attack: on("attack"),
        apply: on("use"),
        draw: on("draw"),
        walk: on("walk"),
        jump: on("jump"),
        sneak: on("sneak"),
        consume: on("consume"),
        travel: on("travel"),
        idle: on("idle"),
        arms: on("arms"),
        sway: on("sway"),
    })
}
