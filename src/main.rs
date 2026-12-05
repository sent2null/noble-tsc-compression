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
const FLAG_SPLIT_V6: u8 = 0x06;

// Constituent Decoupling affixes (CLDC Vol. 22, Part 210)
const PREFIXES: &[&[u8]] = &[
    b"", b"un", b"dis", b"re", b"in", b"im", b"non", b"pre",
    b"pro", b"sub", b"inter", b"trans", b"over", b"under", b"anti", b"mis",
];
const SUFFIXES: &[&[u8]] = &[
    b"", b"s", b"es", b"ed", b"ing", b"ly", b"er", b"est",
    b"tion", b"ation", b"ment", b"ness", b"ity", b"ty", b"al", b"ial",
    b"ic", b"ical", b"ous", b"ive", b"able", b"ible", b"ize", b"ise",
    b"ful", b"less", b"ship", b"ward", b"wise", b"ry", b"ary", b"ory",
];

const MAX_GIST: usize = 64;
const MAX_ROOTS: usize = 1200; // N_cryst <= 1,200 per Session 239

// Anchor bit-level ContextPool: 2,097,152 buckets * 4 slots * 16 B = 128 MiB
const BUCKET_COUNT: usize = 1 << 21;
const BUCKET_MASK: usize = BUCKET_COUNT - 1;
const NUM_HASH_MODELS: usize = 18;
const NUM_MIXER_INPUTS: usize = 40;
const NUM_MIXER_CONTEXTS: usize = 256;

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

#[inline(always)]
fn hash_u64(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x
}

