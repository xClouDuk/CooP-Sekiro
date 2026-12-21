//! Multi-phase boss table and the classification of "a boss entity went away" signals
//! (docs/SPEC-BOSS-PHASES.md, 2026-10-24, research pass).
//!
//! EMEVD calls HandleBossDefeat (HBD, `0x689260`) once per boss after the LAST phase, with
//! the encounter's main entity (not the chr that died). Exception: Emma fires an HBD before
//! Isshin Ashina in the same encounter. Our fallbacks that treated "the phase entity is dead /
//! gone" as the kill (gauge off, `recent_gauge`, spectate's `boss_dead`) ask `classify` /
//! `encounter_of` here instead. Pure, unit tested. Minibosses are not in the table: they keep
//! the v7.10 mini path (no HBD; dead at gauge off = defeated).
//!
//! Marks: [VERIFIED] = from the EMEVD dump (thefifthmatt SoulsRandomizers, SoulSplitter);
//! [ARV] = research only, no live log yet; [LIVE] still open: Guardian Ape gauge + 11700800
//! at the fake death, Sword Saint gauge-off gap, Monkeys gauge entity, Headless Ape gauges.

use std::sync::atomic::{AtomicI32, Ordering};

/// One boss fight (all its phases / helpers).
pub struct Encounter {
    pub name: &'static str,
    /// Every entity of the fight, phase order, helpers included.
    pub entities: &'static [i32],
    /// Entities that can still be the fight's last (their going away may be the kill).
    pub final_entities: &'static [i32],
    /// The entity the last HBD names (0 = none).
    pub hbd_final: i32,
    /// Entities whose HBD is only a phase end (Emma).
    pub hbd_intermediate: &'static [i32],
    pub defeat_flag: u32,
    pub phase_flags: &'static [u32],
    /// Scripted loss (tutorial Genichiro): no spectating.
    pub scripted_loss: bool,
    /// True for dream/illusion-realm encounters that warp the victor out of the arena on defeat
    /// (Folding Screen Monkeys, Divine Dragon), so spectating players follow to the victor's block
    /// instead of returning to the pre-warp death spot.
    #[allow(dead_code)]
    pub no_arena_return: bool,
    /// True when the encounter's Phase 1 ends with a scripted fake death on the same entity before
    /// standing back up for Phase 2 (Guardian Ape `1700800`).
    pub fake_death: bool,
    /// Primary `ItemLotParam` reward row awarded on boss defeat (0 if none / multi-ending).
    pub reward_lot: i32,
    /// Strictly post-defeat-only Idol unlock flag (`BonfireWarpParam::eventflagId`, 0 if none).
    pub post_defeat_idol_flag: u32,
    /// Event flags that strictly prove this boss was already defeated in the current NG cycle.
    pub downstream_flags: &'static [u32],
}

