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
const FLAG_TSC_S239_V5: u8 = 0x05;

const NUM_HASH_MODELS: usize = 12;
const NUM_MIXER_INPUTS: usize = 28; // 12*2 + Order0 + Order1 + 2*MatchModel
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

// ============================================================================
// Phase 1: S239 Dynamic J_base Manifold Crystallization & Affine Delta Coding
// ============================================================================

#[derive(Clone, Copy)]
enum TokenKind {
    Word,
    XmlOrEntity,
    RawByte,
}

fn jbase_crystallize_and_encode(input: &[u8]) -> Option<(Vec<Vec<u8>>, Vec<u8>)> {
    if input.len() < 4096 {
        return None;
    }

    let n = input.len();
    let mut freq: HashMap<Vec<u8>, u32> = HashMap::with_capacity(65_536);

    // Pass 1: Scan tokens and accumulate salience frequency
    let mut i = 0;
    while i < n {
        let b = input[i];
        if b.is_ascii_alphabetic() {
            let mut j = i + 1;
            while j < n && j - i < 24 && input[j].is_ascii_lowercase() {
                j += 1;
            }
            if j - i >= 2 {
                // Absorb single trailing space if present (morphological space delta)
                if j < n && input[j] == b' ' {
                    j += 1;
                }
                let mut root = input[i..j].to_vec();
                if b.is_ascii_uppercase() {
                    root[0] = b.to_ascii_lowercase();
                }
                *freq.entry(root).or_insert(0) += 1;
                i = j;
                continue;
            }
        } else if b == b'<' {
            let mut j = i + 1;
            while j < n && j - i < 38 && input[j] != b'>' && input[j] != b'\n' && input[j] != b'<' {
                j += 1;
            }
            if j < n && input[j] == b'>' && j > i + 1 {
                j += 1;
                *freq.entry(input[i..j].to_vec()).or_insert(0) += 1;
                i = j;
                continue;
            }
        } else if b == b'&' {
            let mut j = i + 1;
            while j < n && j - i < 8 && input[j].is_ascii_lowercase() {
                j += 1;
            }
            if j < n && input[j] == b';' && j > i + 2 {
                j += 1;
                *freq.entry(input[i..j].to_vec()).or_insert(0) += 1;
                i = j;
                continue;
            }
        }
        i += 1;
    }

    // Rank by O_score(w) = freq * (len - 1) and crystallize top 4,096 roots
    let mut scored: Vec<(usize, Vec<u8>)> = freq
        .into_iter()
        .filter_map(|(root, cnt)| {
            if cnt >= 4 && root.len() >= 2 {
                let score = (cnt as usize) * (root.len() - 1);
                if score >= 24 {
                    return Some((score, root));
                }
            }
            None
        })
        .collect();

    if scored.is_empty() {
        return None;
    }

    scored.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(4096);

    let mut vocab: Vec<Vec<u8>> = Vec::with_capacity(scored.len());
    let mut vocab_map: HashMap<Vec<u8>, u16> = HashMap::with_capacity(scored.len() * 2);
    for (idx, (_, root)) in scored.into_iter().enumerate() {
        vocab_map.insert(root.clone(), idx as u16);
        vocab.push(root);
    }

    // Pass 2: Encode input using J_base + Stage 7 SAC 1-byte Gist / 2-byte Affine Key
    let mut out = Vec::with_capacity(n / 2 + 1024);
    i = 0;
    while i < n {
        let b = input[i];
        let mut kind = TokenKind::RawByte;
        let mut tok_end = i + 1;
        let mut is_title = false;

        if b.is_ascii_alphabetic() {
            let mut j = i + 1;
            while j < n && j - i < 24 && input[j].is_ascii_lowercase() {
                j += 1;
            }
            if j - i >= 2 {
                if j < n && input[j] == b' ' {
                    j += 1;
                }
                is_title = b.is_ascii_uppercase();
                kind = TokenKind::Word;
                tok_end = j;
            }
        } else if b == b'<' {
            let mut j = i + 1;
            while j < n && j - i < 38 && input[j] != b'>' && input[j] != b'\n' && input[j] != b'<' {
                j += 1;
            }
            if j < n && input[j] == b'>' && j > i + 1 {
                kind = TokenKind::XmlOrEntity;
                tok_end = j + 1;
            }
        } else if b == b'&' {
            let mut j = i + 1;
            while j < n && j - i < 8 && input[j].is_ascii_lowercase() {
                j += 1;
            }
            if j < n && input[j] == b';' && j > i + 2 {
                kind = TokenKind::XmlOrEntity;
                tok_end = j + 1;
            }
        }

        match kind {
            TokenKind::Word | TokenKind::XmlOrEntity => {
                let mut key = input[i..tok_end].to_vec();
                if is_title {
                    key[0] = key[0].to_ascii_lowercase();
                }
                if let Some(&idx) = vocab_map.get(&key) {
                    if !is_title && idx < 64 {
                        out.push(0x80 + (idx as u8));
                    } else if is_title && idx < 32 {
                        out.push(0xC0 + (idx as u8));
                    } else if !is_title {
                        out.push(0xE0 + ((idx >> 8) as u8));
                        out.push((idx & 0xFF) as u8);
                    } else {
                        out.push(0xF0 + ((idx >> 8) as u8));
                        out.push((idx & 0xFF) as u8);
                    }
                    i = tok_end;
                    continue;
                }
            }
            TokenKind::RawByte => {}
        }

        // Literal fallback for unmatched tokens or raw bytes
        for &rb in &input[i..tok_end] {
            if rb == 0x01 || rb >= 0x80 {
                out.push(0x01);
            }
            out.push(rb);
        }
        i = tok_end;
    }

    Some((vocab, out))
}

