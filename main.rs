use std::collections::HashMap;
use std::env;
use std::fs;
use std::process;
use std::time::Instant;

const MAGIC_HEADER: &[u8; 4] = b"CTSC";
const MAGIC_TRAILER: &[u8; 4] = b"STDC";
const VERSION_V2: u16 = 0x0200;
const J_SELF_DIM: u16 = 64;
const TOPOLOGY_RAW_AGNOSTIC: u8 = 4;
const FLAG_STORE: u8 = 0x00;
const FLAG_PAQ_V4: u8 = 0x04;

const NUM_HASH_MODELS: usize = 18;
const NUM_MIXER_INPUTS: usize = 40; // 18*2 + Order0 + Order1 + 2*MatchModel
const NUM_MIXER_CONTEXTS: usize = 256;

// 4,194,304 buckets * 4 slots * 16 bytes = 268,435,456 bytes (~256 MiB)
const BUCKET_COUNT: usize = 1 << 22;
const BUCKET_MASK: usize = BUCKET_COUNT - 1;

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[inline(always)]
fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

#[inline(always)]
fn mix_hash(h: u32, v: u32) -> u32 {
    hash_u32(h.rotate_left(5).wrapping_mul(0x9E37_79B1) ^ v)
}

struct Tables {
    stretch: [i32; 4096],
    squash: [i32; 4096],
    nex: [[u8; 2]; 256],
    init_probs: [u32; 256],
}

impl Tables {
    fn new() -> Self {
        let mut stretch = [0i32; 4096];
        stretch[0] = -2047;
        for i in 1..4096 {
            let p = (i as f64) / 4096.0;
            let v = (256.0 * (p / (1.0 - p)).ln()).round() as i32;
            stretch[i] = v.clamp(-2047, 2047);
        }

        let mut squash = [0i32; 4096];
        for i in 0..4096 {
            let x = ((i as i32) - 2048) as f64 / 256.0;
            let p = 1.0 / (1.0 + (-x).exp());
            let v = (p * 4096.0).round() as i32;
            squash[i] = v.clamp(1, 4095);
        }

        // Build 256-state bit history FSM with PAQ-style opposite-bit recency decay
        let step = |mut n0: u16, mut n1: u16, bit: u8| -> (u16, u16) {
            if bit == 0 {
                if n1 > 1 {
                    n1 = 1 + (n1 >> 1);
                }
                n0 += 1;
            } else {
                if n0 > 1 {
                    n0 = 1 + (n0 >> 1);
                }
                n1 += 1;
            }
            while n0 + n1 > 34 {
                if n0 > 1 {
                    n0 = (n0 * 3) >> 2;
                }
                if n1 > 1 {
                    n1 = (n1 * 3) >> 2;
                }
                if n0 + n1 > 34 {
                    if n0 >= n1 && n0 > 1 {
                        n0 -= 1;
                    } else if n1 > 1 {
                        n1 -= 1;
                    } else {
                        break;
                    }
                }
            }
            (n0, n1)
        };

        let mut states: Vec<(u16, u16)> = Vec::with_capacity(256);
        let mut smap: HashMap<(u16, u16), u8> = HashMap::with_capacity(256);
        states.push((0, 0));
        smap.insert((0, 0), 0);

        let mut q_idx = 0usize;
        while q_idx < states.len() && states.len() < 256 {
            let (n0, n1) = states[q_idx];
            q_idx += 1;
            for b in 0..2u8 {
                let nxt = step(n0, n1, b);
                if !smap.contains_key(&nxt) && states.len() < 256 {
                    let id = states.len() as u8;
                    smap.insert(nxt, id);
                    states.push(nxt);
                }
            }
        }

        let mut nex = [[0u8; 2]; 256];
        let mut init_probs = [2048u32 << 10; 256];
        for (i, &(n0, n1)) in states.iter().enumerate() {
            let p12 = (((n1 as u32) * 2 + 1) * 4096) / ((n0 as u32 + n1 as u32) * 2 + 2);
            init_probs[i] = (p12.clamp(1, 4095)) << 20;
            for b in 0..2u8 {
                let (mut a, mut c) = step(n0, n1, b);
                while !smap.contains_key(&(a, c)) {
                    if a >= c && a > 1 {
                        a -= 1;
                    } else if c > 1 {
                        c -= 1;
                    } else {
                        a = 0;
                        c = 0;
                        break;
                    }
                }
                nex[i][b as usize] = smap[&(a, c)];
            }
        }

        Self {
            stretch,
            squash,
            nex,
            init_probs,
        }
    }

    #[inline(always)]
    fn squash_val(&self, x: i32) -> i32 {
        let idx = (x + 2048).clamp(0, 4095) as usize;
        self.squash[idx]
    }
}

struct StateMap {
    t: [u32; 256], // upper 22 bits: prob (0..1<<22), lower 10 bits: count (0..1023)
}