pub static ENCOUNTERS: &[Encounter] = &[
    // [VERIFIED] 1000800 -> 1000810 (event 11005812: gauge moves to 1000810); final deathblow
    // on 1000810 sets 11000800, 5.33 s later HBD(1000800) + 9302.
    Encounter {
        name: "Lady Butterfly",
        entities: &[1000800, 1000810],
        final_entities: &[1000810],
        hbd_final: 1000800,
        hbd_intermediate: &[],
        defeat_flag: 9302,
        phase_flags: &[11005802, 11005812, 11005641],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2030,
        post_defeat_idol_flag: 0,
        downstream_flags: &[],
    },
    // [VERIFIED]
    Encounter {
        name: "Gyoubu",
        entities: &[1100800],
        final_entities: &[1100800],
        hbd_final: 1100800,
        hbd_intermediate: &[],
        defeat_flag: 9301,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2000,
        post_defeat_idol_flag: 11_100_007,
        downstream_flags: &[9303, 8301, 8302, 8305],
    },
    // [VERIFIED]
    Encounter {
        name: "Genichiro (castle)",
        entities: &[1110800, 1110801],
        final_entities: &[1110801],
        hbd_final: 1110801,
        hbd_intermediate: &[],
        defeat_flag: 9303,
        phase_flags: &[11115803, 11115802],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2080,
        post_defeat_idol_flag: 11_110_003,
        downstream_flags: &[8301, 8302, 8305, 9308, 9316],
    },
    // [VERIFIED] scripted loss, no HBD.
    Encounter {
        name: "Tutorial Genichiro",
        entities: &[1120800],
        final_entities: &[1120800],
        hbd_final: 0,
        hbd_intermediate: &[],
        defeat_flag: 11120801,
        phase_flags: &[],
        scripted_loss: true,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 0,
        post_defeat_idol_flag: 0,
        downstream_flags: &[],
    },
    // [VERIFIED] same entity, 2 phases.
    Encounter {
        name: "Great Shinobi Owl",
        entities: &[1110850],
        final_entities: &[1110850],
        hbd_final: 1110850,
        hbd_intermediate: &[],
        defeat_flag: 9308,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2090,
        post_defeat_idol_flag: 0,
        downstream_flags: &[8302, 9309, 9310, 9312],
    },
    // [VERIFIED] ONE encounter: Emma's HBD (9315) is intermediate, Isshin Ashina's is final.
    Encounter {
        name: "Emma / Isshin Ashina",
        entities: &[1110900, 1110920],
        final_entities: &[1110920],
        hbd_final: 1110920,
        hbd_intermediate: &[1110900],
        defeat_flag: 9316,
        phase_flags: &[9315, 11110900],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 0,
        post_defeat_idol_flag: 0,
        downstream_flags: &[],
    },
    // [VERIFIED] Genichiro's end sets 9311, 6811, 11120830 without HBD; gauge-off gap [ARV].
    Encounter {
        name: "Sword Saint Isshin",
        entities: &[1120830, 1120860],
        final_entities: &[1120860],
        hbd_final: 1120860,
        hbd_intermediate: &[],
        defeat_flag: 9312,
        phase_flags: &[9311, 6811, 11120830],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 0,
        post_defeat_idol_flag: 0,
        downstream_flags: &[],
    },
    // [VERIFIED]
    Encounter {
        name: "Corrupted Monk",
        entities: &[1500800],
        final_entities: &[1500800],
        hbd_final: 1500800,
        hbd_intermediate: &[],
        defeat_flag: 9306,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2050,
        post_defeat_idol_flag: 11_500_003,
        downstream_flags: &[],
    },
    // [VERIFIED] HBD after the headless phase. Never list 11700800: it may be set at the fake
    // death [ARV]. Helper 1700801.
    Encounter {
        name: "Guardian Ape",
        entities: &[1700800, 1700801],
        final_entities: &[1700800],
        hbd_final: 1700800,
        hbd_intermediate: &[],
        defeat_flag: 9304,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: true,
        reward_lot: 2010,
        post_defeat_idol_flag: 11_700_003,
        downstream_flags: &[9307],
    },
    // [VERIFIED] entities, [ARV] two gauges (second ape 1700852).
    Encounter {
        name: "Headless Ape",
        entities: &[1700850, 1700852, 1700851],
        final_entities: &[1700850, 1700852, 1700851],
        hbd_final: 1700850,
        hbd_intermediate: &[],
        defeat_flag: 9307,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2015,
        post_defeat_idol_flag: 0,
        downstream_flags: &[],
    },
    // [VERIFIED] monkey "deaths" are captures; the gauge holder 2000800 is the last entity [ARV].
    Encounter {
        name: "Folding Screen Monkeys",
        entities: &[2000801, 2000802, 2000803, 2000804, 2000800],
        final_entities: &[2000800],
        hbd_final: 2000800,
        hbd_intermediate: &[],
        defeat_flag: 9305,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: true,
        fake_death: false,
        reward_lot: 2020,
        post_defeat_idol_flag: 12_000_004,
        downstream_flags: &[],
    },
    // [VERIFIED]
    Encounter {
        name: "Owl (Father)",
        entities: &[1000900, 1000901],
        final_entities: &[1000900],
        hbd_final: 1000900,
        hbd_intermediate: &[],
        defeat_flag: 9317,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2100,
        post_defeat_idol_flag: 0,
        downstream_flags: &[],
    },
    // [VERIFIED] 3 phases, same entity.
    Encounter {
        name: "Demon of Hatred",
        entities: &[1100900],
        final_entities: &[1100900],
        hbd_final: 1100900,
        hbd_intermediate: &[],
        defeat_flag: 9313,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2040,
        post_defeat_idol_flag: 0,
        downstream_flags: &[],
    },
    // [VERIFIED] 3 lives, illusions 2500851/853/854.
    Encounter {
        name: "True Corrupted Monk",
        entities: &[2500850, 2500851, 2500853, 2500854],
        final_entities: &[2500850],
        hbd_final: 2500850,
        hbd_intermediate: &[],
        defeat_flag: 9309,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: false,
        fake_death: false,
        reward_lot: 2060,
        post_defeat_idol_flag: 0,
        downstream_flags: &[8302, 9310, 9312],
    },
    // [VERIFIED] scripted.
    Encounter {
        name: "Divine Dragon",
        entities: &[2500800],
        final_entities: &[2500800],
        hbd_final: 2500800,
        hbd_intermediate: &[],
        defeat_flag: 9310,
        phase_flags: &[],
        scripted_loss: false,
        no_arena_return: true,
        fake_death: false,
        reward_lot: 2070,
        post_defeat_idol_flag: 0,
        downstream_flags: &[8302, 9312],
    },
];

