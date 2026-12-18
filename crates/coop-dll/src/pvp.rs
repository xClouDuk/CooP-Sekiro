//! Toggleable mutual PvP via the Crimson Thread item (`v1.4.0-beta`).
//!
//! Each player toggles their own dueling stance (`0` = off, `1..=6` = active blade flame color)
//! by using **Crimson Thread**. The state is synced to all peers via `PlayerRaw` (`PTYPE_PVP = 0xAF70`).
//!
//! Enforcement:
//! - Friendly fire and lock-on (`CHR_TEAM = 19`) are enabled ONLY between pairs of players who
//!   BOTH have Crimson Thread active; non-PvP players stay on `CHR_TEAM = 2` (`WhiteGhost`).
//! - Packet-level double lock in `nsession.rs` drops `T_DAMAGE (21)`, `T_HIT2 (28)`, and `T_THROW (18)`
//!   between players unless both slots currently have PvP enabled.
//! - Katana blade flame VFX rows (`speffect::PVP_ROW_ID_BASE + 1..=6`) are applied on both the local
//!   player and every PvP-enabled peer's native remote so all players see who has PvP enabled.
//! - Shinobi Firecrackers (`710000..=710399`, including all upgraded variants) are excluded from PvP
//!   via `SoloParamRepository` (`AtkParam_Pc` `dmg_level_vs_player = -1`, `SpEffectParam` AI-only targets)
//!   and an `nsession.rs` packet filter during active Firecracker bursts.
//! - Dying to a PvP hit skips boss spectator holds so the player reloads normally at their last Idol.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use fromsoftware_shared::FromStatic;
use sekiro::param::{ATK_PARAM_ST, ParamDef, ROLE_PARAM_ST, SP_EFFECT_PARAM_ST};
use sekiro::sprj::SoloParamRepository;

use crate::game::{self, Chr, read, write};
use crate::peers::{MAX_PLAYERS, PeerId, PeerSet};
use crate::{bossrules, hook, log, speffect};

/// PlayerRaw packet type for syncing Crimson Thread stance (`[color: u8]`).
pub const PTYPE_PVP: u32 = 0xAF70;

const CHR_TEAM_OFF: usize = 0x74;
const TEAM_COOP: u8 = 2;
const TEAM_PVP: u8 = 19;

const ATK_PARAM_PC_HOLDER: usize = 8;
const SP_EFFECT_HOLDER: usize = 15;

/// Damage router (`0xB6A040`) table slots `[victim_class = 1 (local player)][attacker_class = 2 (remote player)]`.
/// Vanilla is action 0 (`0xB6AB40` reaction only, zero HP/posture/stun). Switching to action 1 applies
/// local HP/posture damage, deflects, guards, and hitstun directly on the victim.
const DMG_T1_VICTIM1_REMOTE_RVA: usize = 0x2A7C5B4;
const DMG_T2_VICTIM1_REMOTE_RVA: usize = 0x2A7C684;
const DMG_ACTION_REACTION_ONLY: u32 = 0;
const DMG_ACTION_LOCAL: u32 = 1;

/// Asymmetric team-hostility matrix `0x3B0CAA0` (`34 x 34` functor pointers):
/// make `Team 19` (`TEAM_PVP`) view `Team 1` (local player) and `Team 2` (co-op) as `CSTeamTypeFriend` (`0x3B0A658`)
/// instead of `CSTeamTypeEnemy` (`0x3B0A660`) so hostile-check callers (e.g. Idols) do not treat a PvP peer as an enemy,
/// while preserving `[1][19]` (player lock-on) and `0x3B0A680` attack-hit matrix `[1][19]`/`[19][1]`.
const TEAM_HOSTILITY_ENEMY_RVA: usize = 0x3B0A660;
const TEAM_HOSTILITY_FRIEND_RVA: usize = 0x3B0A658;
const TEAM_HOSTILITY_19_1_RVA: usize = 0x3B0DED8;
const TEAM_HOSTILITY_19_2_RVA: usize = 0x3B0DEE0;

/// `SprjLuaEventConditionBonfire::Update` (`0x665B50`) at vtable `0x296FD98` slot 1 (`0x296FDA0`).
/// Temporarily sets mutual-PvP remotes' `CHR_TEAM` (`0x74`) to `TEAM_COOP` (`2`) only around the call
/// so nearby PvP players never extinguish an Idol, then immediately restores `TEAM_PVP` (`19`).
const BONFIRE_UPDATE_VT_SLOT_RVA: usize = 0x296FDA0;
const BONFIRE_UPDATE_RVA: usize = 0x665B50;

const ROLE_NAME_ID_MIN: i32 = 331100;
const ROLE_NAME_ID_MAX: i32 = 331150;
const PVP_HIT_DIST_M: f32 = 15.0;

const T_THROW: u8 = 18;
const T_DAMAGE: u8 = 21;
const T_HIT2: u8 = 28;
const WIRE_SLOT: u16 = 0xFFF0;

const BCAST_EVERY: Duration = Duration::from_millis(500);
const FIRECRACKER_WINDOW_MS: u64 = 1800;
const PVP_DEATH_WINDOW_MS: u64 = 5000;

const FLAME_NAMES: [&str; 6] = ["Blue", "Orange", "Purple", "Crimson", "Emerald", "Gold"];