impl StateMap {
    fn new(init_probs: &[u32; 256]) -> Self {
        let mut t = [0u32; 256];
        t.copy_from_slice(init_probs);
        Self { t }
    }

    #[inline(always)]
    fn p(&self, state: u8) -> i32 {
        ((self.t[state as usize] >> 20) as i32).clamp(1, 4095)
    }

    #[inline(always)]
    fn update(&mut self, state: u8, bit: u8) {
        let v = self.t[state as usize];
        let mut cnt = (v & 1023) as i32;
        let p = (v >> 10) as i32; // 22-bit prob
        let target = (bit as i32) << 22;
        let delta = (target - p) / (cnt + 3);
        let new_p = (p + delta).clamp(1, (1 << 22) - 1) as u32;
        if cnt < 1020 {
            cnt += 1;
        }
        self.t[state as usize] = (new_p << 10) | (cnt as u32);
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Slot {
    chk: u32,
    run_byte: u8,
    run_len: u8,
    states: [u8; 7],
    last_byte: u8,
    _pad: [u8; 2],
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            chk: 0,
            run_byte: 0,
            run_len: 0,
            states: [0; 7],
            last_byte: 0,
            _pad: [0; 2],
        }
    }
}

struct ContextPool {
    slots: Vec<Slot>,
}

impl ContextPool {
    fn new() -> Self {
        Self {
            slots: vec![Slot::default(); BUCKET_COUNT * 4],
        }
    }

    #[inline(always)]
    fn lookup_or_alloc(&mut self, h: u32) -> usize {
        let b_idx = ((h as usize) & BUCKET_MASK) << 2;
        let chk = h ^ 0xA5A5_5A5A;
        let mut best_i = b_idx;
        let mut best_score = u16::MAX;

        for k in 0..4 {
            let idx = b_idx + k;
            let s = &self.slots[idx];
            if s.chk == chk {
                return idx;
            }
            if s.chk == 0 && s.states[0] == 0 {
                best_i = idx;
                best_score = 0;
                break;
            }
            let score = (s.run_len as u16) * 4 + (s.states[0] as u16);
            if score < best_score {
                best_score = score;
                best_i = idx;
            }
        }

        self.slots[best_i] = Slot {
            chk,
            run_byte: 0,
            run_len: 0,
            states: [0; 7],
            last_byte: 0,
            _pad: [0; 2],
        };
        best_i
    }
}

struct Apm {
    t: Vec<u16>, // 12-bit prob << 4 (16-bit)
    mask: usize,
}

impl Apm {
    fn new(contexts: usize) -> Self {
        let mut t = vec![0u16; contexts * 33];
        for c in 0..contexts {
            for j in 0..33 {
                let x = ((j as i32) - 16) as f64 * (4096.0 / 32.0) / 256.0;
                let p = 1.0 / (1.0 + (-x).exp());
                let v = (p * 65536.0).round() as i32;
                t[c * 33 + j] = v.clamp(16, 65519) as u16;
            }
        }
        Self {
            t,
            mask: contexts - 1,
        }
    }

    #[inline(always)]
    fn predict(&self, ctx: usize, pr_stretched: i32) -> (i32, usize, i32) {
        let scaled = (pr_stretched + 2048).clamp(0, 4095);
        let j = ((scaled * 32) >> 12).clamp(0, 31) as usize;
        let frac = (scaled * 32) & 4095;
        let base = (ctx & self.mask) * 33 + j;
        let p0 = self.t[base] as i32;
        let p1 = self.t[base + 1] as i32;
        let p16 = p0 + (((p1 - p0) * frac) >> 12);
        ((p16 >> 4).clamp(1, 4095), base, frac)
    }

    #[inline(always)]
    fn update(&mut self, base: usize, frac: i32, bit: u8, rate: i32) {
        let target = if bit != 0 { 65535i32 } else { 0i32 };
        let g = (4096 - frac) >> 4;
        let d0 = ((target - self.t[base] as i32) * g) >> (8 + rate);
        let d1 = ((target - self.t[base + 1] as i32) * (256 - g)) >> (8 + rate);
        self.t[base] = (self.t[base] as i32 + d0).clamp(16, 65519) as u16;
        self.t[base + 1] = (self.t[base + 1] as i32 + d1).clamp(16, 65519) as u16;
    }
}

struct Predictor {
    tables: Tables,
    pool: ContextPool,
    state_maps: Vec<StateMap>,
    c0: [u8; 256],
    c1: Vec<u8>,
    sm0: StateMap,
    sm1: StateMap,

    // Rolling byte history & full MatchModel
    history: Vec<u8>,
    match_t4: Vec<u32>,
    match_t8: Vec<u32>,
    match_t12: Vec<u32>,
    match_pos: usize,
    match_len: usize,