/// The encounter `entity` belongs to (any member, helpers included).
pub fn encounter_of(entity: i32) -> Option<&'static Encounter> {
    if entity <= 0 {
        return None;
    }
    ENCOUNTERS.iter().find(|e| e.entities.contains(&entity))
}

/// Same table row.
pub fn same_encounter(a: &Encounter, b: &Encounter) -> bool {
    std::ptr::eq(a, b)
}

/// What the game showed us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sig {
    /// HandleBossDefeat(entity).
    Hbd(i32),
    /// The boss gauge went away from `entity`.
    GaugeOff { entity: i32, chr_dead_or_gone: bool },
    /// The gauge moved from one entity to another (-1 = none known).
    GaugeSwitch { from: i32, to: i32 },
    /// An event flag turned on.
    FlagOn(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The fight is won (the entity the friend is told about).
    Defeated(i32),
    /// A phase is over, the fight goes on.
    PhaseEnd,
    /// Nothing ended (gauge moved, or the final phase's death awaits its HBD).
    FightGoesOn,
    /// A miniboss (not in the table) died.
    MiniDefeated,
    /// The boss is alive and its gauge left: a retreat.
    Retreat,
    Unknown,
}

/// `flag_on`: the live event flags (tests pass a closure).
pub fn classify(sig: Sig, flag_on: &dyn Fn(u32) -> bool) -> Verdict {
    match sig {
        Sig::Hbd(e) => match encounter_of(e) {
            Some(enc) if enc.hbd_intermediate.contains(&e) => Verdict::PhaseEnd,
            // The final entity, a boss not in the table, or another member of a table boss
            // (not expected): the old behaviour, a defeat.
            _ => Verdict::Defeated(e),
        },
        Sig::FlagOn(f) => {
            if let Some(enc) = ENCOUNTERS.iter().find(|e| e.defeat_flag == f) {
                Verdict::Defeated(final_entity(enc))
            } else if ENCOUNTERS.iter().any(|e| e.phase_flags.contains(&f)) {
                Verdict::PhaseEnd
            } else {
                Verdict::Unknown
            }
        }
        Sig::GaugeOff { entity, chr_dead_or_gone } => match encounter_of(entity) {
            None if chr_dead_or_gone => Verdict::MiniDefeated,
            None => Verdict::Retreat,
            Some(enc) if flag_on(enc.defeat_flag) => Verdict::Defeated(final_entity(enc)),
            Some(enc) if !enc.final_entities.contains(&entity) => Verdict::PhaseEnd,
            // The last phase died: its HBD follows within ~7 s.
            Some(_) if chr_dead_or_gone => Verdict::FightGoesOn,
            Some(_) => Verdict::Retreat,
        },
        Sig::GaugeSwitch { from, to } => {
            if from <= 0 || to <= 0 {
                return Verdict::FightGoesOn;
            }
            match (encounter_of(from), encounter_of(to)) {
                (Some(a), Some(b)) if same_encounter(a, b) => Verdict::FightGoesOn,
                _ => Verdict::Unknown,
            }
        }
    }
}

/// The entity a defeat of `enc` is reported with.
fn final_entity(enc: &Encounter) -> i32 {
    if enc.hbd_final > 0 { enc.hbd_final } else { enc.entities[0] }
}

/// True when `entity` is a multi-phase boss's intermediate form (not final and belonging to an
/// encounter with explicit `phase_flags`, e.g. Lady Butterfly P1 `1000800`, Castle Genichiro
/// `1110800`, Emma `1110900`, Sword Saint Genichiro `1120830`).
pub fn is_intermediate_phase(entity: i32) -> bool {
    encounter_of(entity).is_some_and(|e| !e.phase_flags.is_empty() && !e.final_entities.contains(&entity))
}

/// For a multi-phase boss's second entity (`1000810`, `1110801`, `1110920`, `1120860`), returns the
/// prior phase entity id (`1000800`, `1110800`, `1110900`, `1120830`).
pub fn prior_phase_of(entity: i32) -> Option<i32> {
    encounter_of(entity).and_then(|e| {
        (!e.phase_flags.is_empty() && e.final_entities.contains(&entity))
            .then(|| e.entities.first().copied())
            .flatten()
            .filter(|&p| p != entity)
    })
}

