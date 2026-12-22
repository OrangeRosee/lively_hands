// SPDX-License-Identifier: MIT
//! Lively Hands: first-person hands that do what the player does.
//!
//! `moves` holds the moves, `motion` picks and plays them, `arms` knows how each item is held and
//! `game` where the game itself would have it; `stance` and `fit` are the geometry under them all.
//! `settings` is the mod's page. This file tells `motion` what the player does and draws its answer.
mod arms;
mod fit;
mod game;
mod motion;
mod moves;
mod settings;
mod stance;

use arms::{Grasp, Grip, Limb};
use fit::Fit;
use game::Act;
use mod_api::*;
use motion::{Aim, Ask, Drawn, Moment, Motion, Style};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

const MOD_ID: &str = "lively_hands";
const INSPECT: &str = "inspect";
const HANDS: [Hand; 2] = [Hand::Main, Hand::Off];

#[derive(Default)]
struct Live {
    motion: Motion,
    /// `None` leaves the hands to the game.
    style: Option<Style>,
    /// The player is invisible, and so are the arms.
    unseen: bool,
    /// A trident's spin, which the game poses in its own way.
    spinning: bool,
    /// How each item met so far is held.
    grips: HashMap<String, Grip>,
    /// The right and the left arm of the wide and of the slim model.
    parts: [[Option<ModelPart>; 2]; 2],
}

#[derive(Default)]
struct LivelyHands {
    live: Mutex<Live>,
}

/// What a hand holds.
struct Carried {
    stack: ItemStack,
    id: String,
    /// A crossbow with something in it.
    loaded: bool,
}

impl Carried {
    fn of(host: &dyn ClientHost, stack: ItemStack) -> Carried {
        let id = stack.item().id(host).to_string();
        let loaded = id == "minecraft:crossbow"
            && stack.components().is_some_and(|own| {
                matches!(own.as_nbt().get(&"minecraft:charged_projectiles".into()), Some(Tag::List(shots)) if !shots.is_empty())
            });
        Carried { stack, id, loaded }
    }

    /// What both hands hold by now, which the game may not show yet.
    fn both(host: &dyn ClientHost) -> [Option<Carried>; 2] {
        HANDS.map(|hand| host.local_held_stack(hand).map(|stack| Carried::of(host, stack)))
    }

    fn level(&self, enchantment: &str) -> u32 {
        self.stack.enchantments().iter().find(|(id, _)| id == enchantment).map_or(0, |(_, level)| *level)
    }
}

impl LivelyHands {
    /// Never held over a call into the game.
    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn grip(&self, host: &dyn ClientHost, id: &str) -> Grip {
        let known = self.live().grips.get(id).copied();
        known.unwrap_or_else(|| {
            let grip = grip(host, id);
            self.live().grips.insert(id.to_owned(), grip);
            grip
        })
    }

    fn draw_arm(&self, host: &dyn ClientHost, draw: &mut dyn BlockEntityDrawContext, limb: &Limb, left: bool, sprite: &str, slim: bool) {
        let (model, side) = (usize::from(slim), usize::from(left));
        // Taken out for the drawing, so that the lock isn't held over it.
        let kept = self.live().parts[model][side].take();
        let baked = || {
            let layer = host.bake_layer(if slim { "minecraft:player_slim#main" } else { "minecraft:player#main" })?;
            layer.get_child(if left { "left_arm" } else { "right_arm" }).cloned()
        };
        let Some(mut part) = kept.or_else(baked) else { return };
        let [x, y, z] = limb.at.map(|v| v * 16.0);
        part.set_pos(x, y, z);
        let [x, y, z] = limb.turns();
        part.set_rotation(x, y, z);
        [part.x_scale, part.y_scale, part.z_scale] = limb.scale;
        draw.model_part(&part, sprite, 0xFFFFFF);
        self.live().parts[model][side] = Some(part);
    }
}

/// Everything drawn until the next `pop` goes into the space `at`.
fn enter(draw: &mut dyn BlockEntityDrawContext, at: &Fit) {
    draw.push();
    draw.translate(at.t);
    let (axis, degrees) = at.about();
    draw.rotate_about(axis, degrees, [0.0; 3]);
    draw.scale([at.k; 3]);
}

/// An item as the game draws it in a hand.
fn draw_item(draw: &mut dyn BlockEntityDrawContext, stack: &ItemStack, left: bool) -> bool {
    let (context, seed) = if left { (ItemDisplayContext::FirstPersonLeftHand, 3) } else { (ItemDisplayContext::FirstPersonRightHand, 4) };
    draw.item(stack, context, None, seed)
}