    // Context tracking
    b1: u8,
    b2: u8,
    b3: u8,
    b4: u8,
    b5: u8,
    b6: u8,
    b7: u8,
    b8: u8,
    roll12: u32,

    word0: u32,
    word1: u32,
    word2: u32,
    word3: u32,
    word_len: u8,
    prev_punct: u8,

    xml_tag_hash: u32,
    xml_in_tag: u8,
    link_depth: u8,
    line_col: u16,

    // Per-byte cached slots
    base_hashes: [u32; NUM_HASH_MODELS],
    base_slots: [usize; NUM_HASH_MODELS],
    cur_slots: [usize; NUM_HASH_MODELS],

    // 256-context Logistic Mixer
    weights: Vec<[i32; NUM_MIXER_INPUTS]>,

    // Dual APMs
    apm1: Apm,
    apm2: Apm,
}

impl Predictor {
    fn new(expected_len: usize) -> Self {
        let tables = Tables::new();
        let mut state_maps = Vec::with_capacity(NUM_HASH_MODELS);
        for _ in 0..NUM_HASH_MODELS {
            state_maps.push(StateMap::new(&tables.init_probs));
        }
        let sm0 = StateMap::new(&tables.init_probs);
        let sm1 = StateMap::new(&tables.init_probs);

        Self {
            tables,
            pool: ContextPool::new(),
            state_maps,
            c0: [0u8; 256],
            c1: vec![0u8; 65_536],
            sm0,
            sm1,
            history: Vec::with_capacity(expected_len.min(105_000_000)),
            match_t4: vec![0u32; 1 << 22],
            match_t8: vec![0u32; 1 << 22],
            match_t12: vec![0u32; 1 << 22],
            match_pos: 0,
            match_len: 0,
            b1: 0,
            b2: 0,
            b3: 0,
            b4: 0,
            b5: 0,
            b6: 0,
            b7: 0,
            b8: 0,
            roll12: 0,
            word0: 0,
            word1: 0,
            word2: 0,
            word3: 0,
            word_len: 0,
            prev_punct: 0,
            xml_tag_hash: 0,
            xml_in_tag: 0,
            link_depth: 0,
            line_col: 0,
            base_hashes: [0; NUM_HASH_MODELS],
            base_slots: [0; NUM_HASH_MODELS],
            cur_slots: [0; NUM_HASH_MODELS],
            weights: vec![[512i32; NUM_MIXER_INPUTS]; NUM_MIXER_CONTEXTS],
            apm1: Apm::new(65_536),
            apm2: Apm::new(4_096),
        }
    }

    #[inline(always)]
    fn compute_base_hashes(&mut self) {
        let b1 = self.b1 as u32;
        let b2 = self.b2 as u32;
        let b3 = self.b3 as u32;
        let b4 = self.b4 as u32;
        let b5 = self.b5 as u32;
        let b6 = self.b6 as u32;
        let b7 = self.b7 as u32;
        let b8 = self.b8 as u32;

        let h2 = hash_u32((b2 << 8) | b1 ^ 0x1001_0001);
        let h3 = mix_hash(h2, b3 ^ 0x2002_0002);
        let h4 = mix_hash(h3, b4 ^ 0x3003_0003);
        let h5 = mix_hash(h4, b5 ^ 0x4004_0004);
        let h6 = mix_hash(h5, b6 ^ 0x5005_0005);
        let h8 = mix_hash(mix_hash(h6, b7), b8 ^ 0x6006_0006);
        let h12 = hash_u32(self.roll12 ^ 0x7007_0007);

        let hs1 = hash_u32((b4 << 8) | b2 ^ 0x8008_0008);
        let hs2 = hash_u32((b3 << 8) | b1 ^ 0x9009_0009);
        let hc3 = hash_u32(((b3 | 32) << 16) | ((b2 | 32) << 8) | (b1 | 32) ^ 0xA00A_000A);
        let hc5 = mix_hash(hc3, ((b5 | 32) << 8) | (b4 | 32) ^ 0xB00B_000B);

        let hw0 = hash_u32(self.word0 ^ 0xC00C_000C);
        let hw1 = mix_hash(hw0, self.word1 ^ 0xD00D_000D);
        let hw2 = mix_hash(hw1, self.word2 ^ 0xE00E_000E);
        let hw_skip = mix_hash(hw0, self.word2 ^ 0xF00F_000F);
        let hw_meta = mix_hash(
            hw0,
            ((self.word_len as u32) << 8) | (self.prev_punct as u32) ^ 0x1234_5678,
        );

        let hxml = mix_hash(self.xml_tag_hash, (b1 << 8) | (self.xml_in_tag as u32));
        let hpos = hash_u32(
            (((self.line_col.min(127) as u32) << 16)
                | ((self.link_depth as u32) << 12)
                | ((self.xml_in_tag as u32) << 8)
                | b1)
                ^ (b2 << 20),
        );

        self.base_hashes = [
            h2, h3, h4, h5, h6, h8, h12, hs1, hs2, hc3, hc5, hw0, hw1, hw2, hw_skip, hw_meta,
            hxml, hpos,
        ];
    }