/// True when `entity` ends Phase 1 via a scripted fake death on the same entity before
/// reviving for Phase 2 (Guardian Ape `1700800`).
pub fn has_fake_death(entity: i32) -> bool {
    encounter_of(entity).is_some_and(|e| e.fake_death && e.final_entities.contains(&entity))
}

/// True for Folding Screen Monkeys capture targets (`2000801..=2000804`), which joiners
/// can stealth-deathblow just like the host.
pub fn is_stealth_boss_member(entity: i32) -> bool {
    matches!(entity, 2000801..=2000804)
}

/// True for Folding Screen Monkeys' invisible controller (`2000800`) and monkey targets
/// (`2000801..=2000804`, including the Invisible Monkey `2000804`) whose Draw bit must not be
/// forced on blindly.
pub fn is_invisible_gauge_or_monkey(entity: i32) -> bool {
    matches!(entity, 2000800..=2000804)
}

/// Known single-life miniboss entity IDs (`NPC_DEATHBLOWS == 1`) that should be treated as
/// minibosses rather than ordinary mobs across scaling, ownership, life sync, spectate, and drops:
/// - `1110440`: Blazing Bull
/// - `2500570`: Sakura Bull of the Palace
/// - `2000400`: Armored Warrior
/// - `2500406`: Okami Leader Shizu
/// - `1110660`: Headless (Ashina Castle moat, underwater)
/// - `2500550 | 2500551`: Headless + Illusion Twin (Fountainhead Palace lake, underwater)
pub fn is_known_single_life_miniboss(entity: i32) -> bool {
    matches!(entity, 1110440 | 2500570 | 2000400 | 2500406 | 1110660 | 2500550 | 2500551)
}

/// True when `entity` belongs to a main boss encounter or is a known single-life miniboss.
pub fn is_boss_or_miniboss_entity(entity: i32) -> bool {
    encounter_of(entity).is_some() || is_known_single_life_miniboss(entity)
}

/// Returns the primary boss entity for pre-loaded Phase-2 companions, illusions, or helpers
/// that sit dormant off-arena / at full HP during Phase 1.
pub fn phase2_companion_of(entity: i32) -> Option<i32> {
    match entity {
        1700852 | 1700851 => Some(1700850),
        1000901 => Some(1000900),
        2500851 | 2500853 | 2500854 => Some(2500850),
        1700801 => Some(1700800),
        _ => None,
    }
}

/// Pure predicate: `entity` is a dormant Phase-2 companion/illusion whose primary boss still
/// has all starting lives intact (`primary_full_lives`) and whose own entity is untouched.
pub fn is_dormant_companion(entity: i32, active_gauge: Option<i32>, primary_full_lives: bool, self_untouched: bool) -> bool {
    phase2_companion_of(entity).is_some() && active_gauge != Some(entity) && primary_full_lives && self_untouched
}

/// Pure predicate: `entity` is a pre-loaded later phase whose prior phase is still alive and whose
/// own boss gauge is not active yet (e.g. Lady Butterfly `1000810` hidden under the floor during P1).
pub fn is_dormant_phase(entity: i32, active_gauge: Option<i32>, prior_alive: bool) -> bool {
    prior_phase_of(entity).is_some() && active_gauge != Some(entity) && prior_alive
}

static PEER_ACTIVE_BOSSES: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];

/// Publishes up to 4 active boss entity IDs currently fought by connected peers so
/// `dormant_phase_now` never treats an active peer boss (e.g. Phase-2 Way of Tomoe) as dormant.
pub fn set_peer_active_bosses(entities: &[i32]) {
    let mut i = 0;
    for &ent in entities {
        if ent > 0 && i < PEER_ACTIVE_BOSSES.len() {
            PEER_ACTIVE_BOSSES[i].store(ent, Ordering::Release);
            i += 1;
        }
    }
    while i < PEER_ACTIVE_BOSSES.len() {
        PEER_ACTIVE_BOSSES[i].store(0, Ordering::Release);
        i += 1;
    }
}

/// True when any connected peer is currently reporting `entity` as an active boss.
pub fn is_peer_active_boss(entity: i32) -> bool {
    entity > 0 && PEER_ACTIVE_BOSSES.iter().any(|a| a.load(Ordering::Acquire) == entity)
}