/// AtkParam_Pc rows for all Shinobi Firecracker variants (base, Spring-load, Long Spark, Purple Fume Spark).
const FIRECRACKER_ATK_IDS: [u32; 4] = [7100100, 7100101, 7100103, 7100104];
/// SpEffectParam rows applied by Firecracker explosion bullets.
const FIRECRACKER_SP_IDS: [u32; 5] = [230110, 230111, 104030, 9800, 107100];

static LOCAL_COLOR: AtomicU8 = AtomicU8::new(0);
static LAST_COLOR: AtomicU8 = AtomicU8::new(0);
static USED_COLORS_MASK: AtomicU8 = AtomicU8::new(0);
static RNG_COUNTER: AtomicU64 = AtomicU64::new(1);
static PEER_COLORS: [AtomicU8; MAX_PLAYERS] = [const { AtomicU8::new(0) }; MAX_PLAYERS];
static PVP_REMOTES: [AtomicUsize; MAX_PLAYERS] = [const { AtomicUsize::new(0) }; MAX_PLAYERS];
static DIRTY_BCAST: AtomicBool = AtomicBool::new(false);
static LAST_PEER_COUNT: AtomicU8 = AtomicU8::new(0);
static LAST_BCAST_MS: AtomicU64 = AtomicU64::new(0);
static FIRECRACKER_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static LAST_PVP_HIT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_LOCAL_HP: AtomicI32 = AtomicI32::new(-1);
static FIRECRACKER_PATCHED: AtomicBool = AtomicBool::new(false);
static ROLE_PATCHED: AtomicBool = AtomicBool::new(false);
static TEAM_HOSTILITY_TRIED: AtomicBool = AtomicBool::new(false);
static BONFIRE_HOOK_TRIED: AtomicBool = AtomicBool::new(false);
static DMG_TABLE_PATCHED: AtomicBool = AtomicBool::new(false);
static DMG_TABLE_FAILED: AtomicBool = AtomicBool::new(false);

/// Local PvP blade flame color (`0` = off, `1..=6` = active).
pub fn local_color() -> u8 {
    LOCAL_COLOR.load(Ordering::Acquire)
}

/// Peer PvP blade flame color (`0` = off, `1..=6` = active).
pub fn peer_color(id: PeerId) -> u8 {
    PEER_COLORS.get(id.index()).map_or(0, |c| c.load(Ordering::Acquire))
}

/// Peer slot PvP color (`0`..`MAX_PLAYERS`).
pub fn slot_color(slot: u8) -> u8 {
    PEER_COLORS.get(slot as usize).map_or(0, |c| c.load(Ordering::Acquire))
}

/// True when `slot` and the local player both have Crimson Thread PvP enabled.
pub fn is_mutual_with_slot(slot: u8) -> bool {
    is_mutual_colors(local_color(), slot_color(slot))
}

/// Pure check: both sides have PvP active (`1..=6`).
pub fn is_mutual_colors(a: u8, b: u8) -> bool {
    a != 0 && b != 0
}

/// Human-readable flame color label (`1..=6`).
pub fn color_name(color: u8) -> &'static str {
    FLAME_NAMES.get(color.saturating_sub(1) as usize).copied().unwrap_or("Off")
}

/// Selects a new flame color in `1..=6` from unused colors in the current bag (never repeating `prev`),
/// returning `(picked_color, next_used_mask)` and resetting the mask to `0` once all 6 colors are seen.
fn pick_next_color_from_mask(prev: u8, used_mask: u8, entropy: u64) -> (u8, u8) {
    let count = speffect::PVP_ROWS as usize;
    let full_mask = ((1u16 << count) - 1) as u8;
    let mut mask = if (used_mask & full_mask) == full_mask { 0 } else { used_mask & full_mask };
    let mut candidates = [0u8; speffect::PVP_ROWS as usize];
    let mut len = 0usize;
    for c in 1..=count as u8 {
        let bit = 1u8 << (c - 1);
        if (mask & bit) == 0 && c != prev {
            candidates[len] = c;
            len += 1;
        }
    }
    if len == 0 {
        mask = 0;
        for c in 1..=count as u8 {
            if c != prev {
                candidates[len] = c;
                len += 1;
            }
        }
    }
    let pick = candidates[(entropy as usize) % len];
    let next_mask = mask | (1u8 << (pick - 1));
    let stored_mask = if next_mask == full_mask { 0 } else { next_mask };
    (pick, stored_mask)
}

fn entropy_u64() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let ms = game::now_ms();
    let seq = RNG_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut z = nanos ^ ms.rotate_left(17) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (&LOCAL_COLOR as *const _ as u64);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Toggles local Crimson Thread PvP stance ON/OFF, returning the new color (`0` or `1..=6`).
pub fn toggle() -> u8 {
    let cur = LOCAL_COLOR.load(Ordering::Acquire);
    let next = if cur != 0 {
        0
    } else {
        let prev = LAST_COLOR.load(Ordering::Acquire);
        let used = USED_COLORS_MASK.load(Ordering::Acquire);
        let (c, next_used) = pick_next_color_from_mask(prev, used, entropy_u64());
        LAST_COLOR.store(c, Ordering::Release);
        USED_COLORS_MASK.store(next_used, Ordering::Release);
        c
    };
    LOCAL_COLOR.store(next, Ordering::Release);
    DIRTY_BCAST.store(true, Ordering::Release);
    if next != 0 {
        let cname = color_name(next);
        log::line(&format!("pvp: Crimson Thread bound -> PvP ON ({cname} flame, color {next})"));
        bossrules::notice(format!("Crimson Thread: Dueling stance ON ({cname} flame)"), 4);
    } else {
        log::line("pvp: Crimson Thread unbound -> PvP OFF");
        bossrules::notice("Crimson Thread: Dueling stance OFF".to_owned(), 4);
    }
    next
}