    #[inline(always)]
    fn prepare_bit(&mut self, bpos: usize, ctx_byte: u8) {
        if bpos == 7 {
            self.compute_base_hashes();
            for m in 0..NUM_HASH_MODELS {
                let slot = self.pool.lookup_or_alloc(self.base_hashes[m] ^ 0x1111_1111);
                self.base_slots[m] = slot;
                self.cur_slots[m] = slot;
            }
        } else if bpos == 4 {
            let nib = (ctx_byte >> 5) as u32;
            for m in 0..NUM_HASH_MODELS {
                let h = mix_hash(self.base_hashes[m], nib ^ 0x2222_2222);
                self.cur_slots[m] = self.pool.lookup_or_alloc(h);
            }
        } else if bpos == 1 {
            let nib = (ctx_byte >> 2) as u32;
            for m in 0..NUM_HASH_MODELS {
                let h = mix_hash(self.base_hashes[m], nib ^ 0x3333_3333);
                self.cur_slots[m] = self.pool.lookup_or_alloc(h);
            }
        }
    }

    #[inline(always)]
    fn local_node(bpos: usize, ctx_byte: u8) -> usize {
        match bpos {
            7 | 4 | 1 => 0,
            6 | 3 | 0 => 1 + ((ctx_byte & 1) as usize),
            5 | 2 => 3 + ((ctx_byte & 3) as usize),
            _ => 0,
        }
    }

    #[inline(always)]
    fn mixer_context(&self, bpos: usize) -> usize {
        let match_tier = if self.match_len == 0 {
            0
        } else if self.match_len < 8 {
            1
        } else if self.match_len < 32 {
            2
        } else {
            3
        };
        let char_class = if self.xml_in_tag != 0 {
            3
        } else if self.b1.is_ascii_lowercase() {
            1
        } else if self.b1.is_ascii_uppercase() || self.b1.is_ascii_digit() {
            2
        } else {
            0
        };
        let rep = if self.b1 == self.b2 { 1 } else { 0 };
        (bpos << 5) | (match_tier << 3) | (char_class << 1) | rep
    }

    #[inline(always)]
    fn predict(
        &mut self,
        bpos: usize,
        ctx_byte: u8,
    ) -> (i32, i32, usize, usize, i32, usize, i32, [i32; NUM_MIXER_INPUTS]) {
        self.prepare_bit(bpos, ctx_byte);
        let node = Self::local_node(bpos, ctx_byte);
        let mut x = [0i32; NUM_MIXER_INPUTS];

        // 18 hash models -> 36 inputs
        for m in 0..NUM_HASH_MODELS {
            let slot = &self.pool.slots[self.cur_slots[m]];
            let st = slot.states[node];
            let p = self.state_maps[m].p(st);
            x[m * 2] = self.tables.stretch[p as usize];

            let bslot = &self.pool.slots[self.base_slots[m]];
            if bslot.run_len > 0 {
                let rbit = (bslot.run_byte >> bpos) & 1;
                let conf = ((bslot.run_len.min(16) as i32) * 90).min(1500);
                x[m * 2 + 1] = if rbit != 0 { conf } else { -conf };
            } else {
                x[m * 2 + 1] = 0;
            }
        }

        // Direct Order-0 & Order-1
        let i0 = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let p0 = self.sm0.p(self.c0[i0]);
        x[36] = self.tables.stretch[p0 as usize];

        let i1 = ((self.b1 as usize) << 8) | i0;
        let p1 = self.sm1.p(self.c1[i1]);
        x[37] = self.tables.stretch[p1 as usize];

        // Full MatchModel
        if self.match_len > 0 && self.match_pos < self.history.len() {
            let mbit = (self.history[self.match_pos] >> bpos) & 1;
            let conf = match self.match_len {
                1..=3 => 700,
                4..=7 => 1200,
                8..=15 => 1600,
                16..=31 => 1850,
                _ => 2000,
            };
            x[38] = if mbit != 0 { conf } else { -conf };
            x[39] = if mbit != 0 { 600 } else { -600 };
        } else {
            x[38] = 0;
            x[39] = 0;
        }

        let mcxt = self.mixer_context(bpos);
        let w = &self.weights[mcxt];
        let mut sum: i64 = 0;
        for k in 0..NUM_MIXER_INPUTS {
            sum += (x[k] as i64) * (w[k] as i64);
        }
        let pr_mix = ((sum >> 12) as i32).clamp(-2047, 2047);
        let p_mix = self.tables.squash_val(pr_mix);

        let apm1_ctx = ((self.b1 as usize) << 8) | i0;
        let (p_apm1, apm1_base, apm1_frac) = self.apm1.predict(apm1_ctx, pr_mix);

        let match_tier = (mcxt >> 3) & 3;
        let apm2_ctx = ((self.xml_in_tag as usize) << 9)
            | (match_tier << 7)
            | (bpos << 4)
            | ((self.b1 >> 4) as usize);
        let (p_apm2, apm2_base, apm2_frac) = self.apm2.predict(apm2_ctx, pr_mix);

        let p_final = ((p_mix + 2 * p_apm1 + 2 * p_apm2) / 5).clamp(1, 4095);
        (
            p_final,
            p_mix,
            mcxt,
            apm1_base,
            apm1_frac,
            apm2_base,
            apm2_frac,
            x,
        )
    }

