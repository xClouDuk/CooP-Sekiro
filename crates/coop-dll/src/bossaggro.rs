//! Host-authoritative boss aggro control (`boss_aggro_type` setting).
//!
//! Modes:
//! - `0` (`Default`): vanilla Sekiro boss aggro (no hook override).
//! - `1` (`DPS`): targets the alive player dealing the highest rolling 10-second DPS to the boss.
//! - `2` (`Closest`): targets the closest alive player to the boss.
//! - `3` (`Random`): randomly picks an alive player every 2–6 seconds (can switch mid-combo).
//!
//! Affects **bosses only** (active encounter entities / boss gauge target), never regular enemies.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use crate::bosses;
use crate::game::{self, Chr, read, read_ptr, write};
use crate::hook;
use crate::log;
use crate::peers::{MAX_PLAYERS, PeerSet};
use crate::tuning::{BOSS_AGGRO_CLOSEST, BOSS_AGGRO_DEFAULT, BOSS_AGGRO_DPS, BOSS_AGGRO_RANDOM};

const SPRJ_TARGETING_VT_RVA: usize = 0x29635C0;
const SPRJ_TARGETING_UPDATE_VT_SLOT_RVA: usize = 0x29635D0; // slot 2 (+0x10)
const SPRJ_TARGETING_UPDATE_RVA: usize = 0x61FF40;
const COM_MANIP_VT_RVA: usize = 0x29D2FB8;

const CHR_NET_ID_OFF: usize = 0x78;
const CHR_MANIP_OFF: usize = 0x58;
const COM_AI_THINK_OFF: usize = 0x340;
const AI_THINK_TARGETING_OFF: usize = 0x7B30;
const CHR_TEAM_OFF: usize = 0x74;
const CHR_TARGET_FLAG_OFF: usize = 0x1A15;
const TARGET_HIDE_MASK: u8 = 0x81; // bit 0 + bit 7 checked by SearchHostile (0x62BF30)
const CHR_MODULES_OFF: usize = 0x1FF8;
const MOD_DATA_OFF: usize = 0x18;
const DATA_POSTURE_OFF: usize = 0x148;
const DATA_MAX_POSTURE_OFF: usize = 0x14C;

const WIRE_SLOT: u16 = 0xFFF0;
const T_DAMAGE: u8 = 21;
const MAX_ACTIVE_BOSSES: usize = 4;
const COMBAT_RANGE_M: f32 = 85.0;
const COMBAT_RANGE_SQ: f32 = COMBAT_RANGE_M * COMBAT_RANGE_M;

const DPS_WINDOW_SECS: usize = 10;
const DPS_HOLD_MS: u64 = 1_500;
const RANDOM_MIN_MS: u64 = 2_000;
const RANDOM_MAX_MS: u64 = 6_000;

static HOOK_TRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static ACTIVE_BOSS_COUNT: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_BOSS_TS: [AtomicUsize; MAX_ACTIVE_BOSSES] = [const { AtomicUsize::new(0) }; MAX_ACTIVE_BOSSES];
static ACTIVE_BOSS_CHOSEN: [AtomicUsize; MAX_ACTIVE_BOSSES] = [const { AtomicUsize::new(0) }; MAX_ACTIVE_BOSSES];
static ACTIVE_BOSS_NET_IDS: [AtomicUsize; MAX_ACTIVE_BOSSES] = [const { AtomicUsize::new(0xFFFF) }; MAX_ACTIVE_BOSSES];

static PLAYER_CHRS: [AtomicUsize; MAX_PLAYERS] = [const { AtomicUsize::new(0) }; MAX_PLAYERS];
static SAVED_TEAMS: [AtomicU8; MAX_PLAYERS] = [const { AtomicU8::new(0) }; MAX_PLAYERS];
static SAVED_FLAGS: [AtomicU8; MAX_PLAYERS] = [const { AtomicU8::new(0) }; MAX_PLAYERS];

static STATE: Mutex<AggroState> = Mutex::new(AggroState::new());

/// Clears active targeting overrides immediately (safe to call on session end / mode=Default).
pub fn clear_active() {
    ACTIVE_BOSS_COUNT.store(0, Ordering::Release);
    for slot in &ACTIVE_BOSS_TS {
        slot.store(0, Ordering::Release);
    }
    for slot in &ACTIVE_BOSS_CHOSEN {
        slot.store(0, Ordering::Release);
    }
    for slot in &ACTIVE_BOSS_NET_IDS {
        slot.store(0xFFFF, Ordering::Release);
    }
    for slot in &PLAYER_CHRS {
        slot.store(0, Ordering::Release);
    }
}