/// What the player does this tick; `None` without a player.
fn watch(host: &dyn ClientHost) -> Option<Moment> {
    let entity = host.local_player()?.entity();
    let living = host.living(entity);
    let wet = entity.is_in_water(host).unwrap_or(false);
    let riding = entity.is_passenger(host).unwrap_or(false);
    let hands = Carried::both(host);
    Some(Moment {
        at: entity.position(host)?,
        yaw: entity.rotation(host).map_or(0.0, |[yaw, _]| yaw),
        grounded: host.local_is_on_ground(),
        sprinting: entity.is_sprinting(host).unwrap_or(false),
        sneaking: entity.is_crouching(host).unwrap_or(false),
        wet,
        swimming: host.local_is_swimming(),
        // The same pose, on dry land.
        crawling: !wet && entity.pose(host) == Some("swimming"),
        climbing: living.and_then(|living| living.is_climbing(host)).unwrap_or(false),
        gliding: host.local_is_fall_flying(),
        carried: riding || host.local_is_flying(),
        riding,
        asleep: living.and_then(|living| living.is_sleeping(host)).unwrap_or(false),
        dropping: host.mapping("key.drop").ok().flatten().is_some_and(|key| key.down),
        slot: host.local_selected_slot().unwrap_or(0),
        loaded: [0, 1].map(|i: usize| hands[i].as_ref().is_some_and(|held| held.loaded)),
        holds: hands.map(|held| held.map(|held| held.id)),
    })
}