    #[inline(always)]
    fn update_bit(
        &mut self,
        bpos: usize,
        ctx_byte: u8,
        bit: u8,
        p_mix: i32,
        mcxt: usize,
        apm1_base: usize,
        apm1_frac: i32,
        apm2_base: usize,
        apm2_frac: i32,
        x: &[i32; NUM_MIXER_INPUTS],
    ) {
        let node = Self::local_node(bpos, ctx_byte);
        for m in 0..NUM_HASH_MODELS {
            let st = self.pool.slots[self.cur_slots[m]].states[node];
            self.state_maps[m].update(st, bit);
            self.pool.slots[self.cur_slots[m]].states[node] =
                self.tables.nex[st as usize][bit as usize];
        }

        let i0 = ((1usize << (7 - bpos)) | (ctx_byte as usize)) & 255;
        let st0 = self.c0[i0];
        self.sm0.update(st0, bit);
        self.c0[i0] = self.tables.nex[st0 as usize][bit as usize];

        let i1 = ((self.b1 as usize) << 8) | i0;
        let st1 = self.c1[i1];
        self.sm1.update(st1, bit);
        self.c1[i1] = self.tables.nex[st1 as usize][bit as usize];

        let err = ((bit as i32) << 12) - p_mix;
        let w = &mut self.weights[mcxt];
        for k in 0..NUM_MIXER_INPUTS {
            let dw = (err * x[k]) >> 16;
            w[k] = (w[k] + dw).clamp(-8192, 8192);
        }

        self.apm1.update(apm1_base, apm1_frac, bit, 2);
        self.apm2.update(apm2_base, apm2_frac, bit, 2);
    }

    #[inline(always)]
    fn finish_byte(&mut self, byte: u8) {
        for m in 0..NUM_HASH_MODELS {
            let slot = &mut self.pool.slots[self.base_slots[m]];
            if slot.run_len > 0 && slot.run_byte == byte {
                slot.run_len = slot.run_len.saturating_add(1);
            } else {
                slot.run_byte = byte;
                slot.run_len = 1;
            }
            slot.last_byte = byte;
        }

        self.b8 = self.b7;
        self.b7 = self.b6;
        self.b6 = self.b5;
        self.b5 = self.b4;
        self.b4 = self.b3;
        self.b3 = self.b2;
        self.b2 = self.b1;
        self.b1 = byte;
        self.roll12 = self.roll12.wrapping_mul(131).wrapping_add(byte as u32);

        if byte.is_ascii_alphanumeric() {
            self.word0 = self.word0.wrapping_mul(37).wrapping_add((byte | 32) as u32);
            self.word_len = self.word_len.saturating_add(1);
        } else {
            if self.word0 != 0 {
                self.word3 = self.word2;
                self.word2 = self.word1;
                self.word1 = self.word0;
                self.word0 = 0;
                self.word_len = 0;
            }
            self.prev_punct = byte;
        }

        if byte == b'<' {
            self.xml_in_tag = 1;
            self.xml_tag_hash = 0;
        } else if byte == b'>' {
            self.xml_in_tag = 0;
        } else if self.xml_in_tag != 0 {
            self.xml_tag_hash = self.xml_tag_hash.wrapping_mul(31).wrapping_add(byte as u32);
        }

        if byte == b'[' {
            self.link_depth = self.link_depth.saturating_add(1).min(4);
        } else if byte == b']' {
            self.link_depth = self.link_depth.saturating_sub(1);
        }

        if byte == b'\n' {
            self.line_col = 0;
        } else {
            self.line_col = self.line_col.saturating_add(1);
        }

        let pos = self.history.len();
        self.history.push(byte);

        // Update active match
        if self.match_len > 0 && self.match_pos < pos && self.history[self.match_pos] == byte {
            self.match_pos += 1;
            self.match_len = self.match_len.saturating_add(1).min(255);
        } else {
            self.match_len = 0;
        }

        // Search longest match in Order-12, Order-8, Order-4 tables
        if pos >= 12 {
            let h12 = hash_u32(
                u32::from_le_bytes([
                    self.history[pos - 3],
                    self.history[pos - 2],
                    self.history[pos - 1],
                    self.history[pos],
                ]) ^ hash_u32(u32::from_le_bytes([
                    self.history[pos - 7],
                    self.history[pos - 6],
                    self.history[pos - 5],
                    self.history[pos - 4],
                ])) ^ hash_u32(u32::from_le_bytes([
                    self.history[pos - 11],
                    self.history[pos - 10],
                    self.history[pos - 9],
                    self.history[pos - 8],
                ])),
            ) as usize
                & 0x003F_FFFF;

            let h8 = hash_u32(
                u32::from_le_bytes([
                    self.history[pos - 3],
                    self.history[pos - 2],
                    self.history[pos - 1],
                    self.history[pos],
                ]) ^ hash_u32(u32::from_le_bytes([
                    self.history[pos - 7],
                    self.history[pos - 6],
                    self.history[pos - 5],
                    self.history[pos - 4],
                ])),
            ) as usize
                & 0x003F_FFFF;

            let h4 = hash_u32(u32::from_le_bytes([
                self.history[pos - 3],
                self.history[pos - 2],
                self.history[pos - 1],
                self.history[pos],
            ])) as usize
                & 0x003F_FFFF;

            if self.match_len == 0 {
                let c12 = self.match_t12[h12] as usize;
                if c12 >= 11
                    && c12 < pos
                    && self.history[c12 - 11..=c12] == self.history[pos - 11..=pos]
                {
                    self.match_pos = c12 + 1;
                    self.match_len = 12;
                } else {
                    let c8 = self.match_t8[h8] as usize;
                    if c8 >= 7
                        && c8 < pos
                        && self.history[c8 - 7..=c8] == self.history[pos - 7..=pos]
                    {
                        self.match_pos = c8 + 1;
                        self.match_len = 8;
                    } else {
                        let c4 = self.match_t4[h4] as usize;
                        if c4 >= 3
                            && c4 < pos
                            && self.history[c4 - 3..=c4] == self.history[pos - 3..=pos]
                        {
                            self.match_pos = c4 + 1;
                            self.match_len = 4;
                        }
                    }
                }
            }

            self.match_t12[h12] = pos as u32;
            self.match_t8[h8] = pos as u32;
            self.match_t4[h4] = pos as u32;
        }
    }
}