/// Clears a single peer's tracked native remote pointer (must run before deleting the ChrIns).
pub fn clear_remote(peer: PeerId) {
    if let Some(slot) = PVP_REMOTES.get(peer.index()) {
        slot.store(0, Ordering::Release);
    }
}

/// Clears all tracked native remote pointers and restores local PvP damage state.
pub fn clear_all_remotes() {
    for slot in &PVP_REMOTES {
        slot.store(0, Ordering::Release);
    }
    LAST_LOCAL_HP.store(-1, Ordering::Release);
    set_pvp_damage_table(false);
}

/// Clears per-peer PvP states on session disconnect.
pub fn on_disconnected() {
    for c in &PEER_COLORS {
        c.store(0, Ordering::Release);
    }
    LAST_PEER_COUNT.store(0, Ordering::Relaxed);
    clear_all_remotes();
}

/// Resets local and peer PvP states when leaving co-op or returning to title screen.
pub fn on_session_end() {
    if LOCAL_COLOR.swap(0, Ordering::AcqRel) != 0 {
        log::line("pvp: session ended -> PvP OFF");
    }
    on_disconnected();
}

/// Handles incoming `PlayerRaw` (`PTYPE_PVP`).
pub fn on_raw(from: PeerId, ptype: u32, data: &[u8]) -> bool {
    if ptype != PTYPE_PVP {
        return false;
    }
    let raw = data.first().copied().unwrap_or(0);
    let color = if (1..=speffect::PVP_ROWS as u8).contains(&raw) { raw } else { 0 };
    if let Some(slot) = PEER_COLORS.get(from.index()) {
        let prev = slot.swap(color, Ordering::AcqRel);
        if prev != color {
            if color != 0 {
                log::line(&format!("pvp: peer {} bound Crimson Thread ({} flame)", from.slot(), color_name(color)));
            } else {
                log::line(&format!("pvp: peer {} unbound Crimson Thread (PvP OFF)", from.slot()));
            }
        }
    }
    true
}

/// Returns outbound PvP state payload (`[color]`) if a toggle or periodic heartbeat is due.
pub fn take_outbound(peer_count: usize, now_ms: u64) -> Option<[u8; 1]> {
    if peer_count == 0 {
        LAST_PEER_COUNT.store(0, Ordering::Relaxed);
        return None;
    }
    let count_u8 = peer_count.min(255) as u8;
    let prev_count = LAST_PEER_COUNT.swap(count_u8, Ordering::AcqRel);
    let last = LAST_BCAST_MS.load(Ordering::Relaxed);
    let dirty = DIRTY_BCAST.swap(false, Ordering::AcqRel);
    let periodic = now_ms.saturating_sub(last) >= BCAST_EVERY.as_millis() as u64;
    if dirty || count_u8 != prev_count || periodic {
        LAST_BCAST_MS.store(now_ms, Ordering::Release);
        return Some([local_color()]);
    }
    None
}

/// True for any Shinobi Firecracker bullet ID (`710000..=710399`, including all upgraded variants).
pub fn is_firecracker_bullet(bullet_id: i32) -> bool {
    (710000..=710399).contains(&bullet_id)
}

/// Records when the local player spawns any Shinobi Firecracker bullet (`710000..=710399`).
pub fn note_local_firecracker(bullet_id: i32) {
    if is_firecracker_bullet(bullet_id) {
        FIRECRACKER_UNTIL_MS.store(game::now_ms().saturating_add(FIRECRACKER_WINDOW_MS), Ordering::Release);
    }
}

/// True while a locally triggered Firecracker burst is within its active hit window.
pub fn local_firecracker_active() -> bool {
    let until = FIRECRACKER_UNTIL_MS.load(Ordering::Acquire);
    until != 0 && game::now_ms() <= until
}

/// True if `dead` and killed shortly after receiving a PvP damage/throw packet from a player.
#[allow(dead_code)]
pub fn died_to_pvp(dead: bool) -> bool {
    dead && recent_pvp_hit()
}

/// True while within `PVP_DEATH_WINDOW_MS` of receiving a PvP hit/throw packet from another player.
pub fn recent_pvp_hit() -> bool {
    let hit = LAST_PVP_HIT_MS.load(Ordering::Acquire);
    hit != 0 && game::now_ms().saturating_sub(hit) <= PVP_DEATH_WINDOW_MS
}

fn wire_slot(net_id: u16) -> Option<u8> {
    ((net_id & 0xFFF0) == WIRE_SLOT && ((net_id & 0xF) as usize) < MAX_PLAYERS).then_some((net_id & 0xF) as u8)
}

fn get_u16(d: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(off..off + 2)?.try_into().ok()?))
}

fn get_i16(d: &[u8], off: usize) -> Option<i16> {
    Some(i16::from_le_bytes(d.get(off..off + 2)?.try_into().ok()?))
}