/// Pure predicate: `entity` is an intermediate phase of an encounter and a connected peer is
/// already actively fighting a later/final phase of that same encounter.
pub fn is_peer_in_later_phase(entity: i32, peer_active: impl Fn(i32) -> bool) -> bool {
    if !is_intermediate_phase(entity) {
        return false;
    }
    encounter_of(entity)
        .is_some_and(|enc| enc.final_entities.iter().any(|&f| f != entity && peer_active(f)))
}

/// Live query using `PEER_ACTIVE_BOSSES`: true when a connected peer is already fighting a later
/// phase of `entity`'s encounter (e.g. peer fighting Sword Saint Isshin `1120860` while our local
/// Genichiro `1120830` is still standing).
pub fn peer_in_later_phase_now(entity: i32) -> bool {
    is_peer_in_later_phase(entity, is_peer_active_boss)
}

/// Live query: whether `entity` is currently a dormant later-phase boss (`1000810`, `1110801`,
/// `1110920`, `1120860`) or a dormant Phase-2 companion/illusion (`1700852`, `1000901`, `2500851`..`854`).
pub fn dormant_phase_now(entity: i32) -> bool {
    let prior = prior_phase_of(entity);
    let companion = phase2_companion_of(entity);
    if prior.is_none() && companion.is_none() {
        return false;
    }
    if is_peer_active_boss(entity) {
        return false;
    }
    let gauge = crate::game::boss_state().map(|b| b.entity);
    if let Some(prior) = prior {
        let prior_alive = crate::game::chr_by_entity_id(prior)
            .and_then(|c| c.hp())
            .is_some_and(|hp| hp > 0);
        return is_dormant_phase(entity, gauge, prior_alive);
    }
    if let Some(primary) = companion {
        let primary_full_lives = crate::game::chr_by_entity_id(primary).is_some_and(|c| {
            let lives0 = crate::livesync::lives0_of(c);
            let lives = crate::livesync::read_data(c).map(|d| d.4);
            lives0 >= 2 && lives.is_some_and(|l| l >= lives0)
        });
        let self_untouched = crate::game::chr_by_entity_id(entity).is_none_or(|c| {
            crate::livesync::read_data(c).is_none_or(|(_, hp, max_hp, _, _)| max_hp <= 0 || hp >= max_hp)
        });
        return is_dormant_companion(entity, gauge, primary_full_lives, self_untouched);
    }
    false
}

/// True if `flag` is an explicit phase-transition flag listed in `ENCOUNTERS`.
pub fn is_phase_flag(flag: u32) -> bool {
    ENCOUNTERS.iter().any(|e| e.phase_flags.contains(&flag))
}

/// True for per-encounter phase-transition flags or individual Folding Screen Monkeys capture
/// flags (`12000801..=12000804`) that must stay local to each machine's own EMEVD progression
/// rather than syncing mid-fight over the network.
pub fn is_local_phase_flag(id: u32) -> bool {
    matches!(id, 12_000_801..=12_000_804)
        || ENCOUNTERS
            .iter()
            .any(|e| e.phase_flags.contains(&id) && !crate::world::STORY_PHASE.contains(&id))
}

/// Persistent Group-1 entity flags (`10_000_000 + entity`) and non-story phase flags that must
/// remain off whenever `enc.defeat_flag` is false so an interrupted co-op fight can never leave
/// a boss stuck in an unkillable Phase-2 loop in solo or co-op play.
pub fn undefeated_boss_stale_flags(enc: &Encounter) -> Vec<u32> {
    if enc.scripted_loss {
        return Vec::new();
    }
    let extra = usize::from(enc.defeat_flag == 9307);
    let mut flags = Vec::with_capacity(enc.entities.len() + enc.phase_flags.len() + extra);
    for &entity in enc.entities {
        if entity > 0 {
            flags.push(10_000_000u32 + entity as u32);
        }
    }
    for &pf in enc.phase_flags {
        if !crate::world::STORY_PHASE.contains(&pf) {
            flags.push(pf);
        }
    }
    if enc.defeat_flag == 9307 {
        flags.push(9314);
    }
    flags.sort_unstable();
    flags.dedup();
    flags
}

/// Persistent Group-1 flag (`10_000_000 + hbd_final`) for an encounter's primary boss entity.
pub fn primary_entity_flag(enc: &Encounter) -> Option<u32> {
    (!enc.scripted_loss && enc.hbd_final > 0).then(|| 10_000_000u32 + enc.hbd_final as u32)
}

/// True when an encounter with `defeat_flag` ON is missing its persistent entity-defeat flag
/// (`10_000_000 + hbd_final`) and needs it completed rather than un-killing the boss.
pub fn needs_entity_flag_completion(defeat_flag_on: bool, primary_entity_on: Option<bool>) -> bool {
    defeat_flag_on && primary_entity_on == Some(false)
}