struct ArithEncoder {
    low: u32,
    high: u32,
    underflow: u32,
    out: Vec<u8>,
    bit_buf: u8,
    bit_cnt: u8,
}

impl ArithEncoder {
    fn new(cap: usize) -> Self {
        Self {
            low: 0,
            high: 0xFFFF_FFFF,
            underflow: 0,
            out: Vec::with_capacity(cap),
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    #[inline(always)]
    fn put_bit(&mut self, b: u32) {
        self.bit_buf = (self.bit_buf << 1) | (b as u8 & 1);
        self.bit_cnt += 1;
        if self.bit_cnt == 8 {
            self.out.push(self.bit_buf);
            self.bit_buf = 0;
            self.bit_cnt = 0;
        }
    }

    // p is P(bit == 1) in 1..4095
    #[inline(always)]
    fn encode_bit(&mut self, bit: u8, p: i32) {
        let rng = (self.high - self.low) as u64 + 1;
        let mut mid = self.low.wrapping_add(((rng * (p as u64)) >> 12) as u32).wrapping_sub(1);
        if mid < self.low {
            mid = self.low;
        }
        if mid >= self.high {
            mid = self.high - 1;
        }
        if bit != 0 {
            self.high = mid;
        } else {
            self.low = mid + 1;
        }
        loop {
            if (self.high ^ self.low) < 0x8000_0000 {
                let msb = self.high >> 31;
                self.put_bit(msb);
                while self.underflow > 0 {
                    self.put_bit(msb ^ 1);
                    self.underflow -= 1;
                }
                self.low <<= 1;
                self.high = (self.high << 1) | 1;
            } else if (self.low & 0x4000_0000) != 0 && (self.high & 0x4000_0000) == 0 {
                self.underflow += 1;
                self.low = (self.low << 1) & 0x7FFF_FFFF;
                self.high = (self.high << 1) | 0x8000_0001;
            } else {
                break;
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.underflow += 1;
        let msb = (self.low >> 30) & 1;
        self.put_bit(msb);
        while self.underflow > 0 {
            self.put_bit(msb ^ 1);
            self.underflow -= 1;
        }
        if self.bit_cnt > 0 {
            self.out.push(self.bit_buf << (8 - self.bit_cnt));
        }
        self.out
    }
}

struct ArithDecoder<'a> {
    low: u32,
    high: u32,
    code: u32,
    data: &'a [u8],
    pos: usize,
    bit_pos: u8,
}

impl<'a> ArithDecoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut dec = Self {
            low: 0,
            high: 0xFFFF_FFFF,
            code: 0,
            data,
            pos: 0,
            bit_pos: 0,
        };
        for _ in 0..32 {
            dec.code = (dec.code << 1) | dec.get_bit();
        }
        dec
    }