/// Pure packet-level PvP and Firecracker guard evaluated on wire-form packets (`0xFFF0 | slot`).
/// Returns `false` if a player-vs-player packet must be suppressed.
pub fn allow_pvp_packet_with(
    t: u8,
    d: &[u8],
    me_slot: u8,
    outgoing: bool,
    firecracker_active: bool,
    is_mutual: impl Fn(u8) -> bool,
    peer_active: impl Fn(u8) -> bool,
    note_pvp_hit: impl FnOnce(),
) -> bool {
    let (v_off, a_off) = match t {
        T_DAMAGE => (0x00, 0x0C),
        T_HIT2 => (0x04, 0x08),
        T_THROW => (0x20, 0x22),
        _ => return true,
    };
    let (Some(v), Some(a)) = (get_u16(d, v_off), get_u16(d, a_off)) else {
        return true;
    };
    let (Some(vs), Some(aslot)) = (wire_slot(v), wire_slot(a)) else {
        return true;
    };
    if vs == aslot {
        return true;
    }
    let other_slot = if vs == me_slot {
        aslot
    } else if aslot == me_slot {
        vs
    } else {
        // Relayed or third-party PvP hit between two remote peers: both must have PvP active.
        return peer_active(vs) && peer_active(aslot);
    };
    if !is_mutual(other_slot) {
        return false;
    }
    if outgoing && firecracker_active {
        if t == T_DAMAGE && get_i16(d, 0x04) == Some(0) && get_i16(d, 0x06).is_some_and(|p| p.abs() <= 20) {
            return false;
        }
        if t == T_HIT2 {
            return false;
        }
    }
    if !outgoing && vs == me_slot && matches!(t, T_DAMAGE | T_THROW) {
        note_pvp_hit();
    }
    true
}

/// Checks whether a wire-form game packet is permitted under current mutual PvP and Firecracker rules.
pub fn allow_pvp_packet(t: u8, d: &[u8], me_slot: u8, outgoing: bool) -> bool {
    allow_pvp_packet_with(
        t,
        d,
        me_slot,
        outgoing,
        local_firecracker_active(),
        is_mutual_with_slot,
        |s| slot_color(s) != 0,
        || {
            LAST_PVP_HIT_MS.store(game::now_ms(), Ordering::Release);
        },
    )
}

/// Patches Firecracker `AtkParam_Pc` (`dmg_level_vs_player = -1`) and `SpEffectParam`
/// (target AI enemies only, never players) in `SoloParamRepository` once loaded.
fn patch_firecracker_params() {
    if FIRECRACKER_PATCHED.load(Ordering::Acquire) {
        return;
    }
    let Ok(repo) = (unsafe { SoloParamRepository::instance_mut() }) else {
        return;
    };
    let mut atk_count = 0u32;
    let mut sp_count = 0u32;
    if let Some(rc) = repo.solo_param_holders.get_mut(ATK_PARAM_PC_HOLDER).and_then(|h| h.get_res_cap_mut(0)) {
        let file = &mut rc.param_res_cap.data;
        if file.struct_name() == ATK_PARAM_ST::NAME {
            for id in FIRECRACKER_ATK_IDS {
                if let Some(row) = unsafe { file.get_row_by_id_mut::<ATK_PARAM_ST>(id) } {
                    row.set_dmg_level_vs_player(-1);
                    atk_count += 1;
                }
            }
        }
    }
    if let Some(rc) = repo.solo_param_holders.get_mut(SP_EFFECT_HOLDER).and_then(|h| h.get_res_cap_mut(0)) {
        let file = &mut rc.param_res_cap.data;
        if file.struct_name() == SP_EFFECT_PARAM_ST::NAME {
            for id in FIRECRACKER_SP_IDS {
                if let Some(row) = unsafe { file.get_row_by_id_mut::<SP_EFFECT_PARAM_ST>(id) } {
                    row.set_effect_target_self(false);
                    row.set_effect_target_friend(false);
                    row.set_effect_target_enemy(true);
                    row.set_effect_target_player(false);
                    row.set_effect_target_ai(true);
                    row.set_effect_target_live(true);
                    row.set_effect_target_ghost(true);
                    row.set_effect_target_white_ghost(false);
                    row.set_effect_target_black_ghost(false);
                    sp_count += 1;
                }
            }
        }
    }
    if atk_count > 0 || sp_count > 0 {
        FIRECRACKER_PATCHED.store(true, Ordering::Release);
        log::line(&format!(
            "pvp: patched Firecracker params against players ({atk_count}/{} AtkParam_Pc, {sp_count}/{} SpEffectParam)",
            FIRECRACKER_ATK_IDS.len(),
            FIRECRACKER_SP_IDS.len()
        ));
    }
}

/// Clears DS3 leftover role_name_id values (e.g. 331101 "Phantom") on `RoleParam` rows so locked-on
/// peers do not render missing `"FDP_MenuText(331101)"` text above their health bars.
fn patch_role_params() {
    if ROLE_PATCHED.load(Ordering::Acquire) {
        return;
    }
    let Ok(repo) = (unsafe { SoloParamRepository::instance_mut() }) else {
        return;
    };
    let Some(file) = repo
        .params_mut()
        .find(|p| p.struct_name() == ROLE_PARAM_ST::NAME)
        .map(|p| &mut *p.data)
    else {
        return;
    };
    let mut patched = 0u32;
    for (_, row) in unsafe { file.rows_mut::<ROLE_PARAM_ST>() } {
        let id = row.role_name_id();
        if (ROLE_NAME_ID_MIN..=ROLE_NAME_ID_MAX).contains(&id) {
            row.set_role_name_id(0);
            patched += 1;
        }
    }
    ROLE_PATCHED.store(true, Ordering::Release);
    log::line(&format!("pvp: cleared missing role_name_id (331100..=331150) on {patched} RoleParam row(s)"));
}