/// Clears a single peer's player ChrIns pointer before deletion.
pub fn clear_remote(peer: crate::peers::PeerId) {
    if let Some(slot) = PLAYER_CHRS.get(peer.index()) {
        slot.store(0, Ordering::Release);
    }
}

/// Clears all player ChrIns pointers on world rebuild.
pub fn clear_all_remotes() {
    for slot in &PLAYER_CHRS {
        slot.store(0, Ordering::Release);
    }
}

/// Resets boss aggro tracking on disconnect / session end.
pub fn on_session_end() {
    clear_active();
    if let Ok(mut st) = STATE.lock() {
        *st = AggroState::new();
    }
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    slot: u8,
    chr: usize,
    pos: [f32; 3],
}

fn dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Closest alive candidate within `COMBAT_RANGE_SQ` (with 0.5m squared hysteresis on ties).
fn select_closest(
    boss_pos: [f32; 3],
    candidates: &[Candidate],
    prev_slot: Option<u8>,
) -> Option<(u8, usize)> {
    let mut best: Option<(u8, usize, f32)> = None;
    let mut prev_d2: Option<f32> = None;
    for &c in candidates {
        let d2 = dist_sq(boss_pos, c.pos);
        if d2 > COMBAT_RANGE_SQ {
            continue;
        }
        if Some(c.slot) == prev_slot {
            prev_d2 = Some(d2);
        }
        if best.is_none_or(|(_, _, bd2)| d2 < bd2) {
            best = Some((c.slot, c.chr, d2));
        }
    }
    let (bslot, bchr, bd2) = best?;
    if let (Some(ps), Some(pd2)) = (prev_slot, prev_d2)
        && ps != bslot
        && bd2 + 0.5 >= pd2
    {
        if let Some(prev_cand) = candidates.iter().find(|c| c.slot == ps) {
            return Some((ps, prev_cand.chr));
        }
    }
    Some((bslot, bchr))
}

#[derive(Clone, Debug)]
struct BossDps {
    net_id: u16,
    last_sec: u64,
    buckets: [[u32; DPS_WINDOW_SECS]; MAX_PLAYERS],
    prev_hp: Option<i32>,
    prev_posture: Option<i32>,
    credited_hp: [i32; MAX_PLAYERS],
    credited_posture: [i32; MAX_PLAYERS],
    chosen_slot: Option<u8>,
    chosen_at_ms: u64,
}

impl BossDps {
    fn new(net_id: u16, now_ms: u64) -> Self {
        Self {
            net_id,
            last_sec: now_ms / 1000,
            buckets: [[0; DPS_WINDOW_SECS]; MAX_PLAYERS],
            prev_hp: None,
            prev_posture: None,
            credited_hp: [0; MAX_PLAYERS],
            credited_posture: [0; MAX_PLAYERS],
            chosen_slot: None,
            chosen_at_ms: 0,
        }
    }

    fn advance_sec(&mut self, sec: u64) {
        if sec <= self.last_sec {
            return;
        }
        let delta = (sec - self.last_sec) as usize;
        if delta >= DPS_WINDOW_SECS {
            self.buckets = [[0; DPS_WINDOW_SECS]; MAX_PLAYERS];
        } else {
            for s in (self.last_sec + 1)..=sec {
                let idx = (s as usize) % DPS_WINDOW_SECS;
                for p in &mut self.buckets {
                    p[idx] = 0;
                }
            }
        }
        self.last_sec = sec;
    }

    fn record_packet(&mut self, attacker_slot: u8, hp_dmg: i16, posture_dmg: i16, now_ms: u64) {
        let idx = attacker_slot as usize;
        if idx >= MAX_PLAYERS {
            return;
        }
        let sec = now_ms / 1000;
        self.advance_sec(sec);
        let hp = hp_dmg.max(0) as u32;
        let post = posture_dmg.max(0) as u32;
        let score = hp.saturating_add(post / 4);
        if score == 0 {
            return;
        }
        let b = (sec as usize) % DPS_WINDOW_SECS;
        self.buckets[idx][b] = self.buckets[idx][b].saturating_add(score);
        self.credited_hp[idx] = self.credited_hp[idx].saturating_add(hp as i32);
        self.credited_posture[idx] = self.credited_posture[idx].saturating_add(post as i32);
    }