fn serialize_jbase_vocab(vocab: &[Vec<u8>]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(vocab.len() * 10 + 4);
    buf.extend_from_slice(&(vocab.len() as u16).to_le_bytes());
    for entry in vocab {
        buf.push(entry.len() as u8);
        buf.extend_from_slice(entry);
    }
    buf
}

fn deserialize_jbase_vocab(data: &[u8]) -> Result<(Vec<Vec<u8>>, usize), String> {
    if data.len() < 2 {
        return Err("Truncated J_base vocabulary header".to_string());
    }
    let count = u16::from_le_bytes([data[0], data[1]]) as usize;
    if count > 4096 {
        return Err("Invalid J_base vocabulary count".to_string());
    }
    let mut vocab = Vec::with_capacity(count);
    let mut pos = 2usize;
    for _ in 0..count {
        if pos >= data.len() {
            return Err("Truncated J_base vocabulary entry".to_string());
        }
        let len = data[pos] as usize;
        pos += 1;
        if len == 0 || pos + len > data.len() {
            return Err("Corrupt J_base vocabulary entry length".to_string());
        }
        vocab.push(data[pos..pos + len].to_vec());
        pos += len;
    }
    Ok((vocab, pos))
}

fn jbase_decode(vocab: &[Vec<u8>], enc: &[u8], expected_raw_len: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(expected_raw_len);
    let mut i = 0usize;
    let n = enc.len();
    while i < n {
        let b = enc[i];
        if b == 0x01 {
            i += 1;
            if i >= n {
                return Err("Truncated J_base escape sequence".to_string());
            }
            out.push(enc[i]);
            i += 1;
        } else if b < 0x80 {
            out.push(b);
            i += 1;
        } else if b < 0xC0 {
            let idx = (b - 0x80) as usize;
            if idx >= vocab.len() {
                return Err("Invalid J_base 1-byte centroid".to_string());
            }
            out.extend_from_slice(&vocab[idx]);
            i += 1;
        } else if b < 0xE0 {
            let idx = (b - 0xC0) as usize;
            if idx >= vocab.len() {
                return Err("Invalid J_base 1-byte TitleCase centroid".to_string());
            }
            let w = &vocab[idx];
            out.push(w[0].wrapping_sub(32));
            out.extend_from_slice(&w[1..]);
            i += 1;
        } else if b < 0xF0 {
            if i + 1 >= n {
                return Err("Truncated J_base 2-byte centroid".to_string());
            }
            let idx = (((b - 0xE0) as usize) << 8) | (enc[i + 1] as usize);
            if idx >= vocab.len() {
                return Err("Invalid J_base 2-byte centroid".to_string());
            }
            out.extend_from_slice(&vocab[idx]);
            i += 2;
        } else {
            if i + 1 >= n {
                return Err("Truncated J_base 2-byte TitleCase centroid".to_string());
            }
            let idx = (((b - 0xF0) as usize) << 8) | (enc[i + 1] as usize);
            if idx >= vocab.len() {
                return Err("Invalid J_base 2-byte TitleCase centroid".to_string());
            }
            let w = &vocab[idx];
            out.push(w[0].wrapping_sub(32));
            out.extend_from_slice(&w[1..]);
            i += 2;
        }
    }
    Ok(out)
}