/// Patches `0x3B0CAA0[19][1]` and `[19][2]` from `CSTeamTypeEnemy` to `CSTeamTypeFriend` once.
/// Team 19 has no vanilla NPCs; keeping `[1][19]` (player lock-on) and `0x3B0A680` attack matrices intact
/// prevents hostile queries against Team 19 -> Team 1/2 from seeing an enemy without breaking PvP lock-on or hits.
fn patch_team_hostility() {
    if TEAM_HOSTILITY_TRIED.swap(true, Ordering::AcqRel) {
        return;
    }
    let base = game::module_base();
    let enemy = (base + TEAM_HOSTILITY_ENEMY_RVA).to_le_bytes();
    let friend = (base + TEAM_HOSTILITY_FRIEND_RVA).to_le_bytes();
    let ok1 = hook::patch_code(TEAM_HOSTILITY_19_1_RVA, &enemy, &friend, "pvp team hostility [19][1]");
    let ok2 = hook::patch_code(TEAM_HOSTILITY_19_2_RVA, &enemy, &friend, "pvp team hostility [19][2]");
    log::line(&format!("pvp: asymmetric Team 19 hostility patch (19->1: {ok1}, 19->2: {ok2})"));
}

/// Toggles `0xB6A040` damage router `[victim=1 (local player)][attacker=2 (remote player)]` in both
/// tables (`0x2A7C590`, `0x2A7C660`) between vanilla `0` (reaction only) and `1` (full local damage/posture/deflect).
fn set_pvp_damage_table(enable: bool) {
    if DMG_TABLE_PATCHED.load(Ordering::Acquire) == enable || DMG_TABLE_FAILED.load(Ordering::Acquire) {
        return;
    }
    let (exp_u32, tgt_u32) = if enable {
        (DMG_ACTION_REACTION_ONLY, DMG_ACTION_LOCAL)
    } else {
        (DMG_ACTION_LOCAL, DMG_ACTION_REACTION_ONLY)
    };
    let base = game::module_base();
    if read::<u32>(base + DMG_T1_VICTIM1_REMOTE_RVA) != Some(exp_u32)
        || read::<u32>(base + DMG_T2_VICTIM1_REMOTE_RVA) != Some(exp_u32)
    {
        DMG_TABLE_FAILED.store(true, Ordering::Release);
        log::line(&format!(
            "pvp: damage table [1][2] unexpected values ({:?}, {:?}), leaving untouched",
            read::<u32>(base + DMG_T1_VICTIM1_REMOTE_RVA),
            read::<u32>(base + DMG_T2_VICTIM1_REMOTE_RVA)
        ));
        return;
    }
    let expected = exp_u32.to_le_bytes();
    let target = tgt_u32.to_le_bytes();
    let ok1 = hook::patch_code(DMG_T1_VICTIM1_REMOTE_RVA, &expected, &target, "pvp damage table1 [1][2]");
    let ok2 = hook::patch_code(DMG_T2_VICTIM1_REMOTE_RVA, &expected, &target, "pvp damage table2 [1][2]");
    if ok1 && ok2 {
        DMG_TABLE_PATCHED.store(enable, Ordering::Release);
        log::line(&format!(
            "pvp: damage table [1][2] -> {tgt_u32} ({})",
            if enable { "mutual PvP damage active" } else { "vanilla co-op" }
        ));
    } else {
        DMG_TABLE_FAILED.store(true, Ordering::Release);
        log::line("pvp: failed to patch damage table [1][2]");
    }
}

extern "C" fn bonfire_pre() -> u64 {
    let mut mask = 0u64;
    for (i, slot) in PVP_REMOTES.iter().enumerate() {
        let chr = slot.load(Ordering::Acquire);
        if chr != 0 && read::<u8>(chr + CHR_TEAM_OFF) == Some(TEAM_PVP) && write(chr + CHR_TEAM_OFF, TEAM_COOP) {
            mask |= 1u64 << i;
        }
    }
    mask
}

extern "C" fn bonfire_post(mask: u64) {
    if mask == 0 {
        return;
    }
    for (i, slot) in PVP_REMOTES.iter().enumerate() {
        if (mask & (1u64 << i)) == 0 {
            continue;
        }
        let chr = slot.load(Ordering::Acquire);
        if chr != 0 && read::<u8>(chr + CHR_TEAM_OFF) == Some(TEAM_COOP) {
            write(chr + CHR_TEAM_OFF, TEAM_PVP);
        }
    }
}