    fn observe_local_stats(
        &mut self,
        local_slot: u8,
        hp: i32,
        max_hp: i32,
        posture: i32,
        max_posture: i32,
        now_ms: u64,
    ) {
        let sec = now_ms / 1000;
        self.advance_sec(sec);

        let mut ext_hp = 0i32;
        let mut ext_post = 0i32;
        for i in 0..MAX_PLAYERS {
            ext_hp = ext_hp.saturating_add(self.credited_hp[i]);
            ext_post = ext_post.saturating_add(self.credited_posture[i]);
            self.credited_hp[i] = 0;
            self.credited_posture[i] = 0;
        }

        let hp_cap = (max_hp / 3).max(400);
        let post_cap = (max_posture / 2).max(200);
        let raw_hp_drop = self.prev_hp.map_or(0, |p| p.saturating_sub(hp));
        let raw_post_drop = self.prev_posture.map_or(0, |p| p.saturating_sub(posture));
        self.prev_hp = Some(hp);
        self.prev_posture = Some(posture);

        let hp_drop = if raw_hp_drop <= hp_cap { raw_hp_drop } else { 0 };
        let post_drop = if raw_post_drop <= post_cap { raw_post_drop } else { 0 };

        let local_hp = hp_drop.saturating_sub(ext_hp).max(0) as u32;
        let local_post = post_drop.saturating_sub(ext_post).max(0) as u32;
        let score = local_hp.saturating_add(local_post / 4);
        if score > 0 && (local_slot as usize) < MAX_PLAYERS {
            let b = (sec as usize) % DPS_WINDOW_SECS;
            self.buckets[local_slot as usize][b] = self.buckets[local_slot as usize][b].saturating_add(score);
        }
    }

    fn total_score(&self, slot: u8) -> u32 {
        self.buckets
            .get(slot as usize)
            .map_or(0, |arr| arr.iter().copied().fold(0u32, u32::saturating_add))
    }

    fn choose(&mut self, boss_pos: [f32; 3], candidates: &[Candidate], now_ms: u64) -> Option<(u8, usize)> {
        self.advance_sec(now_ms / 1000);
        let mut best: Option<(u8, usize, u32)> = None;
        let mut cur_alive: Option<(u8, usize, u32)> = None;
        for &c in candidates {
            if dist_sq(boss_pos, c.pos) > COMBAT_RANGE_SQ {
                continue;
            }
            let sc = self.total_score(c.slot);
            if Some(c.slot) == self.chosen_slot {
                cur_alive = Some((c.slot, c.chr, sc));
            }
            if best.is_none_or(|(_, _, bsc)| sc > bsc) {
                best = Some((c.slot, c.chr, sc));
            }
        }
        let (bslot, bchr, bsc) = best?;
        if bsc == 0 {
            let picked = select_closest(boss_pos, candidates, self.chosen_slot)?;
            self.chosen_slot = Some(picked.0);
            if self.chosen_at_ms == 0 {
                self.chosen_at_ms = now_ms;
            }
            return Some(picked);
        }
        if let Some((cs, cchr, csc)) = cur_alive {
            let hold_ok = now_ms.saturating_sub(self.chosen_at_ms) < DPS_HOLD_MS;
            let threshold = csc.saturating_add(csc / 10).saturating_add(25);
            if cs == bslot || hold_ok || bsc < threshold {
                return Some((cs, cchr));
            }
        }
        self.chosen_slot = Some(bslot);
        self.chosen_at_ms = now_ms;
        Some((bslot, bchr))
    }
}

#[derive(Clone, Debug)]
struct BossRandom {
    net_id: u16,
    target_slot: Option<u8>,
    next_switch_ms: u64,
    rng: u64,
}

impl BossRandom {
    fn new(net_id: u16, seed: u64) -> Self {
        Self { net_id, target_slot: None, next_switch_ms: 0, rng: seed ^ (net_id as u64) }
    }