// ============================================================================
// Phase 2: Multi-Order Logistic Context Mixer + MatchModel + Dual APM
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
                if n0 < 40 {
                    n0 += 1;
                }
            } else {
                if n0 > 1 {
                    n0 = 1 + (n0 >> 1);
                }
                if n1 < 40 {
                    n1 += 1;
                }
            }
            if n0 + n1 > 48 {
                n0 = (n0 + 1) >> 1;
                n1 = (n1 + 1) >> 1;
            }
            (n0, n1)
        };

        let mut states_vec: Vec<(u16, u16)> = vec![(0, 0)];
        let mut map: HashMap<(u16, u16), u8> = HashMap::new();
        map.insert((0, 0), 0);

        let mut head = 0;
        while head < states_vec.len() && states_vec.len() < 256 {
            let (n0, n1) = states_vec[head];
            head += 1;
            for b in 0..2u8 {
                let nxt = step(n0, n1, b);
                if !map.contains_key(&nxt) && states_vec.len() < 256 {
                    let id = states_vec.len() as u8;
                    map.insert(nxt, id);
                    states_vec.push(nxt);
                }
            }
        }

        let mut nex = [[0u8; 2]; 256];
        for (i, &(n0, n1)) in states_vec.iter().enumerate() {
            for b in 0..2usize {
                let mut nxt = step(n0, n1, b as u8);
                while !map.contains_key(&nxt) {
                    nxt.0 = (nxt.0 >> 1).max(if nxt.0 > 0 { 1 } else { 0 });
                    nxt.1 = (nxt.1 >> 1).max(if nxt.1 > 0 { 1 } else { 0 });
                    if nxt == (0, 0) {
                        break;
                    }
                }
                nex[i][b] = *map.get(&nxt).unwrap_or(&0);
            }
        }

        let mut init_probs = [0u32; 256];
        for (i, &(n0, n1)) in states_vec.iter().enumerate() {
            let p12 = (((n1 as u32 + 1) << 12) / (n0 as u32 + n1 as u32 + 2)).clamp(1, 4095);
            let cnt = (n0 + n1).min(48) as u32;
            init_probs[i] = (p12 << 20) | cnt;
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

struct Predictor {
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
    match_t12: Vec<u32>,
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

    wh1: u32,
    wh2: u32,
    wh3: u32,
    xml_state: u32,
    in_tag: bool,

    c4_bytes: u32,
    c8_bytes: u32,

    active_slots: [usize; NUM_HASH_MODELS],
    weights: Vec<[i32; NUM_MIXER_INPUTS]>,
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
        let weights = vec![[128i32; NUM_MIXER_INPUTS]; NUM_MIXER_CONTEXTS];

        Self {
            tables,
            pool: ContextPool::new(),
            state_maps,
            c0: [0u8; 256],
            c1: vec![0u8; 65_536],
            sm0,
            sm1,
            history: Vec::with_capacity(expected_len),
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
            wh1: 0,
            wh2: 0,
            wh3: 0,
            xml_state: 0,
            in_tag: false,
            c4_bytes: 0,
            c8_bytes: 0,
            active_slots: [0usize; NUM_HASH_MODELS],
            weights,
            apm1: Apm::new(65_536),
            apm2: Apm::new(4_096),
        }
    }

    #[inline(always)]
    fn start_byte(&mut self) {
        let h1 = self.b1 as u32;
        let h2 = ((self.b2 as u32) << 8) | h1;
        let h3 = ((self.b3 as u32) << 16) | h2;
        let h4 = self.c4_bytes;

        let hashes: [u32; NUM_HASH_MODELS] = [
            mix_hash(0x1111_0001, h2),
            mix_hash(0x2222_0002, h3),
            mix_hash(0x3333_0003, h4),
            mix_hash(0x4444_0004, mix_hash(h4, self.b5 as u32)),
            mix_hash(0x5555_0005, mix_hash(h4, ((self.b6 as u32) << 8) | (self.b5 as u32))),
            mix_hash(0x6666_0006, mix_hash(h4, self.c8_bytes)),
            mix_hash(0x7777_0007, ((self.b3 as u32) << 8) | (self.b1 as u32)), // Skip-1
            mix_hash(0x8888_0008, ((self.b4 as u32) << 8) | (self.b1 as u32)), // Skip-2
            mix_hash(0x9999_0009, mix_hash(self.wh1, h1)),                      // Word-1 + b1
            mix_hash(0xAAAA_000A, mix_hash(self.wh1, self.wh2)),                // Word-2
            mix_hash(0xBBBB_000B, mix_hash(self.wh1, mix_hash(self.wh2, self.wh3))), // Word-3
            mix_hash(0xCCCC_000C, mix_hash(self.xml_state, h2)),                // XML/Wiki state
        ];

        for m in 0..NUM_HASH_MODELS {
            self.active_slots[m] = self.pool.lookup_or_alloc(hashes[m]);
        }
    }

    #[inline(always)]
    fn predict_bit(
        &self,
        bpos: usize,
        c0_ctx: u8,
    ) -> (i32, [i32; NUM_MIXER_INPUTS], usize, i32, usize, i32, usize, i32, usize) {
        let mut x = [0i32; NUM_MIXER_INPUTS];

        let st0 = self.c0[c0_ctx as usize];
        let p0 = self.sm0.p(st0);
        x[0] = self.tables.stretch[p0 as usize];

        let st1 = self.c1[((self.b1 as usize) << 8) | (c0_ctx as usize)];
        let p1 = self.sm1.p(st1);
        x[1] = self.tables.stretch[p1 as usize];

        let mut xi = 2;
        for m in 0..NUM_HASH_MODELS {
            let slot = &self.pool.slots[self.active_slots[m]];
            let st = if bpos == 0 {
                slot.states[0]
            } else {
                let nibble = if bpos < 4 { c0_ctx & 7 } else { (c0_ctx >> 4) & 7 };
                let idx = (bpos & 1) * 3 + (nibble as usize % 3) + 1;
                slot.states[idx.min(6)]
            };
            let pm = self.state_maps[m].p(st);
            x[xi] = self.tables.stretch[pm as usize];
            xi += 1;

            let pr = if slot.run_len > 0 {
                let rbit = (slot.run_byte >> (7 - bpos)) & 1;
                let conf = (slot.run_len.min(16) as i32) * 105;
                if rbit != 0 {
                    (2048 + conf).clamp(128, 3968)
                } else {
                    (2048 - conf).clamp(128, 3968)
                }
            } else {
                2048
            };
            x[xi] = self.tables.stretch[pr as usize];
            xi += 1;
        }

        let (pm1, pm2) = if self.match_len > 0 && self.match_pos < self.history.len() {
            let mbit = (self.history[self.match_pos] >> (7 - bpos)) & 1;
            let conf = (self.match_len.min(32) as i32) * 58;
            let base = if mbit != 0 {
                (2048 + conf).clamp(64, 4032)
            } else {
                (2048 - conf).clamp(64, 4032)
            };
            let tier = if self.match_len >= 12 {
                3900
            } else if self.match_len >= 8 {
                3200
            } else {
                2600
            };
            (base, if mbit != 0 { tier } else { 4096 - tier })
        } else {
            (2048, 2048)
        };
        x[xi] = self.tables.stretch[pm1 as usize];
        x[xi + 1] = self.tables.stretch[pm2 as usize];

        let match_tier = if self.match_len >= 12 {
            3
        } else if self.match_len >= 8 {
            2
        } else if self.match_len > 0 {
            1
        } else {
            0
        };
        let char_class = if self.b1 >= 0x80 {
            3
        } else if self.b1.is_ascii_alphabetic() {
            2
        } else if self.b1 == b'<' || self.b1 == b'>' || self.b1 == b'[' || self.b1 == b']' {
            1
        } else {
            0
        };
        let mix_ctx = (bpos << 5)
            | (match_tier << 3)
            | (char_class << 1)
            | (if self.b1 == self.b2 { 1 } else { 0 });

        let w = &self.weights[mix_ctx];
        let mut sum: i64 = 0;
        for k in 0..NUM_MIXER_INPUTS {
            sum += (x[k] as i64) * (w[k] as i64);
        }
        let pr_mix = self.tables.squash_val((sum >> 10) as i32);
        let pr_stretched = self.tables.stretch[pr_mix as usize];

        let apm1_ctx = ((bpos << 13) ^ ((c0_ctx as usize) << 5) ^ (self.b1 as usize)) & 0xFFFF;
        let (p_apm1, base1, frac1) = self.apm1.predict(apm1_ctx, pr_stretched);
        let s_apm1 = self.tables.stretch[p_apm1 as usize];

        let apm2_ctx = ((bpos << 9) ^ ((self.b1 as usize) << 1) ^ (match_tier & 1)) & 0x0FFF;
        let (p_apm2, base2, frac2) = self.apm2.predict(apm2_ctx, (pr_stretched + s_apm1) >> 1);

        let p_final = ((p_apm1 + p_apm2 * 3) >> 2).clamp(1, 4095);
        (p_final, x, mix_ctx, pr_mix, base1, frac1, base2, frac2, bpos)
    }

    #[inline(always)]
    fn update_bit(
        &mut self,
        bpos: usize,
        c0_ctx: u8,
        bit: u8,
        x: &[i32; NUM_MIXER_INPUTS],
        mix_ctx: usize,
        pr_mix: i32,
        base1: usize,
        frac1: i32,
        base2: usize,
        frac2: i32,
    ) {
        let st0 = self.c0[c0_ctx as usize];
        self.sm0.update(st0, bit);
        self.c0[c0_ctx as usize] = self.tables.nex[st0 as usize][bit as usize];

        let c1_idx = ((self.b1 as usize) << 8) | (c0_ctx as usize);
        let st1 = self.c1[c1_idx];
        self.sm1.update(st1, bit);
        self.c1[c1_idx] = self.tables.nex[st1 as usize][bit as usize];

        for m in 0..NUM_HASH_MODELS {
            let slot = &mut self.pool.slots[self.active_slots[m]];
            if bpos == 0 {
                let st = slot.states[0];
                self.state_maps[m].update(st, bit);
                slot.states[0] = self.tables.nex[st as usize][bit as usize];
            } else {
                let nibble = if bpos < 4 { c0_ctx & 7 } else { (c0_ctx >> 4) & 7 };
                let idx = ((bpos & 1) * 3 + (nibble as usize % 3) + 1).min(6);
                let st = slot.states[idx];
                self.state_maps[m].update(st, bit);
                slot.states[idx] = self.tables.nex[st as usize][bit as usize];
            }
        }

        let err = ((bit as i32) << 12) - pr_mix;
        let w = &mut self.weights[mix_ctx];
        for k in 0..NUM_MIXER_INPUTS {
            let dw = (err * x[k]) >> 16;
            w[k] = (w[k] + dw).clamp(-4096, 8192);
        }

        self.apm1.update(base1, frac1, bit, 2);
        self.apm2.update(base2, frac2, bit, 3);
    }

    #[inline(always)]
    fn finish_byte(&mut self, byte: u8) {
        for m in 0..NUM_HASH_MODELS {
            let slot = &mut self.pool.slots[self.active_slots[m]];
            if slot.run_len == 0 {
                slot.run_byte = byte;
                slot.run_len = 1;
            } else if slot.run_byte == byte {
                if slot.run_len < 255 {
                    slot.run_len += 1;
                }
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

        self.c4_bytes = (self.c4_bytes << 8) | (byte as u32);
        self.c8_bytes = mix_hash(self.c8_bytes, byte as u32);

        if byte >= 0x80 {
            // In J_base mode, >= 0x80 tokens represent whole semantic roots
            self.wh3 = self.wh2;
            self.wh2 = self.wh1;
            self.wh1 = mix_hash(0xDEAD_BEEF, byte as u32);
        } else if byte.is_ascii_alphanumeric() {
            self.wh1 = self.wh1.wrapping_mul(31).wrapping_add(byte as u32);
        } else if self.wh1 != 0 {
            self.wh3 = self.wh2;
            self.wh2 = self.wh1;
            self.wh1 = 0;
        }

        if byte == b'<' {
            self.in_tag = true;
            self.xml_state = 1;
        } else if byte == b'>' {
            self.in_tag = false;
        } else if self.in_tag {
            self.xml_state = self.xml_state.wrapping_mul(37).wrapping_add(byte as u32);
        }

        let pos = self.history.len();
        self.history.push(byte);

        if self.match_len > 0 && self.match_pos < pos && self.history[self.match_pos] == byte {
            self.match_pos += 1;
            if self.match_len < 255 {
                self.match_len += 1;
            }
        } else {
            self.match_len = 0;
        }

        if pos >= 12 {
            let h12 = hash_u32(
                u32::from_le_bytes([
                    self.history[pos - 3],
                    self.history[pos - 2],
                    self.history[pos - 1],
                    self.history[pos],
                ]) ^ mix_hash(
                    u32::from_le_bytes([
                        self.history[pos - 11],
                        self.history[pos - 10],
                        self.history[pos - 9],
                        self.history[pos - 8],
                    ]),
                    u32::from_le_bytes([
                        self.history[pos - 7],
                        self.history[pos - 6],
                        self.history[pos - 5],
                        self.history[pos - 4],
                    ]),
                ),
            ) as usize
                & 0x003F_FFFF;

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

fn encode_stream(data: &[u8]) -> Vec<u8> {
    let mut pred = Predictor::new(data.len());
    let mut enc = ArithEncoder::new(data.len() / 2 + 256);
    let total_mb = data.len() / 10_000_000;

    for (idx, &byte) in data.iter().enumerate() {
        if idx > 0 && idx % 10_000_000 == 0 {
            eprintln!("[enc] {} / {} MB...", idx / 10_000_000 * 10, total_mb * 10);
        }
        pred.start_byte();
        let mut c0_ctx = 1u8;
        for bpos in 0..8 {
            let bit = (byte >> (7 - bpos)) & 1;
            let (p, x, mix_ctx, pr_mix, b1, f1, b2, f2, _) = pred.predict_bit(bpos, c0_ctx);
            enc.encode_bit(bit, p);
            pred.update_bit(bpos, c0_ctx, bit, &x, mix_ctx, pr_mix, b1, f1, b2, f2);
            c0_ctx = (c0_ctx << 1) | bit;
        }
        pred.finish_byte(byte);
    }
    enc.finish()
}

fn decode_stream(compressed: &[u8], out_len: usize) -> Vec<u8> {
    let mut pred = Predictor::new(out_len);
    let mut dec = ArithDecoder::new(compressed);
    let mut out = Vec::with_capacity(out_len);
    let total_mb = out_len / 10_000_000;

    for idx in 0..out_len {
        if idx > 0 && idx % 10_000_000 == 0 {
            eprintln!("[dec] {} / {} MB...", idx / 10_000_000 * 10, total_mb * 10);
        }
        pred.start_byte();
        let mut c0_ctx = 1u8;
        let mut byte = 0u8;
        for bpos in 0..8 {
            let (p, x, mix_ctx, pr_mix, b1, f1, b2, f2, _) = pred.predict_bit(bpos, c0_ctx);
            let bit = dec.decode_bit(p);
            pred.update_bit(bpos, c0_ctx, bit, &x, mix_ctx, pr_mix, b1, f1, b2, f2);
            c0_ctx = (c0_ctx << 1) | bit;
            byte = (byte << 1) | bit;
        }
        pred.finish_byte(byte);
        out.push(byte);
    }
    out
}

fn compress_tsc_v2(input: &[u8]) -> Vec<u8> {
    let raw_len = input.len() as u64;
    let crc = crc32_ieee(input);

    // Phase 1: S239 J_base crystallization
    let (stream_to_encode, is_jbase) = if let Some((vocab, enc_jbase)) = jbase_crystallize_and_encode(input) {
        let vocab_bytes = serialize_jbase_vocab(&vocab);
        if vocab_bytes.len() + enc_jbase.len() + 64 < input.len() {
            eprintln!(
                "[jbase] Crystallized {} roots ({} B) -> stream {} B ({:.2}x pre-AC)",
                vocab.len(),
                vocab_bytes.len(),
                enc_jbase.len(),
                (input.len() as f64) / ((vocab_bytes.len() + enc_jbase.len()) as f64)
            );
            let mut combined = Vec::with_capacity(vocab_bytes.len() + enc_jbase.len());
            combined.extend_from_slice(&vocab_bytes);
            combined.extend_from_slice(&enc_jbase);
            (combined, true)
        } else {
            (input.to_vec(), false)
        }
    } else {
        (input.to_vec(), false)
    };

    let ac_payload = encode_stream(&stream_to_encode);

    // Wrap with [1-byte jbase_flag][4-byte stream_len] + ac_payload
    let mut full_payload = Vec::with_capacity(5 + ac_payload.len());
    full_payload.push(if is_jbase { 1u8 } else { 0u8 });
    full_payload.extend_from_slice(&(stream_to_encode.len() as u32).to_le_bytes());
    full_payload.extend_from_slice(&ac_payload);

    let (flags, payload): (u8, &[u8]) = if full_payload.len() < input.len() {
        (FLAG_TSC_S239_V5, &full_payload)
    } else {
        (FLAG_STORE, input)
    };

    let mut out = Vec::with_capacity(20 + payload.len() + 8);
    out.extend_from_slice(MAGIC_HEADER);
    out.extend_from_slice(&VERSION_V2.to_le_bytes());
    out.extend_from_slice(&J_SELF_DIM.to_le_bytes());
    out.extend_from_slice(&TOPOLOGY_RAW_AGNOSTIC.to_le_bytes());
    out.push(flags);
    out.extend_from_slice(&raw_len.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(MAGIC_TRAILER);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

fn decompress_tsc_v2(archive: &[u8]) -> Result<Vec<u8>, String> {
    if archive.len() < 28 {
        return Err("Archive too small (< 28 bytes)".to_string());
    }
    if &archive[0..4] != MAGIC_HEADER {
        return Err("Invalid CTSC magic header".to_string());
    }
    let version = u16::from_le_bytes([archive[4], archive[5]]);
    if version != VERSION_V2 {
        return Err(format!("Unsupported TSC version: 0x{:04x}", version));
    }
    let flags = archive[9];
    let raw_len = u64::from_le_bytes(archive[10..18].try_into().unwrap()) as usize;
    let payload_len = u32::from_le_bytes(archive[18..22].try_into().unwrap()) as usize;
    let expected_end = 22 + payload_len + 8;
    if archive.len() != expected_end {
        return Err("Payload length mismatch".to_string());
    }
    let payload = &archive[22..22 + payload_len];
    let trailer = &archive[22 + payload_len..];
    if &trailer[0..4] != MAGIC_TRAILER {
        return Err("Invalid STDC magic trailer".to_string());
    }
    let expected_crc = u32::from_le_bytes(trailer[4..8].try_into().unwrap());

    let raw = match flags {
        FLAG_STORE => payload.to_vec(),
        FLAG_TSC_S239_V5 => {
            if payload.len() < 5 {
                return Err("Truncated S239 v5 header".to_string());
            }
            let is_jbase = payload[0] != 0;
            let stream_len = u32::from_le_bytes(payload[1..5].try_into().unwrap()) as usize;
            let stream = decode_stream(&payload[5..], stream_len);
            if is_jbase {
                let (vocab, vocab_end) = deserialize_jbase_vocab(&stream)?;
                jbase_decode(&vocab, &stream[vocab_end..], raw_len)?
            } else {
                stream
            }
        }
        other => return Err(format!("Unsupported payload flags: 0x{:02x}", other)),
    };

    if raw.len() != raw_len {
        return Err(format!("Decompressed length {} != {}", raw.len(), raw_len));
    }
    let actual_crc = crc32_ieee(&raw);
    if actual_crc != expected_crc {
        return Err(format!(
            "CRC32 mismatch: got 0x{:08x}, expected 0x{:08x}",
            actual_crc, expected_crc
        ));
    }
    Ok(raw)
}

fn print_usage() {
    eprintln!("Noble .tsc Hutter CLI v5.0 (S239 J_base Manifold + Multi-Order Context Mixer + APM)");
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
            let comp = compress_tsc_v2(&raw);
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &comp).unwrap_or_else(|e| {
                eprintln!("Error writing {}: {}", args[3], e);
                process::exit(1);
            });
            let ratio = (raw.len() as f64) / (comp.len() as f64);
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
            let raw = decompress_tsc_v2(&comp).unwrap_or_else(|e| {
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
            let comp = compress_tsc_v2(&raw);
            let enc_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = Instant::now();
            let dec = decompress_tsc_v2(&comp).unwrap_or_else(|e| {
                eprintln!("Verification failed: {}", e);
                process::exit(1);
            });
            let dec_ms = t1.elapsed().as_secs_f64() * 1000.0;

            if dec != raw {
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