/// Builds a position-independent Win64 wrapper stub that calls `pre() -> u64`, invokes `orig`
/// with all incoming register/XMM/stack arguments intact, calls `post(mask)`, and returns `orig`'s
/// `rax`/`xmm0` result unchanged.
fn build_bonfire_stub(pre: usize, orig: usize, post: usize) -> Vec<u8> {
    let mut c = Vec::with_capacity(256);
    // push rbx (aligns RSP to 16); sub rsp, 0xB0 (keeps RSP % 16 == 0)
    c.extend_from_slice(&[0x53]);
    c.extend_from_slice(&[0x48, 0x81, 0xEC, 0xB0, 0x00, 0x00, 0x00]);
    // Save integer args rcx, rdx, r8, r9 at [rsp+0x40..0x58]
    c.extend_from_slice(&[0x48, 0x89, 0x4C, 0x24, 0x40]);
    c.extend_from_slice(&[0x48, 0x89, 0x54, 0x24, 0x48]);
    c.extend_from_slice(&[0x4C, 0x89, 0x44, 0x24, 0x50]);
    c.extend_from_slice(&[0x4C, 0x89, 0x4C, 0x24, 0x58]);
    // Save XMM args xmm0..xmm3 at [rsp+0x60..0x90] (16-byte aligned)
    c.extend_from_slice(&[0x0F, 0x29, 0x44, 0x24, 0x60]);
    c.extend_from_slice(&[0x0F, 0x29, 0x4C, 0x24, 0x70]);
    c.extend_from_slice(&[0x0F, 0x29, 0x94, 0x24, 0x80, 0x00, 0x00, 0x00]);
    c.extend_from_slice(&[0x0F, 0x29, 0x9C, 0x24, 0x90, 0x00, 0x00, 0x00]);
    // Call pre() -> u64, store mask at [rsp+0xA0]
    c.extend_from_slice(&[0x48, 0xB8]);
    c.extend_from_slice(&(pre as u64).to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xD0]);
    c.extend_from_slice(&[0x48, 0x89, 0x84, 0x24, 0xA0, 0x00, 0x00, 0x00]);
    // Mirror 4 caller stack args ([rsp+0xE0..0xF8]) into [rsp+0x20..0x38]
    for (src_off, dst_off) in [(0xE0u32, 0x20u8), (0xE8, 0x28), (0xF0, 0x30), (0xF8, 0x38)] {
        c.extend_from_slice(&[0x48, 0x8B, 0x84, 0x24]);
        c.extend_from_slice(&src_off.to_le_bytes());
        c.extend_from_slice(&[0x48, 0x89, 0x44, 0x24, dst_off]);
    }
    // Restore incoming integer and XMM args for orig
    c.extend_from_slice(&[0x48, 0x8B, 0x4C, 0x24, 0x40]);
    c.extend_from_slice(&[0x48, 0x8B, 0x54, 0x24, 0x48]);
    c.extend_from_slice(&[0x4C, 0x8B, 0x44, 0x24, 0x50]);
    c.extend_from_slice(&[0x4C, 0x8B, 0x4C, 0x24, 0x58]);
    c.extend_from_slice(&[0x0F, 0x28, 0x44, 0x24, 0x60]);
    c.extend_from_slice(&[0x0F, 0x28, 0x4C, 0x24, 0x70]);
    c.extend_from_slice(&[0x0F, 0x28, 0x94, 0x24, 0x80, 0x00, 0x00, 0x00]);
    c.extend_from_slice(&[0x0F, 0x28, 0x9C, 0x24, 0x90, 0x00, 0x00, 0x00]);
    // Call orig(...)
    c.extend_from_slice(&[0x48, 0xB8]);
    c.extend_from_slice(&(orig as u64).to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xD0]);
    // Save return value rax -> rbx and xmm0 -> [rsp+0x60]
    c.extend_from_slice(&[0x48, 0x89, 0xC3]);
    c.extend_from_slice(&[0x0F, 0x29, 0x44, 0x24, 0x60]);
    // Call post(mask) with rcx = [rsp+0xA0]
    c.extend_from_slice(&[0x48, 0x8B, 0x8C, 0x24, 0xA0, 0x00, 0x00, 0x00]);
    c.extend_from_slice(&[0x48, 0xB8]);
    c.extend_from_slice(&(post as u64).to_le_bytes());
    c.extend_from_slice(&[0xFF, 0xD0]);
    // Restore orig return rax, xmm0; clean stack; return
    c.extend_from_slice(&[0x48, 0x89, 0xD8]);
    c.extend_from_slice(&[0x0F, 0x28, 0x44, 0x24, 0x60]);
    c.extend_from_slice(&[0x48, 0x81, 0xC4, 0xB0, 0x00, 0x00, 0x00]);
    c.extend_from_slice(&[0x5B, 0xC3]);
    c
}

/// Replaces `SprjLuaEventConditionBonfire::Update` (`0x665B50`) in its `.rdata` vtable slot so
/// Sculptor's Idols temporarily see mutual-PvP peers as friendly `Team 2`.
fn install_bonfire_hook() {
    if BONFIRE_HOOK_TRIED.swap(true, Ordering::AcqRel) {
        return;
    }
    let base = game::module_base();
    let orig = base + BONFIRE_UPDATE_RVA;
    let vt_slot = base + BONFIRE_UPDATE_VT_SLOT_RVA;
    if read::<usize>(vt_slot) != Some(orig) {
        log::line(&format!(
            "pvp: unexpected bonfire vtable slot {:#x?} (expected {orig:#x}), skipping idol hook",
            read::<usize>(vt_slot)
        ));
        return;
    }
    let Some(page) = hook::alloc_near_pub(orig) else {
        log::line("pvp: no executable page near module for bonfire wrapper stub");
        return;
    };
    let stub = build_bonfire_stub(
        bonfire_pre as *const () as usize,
        orig,
        bonfire_post as *const () as usize,
    );
    unsafe {
        std::ptr::copy_nonoverlapping(stub.as_ptr(), page as *mut u8, stub.len());
    }
    if hook::patch_code(
        BONFIRE_UPDATE_VT_SLOT_RVA,
        &orig.to_le_bytes(),
        &page.to_le_bytes(),
        "pvp bonfire update vtable",
    ) {
        log::line(&format!("pvp: wrapped SprjLuaEventConditionBonfire::Update ({orig:#x}) -> stub {page:#x}"));
    }
}

/// Pure team decision for a remote peer (`TEAM_PVP = 19` only when both local and peer have PvP on).
pub fn team_for(local: u8, peer: u8) -> u8 {
    if is_mutual_colors(local, peer) {
        TEAM_PVP
    } else {
        TEAM_COOP
    }
}