// ============================================================================
// Multi-Symbol & Bit-Level Arithmetic Coders (Exact 32-bit Range Coding)
// ============================================================================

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

    #[inline(always)]
    fn encode_freq(&mut self, cum_low: u32, cum_high: u32, tot: u32) {
        let rng = (self.high - self.low) as u64 + 1;
        let t = tot as u64;
        self.high = self.low.wrapping_add(((rng * (cum_high as u64)) / t) as u32).wrapping_sub(1);
        self.low = self.low.wrapping_add(((rng * (cum_low as u64)) / t) as u32);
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
    fn get_target(&self, tot: u32) -> u32 {
        let rng = (self.high - self.low) as u64 + 1;
        let offset = (self.code.wrapping_sub(self.low)) as u64;
        (((offset + 1) * (tot as u64) - 1) / rng) as u32
    }

    #[inline(always)]
    fn consume_freq(&mut self, cum_low: u32, cum_high: u32, tot: u32) {
        let rng = (self.high - self.low) as u64 + 1;
        let t = tot as u64;
        self.high = self.low.wrapping_add(((rng * (cum_high as u64)) / t) as u32).wrapping_sub(1);
        self.low = self.low.wrapping_add(((rng * (cum_low as u64)) / t) as u32);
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

// ============================================================================
// Adaptive Frequency Models (Flat & Fenwick + Exact-Key PPM)
// ============================================================================

struct FlatFreqModel {
    freq: Vec<u16>,
    tot: u32,
    inc: u16,
    max_tot: u32,
}

impl FlatFreqModel {
    fn new(n: usize, inc: u16, max_tot: u32) -> Self {
        Self {
            freq: vec![1u16; n],
            tot: n as u32,
            inc,
            max_tot,
        }
    }

    #[inline(always)]
    fn encode(&mut self, enc: &mut ArithEncoder, sym: usize) {
        let mut cl = 0u32;
        for i in 0..sym {
            cl += self.freq[i] as u32;
        }
        let ch = cl + self.freq[sym] as u32;
        enc.encode_freq(cl, ch, self.tot);
        self.update(sym);
    }

    #[inline(always)]
    fn decode(&mut self, dec: &mut ArithDecoder) -> usize {
        let tgt = dec.get_target(self.tot);
        let mut cl = 0u32;
        let mut sym = self.freq.len() - 1;
        for (i, &w) in self.freq.iter().enumerate() {
            let wu = w as u32;
            if cl + wu > tgt {
                sym = i;
                dec.consume_freq(cl, cl + wu, self.tot);
                break;
            }
            cl += wu;
        }
        self.update(sym);
        sym
    }

    #[inline(always)]
    fn update(&mut self, sym: usize) {
        self.freq[sym] += self.inc;
        self.tot += self.inc as u32;
        if self.tot > self.max_tot {
            let mut new_tot = 0u32;
            for f in self.freq.iter_mut() {
                *f = (*f >> 1).max(1);
                new_tot += *f as u32;
            }
            self.tot = new_tot;
        }
    }
}

struct FenwickModel {
    n: usize,
    freq: Vec<u16>,
    tree: Vec<u32>,
    tot: u32,
}

impl FenwickModel {
    fn new(n: usize) -> Self {
        let mut m = Self {
            n,
            freq: vec![1u16; n],
            tree: vec![0u32; n + 1],
            tot: n as u32,
        };
        m.rebuild();
        m
    }

    fn rebuild(&mut self) {
        self.tree.fill(0);
        let mut t = 0u32;
        for i in 0..self.n {
            let v = self.freq[i] as u32;
            t += v;
            let mut idx = i + 1;
            while idx <= self.n {
                self.tree[idx] += v;
                idx += idx & idx.wrapping_neg();
            }
        }
        self.tot = t;
    }

    #[inline(always)]
    fn prefix_sum(&self, mut idx: usize) -> u32 {
        let mut s = 0u32;
        while idx > 0 {
            s += self.tree[idx];
            idx -= idx & idx.wrapping_neg();
        }
        s
    }

    #[inline(always)]
    fn add_delta(&mut self, mut idx: usize, delta: u32) {
        while idx <= self.n {
            self.tree[idx] += delta;
            idx += idx & idx.wrapping_neg();
        }
    }

    fn encode(&mut self, enc: &mut ArithEncoder, sym: usize) {
        let cl = self.prefix_sum(sym);
        let ch = cl + self.freq[sym] as u32;
        enc.encode_freq(cl, ch, self.tot);
        self.update(sym);
    }

    fn decode(&mut self, dec: &mut ArithDecoder) -> usize {
        let tgt = dec.get_target(self.tot);
        let mut idx = 0usize;
        let mut bit_mask = self.n.next_power_of_two() >> 1;
        let mut rem = tgt;
        while bit_mask > 0 {
            let next = idx + bit_mask;
            if next <= self.n && self.tree[next] <= rem {
                idx = next;
                rem -= self.tree[next];
            }
            bit_mask >>= 1;
        }
        let sym = idx.min(self.n - 1);
        let cl = self.prefix_sum(sym);
        let ch = cl + self.freq[sym] as u32;
        dec.consume_freq(cl, ch, self.tot);
        self.update(sym);
        sym
    }

    fn update(&mut self, sym: usize) {
        let inc = 8u16;
        self.freq[sym] += inc;
        self.tot += inc as u32;
        self.add_delta(sym + 1, inc as u32);
        if self.tot > 16_000 {
            for f in self.freq.iter_mut() {
                *f = (*f >> 1).max(1);
            }
            self.rebuild();
        }
    }
}

#[derive(Clone, Copy)]
struct PpmSlot {
    key: u64,
    syms: [u16; 8],
    cnts: [u8; 8],
    len: u8,
    esc: u8,
}

impl Default for PpmSlot {
    fn default() -> Self {
        Self {
            key: 0,
            syms: [0; 8],
            cnts: [0; 8],
            len: 0,
            esc: 1,
        }
    }
}

impl PpmSlot {
    fn insert_or_bump(&mut self, sym: u16) {
        let n = self.len as usize;
        for i in 0..n {
            if self.syms[i] == sym {
                if self.cnts[i] >= 200 {
                    for k in 0..n {
                        self.cnts[k] = (self.cnts[k] >> 1).max(1);
                    }
                    self.esc = (self.esc >> 1).max(1);
                }
                self.cnts[i] = self.cnts[i].saturating_add(4);
                return;
            }
        }
        if n < 8 {
            self.syms[n] = sym;
            self.cnts[n] = 4;
            self.len += 1;
        } else {
            let mut min_i = 0;
            for i in 1..8 {
                if self.cnts[i] < self.cnts[min_i] {
                    min_i = i;
                }
            }
            self.syms[min_i] = sym;
            self.cnts[min_i] = 4;
        }
    }
}

struct PpmTable {
    slots: Vec<PpmSlot>,
    mask: usize,
}

impl PpmTable {
    fn new(pow2: usize) -> Self {
        let sz = 1usize << pow2;
        Self {
            slots: vec![PpmSlot::default(); sz],
            mask: sz - 1,
        }
    }

    #[inline(always)]
    fn slot_idx(&self, key: u64) -> usize {
        (hash_u64(key) as usize) & self.mask
    }

    fn try_encode(&mut self, enc: &mut ArithEncoder, key: u64, sym: u16) -> bool {
        let idx = self.slot_idx(key);
        let s = &mut self.slots[idx];
        if s.key != key {
            *s = PpmSlot {
                key,
                syms: [sym, 0, 0, 0, 0, 0, 0, 0],
                cnts: [4, 0, 0, 0, 0, 0, 0, 0],
                len: 1,
                esc: 1,
            };
            return false;
        }
        let n = s.len as usize;
        let mut tot = s.esc as u32;
        for i in 0..n {
            tot += s.cnts[i] as u32;
        }
        let mut cl = 0u32;
        for i in 0..n {
            let w = s.cnts[i] as u32;
            if s.syms[i] == sym {
                enc.encode_freq(cl, cl + w, tot);
                s.insert_or_bump(sym);
                return true;
            }
            cl += w;
        }
        enc.encode_freq(cl, tot, tot);
        s.esc = (s.esc + 1).min(63);
        s.insert_or_bump(sym);
        false
    }

    fn try_decode(&mut self, dec: &mut ArithDecoder, key: u64) -> Option<u16> {
        let idx = self.slot_idx(key);
        let s = &mut self.slots[idx];
        if s.key != key || s.len == 0 {
            return None;
        }
        let n = s.len as usize;
        let mut tot = s.esc as u32;
        for i in 0..n {
            tot += s.cnts[i] as u32;
        }
        let tgt = dec.get_target(tot);
        let mut cl = 0u32;
        for i in 0..n {
            let w = s.cnts[i] as u32;
            if cl + w > tgt {
                dec.consume_freq(cl, cl + w, tot);
                let sym = s.syms[i];
                s.insert_or_bump(sym);
                return Some(sym);
            }
            cl += w;
        }
        dec.consume_freq(cl, tot, tot);
        s.esc = (s.esc + 1).min(63);
        None
    }

    fn record_miss(&mut self, key: u64, sym: u16) {
        let idx = self.slot_idx(key);
        let s = &mut self.slots[idx];
        if s.key != key {
            *s = PpmSlot {
                key,
                syms: [sym, 0, 0, 0, 0, 0, 0, 0],
                cnts: [4, 0, 0, 0, 0, 0, 0, 0],
                len: 1,
                esc: 1,
            };
        } else {
            s.insert_or_bump(sym);
        }
    }
}

struct WordPpmCoder {
    o2: PpmTable,
    o1: PpmTable,
    o0: FenwickModel,
}

impl WordPpmCoder {
    fn new(vocab_size: usize) -> Self {
        Self {
            o2: PpmTable::new(18),
            o1: PpmTable::new(15),
            o0: FenwickModel::new(vocab_size),
        }
    }

    fn encode(&mut self, enc: &mut ArithEncoder, prev2: u16, prev1: u16, sym: u16) {
        let k2 = (((prev2 as u64) << 16) | (prev1 as u64)) | (1u64 << 40);
        if self.o2.try_encode(enc, k2, sym) {
            self.o1.record_miss(((prev1 as u64) << 1) | 1, sym);
            self.o0.update(sym as usize);
            return;
        }
        let k1 = ((prev1 as u64) << 1) | 1;
        if self.o1.try_encode(enc, k1, sym) {
            self.o0.update(sym as usize);
            return;
        }
        self.o0.encode(enc, sym as usize);
    }

    fn decode(&mut self, dec: &mut ArithDecoder, prev2: u16, prev1: u16) -> u16 {
        let k2 = (((prev2 as u64) << 16) | (prev1 as u64)) | (1u64 << 40);
        if let Some(sym) = self.o2.try_decode(dec, k2) {
            self.o1.record_miss(((prev1 as u64) << 1) | 1, sym);
            self.o0.update(sym as usize);
            return sym;
        }
        let k1 = ((prev1 as u64) << 1) | 1;
        if let Some(sym) = self.o1.try_decode(dec, k1) {
            self.o2.record_miss(k2, sym);
            self.o0.update(sym as usize);
            return sym;
        }
        let sym = self.o0.decode(dec) as u16;
        self.o1.record_miss(k1, sym);
        self.o2.record_miss(k2, sym);
        sym
    }
}

// ============================================================================
// Pure UTF-8 Anchor Bit-Level ContextPool (128 MiB) + 40-Input Mixer + Dual APM
// ============================================================================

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

        let step = |mut n0: u16, mut n1: u16, bit: u8| -> (u16, u16) {
            if bit == 0 {
                if n1 > 1 {
                    n1 = 1 + (n1 >> 1);
                }
                if n0 < 31 {
                    n0 += 1;
                }
            } else {
                if n0 > 1 {
                    n0 = 1 + (n0 >> 1);
                }
                if n1 < 31 {
                    n1 += 1;
                }
            }
            if n0 > 8 && n1 > 8 {
                let cap = |x: u16| if x > 15 { 8 + ((x - 8) >> 1) } else { x };
                n0 = cap(n0);
                n1 = cap(n1);
            }
            (n0, n1)
        };

        let mut states = Vec::<(u16, u16)>::with_capacity(256);
        let mut state_map = HashMap::<(u16, u16), u8>::new();
        states.push((0, 0));
        state_map.insert((0, 0), 0);
        let mut head = 0usize;
        while head < states.len() && states.len() < 256 {
            let (n0, n1) = states[head];
            head += 1;
            for bit in [0u8, 1u8] {
                let nxt = step(n0, n1, bit);
                if !state_map.contains_key(&nxt) && states.len() < 256 {
                    let id = states.len() as u8;
                    state_map.insert(nxt, id);
                    states.push(nxt);
                }
            }
        }
        while states.len() < 256 {
            states.push((1, 1));
        }

        let mut nex = [[0u8; 2]; 256];
        let mut init_probs = [0u32; 256];
        for (i, &(n0, n1)) in states.iter().enumerate() {
            let p12 = (((n1 as i32) * 2 + 1) << 11) / ((n0 as i32 + n1 as i32) + 1);
            let p12 = p12.clamp(1, 4095) as u32;
            init_probs[i] = (p12 << 20) | 4;
            for bit in [0usize, 1usize] {
                let nxt = step(n0, n1, bit as u8);
                nex[i][bit] = *state_map.get(&nxt).unwrap_or(&0);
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
        self.squash[(x + 2048).clamp(0, 4095) as usize]
    }
}

#[derive(Clone)]
struct StateMap {
    t: [u32; 256],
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
        let p = (v >> 10) as i32;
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
    t: Vec<u16>,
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

struct AnchorPredictor {
    tables: Tables,
    pool: ContextPool,
    state_maps: Vec<StateMap>,
    c0: [u8; 256],
    c1: Vec<u8>,
    sm0: StateMap,
    sm1: StateMap,
    history: Vec<u8>,
    match_t4: Vec<u32>,
    match_t8: Vec<u32>,
    match_pos: usize,
    match_len: usize,
    b1: u8,
    b2: u8,
    b3: u8,
    b4: u8,
    b5: u8,
    b6: u8,
    b7: u8,
    b8: u8,
    word_hash1: u32,
    word_hash2: u32,
    word_hash3: u32,
    in_xml_tag: u8,
    xml_tag_hash: u32,
    weights: Vec<[i32; NUM_MIXER_INPUTS]>,
    apm1: Apm,
    apm2: Apm,
    slot_cache: [usize; NUM_HASH_MODELS],
}

impl AnchorPredictor {
    fn new(expected_len: usize) -> Self {
        let tables = Tables::new();
        let state_maps = vec![StateMap::new(&tables.init_probs); NUM_HASH_MODELS];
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
            history: Vec::with_capacity(expected_len.min(32 * 1024 * 1024)),
            match_t4: vec![0u32; 1 << 20],
            match_t8: vec![0u32; 1 << 20],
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
            word_hash1: 0,
            word_hash2: 0,
            word_hash3: 0,
            in_xml_tag: 0,
            xml_tag_hash: 0,
            weights: vec![[128i32; NUM_MIXER_INPUTS]; NUM_MIXER_CONTEXTS],
            apm1: Apm::new(65_536),
            apm2: Apm::new(4_096),
            slot_cache: [0; NUM_HASH_MODELS],
        }
    }

    #[inline(always)]
    fn start_byte(&mut self) {
        let lc = |b: u8| if b.is_ascii_uppercase() { b + 32 } else { b };
        let h1 = self.b1 as u32;
        let h2 = ((self.b2 as u32) << 8) | h1;
        let h3 = ((self.b3 as u32) << 16) | h2;
        let h4 = ((self.b4 as u32) << 24) | h3;
        let hashes: [u32; NUM_HASH_MODELS] = [
            hash_u32(h2 ^ 0x1111_1111),
            hash_u32(h3 ^ 0x2222_2222),
            hash_u32(h4 ^ 0x3333_3333),
            mix_hash(h4, self.b5 as u32),
            mix_hash(mix_hash(h4, self.b5 as u32), self.b6 as u32),
            mix_hash(mix_hash(h4, (self.b5 as u32) | ((self.b6 as u32) << 8)), (self.b7 as u32) | ((self.b8 as u32) << 8)),
            hash_u32((((self.b3 as u32) << 8) | h1) ^ 0x4444_4444),
            hash_u32((((self.b4 as u32) << 8) | (self.b2 as u32)) ^ 0x5555_5555),
            hash_u32(((lc(self.b3) as u32) << 16) | ((lc(self.b2) as u32) << 8) | (lc(self.b1) as u32)),
            mix_hash(hash_u32(((lc(self.b4) as u32) << 16) | ((lc(self.b3) as u32) << 8) | (lc(self.b2) as u32)), lc(self.b1) as u32),
            hash_u32(self.word_hash1 ^ 0x6666_6666),
            mix_hash(self.word_hash1, h1),
            mix_hash(self.word_hash1, self.word_hash2),
            mix_hash(mix_hash(self.word_hash1, self.word_hash2), self.word_hash3),
            mix_hash(self.word_hash2, h2),
            hash_u32(((self.in_xml_tag as u32) << 24) ^ self.xml_tag_hash ^ h2),
            mix_hash(self.xml_tag_hash, h1),
            mix_hash(hash_u32(h2), if self.b1 == b' ' { 1 } else { 0 }),
        ];
        for m in 0..NUM_HASH_MODELS {
            self.slot_cache[m] = self.pool.lookup_or_alloc(hashes[m]);
        }
    }

    #[inline(always)]
    fn predict_bit(
        &self,
        ctx_byte: u8,
        bit_idx: usize,
        nib_idx: usize,
    ) -> (i32, usize, [i32; NUM_MIXER_INPUTS], i32, usize, i32, usize, i32) {
        let mut x = [0i32; NUM_MIXER_INPUTS];
        let mut c = 0usize;
        let i0 = ctx_byte as usize;
        let p0 = self.sm0.p(self.c0[i0]);
        x[c] = self.tables.stretch[p0 as usize];
        c += 1;
        let i1 = ((self.b1 as usize) << 8) | i0;
        let p1 = self.sm1.p(self.c1[i1]);
        x[c] = self.tables.stretch[p1 as usize];
        c += 1;

        for m in 0..NUM_HASH_MODELS {
            let slot = &self.pool.slots[self.slot_cache[m]];
            let st = slot.states[nib_idx];
            let pm = self.state_maps[m].p(st);
            x[c] = self.tables.stretch[pm as usize];
            c += 1;
            let pr = if slot.run_len > 0 && ((slot.run_byte >> bit_idx) & 1) != 0 {
                (slot.run_len.min(32) as i32) * 32
            } else if slot.run_len > 0 {
                -(slot.run_len.min(32) as i32) * 32
            } else {
                0
            };
            x[c] = pr;
            c += 1;
        }

        if self.match_len > 0 && self.match_pos < self.history.len() {
            let mbit = (self.history[self.match_pos] >> bit_idx) & 1;
            let conf = (self.match_len.min(64) as i32) * 28;
            x[c] = if mbit != 0 { conf } else { -conf };
            x[c + 1] = if mbit != 0 { 800 } else { -800 };
        }

        let match_tier = if self.match_len >= 12 {
            3
        } else if self.match_len >= 8 {
            2
        } else if self.match_len > 0 {
            1
        } else {
            0
        };
        let char_class = if self.b1.is_ascii_alphabetic() {
            1
        } else if self.b1 == b' ' {
            2
        } else {
            0
        };
        let mix_ctx = ((bit_idx << 5)
            | (match_tier << 3)
            | (char_class << 1)
            | ((self.in_xml_tag as usize) & 1))
            & (NUM_MIXER_CONTEXTS - 1);

        let w = &self.weights[mix_ctx];
        let mut sum: i64 = 0;
        for k in 0..NUM_MIXER_INPUTS {
            sum += (x[k] as i64) * (w[k] as i64);
        }
        let x_mix = (sum >> 11).clamp(-2047, 2047) as i32;
        let p_mix = self.tables.squash_val(x_mix);

        let apm1_ctx = ((self.b1 as usize) << 8) | (ctx_byte as usize);
        let (p_a1, b1_idx, f1) = self.apm1.predict(apm1_ctx, x_mix);
        let x_a1 = self.tables.stretch[p_a1 as usize];
        let apm2_ctx = ((bit_idx << 9)
            | ((self.b1 as usize) & 0x1F) << 4
            | ((self.b2 as usize) & 0x0F))
            & 4095;
        let (p_a2, b2_idx, f2) = self.apm2.predict(apm2_ctx, x_a1);
        let p_final = ((p_mix + p_a1 + p_a2 * 2) >> 2).clamp(1, 4095);

        (p_final, mix_ctx, x, p_mix, b1_idx, f1, b2_idx, f2)
    }

    #[inline(always)]
    fn update_bit(
        &mut self,
        ctx_byte: u8,
        nib_idx: usize,
        bit: u8,
        mix_ctx: usize,
        x: &[i32; NUM_MIXER_INPUTS],
        p_mix: i32,
        b1_idx: usize,
        f1: i32,
        b2_idx: usize,
        f2: i32,
    ) {
        let b = bit as usize;
        let i0 = ctx_byte as usize;
        let st0 = self.c0[i0];
        self.sm0.update(st0, bit);
        self.c0[i0] = self.tables.nex[st0 as usize][b];

        let i1 = ((self.b1 as usize) << 8) | i0;
        let st1 = self.c1[i1];
        self.sm1.update(st1, bit);
        self.c1[i1] = self.tables.nex[st1 as usize][b];

        for m in 0..NUM_HASH_MODELS {
            let slot = &mut self.pool.slots[self.slot_cache[m]];
            let st = slot.states[nib_idx];
            self.state_maps[m].update(st, bit);
            slot.states[nib_idx] = self.tables.nex[st as usize][b];
        }

        let err = ((bit as i32) << 12) - p_mix;
        let w = &mut self.weights[mix_ctx];
        for k in 0..NUM_MIXER_INPUTS {
            let dw = (err * x[k]) >> 15;
            w[k] = (w[k] + dw).clamp(-4096, 8192);
        }

        self.apm1.update(b1_idx, f1, bit, 2);
        self.apm2.update(b2_idx, f2, bit, 3);
    }

    #[inline(always)]
    fn finish_byte(&mut self, byte: u8) {
        for m in 0..NUM_HASH_MODELS {
            let slot = &mut self.pool.slots[self.slot_cache[m]];
            if slot.last_byte == byte {
                if slot.run_len < 255 {
                    slot.run_len += 1;
                }
            } else {
                slot.run_byte = byte;
                slot.run_len = 1;
                slot.last_byte = byte;
            }
        }

        self.b8 = self.b7;
        self.b7 = self.b6;
        self.b6 = self.b5;
        self.b5 = self.b4;
        self.b4 = self.b3;
        self.b3 = self.b2;
        self.b2 = self.b1;
        self.b1 = byte;

        if byte.is_ascii_alphanumeric() {
            let lc = if byte.is_ascii_uppercase() { byte + 32 } else { byte };
            self.word_hash1 = self.word_hash1.wrapping_mul(31).wrapping_add(lc as u32);
        } else if self.word_hash1 != 0 {
            self.word_hash3 = self.word_hash2;
            self.word_hash2 = self.word_hash1;
            self.word_hash1 = 0;
        }

        if byte == b'<' {
            self.in_xml_tag = 1;
            self.xml_tag_hash = 0;
        } else if byte == b'>' {
            self.in_xml_tag = 0;
        } else if self.in_xml_tag != 0 && byte != b' ' {
            self.xml_tag_hash = self.xml_tag_hash.wrapping_mul(31).wrapping_add(byte as u32);
        }

        let pos = self.history.len();
        self.history.push(byte);

        if self.match_len > 0 && self.match_pos < pos {
            if self.history[self.match_pos] == byte {
                self.match_pos += 1;
                if self.match_len < 255 {
                    self.match_len += 1;
                }
            } else {
                self.match_len = 0;
            }
        } else {
            self.match_len = 0;
        }

        if pos >= 8 {
            let h8 = hash_u32(
                u32::from_le_bytes([
                    self.history[pos - 3],
                    self.history[pos - 2],
                    self.history[pos - 1],
                    self.history[pos],
                ]) ^ u32::from_le_bytes([
                    self.history[pos - 7],
                    self.history[pos - 6],
                    self.history[pos - 5],
                    self.history[pos - 4],
                ]),
            ) as usize
                & 0x000F_FFFF;

            let h4 = hash_u32(u32::from_le_bytes([
                self.history[pos - 3],
                self.history[pos - 2],
                self.history[pos - 1],
                self.history[pos],
            ])) as usize
                & 0x000F_FFFF;

            if self.match_len == 0 {
                let c8 = self.match_t8[h8] as usize;
                if c8 >= 7 && c8 < pos && self.history[c8 - 7..=c8] == self.history[pos - 7..=pos] {
                    self.match_pos = c8 + 1;
                    self.match_len = 8;
                } else {
                    let c4 = self.match_t4[h4] as usize;
                    if c4 >= 3 && c4 < pos && self.history[c4 - 3..=c4] == self.history[pos - 3..=pos] {
                        self.match_pos = c4 + 1;
                        self.match_len = 4;
                    }
                }
            }
            self.match_t8[h8] = pos as u32;
            self.match_t4[h4] = pos as u32;
        }
    }
}

fn encode_anchor_bytes(input: &[u8]) -> Vec<u8> {
    if input.is_empty() {
        return Vec::new();
    }
    let mut pred = AnchorPredictor::new(input.len());
    let mut enc = ArithEncoder::new(input.len() / 2 + 64);
    let total_mb = input.len() / 10_000_000;
    for (idx, &byte) in input.iter().enumerate() {
        if idx > 0 && idx % 10_000_000 == 0 {
            eprintln!("[enc-anchor] {} / {} MB...", idx / 10_000_000 * 10, total_mb * 10);
        }
        pred.start_byte();
        let mut ctx_byte: u8 = 1;
        for bit_idx in (0..8).rev() {
            let bit = (byte >> bit_idx) & 1;
            let nib_idx = if bit_idx >= 4 { 0 } else { 1 + (ctx_byte as usize & 0x0F) };
            let nib_idx = nib_idx.min(6);
            let (p_final, mix_ctx, x, p_mix, b1_idx, f1, b2_idx, f2) =
                pred.predict_bit(ctx_byte, bit_idx, nib_idx);
            enc.encode_bit(bit, p_final);
            pred.update_bit(ctx_byte, nib_idx, bit, mix_ctx, &x, p_mix, b1_idx, f1, b2_idx, f2);
            ctx_byte = (ctx_byte << 1) | bit;
        }
        pred.finish_byte(byte);
    }
    enc.finish()
}

fn decode_anchor_bytes(compressed: &[u8], orig_len: usize) -> Vec<u8> {
    if orig_len == 0 {
        return Vec::new();
    }
    let mut pred = AnchorPredictor::new(orig_len);
    let mut dec = ArithDecoder::new(compressed);
    let mut out = Vec::with_capacity(orig_len);
    let total_mb = orig_len / 10_000_000;
    for idx in 0..orig_len {
        if idx > 0 && idx % 10_000_000 == 0 {
            eprintln!("[dec-anchor] {} / {} MB...", idx / 10_000_000 * 10, total_mb * 10);
        }
        pred.start_byte();
        let mut ctx_byte: u8 = 1;
        let mut byte: u8 = 0;
        for bit_idx in (0..8).rev() {
            let nib_idx = if bit_idx >= 4 { 0 } else { 1 + (ctx_byte as usize & 0x0F) };
            let nib_idx = nib_idx.min(6);
            let (p_final, mix_ctx, x, p_mix, b1_idx, f1, b2_idx, f2) =
                pred.predict_bit(ctx_byte, bit_idx, nib_idx);
            let bit = dec.decode_bit(p_final);
            pred.update_bit(ctx_byte, nib_idx, bit, mix_ctx, &x, p_mix, b1_idx, f1, b2_idx, f2);
            ctx_byte = (ctx_byte << 1) | bit;
            byte = (byte << 1) | bit;
        }
        pred.finish_byte(byte);
        out.push(byte);
    }
    out
}

// ============================================================================
// Phase 1 & 2: SUDP-L + Micro-ULRI Constituent Decoupling + Split Channels
// ============================================================================

#[inline(always)]
fn detect_case(w: &[u8]) -> Option<(u8, Vec<u8>)> {
    if w.is_empty() || w.len() > 48 {
        return None;
    }
    if w.iter().all(|b| b.is_ascii_lowercase()) {
        return Some((0, w.to_vec()));
    }
    if w.len() >= 2 && w[0].is_ascii_uppercase() && w[1..].iter().all(|b| b.is_ascii_lowercase()) {
        let mut lw = w.to_vec();
        lw[0] += 32;
        return Some((1, lw));
    }
    if w.iter().all(|b| b.is_ascii_uppercase()) {
        let lw: Vec<u8> = w.iter().map(|b| b + 32).collect();
        return Some((2, lw));
    }
    None
}

#[inline(always)]
fn apply_case(w: &[u8], mode: u8, out: &mut Vec<u8>) {
    match mode {
        0 => out.extend_from_slice(w),
        1 => {
            if !w.is_empty() {
                out.push(w[0] - 32);
                out.extend_from_slice(&w[1..]);
            }
        }
        _ => {
            for &b in w {
                out.push(b - 32);
            }
        }
    }
}

fn crystallize_vocab(input: &[u8]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let mut gist_freq: HashMap<Vec<u8>, u32> = HashMap::with_capacity(65_536);
    let mut root_freq: HashMap<Vec<u8>, u32> = HashMap::with_capacity(131_072);

    let n = input.len();
    let mut i = 0usize;
    while i < n {
        let b = input[i];
        if b == b'<' {
            let mut j = i + 1;
            while j < n && j - i < 36 && input[j] != b'>' && input[j] != b'<' && input[j] != b'\n' {
                j += 1;
            }
            if j < n && input[j] == b'>' {
                let tag = &input[i..=j];
                *gist_freq.entry(tag.to_vec()).or_insert(0) += 1;
                i = j + 1;
                continue;
            }
        } else if b.is_ascii_alphabetic() {
            let mut j = i + 1;
            while j < n && input[j].is_ascii_alphabetic() && j - i < 48 {
                j += 1;
            }
            let word = &input[i..j];
            let has_space = j < n && input[j] == b' ';
            if word.len() >= 1 && word.len() <= 12 {
                let end = if has_space { j + 1 } else { j };
                *gist_freq.entry(input[i..end].to_vec()).or_insert(0) += 1;
            }
            if let Some((_, lw)) = detect_case(word) {
                let ln = lw.len();
                if ln >= 3 {
                    *root_freq.entry(lw.clone()).or_insert(0) += 1;
                }
                for (p_idx, p) in PREFIXES.iter().enumerate() {
                    if p_idx > 0 && !lw.starts_with(p) {
                        continue;
                    }
                    let rs = p.len();
                    if ln < rs + 3 {
                        continue;
                    }
                    for (s_idx, s) in SUFFIXES.iter().enumerate() {
                        if s_idx > 0 && !lw.ends_with(s) {
                            continue;
                        }
                        if ln >= rs + s.len() + 3 {
                            let re = ln - s.len();
                            *root_freq.entry(lw[rs..re].to_vec()).or_insert(0) += 1;
                        }
                    }
                }
            }
            i = j + if has_space { 1 } else { 0 };
            continue;
        }
        i += 1;
    }

    let mut g_vec: Vec<(Vec<u8>, u64)> = gist_freq
        .into_iter()
        .filter(|(k, c)| *c >= 16 && k.len() >= 2)
        .map(|(k, c)| {
            let sc = (c as u64) * ((k.len() as u64).saturating_sub(1));
            (k, sc)
        })
        .collect();
    g_vec.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    let gist_vocab: Vec<Vec<u8>> = g_vec.into_iter().take(MAX_GIST).map(|(k, _)| k).collect();

    let mut r_vec: Vec<(Vec<u8>, u64)> = root_freq
        .into_iter()
        .filter(|(k, c)| *c >= 8 && k.len() >= 3)
        .map(|(k, c)| {
            let sc = (c as u64) * ((k.len() as u64).saturating_sub(1));
            (k, sc)
        })
        .collect();
    r_vec.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    let root_vocab: Vec<Vec<u8>> = r_vec.into_iter().take(MAX_ROOTS).map(|(k, _)| k).collect();

    (gist_vocab, root_vocab)
}

fn serialize_vocabs(gist_vocab: &[Vec<u8>], root_vocab: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16_384);
    out.push(gist_vocab.len() as u8);
    for g in gist_vocab {
        out.push(g.len() as u8);
        out.extend_from_slice(g);
    }
    out.extend_from_slice(&(root_vocab.len() as u16).to_be_bytes());
    for r in root_vocab {
        out.push(r.len() as u8);
        out.extend_from_slice(r);
    }
    out
}

fn deserialize_vocabs(data: &[u8]) -> Result<(Vec<Vec<u8>>, Vec<Vec<u8>>), String> {
    if data.len() < 3 {
        return Err("Truncated vocab header".into());
    }
    let mut p = 0usize;
    let gn = data[p] as usize;
    p += 1;
    let mut gist_vocab = Vec::with_capacity(gn);
    for _ in 0..gn {
        if p >= data.len() {
            return Err("Truncated gist vocab".into());
        }
        let ln = data[p] as usize;
        p += 1;
        if p + ln > data.len() {
            return Err("Truncated gist entry".into());
        }
        gist_vocab.push(data[p..p + ln].to_vec());
        p += ln;
    }
    if p + 2 > data.len() {
        return Err("Truncated root vocab len".into());
    }
    let rn = u16::from_be_bytes([data[p], data[p + 1]]) as usize;
    p += 2;
    let mut root_vocab = Vec::with_capacity(rn);
    for _ in 0..rn {
        if p >= data.len() {
            return Err("Truncated root entry len".into());
        }
        let ln = data[p] as usize;
        p += 1;
        if p + ln > data.len() {
            return Err("Truncated root entry".into());
        }
        root_vocab.push(data[p..p + ln].to_vec());
        p += ln;
    }
    Ok((gist_vocab, root_vocab))
}

#[inline(always)]
fn dist_to_slot(dist: u32) -> (usize, u32, u8) {
    if dist <= 4 {
        return ((dist - 1) as usize, 0, 0);
    }
    let bits = 31 - dist.leading_zeros();
    let extra_bits = (bits - 1) as u8;
    let slot = 4 + ((bits - 2) * 2) as usize + (((dist >> extra_bits) & 1) as usize);
    let extra = dist & ((1u32 << extra_bits) - 1);
    (slot.min(63), extra, extra_bits)
}

#[inline(always)]
fn slot_to_extra_bits(slot: usize) -> u8 {
    if slot < 4 {
        0
    } else {
        ((slot - 4) >> 1) as u8 + 1
    }
}

#[inline(always)]
fn slot_extra_to_dist(slot: usize, extra: u32) -> u32 {
    if slot < 4 {
        (slot + 1) as u32
    } else {
        let eb = ((slot - 4) >> 1) + 1;
        let top = (2 | ((slot - 4) & 1)) as u32;
        (top << eb) | extra
    }
}

enum OpRecord {
    Anchor(u8),
    Gist(u8),
    JBase(u16, u8, u8, u8),
    Match(u8, u32, u8),
}

fn split_and_encode_v6(input: &[u8]) -> Vec<u8> {
    let (gist_vocab, root_vocab) = crystallize_vocab(input);
    let vocab_bytes = serialize_vocabs(&gist_vocab, &root_vocab);

    let mut gist_lut: [Vec<usize>; 256] = std::array::from_fn(|_| Vec::new());
    for (idx, g) in gist_vocab.iter().enumerate() {
        if !g.is_empty() {
            gist_lut[g[0] as usize].push(idx);
        }
    }
    for bucket in gist_lut.iter_mut() {
        bucket.sort_unstable_by(|&a, &b| gist_vocab[b].len().cmp(&gist_vocab[a].len()));
    }

    let mut root_map: HashMap<&[u8], u16> = HashMap::with_capacity(root_vocab.len() * 2);
    for (idx, r) in root_vocab.iter().enumerate() {
        root_map.insert(r.as_slice(), idx as u16);
    }

    const HT_SIZE: usize = 1 << 22;
    const HT_MASK: usize = HT_SIZE - 1;
    const MAX_WIN: usize = 1 << 24;
    let mut head1 = vec![u32::MAX; HT_SIZE];
    let mut head2 = vec![u32::MAX; HT_SIZE];

    let mut records: Vec<OpRecord> = Vec::with_capacity(input.len() / 5);
    let mut anchor_bytes: Vec<u8> = Vec::with_capacity(input.len() / 3);
    let mut lit_buf: Vec<u8> = Vec::with_capacity(512);
    let mut mtf = [0u32; 4];

    let mut gist_cnt = 0usize;
    let mut jbase_cnt = 0usize;
    let mut match_cnt = 0usize;

    let n = input.len();
    let mut i = 0usize;
    let mut last_hash_pos = 0usize;

    let update_hashes = |from: usize, to: usize, h1: &mut [u32], h2: &mut [u32]| {
        let limit = to.min(n.saturating_sub(8));
        for p in from..limit {
            let v1 = u32::from_le_bytes([input[p], input[p + 1], input[p + 2], input[p + 3]]);
            let v2 = u32::from_le_bytes([input[p + 4], input[p + 5], input[p + 6], input[p + 7]]);
            let idx = (hash_u32(v1 ^ v2.rotate_left(7)) as usize) & HT_MASK;
            h2[idx] = h1[idx];
            h1[idx] = p as u32;
        }
    };

    let flush_lit = |lit: &mut Vec<u8>, recs: &mut Vec<OpRecord>, abytes: &mut Vec<u8>| {
        if lit.is_empty() {
            return;
        }
        let mut off = 0usize;
        while off < lit.len() {
            let chunk = (lit.len() - off).min(255);
            recs.push(OpRecord::Anchor((chunk - 1) as u8));
            abytes.extend_from_slice(&lit[off..off + chunk]);
            off += chunk;
        }
        lit.clear();
    };

    while i < n {
        if i > last_hash_pos {
            update_hashes(last_hash_pos, i, &mut head1, &mut head2);
            last_hash_pos = i;
        }

        // 1. Long-range H_para orbital match >= 8 bytes
        if i + 8 <= n {
            let v1 = u32::from_le_bytes([input[i], input[i + 1], input[i + 2], input[i + 3]]);
            let v2 = u32::from_le_bytes([input[i + 4], input[i + 5], input[i + 6], input[i + 7]]);
            let idx = (hash_u32(v1 ^ v2.rotate_left(7)) as usize) & HT_MASK;
            let mut best_len = 0usize;
            let mut best_dist = 0u32;
            for cand_u32 in [head1[idx], head2[idx]] {
                if cand_u32 != u32::MAX {
                    let c = cand_u32 as usize;
                    if c < i && i - c < MAX_WIN && input[c..c + 8] == input[i..i + 8] {
                        let mut ml = 8usize;
                        let max_l = (n - i).min(255);
                        while ml < max_l && input[c + ml] == input[i + ml] {
                            ml += 1;
                        }
                        if ml > best_len {
                            best_len = ml;
                            best_dist = (i - c) as u32;
                        }
                    }
                }
            }
            if best_len >= 8 {
                flush_lit(&mut lit_buf, &mut records, &mut anchor_bytes);
                let mut mtf_hit = 4u8;
                for m in 0..4 {
                    if mtf[m] == best_dist {
                        mtf_hit = m as u8;
                        break;
                    }
                }
                if mtf_hit < 4 {
                    let d = mtf[mtf_hit as usize];
                    for k in (1..=mtf_hit as usize).rev() {
                        mtf[k] = mtf[k - 1];
                    }
                    mtf[0] = d;
                } else {
                    mtf[3] = mtf[2];
                    mtf[2] = mtf[1];
                    mtf[1] = mtf[0];
                    mtf[0] = best_dist;
                }
                records.push(OpRecord::Match(mtf_hit, best_dist, (best_len - 8) as u8));
                match_cnt += 1;
                i += best_len;
                continue;
            }
        }

        // 2. GIST_64
        let b = input[i];
        let mut matched_gist = None;
        for &g_idx in &gist_lut[b as usize] {
            let g = &gist_vocab[g_idx];
            if i + g.len() <= n && &input[i..i + g.len()] == g.as_slice() {
                matched_gist = Some((g_idx as u8, g.len()));
                break;
            }
        }
        if let Some((g_idx, glen)) = matched_gist {
            flush_lit(&mut lit_buf, &mut records, &mut anchor_bytes);
            records.push(OpRecord::Gist(g_idx));
            gist_cnt += 1;
            i += glen;
            continue;
        }

        // 3. J_BASE_1200 + Constituent Decoupling
        if b.is_ascii_alphabetic() {
            let mut j = i + 1;
            while j < n && input[j].is_ascii_alphabetic() && j - i < 48 {
                j += 1;
            }
            if let Some((cm, lw)) = detect_case(&input[i..j]) {
                let ln = lw.len();
                let mut best: Option<(i32, u16, u8, u8)> = None;
                for (p_idx, p) in PREFIXES.iter().enumerate() {
                    if p_idx > 0 && !lw.starts_with(p) {
                        continue;
                    }
                    let rs = p.len();
                    if ln < rs + 3 {
                        continue;
                    }
                    for (s_idx, s) in SUFFIXES.iter().enumerate() {
                        if s_idx > 0 && !lw.ends_with(s) {
                            continue;
                        }
                        if ln >= rs + s.len() + 3 {
                            let re = ln - s.len();
                            if let Some(&r_id) = root_map.get(&lw[rs..re]) {
                                let sc = ((re - rs) as i32) * 10
                                    - if p_idx > 0 { 1 } else { 0 }
                                    - if s_idx > 0 { 1 } else { 0 };
                                if best.map_or(true, |(bs, _, _, _)| sc > bs) {
                                    best = Some((sc, r_id, p_idx as u8, s_idx as u8));
                                }
                            }
                        }
                    }
                }
                if let Some((_, r_id, p_idx, s_idx)) = best {
                    flush_lit(&mut lit_buf, &mut records, &mut anchor_bytes);
                    let has_space = if j < n && input[j] == b' ' { 1u8 } else { 0u8 };
                    let case_space = (cm << 1) | has_space;
                    records.push(OpRecord::JBase(r_id, case_space, p_idx, s_idx));
                    jbase_cnt += 1;
                    i = j + has_space as usize;
                    continue;
                }
            }
            lit_buf.extend_from_slice(&input[i..j]);
            i = j;
            continue;
        }

        // 4. Anchor byte
        lit_buf.push(b);
        i += 1;
    }
    flush_lit(&mut lit_buf, &mut records, &mut anchor_bytes);

    eprintln!(
        "[jbase] Crystallized {} gist + {} roots ({} B) | ops={} (gist={}, jbase={}, match={}) | anchor_raw={} B",
        gist_vocab.len(),
        root_vocab.len(),
        vocab_bytes.len(),
        records.len(),
        gist_cnt,
        jbase_cnt,
        match_cnt,
        anchor_bytes.len()
    );

    // Interleaved causal pass in ArithEncoder
    let mut struct_enc = ArithEncoder::new(input.len() / 6 + 1024);
    let mut op_models: Vec<FlatFreqModel> = (0..32).map(|_| FlatFreqModel::new(4, 4, 4096)).collect();
    let mut gist_ppm = WordPpmCoder::new(gist_vocab.len().max(1));
    let mut root_ppm = WordPpmCoder::new(root_vocab.len().max(1));
    let mut cs_models: Vec<FlatFreqModel> = (0..64).map(|_| FlatFreqModel::new(6, 4, 4096)).collect();
    let mut p_models: Vec<FlatFreqModel> = (0..64).map(|_| FlatFreqModel::new(16, 4, 4096)).collect();
    let mut s_models: Vec<FlatFreqModel> = (0..64).map(|_| FlatFreqModel::new(32, 4, 4096)).collect();
    let mut mtf_model = FlatFreqModel::new(5, 4, 4096);
    let mut dslot_model = FlatFreqModel::new(64, 4, 4096);
    let mut mlen_model = FlatFreqModel::new(248, 2, 8192);
    let mut alen_model = FlatFreqModel::new(255, 2, 8192);

    let mut prev_op1 = 0usize;
    let mut prev_op2 = 0usize;
    let mut p1: u16 = 0;
    let mut p2: u16 = 0;
    let mut xml_state: u8 = 0;
    let mut ab_pos = 0usize;
    let mut recon_pos = 0usize;

    for rec in &records {
        let ctx = ((prev_op2 & 1) << 4) | ((prev_op1 & 3) << 2) | ((xml_state as usize) & 1);
        match *rec {
            OpRecord::Anchor(len_m1) => {
                op_models[ctx].encode(&mut struct_enc, 0);
                alen_model.encode(&mut struct_enc, len_m1 as usize);
                let ln = (len_m1 as usize) + 1;
                for &b in &anchor_bytes[ab_pos..ab_pos + ln] {
                    if b == b'<' { xml_state = 1; } else if b == b'>' { xml_state = 0; }
                }
                ab_pos += ln;
                recon_pos += ln;
                prev_op2 = prev_op1;
                prev_op1 = 0;
            }
            OpRecord::Gist(gid) => {
                op_models[ctx].encode(&mut struct_enc, 1);
                gist_ppm.encode(&mut struct_enc, p2, p1, gid as u16);
                for &b in &gist_vocab[gid as usize] {
                    if b == b'<' { xml_state = 1; } else if b == b'>' { xml_state = 0; }
                }
                recon_pos += gist_vocab[gid as usize].len();
                p2 = p1;
                p1 = gid as u16;
                prev_op2 = prev_op1;
                prev_op1 = 1;
            }
            OpRecord::JBase(rid, cs, pidx, sidx) => {
                op_models[ctx].encode(&mut struct_enc, 2);
                root_ppm.encode(&mut struct_enc, p2, p1, rid);
                let mctx = (rid as usize) & 63;
                cs_models[mctx].encode(&mut struct_enc, cs as usize);
                p_models[mctx].encode(&mut struct_enc, pidx as usize);
                s_models[mctx].encode(&mut struct_enc, sidx as usize);
                recon_pos += PREFIXES[pidx as usize].len()
                    + root_vocab[rid as usize].len()
                    + SUFFIXES[sidx as usize].len()
                    + ((cs & 1) as usize);
                p2 = p1;
                p1 = (MAX_GIST as u16) + rid;
                prev_op2 = prev_op1;
                prev_op1 = 2;
            }
            OpRecord::Match(mtf_hit, dist, mlen_m8) => {
                op_models[ctx].encode(&mut struct_enc, 3);
                mtf_model.encode(&mut struct_enc, mtf_hit as usize);
                if mtf_hit == 4 {
                    let (slot, extra, eb) = dist_to_slot(dist);
                    dslot_model.encode(&mut struct_enc, slot);
                    if eb > 0 {
                        for b_pos in (0..eb).rev() {
                            struct_enc.encode_bit(((extra >> b_pos) & 1) as u8, 2048);
                        }
                    }
                }
                mlen_model.encode(&mut struct_enc, mlen_m8 as usize);
                let ml = (mlen_m8 as usize) + 8;
                for &b in &input[recon_pos..recon_pos + ml] {
                    if b == b'<' { xml_state = 1; } else if b == b'>' { xml_state = 0; }
                }
                recon_pos += ml;
                prev_op2 = prev_op1;
                prev_op1 = 3;
            }
        }
    }

    let struct_comp = struct_enc.finish();
    let anchor_comp = encode_anchor_bytes(&anchor_bytes);

    let mut out = Vec::with_capacity(16 + vocab_bytes.len() + struct_comp.len() + anchor_comp.len());
    out.extend_from_slice(&(vocab_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&(anchor_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&(struct_comp.len() as u32).to_be_bytes());
    out.extend_from_slice(&(anchor_comp.len() as u32).to_be_bytes());
    out.extend_from_slice(&vocab_bytes);
    out.extend_from_slice(&struct_comp);
    out.extend_from_slice(&anchor_comp);
    out
}

fn decode_v6(body: &[u8], orig_len: usize) -> Result<Vec<u8>, String> {
    if body.len() < 16 {
        return Err("Truncated v6 body header".into());
    }
    let vlen = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
    let anchor_raw_len = u32::from_be_bytes([body[4], body[5], body[6], body[7]]) as usize;
    let struct_len = u32::from_be_bytes([body[8], body[9], body[10], body[11]]) as usize;
    let anchor_comp_len = u32::from_be_bytes([body[12], body[13], body[14], body[15]]) as usize;

    let p = 16usize;
    if p + vlen + struct_len + anchor_comp_len > body.len() {
        return Err("Corrupt v6 section lengths".into());
    }
    let (gist_vocab, root_vocab) = deserialize_vocabs(&body[p..p + vlen])?;
    let struct_comp = &body[p + vlen..p + vlen + struct_len];
    let anchor_comp = &body[p + vlen + struct_len..p + vlen + struct_len + anchor_comp_len];

    let anchor_bytes = decode_anchor_bytes(anchor_comp, anchor_raw_len);
    let mut dec = ArithDecoder::new(struct_comp);

    let mut op_models: Vec<FlatFreqModel> = (0..32).map(|_| FlatFreqModel::new(4, 4, 4096)).collect();
    let mut gist_ppm = WordPpmCoder::new(gist_vocab.len().max(1));
    let mut root_ppm = WordPpmCoder::new(root_vocab.len().max(1));
    let mut cs_models: Vec<FlatFreqModel> = (0..64).map(|_| FlatFreqModel::new(6, 4, 4096)).collect();
    let mut p_models: Vec<FlatFreqModel> = (0..64).map(|_| FlatFreqModel::new(16, 4, 4096)).collect();
    let mut s_models: Vec<FlatFreqModel> = (0..64).map(|_| FlatFreqModel::new(32, 4, 4096)).collect();
    let mut mtf_model = FlatFreqModel::new(5, 4, 4096);
    let mut dslot_model = FlatFreqModel::new(64, 4, 4096);
    let mut mlen_model = FlatFreqModel::new(248, 2, 8192);
    let mut alen_model = FlatFreqModel::new(255, 2, 8192);

    let mut out = Vec::with_capacity(orig_len);
    let mut word_tmp = Vec::with_capacity(64);
    let mut mtf = [0u32; 4];
    let mut prev_op1 = 0usize;
    let mut prev_op2 = 0usize;
    let mut p1: u16 = 0;
    let mut p2: u16 = 0;
    let mut xml_state: u8 = 0;
    let mut ab_pos = 0usize;

    while out.len() < orig_len {
        let ctx = ((prev_op2 & 1) << 4) | ((prev_op1 & 3) << 2) | ((xml_state as usize) & 1);
        let op = op_models[ctx].decode(&mut dec);
        match op {
            0 => {
                let len_m1 = alen_model.decode(&mut dec);
                let ln = len_m1 + 1;
                if ab_pos + ln > anchor_bytes.len() {
                    return Err("Anchor stream underrun".into());
                }
                let slice = &anchor_bytes[ab_pos..ab_pos + ln];
                for &b in slice {
                    if b == b'<' { xml_state = 1; } else if b == b'>' { xml_state = 0; }
                }
                out.extend_from_slice(slice);
                ab_pos += ln;
                prev_op2 = prev_op1;
                prev_op1 = 0;
            }
            1 => {
                let gid = gist_ppm.decode(&mut dec, p2, p1) as usize;
                if gid >= gist_vocab.len() {
                    return Err("Invalid gist id".into());
                }
                let slice = &gist_vocab[gid];
                for &b in slice {
                    if b == b'<' { xml_state = 1; } else if b == b'>' { xml_state = 0; }
                }
                out.extend_from_slice(slice);
                p2 = p1;
                p1 = gid as u16;
                prev_op2 = prev_op1;
                prev_op1 = 1;
            }
            2 => {
                let rid = root_ppm.decode(&mut dec, p2, p1);
                if (rid as usize) >= root_vocab.len() {
                    return Err("Invalid root id".into());
                }
                let mctx = (rid as usize) & 63;
                let cs = cs_models[mctx].decode(&mut dec) as u8;
                let pidx = p_models[mctx].decode(&mut dec);
                let sidx = s_models[mctx].decode(&mut dec);
                if pidx >= PREFIXES.len() || sidx >= SUFFIXES.len() {
                    return Err("Invalid affix index".into());
                }
                word_tmp.clear();
                word_tmp.extend_from_slice(PREFIXES[pidx]);
                word_tmp.extend_from_slice(&root_vocab[rid as usize]);
                word_tmp.extend_from_slice(SUFFIXES[sidx]);
                apply_case(&word_tmp, cs >> 1, &mut out);
                if (cs & 1) != 0 {
                    out.push(b' ');
                }
                p2 = p1;
                p1 = (MAX_GIST as u16) + rid;
                prev_op2 = prev_op1;
                prev_op1 = 2;
            }
            3 => {
                let mtf_hit = mtf_model.decode(&mut dec);
                let dist = if mtf_hit < 4 {
                    let d = mtf[mtf_hit];
                    for k in (1..=mtf_hit).rev() {
                        mtf[k] = mtf[k - 1];
                    }
                    mtf[0] = d;
                    d
                } else {
                    let slot = dslot_model.decode(&mut dec);
                    let eb = slot_to_extra_bits(slot);
                    let mut extra = 0u32;
                    for _ in 0..eb {
                        extra = (extra << 1) | (dec.decode_bit(2048) as u32);
                    }
                    let d = slot_extra_to_dist(slot, extra);
                    mtf[3] = mtf[2];
                    mtf[2] = mtf[1];
                    mtf[1] = mtf[0];
                    mtf[0] = d;
                    d
                };
                let ml = mlen_model.decode(&mut dec) + 8;
                let d_usize = dist as usize;
                if d_usize == 0 || d_usize > out.len() {
                    return Err("Invalid match distance".into());
                }
                for _ in 0..ml {
                    let b = out[out.len() - d_usize];
                    if b == b'<' { xml_state = 1; } else if b == b'>' { xml_state = 0; }
                    out.push(b);
                }
                prev_op2 = prev_op1;
                prev_op1 = 3;
            }
            _ => return Err("Invalid op".into()),
        }
    }

    if out.len() != orig_len {
        return Err(format!("Length mismatch: expected {}, got {}", orig_len, out.len()));
    }
    Ok(out)
}

// ============================================================================
// .tsc v2 (0x0200) CTSC/STDC Container Framing
// ============================================================================

fn encode_tsc_v6(input: &[u8]) -> Vec<u8> {
    let comp_body = split_and_encode_v6(input);
    let (flags, body): (u8, &[u8]) = if comp_body.len() < input.len() {
        (FLAG_SPLIT_V6, &comp_body)
    } else {
        (FLAG_STORE, input)
    };

    let mut framed = Vec::with_capacity(26 + body.len() + 8);
    framed.extend_from_slice(MAGIC_HEADER);
    framed.extend_from_slice(&VERSION_V2.to_be_bytes());
    framed.extend_from_slice(&J_SELF_DIM.to_be_bytes());
    framed.push(TOPOLOGY_RAW_AGNOSTIC);
    framed.push(flags);
    framed.extend_from_slice(&128u16.to_be_bytes());
    framed.extend_from_slice(&42u16.to_be_bytes());
    framed.extend_from_slice(&1000u32.to_be_bytes());
    framed.extend_from_slice(&(input.len() as u32).to_be_bytes());
    framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
    framed.extend_from_slice(body);

    let crc = crc32_ieee(&framed);
    framed.extend_from_slice(&crc.to_be_bytes());
    framed.extend_from_slice(MAGIC_TRAILER);
    framed
}

fn decode_tsc_v6(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 34 {
        return Err("Container smaller than 34B".into());
    }
    if &data[0..4] != MAGIC_HEADER || &data[data.len() - 4..] != MAGIC_TRAILER {
        return Err("Invalid CTSC/STDC magic framing".into());
    }
    let crc_expected = u32::from_be_bytes([
        data[data.len() - 8],
        data[data.len() - 7],
        data[data.len() - 6],
        data[data.len() - 5],
    ]);
    let payload = &data[..data.len() - 8];
    if crc32_ieee(payload) != crc_expected {
        return Err("CRC32 checksum mismatch".into());
    }
    let ver = u16::from_be_bytes([payload[4], payload[5]]);
    if ver != VERSION_V2 {
        return Err(format!("Unsupported .tsc version 0x{:04x}", ver));
    }
    let flags = payload[9];
    let raw_len = u32::from_be_bytes([payload[18], payload[19], payload[20], payload[21]]) as usize;
    let comp_len = u32::from_be_bytes([payload[22], payload[23], payload[24], payload[25]]) as usize;
    if 26 + comp_len != payload.len() {
        return Err("Body length mismatch".into());
    }
    let body = &payload[26..];
    if flags == FLAG_STORE {
        Ok(body.to_vec())
    } else if flags == FLAG_SPLIT_V6 {
        decode_v6(body, raw_len)
    } else {
        Err(format!("Unsupported flags 0x{:02x}", flags))
    }
}

fn print_usage() {
    eprintln!("Noble .tsc Hutter CLI v6.0 (Theory Core Split-Channel S239/CLDC + PPM + ContextPool)");
    eprintln!("Usage:");
    eprintln!("  tsc_hutter c <input> <output.tsc>   Compress file");
    eprintln!("  tsc_hutter d <input.tsc> <output>   Decompress & verify CRC32");
    eprintln!("  tsc_hutter v <input>                Compress, decompress, and verify bit-exact parity");
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        print_usage();
        process::exit(1);
    }

    match args[1].as_str() {
        "c" => {
            if args.len() != 4 {
                print_usage();
                process::exit(1);
            }
            let raw = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Error reading {}: {}", args[2], e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let comp = encode_tsc_v6(&raw);
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &comp).unwrap_or_else(|e| {
                eprintln!("Error writing {}: {}", args[3], e);
                process::exit(1);
            });
            let ratio = (raw.len() as f64) / (comp.len().max(1) as f64);
            let bpc = (comp.len() as f64) * 8.0 / (raw.len().max(1) as f64);
            println!(
                "COMPRESSED: {} B -> {} B ({:.2}x, {:.3} bpc) in {:.2} ms",
                raw.len(),
                comp.len(),
                ratio,
                bpc,
                dt
            );
        }
        "d" => {
            if args.len() != 4 {
                print_usage();
                process::exit(1);
            }
            let comp = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Error reading {}: {}", args[2], e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let raw = decode_tsc_v6(&comp).unwrap_or_else(|e| {
                eprintln!("Decompression error: {}", e);
                process::exit(1);
            });
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &raw).unwrap_or_else(|e| {
                eprintln!("Error writing {}: {}", args[3], e);
                process::exit(1);
            });
            println!("DECOMPRESSED (CRC32 OK): {} B -> {} B in {:.2} ms", comp.len(), raw.len(), dt);
        }
        "v" => {
            if args.len() != 3 {
                print_usage();
                process::exit(1);
            }
            let raw = fs::read(&args[2]).unwrap_or_else(|e| {
                eprintln!("Error reading {}: {}", args[2], e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let comp = encode_tsc_v6(&raw);
            let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = Instant::now();
            let dec = decode_tsc_v6(&comp).unwrap_or_else(|e| {
                eprintln!("Verification failed: {}", e);
                process::exit(1);
            });
            let dec_ms = t1.elapsed().as_secs_f64() * 1000.0;

            if raw != dec {
                eprintln!("BIT-EXACT VERIFICATION FAILED!");
                process::exit(1);
            }
            let ratio = (raw.len() as f64) / (comp.len() as f64);
            let bpc = (comp.len() as f64) * 8.0 / (raw.len().max(1) as f64);
            println!(
                "VERIFIED BIT-EXACT: {} B -> {} B ({:.2}x, {:.3} bpc) | enc {:.2} ms, dec {:.2} ms",
                raw.len(),
                comp.len(),
                ratio,
                bpc,
                enc_ms,
                dec_ms
            );
        }
        _ => {
            print_usage();
            process::exit(1);
        }
    }
}