    fn choose(&mut self, boss_pos: [f32; 3], candidates: &[Candidate], now_ms: u64) -> Option<(u8, usize)> {
        let in_range: Vec<Candidate> = candidates
            .iter()
            .copied()
            .filter(|c| dist_sq(boss_pos, c.pos) <= COMBAT_RANGE_SQ)
            .collect();
        if in_range.is_empty() {
            return None;
        }
        let cur_cand = self.target_slot.and_then(|s| in_range.iter().copied().find(|c| c.slot == s));
        if let Some(c) = cur_cand
            && now_ms < self.next_switch_ms
        {
            return Some((c.slot, c.chr));
        }

        self.rng = splitmix64(self.rng ^ now_ms.wrapping_mul(0x517C_C1B7_2722_0A95));
        let pick_idx = if in_range.len() > 1 {
            let others: Vec<usize> = in_range
                .iter()
                .enumerate()
                .filter(|(_, c)| Some(c.slot) != self.target_slot)
                .map(|(i, _)| i)
                .collect();
            others[(self.rng as usize) % others.len()]
        } else {
            0
        };
        self.rng = splitmix64(self.rng);
        let span = RANDOM_MAX_MS - RANDOM_MIN_MS + 1;
        let hold_ms = RANDOM_MIN_MS + (self.rng % span);
        let picked = in_range[pick_idx];
        self.target_slot = Some(picked.slot);
        self.next_switch_ms = now_ms.saturating_add(hold_ms);
        Some((picked.slot, picked.chr))
    }
}

struct AggroState {
    boss_entity: i32,
    last_mode: u8,
    dps: Vec<BossDps>,
    random: Vec<BossRandom>,
    closest_slot: Vec<(u16, u8)>,
}

impl AggroState {
    const fn new() -> Self {
        Self {
            boss_entity: 0,
            last_mode: BOSS_AGGRO_DEFAULT,
            dps: Vec::new(),
            random: Vec::new(),
            closest_slot: Vec::new(),
        }
    }

    fn reset_fight(&mut self, boss_entity: i32, mode: u8) {
        self.boss_entity = boss_entity;
        self.last_mode = mode;
        self.dps.clear();
        self.random.clear();
        self.closest_slot.clear();
    }

    fn dps_mut(&mut self, net_id: u16, now_ms: u64) -> &mut BossDps {
        if let Some(i) = self.dps.iter().position(|b| b.net_id == net_id) {
            return &mut self.dps[i];
        }
        self.dps.push(BossDps::new(net_id, now_ms));
        self.dps.last_mut().unwrap()
    }

    fn random_mut(&mut self, net_id: u16, now_ms: u64) -> &mut BossRandom {
        if let Some(i) = self.random.iter().position(|b| b.net_id == net_id) {
            return &mut self.random[i];
        }
        self.random.push(BossRandom::new(net_id, now_ms ^ 0xA5A5_5A5A_1234_5678));
        self.random.last_mut().unwrap()
    }
}

/// Parses a `T_DAMAGE` (type 21) wire-form packet and attributes HP/posture damage to the active boss.
pub fn parse_damage_packet(t: u8, data: &[u8]) -> Option<(u16, u8, i16, i16)> {
    if t != T_DAMAGE || data.len() < 14 {
        return None;
    }
    let victim = u16::from_le_bytes([data[0], data[1]]);
    let hp_dmg = i16::from_le_bytes([data[4], data[5]]);
    let post_dmg = i16::from_le_bytes([data[6], data[7]]);
    let attacker = u16::from_le_bytes([data[12], data[13]]);
    if (attacker & 0xFFF0) != WIRE_SLOT {
        return None;
    }
    let slot = (attacker & 0xF) as u8;
    if (slot as usize) >= MAX_PLAYERS {
        return None;
    }
    Some((victim, slot, hp_dmg, post_dmg))
}

/// Called from `nsession.rs` right before `pnet_from_wire` (rx) and right after `pnet_to_wire` (tx).
/// Fast-paths immediately when no boss aggro tracking is active.
pub fn on_damage_packet(t: u8, data: &[u8], now_ms: u64) {
    let count = ACTIVE_BOSS_COUNT.load(Ordering::Acquire);
    if count == 0 || t != T_DAMAGE {
        return;
    }
    let Some((victim, slot, hp_dmg, post_dmg)) = parse_damage_packet(t, data) else {
        return;
    };
    let is_active_boss = ACTIVE_BOSS_NET_IDS[..count]
        .iter()
        .any(|id| id.load(Ordering::Relaxed) == victim as usize);
    if !is_active_boss {
        return;
    }
    if let Ok(mut st) = STATE.try_lock() {
        st.dps_mut(victim, now_ms).record_packet(slot, hp_dmg, post_dmg, now_ms);
    }
}