/// How `id` is held, told by its item definition and the models under it.
fn grip(host: &dyn ClientHost, id: &str) -> Grip {
    let read = |id: &str, folder: &str| {
        let (space, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let file = Identifier::parse(&format!("{space}:{folder}/{path}.json")).ok()?;
        String::from_utf8(host.resource(PackType::ClientResources, &file)?).ok()
    };
    // A model and those above it.
    let family = |first: Option<&str>| {
        let (mut texts, mut next) = (Vec::new(), first.map(str::to_owned));
        // Far more than any model has above it; a pack's loop ends here too.
        for _ in 0..12 {
            let Some(text) = next.and_then(|model| read(&model, "models")) else { break };
            next = arms::named(&text, "parent").map(str::to_owned);
            texts.push(text);
        }
        texts
    };
    let definition = read(id, "items").unwrap_or_default();
    let [first, used] = arms::models(&definition);
    let texts = family(first);
    let raised = used.map(|used| family(Some(used))).filter(|texts| !texts.is_empty());
    Grip::new(Grasp::of(id, &definition, &texts), &texts, raised.as_deref())
}

/// What the game does with an item in this frame.
fn act(host: &dyn ClientHost, held: &Carried, off_hand: bool, using: Option<ItemUse>, partial: f32, spinning: bool) -> Act {
    let Some(using) = using else {
        return match held.id.as_str() {
            // Only the main hand turns a loaded crossbow aside.
            "minecraft:crossbow" if held.loaded && !off_hand => Act::Charged,
            "minecraft:crossbow" => Act::Free,
            _ if spinning => Act::Spinning,
            _ => Act::Free,
        };
    };
    let whole = using.ticks_used.saturating_add(using.ticks_remaining) as f32;
    let left = using.ticks_remaining as f32 - partial + 1.0;
    let ticks = whole - left;
    match held.stack.use_animation(host) {
        UseAnimation::Eat => Act::Meal { left, whole, sip: false },
        UseAnimation::Drink => Act::Meal { left, whole, sip: true },
        UseAnimation::Bow => Act::Drawing { ticks },
        UseAnimation::Crossbow if held.loaded => if off_hand { Act::Free } else { Act::Charged },
        UseAnimation::Crossbow => {
            Act::Cranking { ticks, whole: (25.0 - 5.0 * held.level("minecraft:quick_charge") as f32).max(1.0) }
        }
        UseAnimation::Trident => Act::Poised { ticks },
        UseAnimation::Brush => Act::Brushing { left },
        UseAnimation::Block if held.id != "minecraft:shield" => Act::Across,
        UseAnimation::TootHorn => Act::Tooting,
        UseAnimation::Spear => Act::Levelled,
        _ => Act::Steady,
    }
}

#[mod_api::horizon_mod]
impl Hooks for LivelyHands {
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        settings::register(r);
        r.register_key_mapping(
            KeyRegistration::new(INSPECT, "key.keyboard.i")
                .label("key.lively_hands.inspect")
                .category("key.category.lively_hands.main")
                .context(KeyConflictContext::InGame),
        );
    }

    fn client_resources_reloaded(&self, _host: &mut dyn ClientHost, _event: &mut ClientResourcesReloadedEvent) {
        // Another pack may hold things in another way.
        let mut live = self.live();
        live.grips.clear();
        live.parts = Default::default();
    }

    /// Only listens: the click goes on to the game as it was.
    fn interaction_key_mapping_triggered(&self, host: &mut dyn ClientHost, event: &mut InteractionKeyMappingTriggeredEvent) -> Flow {
        match event.key {
            InteractionKey::Attack => self.live().motion.attack(event.attempt == InteractionAttempt::Held),
            InteractionKey::Use => {
                let aim = match host.crosshair_target() {
                    Some(CrosshairTarget::Block { state, .. }) => Aim::Thing(state.block().id(&*host)),
                    Some(CrosshairTarget::Entity { .. }) => Aim::Being,
                    _ => Aim::Nothing,
                };
                self.live().motion.apply(event.hand == Hand::Off, aim);
            }
            _ => {}
        }
        Flow::Continue
    }

    fn client_tick_post(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
        let mut inspect = false;
        while host.consume_click(MOD_ID, INSPECT) {
            inspect = true;
        }
        let host = &*host;
        let style = settings::read(host);
        let paused = host.is_paused();
        let moment = if style.is_some() && !paused { watch(host) } else { None };
        let player = host.local_player().map(|player| player.entity());
        let unseen = player
            .and_then(|entity| host.living(entity))
            .zip(host.effect_key("minecraft:invisibility"))
            .is_some_and(|(living, effect)| living.effect(host, effect).is_some());
        let spinning = player.and_then(|entity| entity.pose(host)) == Some("spin_attack");
        let mut live = self.live();
        live.style = style;
        live.unseen = unseen;
        live.spinning = spinning;
        if inspect {
            live.motion.inspect();
        }
        match moment {
            Some(moment) => live.motion.tick(&moment),
            // A paused game keeps its picture.
            None if paused => {}
            None => live.motion = Motion::default(),
        }
    }

    fn render_hand(&self, host: &dyn ClientHost, event: &mut RenderHandEvent<'_, '_>) -> Flow {
        let (render, draw) = (&mut *event.render, &mut *event.draw);
        // Another mod's pose of the hand, which is kept.
        let theirs = Fit::from_angles(render.translation, render.rotation, render.scale);
        let off_hand = render.hand == Hand::Off;
        let (style, unseen, spinning, ahead) = {
            let live = self.live();
            let Some(style) = live.style.filter(|_| theirs.sane()) else { return Flow::Continue };
            (style, live.unseen, live.spinning, live.motion.ahead(off_hand, render.partial))
        };

        // The game shows what the hand held a moment ago; some moves can't wait for it.
        let shown = render.stack.map(|stack| Carried::of(host, stack.clone()));
        let mut hands = Carried::both(host);
        let used = host.local_item_use().zip(host.local_item_in_use()).map(|(using, stack)| (using, Carried::of(host, stack)));
        let lone = game::alone(
            [0, 1].map(|i: usize| hands[i].as_ref().map(|held| (held.id.as_str(), held.loaded))),
            used.as_ref().map(|(using, held)| (usize::from(using.hand == Hand::Off), held.id.as_str())),
        );
        let what = |held: &Option<Carried>| held.as_ref().map(|held| (held.id.clone(), held.loaded));
        let actual = hands[usize::from(off_hand)].take();
        let ahead = ahead && what(&actual) != what(&shown);
        let held = if ahead { actual } else { shown };

        let left = host.gui_options().main_hand_left != off_hand;
        let skin = host.local_player_arm_skin();
        let slim = skin.is_some_and(|(_, slim)| slim);
        let using = used.map(|(using, _)| using).filter(|using| using.hand == render.hand);
        let grip = held.as_ref().map_or_else(Grip::bare, |held| self.grip(host, &held.id));
        let answer = self.live().motion.show(
            &Style { arms: style.arms && skin.is_some(), ..style },
            &Ask {
                off_hand,
                left,
                partial: render.partial,
                swing: render.swing,
                lowered: render.equip,
                item: held.as_ref().map(|held| held.id.as_str()),
                grip: &grip,
                act: held.as_ref().map_or(Act::Free, |held| act(host, held, off_hand, using, render.partial, spinning)),
                alone: lone == Some(usize::from(off_hand)),
                ahead,
                loyal: held.as_ref().is_some_and(|held| held.level("minecraft:loyalty") > 0),
                rides: held.as_ref().is_some_and(|held| held.level("minecraft:riptide") > 0),
                slim,
                pitch: render.interpolated_pitch,
            },
        );

        enter(draw, &theirs);
        if let (Some((sprite, slim)), false) = (skin, unseen) {
            for (limb, left) in [(answer.arm, left), (answer.other, !left)] {
                if let Some(limb) = limb {
                    self.draw_arm(host, draw, &limb, left, sprite, slim);
                }
            }
        }
        let arrow = answer.arrow.zip(Identifier::parse("minecraft:arrow").ok().and_then(|id| host.item_key(&id)));
        if let Some((at, arrow)) = arrow {
            enter(draw, &at);
            draw_item(draw, &ItemStack::of(arrow), !left);
            draw.pop();
        }
        let flow = match (answer.item, &held) {
            (Drawn::Posed(pose), _) => {
                let pose = theirs.of(pose);
                (render.translation, render.rotation, render.scale) = (pose.t, pose.angles(), pose.k);
                Flow::Continue
            }
            (Drawn::Ours { at, stretch, held: point }, Some(held)) => {
                enter(draw, &at);
                draw.translate(point);
                draw.scale(stretch);
                draw.translate(point.map(|v| -v));
                let drawn = draw_item(draw, &held.stack, left);
                draw.pop();
                if drawn { Flow::Cancel } else { Flow::Continue }
            }
            (Drawn::Nothing, _) => Flow::Cancel,
            _ => Flow::Continue,
        };
        draw.pop();
        flow
    }
}