/// True when an undefeated encounter is strictly proven defeated in the current NG cycle
/// (e.g. after v1.4.2.1 cleared `93xx`):
/// - A post-defeat-only Idol flag (`11100007`, `11110003`, `11700003`, `12000004`, `11500003`) is ON,
/// - Any downstream story/boss flag is ON, or
/// - On NG0 (`ng_cycle == Some(0)`), the player owns that boss's Memory or Remnant.
pub fn proven_defeated_in_cycle(
    ng_cycle: Option<u32>,
    post_idol_on: bool,
    any_downstream_on: bool,
    owns_memory_or_remnant: bool,
) -> bool {
    post_idol_on || any_downstream_on || (ng_cycle == Some(0) && owns_memory_or_remnant)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: u32) -> bool {
        false
    }

    #[test]
    fn butterfly_hbd_defeats_and_the_gauge_switch_goes_on() {
        assert_eq!(classify(Sig::Hbd(1000800), &none), Verdict::Defeated(1000800));
        assert_eq!(classify(Sig::GaugeSwitch { from: 1000800, to: 1000810 }, &none), Verdict::FightGoesOn);
        // A gauge going to or from nothing known is the same fight.
        assert_eq!(classify(Sig::GaugeSwitch { from: 1000800, to: -1 }, &none), Verdict::FightGoesOn);
        assert_eq!(classify(Sig::GaugeSwitch { from: -1, to: 1000810 }, &none), Verdict::FightGoesOn);
    }

    #[test]
    fn sword_saint_genichiro_end_is_a_phase_end() {
        // Gauge off on Genichiro with 9312 off: phase end, not a kill.
        assert_eq!(
            classify(Sig::GaugeOff { entity: 1120830, chr_dead_or_gone: true }, &none),
            Verdict::PhaseEnd
        );
        assert_eq!(classify(Sig::FlagOn(9311), &none), Verdict::PhaseEnd);
        assert_eq!(classify(Sig::FlagOn(9312), &none), Verdict::Defeated(1120860));
    }

    #[test]
    fn emma_hbd_is_intermediate_isshin_final() {
        assert_eq!(classify(Sig::Hbd(1110900), &none), Verdict::PhaseEnd);
        assert_eq!(classify(Sig::Hbd(1110920), &none), Verdict::Defeated(1110920));
        assert_eq!(encounter_of(1110900).map(|e| e.name), encounter_of(1110920).map(|e| e.name));
    }

    #[test]
    fn genichiro_castle_phase_one_gone_is_a_phase_end() {
        assert_eq!(
            classify(Sig::GaugeOff { entity: 1110800, chr_dead_or_gone: true }, &none),
            Verdict::PhaseEnd
        );
    }

    #[test]
    fn guardian_ape_fake_death_waits_for_the_defeat_flag() {
        let off = |f: u32| f != 9304;
        let on = |_: u32| true;
        let sig = Sig::GaugeOff { entity: 1700800, chr_dead_or_gone: true };
        assert_eq!(classify(sig, &off), Verdict::FightGoesOn);
        assert_eq!(classify(sig, &on), Verdict::Defeated(1700800));
        // Alive and the gauge left: a retreat.
        assert_eq!(classify(Sig::GaugeOff { entity: 1700800, chr_dead_or_gone: false }, &off), Verdict::Retreat);
        // 11700800 may be set at the fake death: not a signal.
        assert_eq!(classify(Sig::FlagOn(11700800), &none), Verdict::Unknown);
    }

    #[test]
    fn monkeys_captures_are_phase_ends() {
        assert_eq!(
            classify(Sig::GaugeOff { entity: 2000802, chr_dead_or_gone: true }, &none),
            Verdict::PhaseEnd
        );
    }

    #[test]
    fn minibosses_keep_the_v710_path() {
        assert_eq!(
            classify(Sig::GaugeOff { entity: 1000999, chr_dead_or_gone: true }, &none),
            Verdict::MiniDefeated
        );
        assert_eq!(classify(Sig::GaugeOff { entity: 1000999, chr_dead_or_gone: false }, &none), Verdict::Retreat);
        assert_eq!(classify(Sig::Hbd(1000999), &none), Verdict::Defeated(1000999));
    }

    #[test]
    fn helpers_belong_to_their_encounter() {
        let a = encounter_of(1700852).unwrap();
        let b = encounter_of(1700850).unwrap();
        assert!(same_encounter(a, b));
        assert!(same_encounter(encounter_of(1700801).unwrap(), encounter_of(1700800).unwrap()));
        assert!(encounter_of(0).is_none() && encounter_of(-1).is_none());
    }

    #[test]
    fn the_table_is_consistent() {
        for e in ENCOUNTERS {
            assert!(!e.entities.is_empty(), "{}", e.name);
            assert!(e.final_entities.iter().all(|f| e.entities.contains(f)), "{}", e.name);
            assert!(e.hbd_intermediate.iter().all(|f| e.entities.contains(f)), "{}", e.name);
            for &m in e.entities {
                assert!(same_encounter(encounter_of(m).unwrap(), e), "{} entity {m} shared", e.name);
            }
        }
        assert!(encounter_of(1120800).is_some_and(|e| e.scripted_loss));
    }

    #[test]
    fn no_arena_return_marks_only_monkeys_and_divine_dragon() {
        assert_eq!(encounter_of(2000800).map(|e| e.no_arena_return), Some(true));
        assert_eq!(encounter_of(2000801).map(|e| e.no_arena_return), Some(true));
        assert_eq!(encounter_of(2500800).map(|e| e.no_arena_return), Some(true));
        for e_id in [1100800, 1110801, 1120860, 1100900, 1000810, 1700800, 2500850] {
            assert_eq!(encounter_of(e_id).map(|e| e.no_arena_return), Some(false), "boss {e_id}");
        }
    }

    #[test]
    fn phase_helpers_identify_intermediate_and_dormant_phases() {
        assert!(is_intermediate_phase(1000800));
        assert!(is_intermediate_phase(1110800));
        assert!(is_intermediate_phase(1110900));
        assert!(is_intermediate_phase(1120830));
        assert!(!is_intermediate_phase(1000810));
        assert!(!is_intermediate_phase(1100800));
        assert!(!is_intermediate_phase(2000801));

        assert_eq!(prior_phase_of(1000810), Some(1000800));
        assert_eq!(prior_phase_of(1110801), Some(1110800));
        assert_eq!(prior_phase_of(1110920), Some(1110900));
        assert_eq!(prior_phase_of(1120860), Some(1120830));
        assert_eq!(prior_phase_of(1000800), None);
        assert_eq!(prior_phase_of(2000800), None);

        assert!(is_dormant_phase(1000810, Some(1000800), true));
        assert!(is_dormant_phase(1000810, None, true));
        assert!(!is_dormant_phase(1000810, Some(1000810), true));
        assert!(!is_dormant_phase(1000810, None, false));
        assert!(!is_dormant_phase(1000800, None, true));

        assert!(is_phase_flag(11005812));
        assert!(is_phase_flag(9311));
        assert!(!is_phase_flag(9302));

        assert!(has_fake_death(1700800));
        assert!(!has_fake_death(1700801));
        assert!(!has_fake_death(1000810));

        assert!(is_stealth_boss_member(2000801));
        assert!(is_stealth_boss_member(2000804));
        assert!(!is_stealth_boss_member(2000800));

        assert_eq!(phase2_companion_of(1700852), Some(1700850));
        assert_eq!(phase2_companion_of(1000901), Some(1000900));
        assert_eq!(phase2_companion_of(2500853), Some(2500850));
        assert_eq!(phase2_companion_of(1700801), Some(1700800));
        assert_eq!(phase2_companion_of(1700850), None);

        assert!(is_dormant_companion(1700852, Some(1700850), true, true));
        assert!(!is_dormant_companion(1700852, Some(1700852), true, true));
        assert!(!is_dormant_companion(1700852, Some(1700850), false, true));
        assert!(!is_dormant_companion(1700852, Some(1700850), true, false));
    }

    #[test]
    fn undefeated_boss_stale_flags_cover_phases_and_entities() {
        let ape = encounter_of(1700800).unwrap();
        assert_eq!(undefeated_boss_stale_flags(ape), vec![11_700_800, 11_700_801]);

        let geni = encounter_of(1110801).unwrap();
        let geni_flags = undefeated_boss_stale_flags(geni);
        assert!(geni_flags.contains(&11_110_800));
        assert!(geni_flags.contains(&11_110_801));
        assert!(geni_flags.contains(&11_115_802));
        assert!(geni_flags.contains(&11_115_803));

        let butterfly = encounter_of(1000800).unwrap();
        let bf_flags = undefeated_boss_stale_flags(butterfly);
        assert!(bf_flags.contains(&11_000_800));
        assert!(bf_flags.contains(&11_000_810));
        assert!(bf_flags.contains(&11_005_802));
        assert!(bf_flags.contains(&11_005_812));
        assert!(bf_flags.contains(&11_005_641));

        let monkeys = encounter_of(2000800).unwrap();
        let mk_flags = undefeated_boss_stale_flags(monkeys);
        for id in 12_000_800..=12_000_804 {
            assert!(mk_flags.contains(&id), "missing monkey stale flag {id}");
        }

        let tut = encounter_of(1120800).unwrap();
        assert!(undefeated_boss_stale_flags(tut).is_empty());
    }

    #[test]
    fn local_phase_flags_isolate_phases_and_monkeys_only() {
        assert!(is_local_phase_flag(11_115_802));
        assert!(is_local_phase_flag(11_005_802));
        assert!(is_local_phase_flag(12_000_801));
        assert!(is_local_phase_flag(12_000_804));
        assert!(!is_local_phase_flag(9304));
        assert!(!is_local_phase_flag(9305));
        assert!(!is_local_phase_flag(8301));
        assert!(!is_local_phase_flag(11_700_800));
    }

    #[test]
    fn peer_active_boss_overrides_dormant() {
        set_peer_active_bosses(&[1110801]);
        assert!(is_peer_active_boss(1110801));
        assert!(!dormant_phase_now(1110801));
        set_peer_active_bosses(&[]);
        assert!(!is_peer_active_boss(1110801));
    }

    #[test]
    fn single_life_miniboss_and_invisible_monkey_helpers() {
        for id in [1110440, 2500570, 2000400, 2500406, 1110660, 2500550, 2500551] {
            assert!(is_known_single_life_miniboss(id), "single-life miniboss {id}");
            assert!(is_boss_or_miniboss_entity(id), "boss/miniboss {id}");
        }
        assert!(is_boss_or_miniboss_entity(1100800));
        assert!(!is_known_single_life_miniboss(1100800));
        assert!(!is_boss_or_miniboss_entity(1100100));

        for id in 2000800..=2000804 {
            assert!(is_invisible_gauge_or_monkey(id), "monkey/gauge {id}");
        }
        assert!(!is_invisible_gauge_or_monkey(1700800));

        let headless_ape = encounter_of(1700850).unwrap();
        assert!(undefeated_boss_stale_flags(headless_ape).contains(&9314));
    }

    #[test]
    fn proven_defeated_and_entity_completion_helpers() {
        let ape = encounter_of(1700800).unwrap();
        assert_eq!(primary_entity_flag(ape), Some(11_700_800));
        assert_eq!(ape.reward_lot, 2010);
        assert_eq!(ape.post_defeat_idol_flag, 11_700_003);
        assert_eq!(ape.downstream_flags, &[9307]);
        let tut = encounter_of(1120800).unwrap();
        assert_eq!(primary_entity_flag(tut), None);
        assert_eq!(tut.reward_lot, 0);

        assert!(needs_entity_flag_completion(true, Some(false)));
        assert!(!needs_entity_flag_completion(true, Some(true)));
        assert!(!needs_entity_flag_completion(true, None));
        assert!(!needs_entity_flag_completion(false, Some(false)));

        // Post-defeat idol or downstream proves defeat regardless of NG cycle
        assert!(proven_defeated_in_cycle(None, true, false, false));
        assert!(proven_defeated_in_cycle(Some(1), false, true, false));
        // Memory/Remnant proves defeat ONLY on NG0
        assert!(proven_defeated_in_cycle(Some(0), false, false, true));
        assert!(!proven_defeated_in_cycle(Some(1), false, false, true));
        assert!(!proven_defeated_in_cycle(None, false, false, true));
        assert!(!proven_defeated_in_cycle(Some(0), false, false, false));

        // Non-dormant fast path returns false without touching game memory
        assert!(!dormant_phase_now(1100100));
        assert!(!dormant_phase_now(1700800));
    }

    #[test]
    fn peer_in_later_phase_identifies_intermediate_phases_only() {
        assert!(is_peer_in_later_phase(1120830, |e| e == 1120860));
        assert!(is_peer_in_later_phase(1110800, |e| e == 1110801));
        assert!(is_peer_in_later_phase(1000800, |e| e == 1000810));
        assert!(is_peer_in_later_phase(1110900, |e| e == 1110920));
        // Negative cases: final entity, unrelated boss, Guardian Ape fake-death, or peer not in final phase.
        assert!(!is_peer_in_later_phase(1120860, |e| e == 1120860));
        assert!(!is_peer_in_later_phase(1120830, |e| e == 1110801));
        assert!(!is_peer_in_later_phase(1120830, |e| e == 1120830));
        assert!(!is_peer_in_later_phase(1700800, |e| e == 1700800));
    }
}