/// Builds a position-independent Win64 wrapper stub that calls `pre(rcx) -> u64`, calls `orig`
/// with all incoming register/XMM/stack arguments intact, calls `post(mask)`, and returns `orig`'s
/// `rax`/`xmm0` result unchanged.
pub fn build_targeting_stub(pre: usize, orig: usize, post: usize) -> Vec<u8> {
    let mut c = Vec::with_capacity(256);
    c.extend_from_slice(&[0x53]); // push rbx
    c.extend_from_slice(&[0x48, 0x81, 0xEC, 0xB0, 0x00, 0x00, 0x00]); // sub rsp, 0xB0
    // Save integer args rcx, rdx, r8, r9 at [rsp+0x40..0x58]
    c.extend_from_slice(&[0x48, 0x89, 0x4C, 0x24, 0x40]);
    c.extend_from_slice(&[0x48, 0x89, 0x54, 0x24, 0x48]);
    c.extend_from_slice(&[0x4C, 0x89, 0x44, 0x24, 0x50]);
    c.extend_from_slice(&[0x4C, 0x89, 0x4C, 0x24, 0x58]);
    // Save XMM args xmm0..xmm3 at [rsp+0x60..0x90]
    c.extend_from_slice(&[0x0F, 0x29, 0x44, 0x24, 0x60]);
    c.extend_from_slice(&[0x0F, 0x29, 0x4C, 0x24, 0x70]);
    c.extend_from_slice(&[0x0F, 0x29, 0x94, 0x24, 0x80, 0x00, 0x00, 0x00]);
    c.extend_from_slice(&[0x0F, 0x29, 0x9C, 0x24, 0x90, 0x00, 0x00, 0x00]);
    // Call pre(ts = rcx) -> u64, store mask at [rsp+0xA0]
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

extern "C" fn targeting_pre(ts: usize) -> u64 {
    let count = ACTIVE_BOSS_COUNT.load(Ordering::Acquire).min(MAX_ACTIVE_BOSSES);
    if count == 0 || ts == 0 {
        return 0;
    }
    let Some(idx) = (0..count).find(|&i| ACTIVE_BOSS_TS[i].load(Ordering::Relaxed) == ts) else {
        return 0;
    };
    let chosen = ACTIVE_BOSS_CHOSEN[idx].load(Ordering::Acquire);
    if chosen == 0 {
        return 0;
    }
    let mut mask = 0u64;
    for (i, slot) in PLAYER_CHRS.iter().enumerate() {
        let chr = slot.load(Ordering::Acquire);
        if chr == 0 || chr == chosen {
            continue;
        }
        let (Some(team), Some(flags)) = (read::<u8>(chr + CHR_TEAM_OFF), read::<u8>(chr + CHR_TARGET_FLAG_OFF)) else {
            continue;
        };
        SAVED_TEAMS[i].store(team, Ordering::Relaxed);
        SAVED_FLAGS[i].store(flags, Ordering::Relaxed);
        let _ = write(chr + CHR_TEAM_OFF, 0u8);
        let _ = write(chr + CHR_TARGET_FLAG_OFF, flags & !TARGET_HIDE_MASK);
        mask |= 1u64 << i;
    }
    mask
}

extern "C" fn targeting_post(mask: u64) {
    if mask == 0 {
        return;
    }
    for (i, slot) in PLAYER_CHRS.iter().enumerate() {
        if (mask & (1u64 << i)) == 0 {
            continue;
        }
        let chr = slot.load(Ordering::Acquire);
        if chr != 0 {
            let _ = write(chr + CHR_TEAM_OFF, SAVED_TEAMS[i].load(Ordering::Relaxed));
            let _ = write(chr + CHR_TARGET_FLAG_OFF, SAVED_FLAGS[i].load(Ordering::Relaxed));
        }
    }
}

fn install_hook_if_needed() {
    if HOOK_TRIED.swap(true, Ordering::AcqRel) {
        return;
    }
    let base = game::module_base();
    let orig = base + SPRJ_TARGETING_UPDATE_RVA;
    let vt_slot = base + SPRJ_TARGETING_UPDATE_VT_SLOT_RVA;
    if read::<usize>(vt_slot) != Some(orig) {
        log::line(&format!(
            "bossaggro: unexpected SprjTargetingSystem::Update slot {:#x?} (expected {orig:#x}), skipping hook",
            read::<usize>(vt_slot)
        ));
        return;
    }
    let Some(page) = hook::alloc_near_pub(orig) else {
        log::line("bossaggro: no executable page near module for targeting wrapper stub");
        return;
    };
    let stub = build_targeting_stub(
        targeting_pre as *const () as usize,
        orig,
        targeting_post as *const () as usize,
    );
    unsafe {
        std::ptr::copy_nonoverlapping(stub.as_ptr(), page as *mut u8, stub.len());
    }
    if hook::patch_code(
        SPRJ_TARGETING_UPDATE_VT_SLOT_RVA,
        &orig.to_le_bytes(),
        &page.to_le_bytes(),
        "bossaggro SprjTargetingSystem::Update vtable",
    ) {
        log::line(&format!("bossaggro: wrapped SprjTargetingSystem::Update ({orig:#x}) -> stub {page:#x}"));
    }
}

fn targeting_system_of(chr: Chr, base: usize) -> Option<usize> {
    let manip = read_ptr(chr.0 + CHR_MANIP_OFF)?;
    if read::<usize>(manip)? != base + COM_MANIP_VT_RVA {
        return None;
    }
    let ai_think = read_ptr(manip + COM_AI_THINK_OFF)?;
    let ts = read_ptr(ai_think + AI_THINK_TARGETING_OFF)?;
    if read::<usize>(ts)? != base + SPRJ_TARGETING_VT_RVA {
        return None;
    }
    Some(ts)
}

fn chr_posture(chr: Chr) -> Option<(i32, i32)> {
    let modules = read_ptr(chr.0 + CHR_MODULES_OFF)?;
    let data = read_ptr(modules + MOD_DATA_OFF)?;
    let cur = read::<i32>(data + DATA_POSTURE_OFF)?;
    let max = read::<i32>(data + DATA_MAX_POSTURE_OFF)?;
    Some((cur, max))
}

fn collect_boss_chrs(main_entity: i32) -> Vec<(i32, Chr)> {
    let mut out = Vec::with_capacity(MAX_ACTIVE_BOSSES);
    if let Some(enc) = bosses::encounter_of(main_entity) {
        for &eid in enc.entities {
            if let Some(c) = game::chr_by_entity_id(eid)
                && c.hp().is_some_and(|h| h > 0)
                && !out.iter().any(|&(_, existing): &(i32, Chr)| existing == c)
            {
                out.push((eid, c));
                if out.len() >= MAX_ACTIVE_BOSSES {
                    return out;
                }
            }
        }
    }
    if main_entity > 0
        && let Some(c) = game::chr_by_entity_id(main_entity)
        && c.hp().is_some_and(|h| h > 0)
        && !out.iter().any(|&(_, existing)| existing == c)
    {
        out.push((main_entity, c));
    }
    out
}

/// Per-frame update called from `puppet.rs` with the effective host-authoritative boss aggro mode.
pub fn tick(player: Chr, peers: &PeerSet, mode: u8, now_ms: u64) {
    if mode == BOSS_AGGRO_DEFAULT || peers.is_empty() {
        clear_active();
        if let Ok(mut st) = STATE.lock()
            && st.last_mode != mode
        {
            st.reset_fight(0, mode);
        }
        return;
    }

    let Some(bs) = game::boss_state() else {
        clear_active();
        if let Ok(mut st) = STATE.lock()
            && st.boss_entity != 0
        {
            st.reset_fight(0, mode);
        }
        return;
    };

    install_hook_if_needed();

    let boss_chrs = collect_boss_chrs(bs.entity);
    if boss_chrs.is_empty() {
        clear_active();
        return;
    }

    let mut player_slots = [0usize; MAX_PLAYERS];
    let mut candidates = Vec::with_capacity(MAX_PLAYERS);
    let my_slot = peers.me().slot();
    if (my_slot as usize) < MAX_PLAYERS
        && player.hp().is_some_and(|h| h > 0)
        && let Some(pos) = player.position()
    {
        player_slots[my_slot as usize] = player.0;
        candidates.push(Candidate { slot: my_slot, chr: player.0, pos });
    }
    for p in peers.iter() {
        if let Some(rc) = p.native
            && p.alive()
            && p.death_at.is_none()
            && rc.hp().is_some_and(|h| h > 0)
            && let Some(pos) = rc.position()
        {
            player_slots[p.id.index()] = rc.0;
            candidates.push(Candidate { slot: p.id.slot(), chr: rc.0, pos });
        }
    }
    for (a, ptr) in PLAYER_CHRS.iter().zip(player_slots) {
        a.store(ptr, Ordering::Release);
    }

    let base = game::module_base();
    let Ok(mut st) = STATE.lock() else {
        clear_active();
        return;
    };
    let same_fight = st.boss_entity == bs.entity
        || (st.boss_entity > 0
            && bosses::encounter_of(st.boss_entity)
                .zip(bosses::encounter_of(bs.entity))
                .is_some_and(|(a, b)| bosses::same_encounter(a, b)));
    if !same_fight || st.last_mode != mode {
        st.reset_fight(bs.entity, mode);
    }

    let mut count = 0usize;
    for (eid, bchr) in boss_chrs {
        if count >= MAX_ACTIVE_BOSSES {
            break;
        }
        let Some(bpos) = bchr.position() else { continue };
        let Some(hp) = bchr.hp() else { continue };
        let max_hp = bchr.max_hp().unwrap_or(hp).max(1);
        let net_id = read::<u16>(bchr.0 + CHR_NET_ID_OFF).unwrap_or(eid as u16);

        if mode == BOSS_AGGRO_DPS {
            let (post, max_post) = chr_posture(bchr).unwrap_or((0, 1));
            st.dps_mut(net_id, now_ms)
                .observe_local_stats(my_slot, hp, max_hp, post, max_post.max(1), now_ms);
        }

        let Some(ts) = targeting_system_of(bchr, base) else { continue };
        let in_range_count = candidates
            .iter()
            .filter(|c| dist_sq(bpos, c.pos) <= COMBAT_RANGE_SQ)
            .count();

        let chosen_chr = if in_range_count < 2 {
            0
        } else {
            match mode {
                BOSS_AGGRO_DPS => st.dps_mut(net_id, now_ms).choose(bpos, &candidates, now_ms).map_or(0, |(_, c)| c),
                BOSS_AGGRO_CLOSEST => {
                    let prev = st.closest_slot.iter().find(|&&(id, _)| id == net_id).map(|&(_, s)| s);
                    match select_closest(bpos, &candidates, prev) {
                        Some((s, c)) => {
                            if let Some(entry) = st.closest_slot.iter_mut().find(|(id, _)| *id == net_id) {
                                entry.1 = s;
                            } else {
                                st.closest_slot.push((net_id, s));
                            }
                            c
                        }
                        None => 0,
                    }
                }
                BOSS_AGGRO_RANDOM => st
                    .random_mut(net_id, now_ms)
                    .choose(bpos, &candidates, now_ms)
                    .map_or(0, |(_, c)| c),
                _ => 0,
            }
        };

        ACTIVE_BOSS_TS[count].store(ts, Ordering::Release);
        ACTIVE_BOSS_CHOSEN[count].store(chosen_chr, Ordering::Release);
        ACTIVE_BOSS_NET_IDS[count].store(net_id as usize, Ordering::Release);
        count += 1;
    }

    for i in count..MAX_ACTIVE_BOSSES {
        ACTIVE_BOSS_TS[i].store(0, Ordering::Release);
        ACTIVE_BOSS_CHOSEN[i].store(0, Ordering::Release);
        ACTIVE_BOSS_NET_IDS[i].store(0xFFFF, Ordering::Release);
    }
    ACTIVE_BOSS_COUNT.store(count, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(slot: u8, chr: usize, x: f32) -> Candidate {
        Candidate { slot, chr, pos: [x, 0.0, 0.0] }
    }

    #[test]
    fn stub_contains_addresses_and_epilogue() {
        let pre = 0x1111_2222_3333_4444usize;
        let orig = 0x5555_6666_7777_8888usize;
        let post = 0x9999_AAAA_BBBB_CCCCusize;
        let stub = build_targeting_stub(pre, orig, post);
        assert!(stub.ends_with(&[0x5B, 0xC3]));
        assert!(stub.windows(8).any(|w| w == (pre as u64).to_le_bytes()));
        assert!(stub.windows(8).any(|w| w == (orig as u64).to_le_bytes()));
        assert!(stub.windows(8).any(|w| w == (post as u64).to_le_bytes()));
    }

    #[test]
    fn closest_prefers_nearest_and_excludes_out_of_range() {
        let boss = [0.0, 0.0, 0.0];
        let cands = [cand(0, 0x100, 12.0), cand(1, 0x200, 5.0), cand(2, 0x300, 100.0)];
        assert_eq!(select_closest(boss, &cands, None), Some((1, 0x200)));
        // Dead/missing candidate (not passed) & hysteresis within 0.5
        let tie_cands = [cand(0, 0x100, 5.0), cand(1, 0x200, 5.02)];
        assert_eq!(select_closest(boss, &tie_cands, Some(1)), Some((1, 0x200)));
        // 60 m is inside 85 m wide-arena range, while 95 m is out of range -> None
        assert_eq!(select_closest(boss, &[cand(2, 0x300, 60.0)], None), Some((2, 0x300)));
        assert_eq!(select_closest(boss, &[cand(2, 0x300, 95.0)], None), None);
    }

    #[test]
    fn dps_rolling_window_and_decays_old_bursts() {
        let boss = [0.0, 0.0, 0.0];
        let cands = [cand(0, 0x100, 4.0), cand(1, 0x200, 3.0)];
        let mut dps = BossDps::new(0x0801, 1_000);
        // Zero DPS falls back to closest (slot 1)
        assert_eq!(dps.choose(boss, &cands, 1_000), Some((1, 0x200)));

        // Slot 0 deals big damage burst at t=1s
        dps.record_packet(0, 500, 0, 1_000);
        assert_eq!(dps.choose(boss, &cands, 2_600), Some((0, 0x100)));

        // Slot 1 deals small damage while Slot 0 holds (within 10% + 25 hysteresis -> stays on 0)
        dps.record_packet(1, 450, 0, 4_200);
        assert_eq!(dps.choose(boss, &cands, 4_500), Some((0, 0x100)));

        // After 11s, Slot 0's burst from t=1s decays out; Slot 1's damage at t=4.2s dominates
        assert_eq!(dps.choose(boss, &cands, 12_000), Some((1, 0x200)));

        // If target leaves/dies (excluded from cands), switches immediately to alive slot 0
        assert_eq!(dps.choose(boss, &[cand(0, 0x100, 4.0)], 12_500), Some((0, 0x100)));
    }

    #[test]
    fn parse_damage_packet_extracts_wire_attacker_and_values() {
        let mut pkt = [0u8; 20];
        pkt[0..2].copy_from_slice(&0x0805u16.to_le_bytes()); // victim boss netId
        pkt[4..6].copy_from_slice(&240i16.to_le_bytes()); // HP dmg
        pkt[6..8].copy_from_slice(&120i16.to_le_bytes()); // posture dmg
        pkt[12..14].copy_from_slice(&(WIRE_SLOT | 2).to_le_bytes()); // attacker slot 2
        assert_eq!(parse_damage_packet(T_DAMAGE, &pkt), Some((0x0805, 2, 240, 120)));
        assert_eq!(parse_damage_packet(5, &pkt), None);
        pkt[12..14].copy_from_slice(&0x1234u16.to_le_bytes()); // non-player attacker
        assert_eq!(parse_damage_packet(T_DAMAGE, &pkt), None);
    }

    #[test]
    fn random_switches_within_2_to_6_seconds_and_avoids_repeat() {
        let boss = [0.0, 0.0, 0.0];
        let cands = [cand(0, 0x100, 4.0), cand(1, 0x200, 5.0)];
        let mut rnd = BossRandom::new(0x0801, 12345);

        let first = rnd.choose(boss, &cands, 10_000).unwrap();
        let next_at = rnd.next_switch_ms;
        assert!(next_at >= 12_000 && next_at <= 16_000, "next_at={next_at}");
        // Before timer expires, keeps same target (even across ticks)
        assert_eq!(rnd.choose(boss, &cands, next_at - 1), Some(first));
        // Once timer expires, switches to the other alive player
        let second = rnd.choose(boss, &cands, next_at).unwrap();
        assert_ne!(second.0, first.0);
        // If current target dies (removed), picks surviving player immediately even before timer
        let only_first = [cands[if first.0 == 0 { 0 } else { 1 }]];
        assert_eq!(rnd.choose(boss, &only_first, next_at + 100), Some(first));
    }
}