/// Per-frame synchronization (`FrameBegin`): patches Firecracker/Role params, installs Idol/hostility guards,
/// updates `[1][2]` damage routing, maintains sword flames, and updates `CHR_TEAM` per peer.
pub fn tick(player: Option<Chr>, peers: &PeerSet) {
    patch_firecracker_params();
    patch_role_params();
    patch_team_hostility();
    install_bonfire_hook();
    if let Some(me) = player {
        speffect::sync_pvp_flame(me.0, local_color());
    }
    let mut tracked_remotes = [0usize; MAX_PLAYERS];
    let mut any_mutual = false;
    let mut near_pvp_peer = false;
    let me_pos = player.and_then(|c| c.position());
    for p in peers.iter() {
        let Some(remote) = p.native else { continue };
        let pcolor = peer_color(p.id);
        speffect::sync_pvp_flame(remote.0, pcolor);
        let want_team = team_for(local_color(), pcolor);
        if want_team == TEAM_PVP {
            any_mutual = true;
            if let Some(slot) = tracked_remotes.get_mut(p.id.index()) {
                *slot = remote.0;
            }
            if !near_pvp_peer
                && remote.hp().is_some_and(|rhp| rhp > 0)
                && let (Some(a), Some(b)) = (me_pos, remote.position())
                && game::distance(a, b) <= PVP_HIT_DIST_M
            {
                near_pvp_peer = true;
            }
        }
        if read::<u8>(remote.0 + CHR_TEAM_OFF) != Some(want_team) {
            let was = read::<u8>(remote.0 + CHR_TEAM_OFF);
            write(remote.0 + CHR_TEAM_OFF, want_team);
            log::line(&format!(
                "pvp: peer {} team {:?} -> {want_team} ({})",
                p.id.slot(),
                was,
                if want_team == TEAM_PVP { "mutual PvP active" } else { "co-op" }
            ));
        }
    }
    for (slot, addr) in PVP_REMOTES.iter().zip(tracked_remotes) {
        slot.store(addr, Ordering::Release);
    }
    set_pvp_damage_table(any_mutual);
    if let Some(hp) = player.and_then(|c| c.hp()) {
        let prev = LAST_LOCAL_HP.swap(hp, Ordering::AcqRel);
        if prev >= 0 && hp < prev && near_pvp_peer {
            LAST_PVP_HIT_MS.store(game::now_ms(), Ordering::Release);
        }
    } else {
        LAST_LOCAL_HP.store(-1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_color_cycles_all_six_and_never_repeats_boundary() {
        for seed in 0..30u64 {
            let mut prev = 0u8;
            let mut mask = 0u8;
            let mut cycle1 = Vec::new();
            for step in 0..6u64 {
                let ent = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ step.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                let (c, next_mask) = pick_next_color_from_mask(prev, mask, ent);
                assert!((1..=6).contains(&c));
                assert_ne!(c, prev);
                prev = c;
                mask = next_mask;
                cycle1.push(c);
            }
            assert_eq!(mask, 0, "mask should reset after all 6 colors are seen");
            let mut sorted = cycle1.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, vec![1, 2, 3, 4, 5, 6]);

            // Across cycle boundary, the first color of cycle 2 cannot equal the last color of cycle 1.
            let mut cycle2 = Vec::new();
            for step in 6..12u64 {
                let ent = seed.wrapping_mul(0x94D0_49BB_1331_11EB) ^ step;
                let (c, next_mask) = pick_next_color_from_mask(prev, mask, ent);
                assert!((1..=6).contains(&c));
                assert_ne!(c, prev);
                prev = c;
                mask = next_mask;
                cycle2.push(c);
            }
            assert_eq!(mask, 0);
            cycle2.sort_unstable();
            assert_eq!(cycle2, vec![1, 2, 3, 4, 5, 6]);
        }
        assert_eq!(color_name(5), "Emerald");
    }

    #[test]
    fn mutual_pvp_requires_both_players() {
        assert!(!is_mutual_colors(0, 0));
        assert!(!is_mutual_colors(1, 0));
        assert!(!is_mutual_colors(0, 4));
        assert!(is_mutual_colors(1, 4));
        assert_eq!(team_for(0, 3), TEAM_COOP);
        assert_eq!(team_for(2, 0), TEAM_COOP);
        assert_eq!(team_for(2, 5), TEAM_PVP);
        LOCAL_COLOR.store(2, Ordering::Release);
        PEER_COLORS[1].store(5, Ordering::Release);
        assert!(is_mutual_with_slot(1));
        LOCAL_COLOR.store(0, Ordering::Release);
        PEER_COLORS[1].store(0, Ordering::Release);
    }

    #[test]
    fn packet_guard_enforces_mutual_pvp_and_firecracker_exclusion() {
        let mut dmg = vec![0u8; 0x20];
        // victim = wire slot 1, attacker = wire slot 0
        dmg[0x00..0x02].copy_from_slice(&(WIRE_SLOT | 1).to_le_bytes());
        dmg[0x0C..0x0E].copy_from_slice(&(WIRE_SLOT | 0).to_le_bytes());
        // sword swing with HP damage
        dmg[0x04..0x06].copy_from_slice(&120i16.to_le_bytes());

        // Non-mutual blocked
        assert!(!allow_pvp_packet_with(T_DAMAGE, &dmg, 0, true, false, |_| false, |_| false, || {}));
        // Mutual allowed
        assert!(allow_pvp_packet_with(T_DAMAGE, &dmg, 0, true, false, |_| true, |_| false, || {}));
        // Sword swing with HP damage allowed even during firecracker window
        assert!(allow_pvp_packet_with(T_DAMAGE, &dmg, 0, true, true, |_| true, |_| false, || {}));

        // Firecracker zero-HP damage with small posture blocked during firecracker window
        dmg[0x04..0x06].copy_from_slice(&0i16.to_le_bytes());
        dmg[0x06..0x08].copy_from_slice(&15i16.to_le_bytes());
        assert!(!allow_pvp_packet_with(T_DAMAGE, &dmg, 0, true, true, |_| true, |_| false, || {}));

        // Incoming PvP hit calls note_pvp_hit
        let mut noted = false;
        assert!(allow_pvp_packet_with(T_DAMAGE, &dmg, 1, false, false, |_| true, |_| false, || noted = true));
        assert!(noted);

        // Two remote peers fighting when both active
        assert!(allow_pvp_packet_with(T_DAMAGE, &dmg, 3, false, false, |_| false, |s| s == 0 || s == 1, || {}));
        assert!(!allow_pvp_packet_with(T_DAMAGE, &dmg, 3, false, false, |_| true, |s| s == 0, || {}));
    }

    #[test]
    fn firecracker_bullet_range_covers_all_variants() {
        assert!(!is_firecracker_bullet(709999));
        assert!(is_firecracker_bullet(710000));
        assert!(is_firecracker_bullet(710003));
        assert!(is_firecracker_bullet(710213));
        assert!(is_firecracker_bullet(710360));
        assert!(is_firecracker_bullet(710399));
        assert!(!is_firecracker_bullet(710400));
    }

    #[cfg(windows)]
    #[test]
    fn bonfire_stub_preserves_abi_args_and_returns() {
        use std::ffi::c_void;
        use std::ptr::null_mut;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(addr: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
            fn VirtualFree(addr: *mut c_void, size: usize, free_type: u32) -> i32;
        }

        static ORDER: AtomicU64 = AtomicU64::new(0);
        static SEEN_MASK: AtomicU64 = AtomicU64::new(0);

        extern "C" fn test_pre() -> u64 {
            assert_eq!(ORDER.swap(1, Ordering::AcqRel), 0);
            0xDEAD_BEEF_CAFE_002Au64
        }

        extern "C" fn test_orig_int(a1: usize, a2: f32, a3: usize, a4: f32, a5: usize, a6: usize) -> usize {
            assert_eq!(ORDER.swap(2, Ordering::AcqRel), 1);
            assert_eq!(a1, 0x1111_2222_3333_4444);
            assert!((a2 - 12.5).abs() < 1e-6);
            assert_eq!(a3, 0x5555_6666_7777_8888);
            assert!((a4 + 3.25).abs() < 1e-6);
            assert_eq!(a5, 0x9999_AAAA_BBBB_CCCC);
            assert_eq!(a6, 0xDDDD_EEEE_FFFF_0001);
            0xCAFE_BABE_1234_5678
        }

        extern "C" fn test_orig_float(a1: f32, a2: f32, a3: f32, a4: f32) -> f32 {
            assert_eq!(ORDER.swap(2, Ordering::AcqRel), 1);
            a1 + a2 * a3 - a4
        }

        extern "C" fn test_post(mask: u64) {
            assert_eq!(ORDER.swap(3, Ordering::AcqRel), 2);
            SEEN_MASK.store(mask, Ordering::Release);
        }

        let exec_stub = |orig_addr: usize| -> *mut c_void {
            let code = build_bonfire_stub(
                test_pre as *const () as usize,
                orig_addr,
                test_post as *const () as usize,
            );
            let mem = unsafe { VirtualAlloc(null_mut(), 4096, 0x3000, 0x40) };
            assert!(!mem.is_null());
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), mem.cast::<u8>(), code.len()) };
            mem
        };

        ORDER.store(0, Ordering::Release);
        SEEN_MASK.store(0, Ordering::Release);
        let mem1 = exec_stub(test_orig_int as *const () as usize);
        let f1: extern "C" fn(usize, f32, usize, f32, usize, usize) -> usize = unsafe { std::mem::transmute(mem1) };
        let res1 = f1(
            0x1111_2222_3333_4444,
            12.5,
            0x5555_6666_7777_8888,
            -3.25,
            0x9999_AAAA_BBBB_CCCC,
            0xDDDD_EEEE_FFFF_0001,
        );
        unsafe { VirtualFree(mem1, 0, 0x8000) };
        assert_eq!(ORDER.load(Ordering::Acquire), 3);
        assert_eq!(SEEN_MASK.load(Ordering::Acquire), 0xDEAD_BEEF_CAFE_002Au64);
        assert_eq!(res1, 0xCAFE_BABE_1234_5678);

        ORDER.store(0, Ordering::Release);
        SEEN_MASK.store(0, Ordering::Release);
        let mem2 = exec_stub(test_orig_float as *const () as usize);
        let f2: extern "C" fn(f32, f32, f32, f32) -> f32 = unsafe { std::mem::transmute(mem2) };
        let res2 = f2(1.5, 2.0, 4.5, 0.25);
        unsafe { VirtualFree(mem2, 0, 0x8000) };
        assert_eq!(ORDER.load(Ordering::Acquire), 3);
        assert_eq!(SEEN_MASK.load(Ordering::Acquire), 0xDEAD_BEEF_CAFE_002Au64);
        assert!((res2 - 10.25).abs() < 1e-6);
    }
}