    #[inline(always)]
    fn get_bit(&mut self) -> u32 {
        if self.pos >= self.data.len() {
            return 0;
        }
        let b = ((self.data[self.pos] >> (7 - self.bit_pos)) & 1) as u32;
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
            self.pos += 1;
        }
        b
    }

    #[inline(always)]
    fn decode_bit(&mut self, p: i32) -> u8 {
        let rng = (self.high - self.low) as u64 + 1;
        let mut mid = self.low.wrapping_add(((rng * (p as u64)) >> 12) as u32).wrapping_sub(1);
        if mid < self.low {
            mid = self.low;
        }
        if mid >= self.high {
            mid = self.high - 1;
        }
        let bit = if self.code <= mid {
            self.high = mid;
            1u8
        } else {
            self.low = mid + 1;
            0u8
        };
        loop {
            if (self.high ^ self.low) < 0x8000_0000 {
                self.low <<= 1;
                self.high = (self.high << 1) | 1;
                self.code = (self.code << 1) | self.get_bit();
            } else if (self.low & 0x4000_0000) != 0 && (self.high & 0x4000_0000) == 0 {
                self.low = (self.low << 1) & 0x7FFF_FFFF;
                self.high = (self.high << 1) | 0x8000_0001;
                self.code = ((self.code ^ 0x4000_0000) << 1) | self.get_bit();
            } else {
                break;
            }
        }
        bit
    }
}

fn encode_payload(input: &[u8]) -> Vec<u8> {
    let mut pred = Predictor::new(input.len());
    let mut enc = ArithEncoder::new(input.len() / 4 + 64);

    for (idx, &byte) in input.iter().enumerate() {
        if idx > 0 && idx % 10_000_000 == 0 {
            eprintln!("  [enc] {} / {} MB...", idx / 1_000_000, input.len() / 1_000_000);
        }
        let mut ctx_byte = 0u8;
        for bpos in (0..8).rev() {
            let bit = (byte >> bpos) & 1;
            let (p_final, p_mix, mcxt, a1b, a1f, a2b, a2f, x) = pred.predict(bpos, ctx_byte);
            enc.encode_bit(bit, p_final);
            pred.update_bit(bpos, ctx_byte, bit, p_mix, mcxt, a1b, a1f, a2b, a2f, &x);
            ctx_byte = (ctx_byte << 1) | bit;
        }
        pred.finish_byte(byte);
    }
    enc.finish()
}

fn decode_payload(encoded: &[u8], out_len: usize) -> Vec<u8> {
    let mut pred = Predictor::new(out_len);
    let mut dec = ArithDecoder::new(encoded);
    let mut out = Vec::with_capacity(out_len);

    for idx in 0..out_len {
        if idx > 0 && idx % 10_000_000 == 0 {
            eprintln!("  [dec] {} / {} MB...", idx / 1_000_000, out_len / 1_000_000);
        }
        let mut ctx_byte = 0u8;
        for bpos in (0..8).rev() {
            let (p_final, p_mix, mcxt, a1b, a1f, a2b, a2f, x) = pred.predict(bpos, ctx_byte);
            let bit = dec.decode_bit(p_final);
            pred.update_bit(bpos, ctx_byte, bit, p_mix, mcxt, a1b, a1f, a2b, a2f, &x);
            ctx_byte = (ctx_byte << 1) | bit;
        }
        pred.finish_byte(ctx_byte);
        out.push(ctx_byte);
    }
    out
}

fn compress_tsc(input: &[u8]) -> Vec<u8> {
    let raw_crc = crc32_ieee(input);
    let raw_len = input.len();
    let encoded = encode_payload(input);

    let (flags, payload): (u8, &[u8]) = if encoded.len() + 4 < raw_len {
        (FLAG_PAQ_V4, &encoded)
    } else {
        (FLAG_STORE, input)
    };

    let mut out = Vec::with_capacity(14 + payload.len() + 12);
    out.extend_from_slice(MAGIC_HEADER);
    out.extend_from_slice(&VERSION_V2.to_le_bytes());
    out.extend_from_slice(&J_SELF_DIM.to_le_bytes());
    out.push(TOPOLOGY_RAW_AGNOSTIC);
    out.push(flags);
    out.extend_from_slice(&(raw_len as u32).to_le_bytes());
    if flags == FLAG_PAQ_V4 {
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    }
    out.extend_from_slice(payload);
    out.extend_from_slice(MAGIC_TRAILER);
    out.extend_from_slice(&raw_crc.to_le_bytes());
    out.extend_from_slice(&(raw_len as u32).to_le_bytes());
    out
}

fn decompress_tsc(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 26 {
        return Err("Archive too short".to_string());
    }
    if &data[0..4] != MAGIC_HEADER {
        return Err("Invalid CTSC magic header".to_string());
    }
    let version = u16::from_le_bytes([data[4], data[5]]);
    if version != VERSION_V2 {
        return Err(format!("Unsupported .tsc version: 0x{:04x}", version));
    }
    let flags = data[9];
    let raw_len = u32::from_le_bytes([data[10], data[11], data[12], data[13]]) as usize;

    let trailer_off = data.len() - 12;
    if &data[trailer_off..trailer_off + 4] != MAGIC_TRAILER {
        return Err("Invalid STDC magic trailer".to_string());
    }
    let expected_crc = u32::from_le_bytes([
        data[trailer_off + 4],
        data[trailer_off + 5],
        data[trailer_off + 6],
        data[trailer_off + 7],
    ]);
    let trailer_len = u32::from_le_bytes([
        data[trailer_off + 8],
        data[trailer_off + 9],
        data[trailer_off + 10],
        data[trailer_off + 11],
    ]) as usize;
    if trailer_len != raw_len {
        return Err("Header/trailer length mismatch".to_string());
    }

    let out = if flags == FLAG_STORE {
        data[14..trailer_off].to_vec()
    } else if flags == FLAG_PAQ_V4 {
        if data.len() < 30 {
            return Err("Truncated PAQ v4 header".to_string());
        }
        let enc_len = u32::from_le_bytes([data[14], data[15], data[16], data[17]]) as usize;
        if 18 + enc_len > trailer_off {
            return Err("Corrupt payload length".to_string());
        }
        decode_payload(&data[18..18 + enc_len], raw_len)
    } else {
        return Err(format!("Unsupported flags: 0x{:02x}", flags));
    };

    if out.len() != raw_len {
        return Err(format!(
            "Length mismatch: expected {}, got {}",
            raw_len,
            out.len()
        ));
    }
    let actual_crc = crc32_ieee(&out);
    if actual_crc != expected_crc {
        return Err(format!(
            "CRC32 mismatch: expected 0x{:08x}, got 0x{:08x}",
            expected_crc, actual_crc
        ));
    }
    Ok(out)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Noble .tsc Hutter CLI v4.0.0 (PAQ-Class 40-Input Context Mixer + Dual APM)");
        eprintln!("Usage:");
        eprintln!("  tsc_hutter v <input>");
        eprintln!("  tsc_hutter c <input> <output.tsc>");
        eprintln!("  tsc_hutter d <input.tsc> <output>");
        process::exit(1);
    }

    match args[1].as_str() {
        "v" => {
            let input = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Read error: {}", e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let comp = compress_tsc(&input);
            let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = Instant::now();
            let decomp = decompress_tsc(&comp).unwrap_or_else(|e| {
                eprintln!("Decompress error: {}", e);
                process::exit(1);
            });
            let dec_ms = t1.elapsed().as_secs_f64() * 1000.0;

            if decomp != input {
                eprintln!("FAIL: Bit-exact mismatch!");
                process::exit(2);
            }
            let ratio = (input.len() as f64) / (comp.len() as f64);
            let bpc = (comp.len() as f64 * 8.0) / (input.len() as f64);
            println!(
                "VERIFIED BIT-EXACT: {} B -> {} B ({:.2}x, {:.3} bpc) | enc {:.2} ms, dec {:.2} ms",
                input.len(),
                comp.len(),
                ratio,
                bpc,
                enc_ms,
                dec_ms
            );
        }
        "c" => {
            if args.len() < 4 {
                eprintln!("Usage: tsc_hutter c <input> <output.tsc>");
                process::exit(1);
            }
            let input = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Read error: {}", e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let comp = compress_tsc(&input);
            let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &comp).unwrap_or_else(|e| {
                eprintln!("Write error: {}", e);
                process::exit(1);
            });
            let ratio = (input.len() as f64) / (comp.len() as f64);
            let bpc = (comp.len() as f64 * 8.0) / (input.len() as f64);
            println!(
                "COMPRESSED: {} B -> {} B ({:.2}x, {:.3} bpc) in {:.2} ms",
                input.len(),
                comp.len(),
                ratio,
                bpc,
                enc_ms
            );
        }
        "d" => {
            if args.len() < 4 {
                eprintln!("Usage: tsc_hutter d <input.tsc> <output>");
                process::exit(1);
            }
            let comp = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Read error: {}", e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let decomp = decompress_tsc(&comp).unwrap_or_else(|e| {
                eprintln!("Decompress error: {}", e);
                process::exit(1);
            });
            let dec_ms = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &decomp).unwrap_or_else(|e| {
                eprintln!("Write error: {}", e);
                process::exit(1);
            });
            println!(
                "DECOMPRESSED & VERIFIED: {} B -> {} B in {:.2} ms",
                comp.len(),
                decomp.len(),
                dec_ms
            );
        }
        _ => {
            eprintln!("Unknown command '{}'. Use v, c, or d.", args[1]);
            process::exit(1);
        }
    }
}
