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
const FLAG_SAC_CM: u8 = 0x02;

// 128-entry J_base English + Wikipedia XML Homunculus Centroids (sorted longest-first per bucket)
const J_BASE: &[&[u8]] = &[
    b"<text xml:space=\"preserve\">",
    b"</contributor>",
    b"<contributor>",
    b"</timestamp>",
    b"<timestamp>",
    b"</revision>",
    b"<revision>",
    b"</username>",
    b"<username>",
    b"</comment>",
    b"<comment>",
    b"university ",
    b"government ",
    b"population ",
    b"including ",
    b"</title>",
    b"<title>",
    b"</page>",
    b"<page>",
    b"</text>",
    b"<minor />",
    b"<redirect",
    b"Wikipedia",
    b"Category:",
    b"american ",
    b"national ",
    b"between ",
    b"because ",
    b"through ",
    b"however ",
    b"century ",
    b"history ",
    b"english ",
    b"british ",
    b"http://",
    b"Image:",
    b"during ",
    b"before ",
    b"called ",
    b"states ",
    b"united ",
    b"number ",
    b"people ",
    b"system ",
    b"series ",
    b"season ",
    b"french ",
    b"german ",
    b"which ",
    b"their ",
    b"other ",
    b"after ",
    b"first ",
    b"would ",
    b"these ",
    b"where ",
    b"about ",
    b"under ",
    b"being ",
    b"while ",
    b"since ",
    b"known ",
    b"world ",
    b"years ",
    b"music ",
    b"album ",
    b"could ",
    b"there ",
    b"those ",
    b"never ",
    b"still ",
    b"that ",
    b"with ",
    b"from ",
    b"this ",
    b"were ",
    b"have ",
    b"they ",
    b"also ",
    b"more ",
    b"been ",
    b"into ",
    b"than ",
    b"most ",
    b"only ",
    b"such ",
    b"some ",
    b"time ",
    b"many ",
    b"when ",
    b"used ",
    b"over ",
    b"both ",
    b"then ",
    b"made ",
    b"city ",
    b"part ",
    b"born ",
    b"died ",
    b"film ",
    b"the ",
    b"and ",
    b"for ",
    b"are ",
    b"was ",
    b"not ",
    b"but ",
    b"his ",
    b"has ",
    b"two ",
    b"its ",
    b"who ",
    b"can ",
    b"may ",
    b"all ",
    b"new ",
    b"one ",
    b"had ",
    b"war ",
    b"&quot;",
    b"&amp;",
    b"&lt;",
    b"&gt;",
    b"www.",
    b".com",
    b".org",
    b"[[",
    b"]]",
];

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

fn jbase_encode(input: &[u8]) -> Vec<u8> {
    let mut first_lut = [false; 256];
    let mut min_len = usize::MAX;
    for pat in J_BASE.iter() {
        first_lut[pat[0] as usize] = true;
        if pat.len() < min_len {
            min_len = pat.len();
        }
    }

    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    let n = input.len();
    while i < n {
        let b = input[i];
        let mut matched = false;
        if first_lut[b as usize] && i + min_len <= n {
            for (idx, pat) in J_BASE.iter().enumerate() {
                let plen = pat.len();
                if i + plen <= n && &input[i..i + plen] == *pat {
                    out.push(0x02);
                    out.push(idx as u8);
                    i += plen;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            if b == 0x01 || b == 0x02 {
                out.push(0x01);
            }
            out.push(b);
            i += 1;
        }
    }
    out
}

fn jbase_decode(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 2);
    let mut i = 0;
    let n = input.len();
    while i < n {
        let b = input[i];
        if b == 0x01 {
            i += 1;
            if i >= n {
                return Err("Truncated J_base escape".to_string());
            }
            out.push(input[i]);
            i += 1;
        } else if b == 0x02 {
            i += 1;
            if i >= n {
                return Err("Truncated J_base centroid".to_string());
            }
            let idx = input[i] as usize;
            if idx >= J_BASE.len() {
                return Err("Invalid J_base centroid index".to_string());
            }
            out.extend_from_slice(J_BASE[idx]);
            i += 1;
        } else {
            out.push(b);
            i += 1;
        }
    }
    Ok(out)
}

struct Tables {
    stretch: [i32; 4096],
    squash: [i32; 4096],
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
        Self { stretch, squash }
    }

    #[inline(always)]
    fn squash_val(&self, x: i32) -> i32 {
        let idx = (x + 2048).clamp(0, 4095) as usize;
        self.squash[idx]
    }
}

#[inline(always)]
fn hash_u32(mut x: u32) -> usize {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x as usize
}

#[inline(always)]
fn prob_from_packed(packed: u16) -> i32 {
    let c0 = (packed & 0xFF) as i32;
    let c1 = (packed >> 8) as i32;
    ((c1 + 1) << 12) / (c0 + c1 + 2)
}

#[inline(always)]
fn update_packed(cell: &mut u16, bit: u8) {
    let mut c0 = (*cell & 0xFF) as u16;
    let mut c1 = (*cell >> 8) as u16;
    if bit != 0 {
        c1 += 1;
    } else {
        c0 += 1;
    }
    if c0 + c1 > 120 {
        c0 >>= 1;
        c1 >>= 1;
    }
    *cell = (c1 << 8) | c0;
}

const MASK_1M: usize = (1 << 20) - 1;
const MASK_4M: usize = (1 << 22) - 1;
const MASK_2M: usize = (1 << 21) - 1;

struct ContextMixer {
    tables: Tables,
    c0: Vec<u16>,
    c1: Vec<u16>,
    c2: Vec<u16>,
    c3: Vec<u16>,
    c4: Vec<u16>,
    c6: Vec<u16>,
    cw: Vec<u16>,
    match_tab: Vec<u32>,
    history: Vec<u8>,
    b1: u8,
    b2: u8,
    b3: u8,
    b4: u8,
    b5: u8,
    b6: u8,
    word_hash: u32,
    prev_word_hash: u32,
    match_pos: usize,
    match_len: usize,
    weights: [i32; 8],
}

impl ContextMixer {
    fn new(expected_len: usize) -> Self {
        Self {
            tables: Tables::new(),
            c0: vec![0u16; 256],
            c1: vec![0u16; 65_536],
            c2: vec![0u16; MASK_1M + 1],
            c3: vec![0u16; MASK_4M + 1],
            c4: vec![0u16; MASK_4M + 1],
            c6: vec![0u16; MASK_4M + 1],
            cw: vec![0u16; MASK_2M + 1],
            match_tab: vec![0u32; MASK_2M + 1],
            history: Vec::with_capacity(expected_len.min(16 * 1024 * 1024)),
            b1: 0,
            b2: 0,
            b3: 0,
            b4: 0,
            b5: 0,
            b6: 0,
            word_hash: 0,
            prev_word_hash: 0,
            match_pos: 0,
            match_len: 0,
            weights: [256, 384, 512, 640, 768, 768, 512, 640],
        }
    }

    #[inline(always)]
    fn indices(&self, ctx_byte: u8) -> (usize, usize, usize, usize, usize, usize, usize) {
        let i0 = ctx_byte as usize;
        let i1 = ((self.b1 as usize) << 8) | i0;
        let h2 = ((self.b2 as u32) << 16) | ((self.b1 as u32) << 8) | (ctx_byte as u32);
        let i2 = hash_u32(h2) & MASK_1M;
        let h3 = ((self.b3 as u32) << 24) ^ h2;
        let i3 = hash_u32(h3.wrapping_mul(0x9E37_79B1)) & MASK_4M;
        let h4 = ((self.b4 as u32) << 16) ^ h3.rotate_left(7);
        let i4 = hash_u32(h4.wrapping_mul(0x85EB_CA77)) & MASK_4M;
        let h6 = (((self.b6 as u32) << 8) | (self.b5 as u32)) ^ h4.rotate_left(11);
        let i6 = hash_u32(h6.wrapping_mul(0xC2B2_AE3D)) & MASK_4M;
        let hw = self.word_hash ^ self.prev_word_hash.rotate_left(13) ^ (ctx_byte as u32);
        let iw = hash_u32(hw) & MASK_2M;
        (i0, i1, i2, i3, i4, i6, iw)
    }

    #[inline(always)]
    fn predict(&self, ctx_byte: u8, bit_idx: usize) -> (i32, [i32; 8]) {
        let (i0, i1, i2, i3, i4, i6, iw) = self.indices(ctx_byte);
        let p0 = prob_from_packed(self.c0[i0]);
        let p1 = prob_from_packed(self.c1[i1]);
        let p2 = prob_from_packed(self.c2[i2]);
        let p3 = prob_from_packed(self.c3[i3]);
        let p4 = prob_from_packed(self.c4[i4]);
        let p6 = prob_from_packed(self.c6[i6]);
        let pw = prob_from_packed(self.cw[iw]);

        let pm = if self.match_len > 0 && self.match_pos < self.history.len() {
            let mbit = (self.history[self.match_pos] >> bit_idx) & 1;
            let conf = (self.match_len.min(16) as i32) * 120;
            let base = if mbit != 0 { 2048 + conf } else { 2048 - conf };
            base.clamp(64, 4032)
        } else {
            2048
        };

        let x = [
            self.tables.stretch[p0 as usize],
            self.tables.stretch[p1 as usize],
            self.tables.stretch[p2 as usize],
            self.tables.stretch[p3 as usize],
            self.tables.stretch[p4 as usize],
            self.tables.stretch[p6 as usize],
            self.tables.stretch[pw as usize],
            self.tables.stretch[pm as usize],
        ];

        let mut sum: i64 = 0;
        for k in 0..8 {
            sum += (x[k] as i64) * (self.weights[k] as i64);
        }
        let p_mix = self.tables.squash_val((sum >> 11) as i32);
        (p_mix, x)
    }

    #[inline(always)]
    fn update_bit(&mut self, ctx_byte: u8, bit: u8, p_mix: i32, x: &[i32; 8]) {
        let (i0, i1, i2, i3, i4, i6, iw) = self.indices(ctx_byte);
        update_packed(&mut self.c0[i0], bit);
        update_packed(&mut self.c1[i1], bit);
        update_packed(&mut self.c2[i2], bit);
        update_packed(&mut self.c3[i3], bit);
        update_packed(&mut self.c4[i4], bit);
        update_packed(&mut self.c6[i6], bit);
        update_packed(&mut self.cw[iw], bit);

        let err = ((bit as i32) << 12) - p_mix;
        for k in 0..8 {
            let dw = (err * x[k]) >> 16;
            self.weights[k] = (self.weights[k] + dw).clamp(0, 4096);
        }
    }

    #[inline(always)]
    fn finish_byte(&mut self, byte: u8) {
        self.b6 = self.b5;
        self.b5 = self.b4;
        self.b4 = self.b3;
        self.b3 = self.b2;
        self.b2 = self.b1;
        self.b1 = byte;

        if byte.is_ascii_alphanumeric() {
            self.word_hash = self.word_hash.wrapping_mul(31).wrapping_add(byte as u32);
        } else if self.word_hash != 0 {
            self.prev_word_hash = self.word_hash;
            self.word_hash = 0;
        }

        let pos = self.history.len();
        self.history.push(byte);

        if self.match_len > 0 && self.match_pos < pos {
            if self.history[self.match_pos] == byte {
                self.match_pos += 1;
                self.match_len += 1;
            } else {
                self.match_len = 0;
            }
        } else {
            self.match_len = 0;
        }

        if pos >= 4 {
            let h4 = ((self.b4 as u32) << 24)
                | ((self.b3 as u32) << 16)
                | ((self.b2 as u32) << 8)
                | (self.b1 as u32);
            let slot = hash_u32(h4) & MASK_2M;
            let prev = self.match_tab[slot] as usize;
            self.match_tab[slot] = (pos + 1) as u32;
            if self.match_len == 0 && prev >= 4 && prev <= pos {
                if self.history[prev - 4..prev] == self.history[pos - 3..pos + 1] {
                    self.match_pos = prev;
                    self.match_len = 4;
                }
            }
        }
    }
}

struct AriEncoder {
    low: u32,
    high: u32,
    out: Vec<u8>,
}

impl AriEncoder {
    fn new(cap: usize) -> Self {
        Self {
            low: 0,
            high: 0xFFFF_FFFF,
            out: Vec::with_capacity(cap),
        }
    }

    #[inline(always)]
    fn encode_bit(&mut self, bit: u8, p: i32) {
        let p = p.clamp(1, 4095) as u64;
        let rng = (self.high - self.low) as u64;
        let mid = self.low + ((rng * p) >> 12) as u32;
        if bit != 0 {
            self.high = mid;
        } else {
            self.low = mid + 1;
        }
        while (self.low ^ self.high) < 0x0100_0000 {
            self.out.push((self.low >> 24) as u8);
            self.low <<= 8;
            self.high = (self.high << 8) | 0xFF;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        for _ in 0..4 {
            self.out.push((self.low >> 24) as u8);
            self.low <<= 8;
        }
        self.out
    }
}

struct AriDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    low: u32,
    high: u32,
    code: u32,
}

impl<'a> AriDecoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut dec = Self {
            data,
            pos: 0,
            low: 0,
            high: 0xFFFF_FFFF,
            code: 0,
        };
        for _ in 0..4 {
            let b = dec.next_byte();
            dec.code = (dec.code << 8) | (b as u32);
        }
        dec
    }

    #[inline(always)]
    fn next_byte(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    #[inline(always)]
    fn decode_bit(&mut self, p: i32) -> u8 {
        let p = p.clamp(1, 4095) as u64;
        let rng = (self.high - self.low) as u64;
        let mid = self.low + ((rng * p) >> 12) as u32;
        let bit = if self.code <= mid {
            self.high = mid;
            1
        } else {
            self.low = mid + 1;
            0
        };
        while (self.low ^ self.high) < 0x0100_0000 {
            self.low <<= 8;
            self.high = (self.high << 8) | 0xFF;
            let b = self.next_byte();
            self.code = (self.code << 8) | (b as u32);
        }
        bit
    }
}

fn cm_compress(data: &[u8]) -> Vec<u8> {
    let mut cm = ContextMixer::new(data.len());
    let mut enc = AriEncoder::new(data.len() / 2);
    for &byte in data {
        let mut ctx: u8 = 1;
        for bit_idx in (0..8).rev() {
            let bit = (byte >> bit_idx) & 1;
            let (p_mix, x) = cm.predict(ctx, bit_idx);
            enc.encode_bit(bit, p_mix);
            cm.update_bit(ctx, bit, p_mix, &x);
            ctx = (ctx << 1) | bit;
        }
        cm.finish_byte(byte);
    }
    enc.finish()
}

fn cm_decompress(comp: &[u8], raw_len: usize) -> Vec<u8> {
    let mut cm = ContextMixer::new(raw_len);
    let mut dec = AriDecoder::new(comp);
    let mut out = Vec::with_capacity(raw_len);
    for _ in 0..raw_len {
        let mut ctx: u8 = 1;
        for bit_idx in (0..8).rev() {
            let (p_mix, x) = cm.predict(ctx, bit_idx);
            let bit = dec.decode_bit(p_mix);
            cm.update_bit(ctx, bit, p_mix, &x);
            ctx = (ctx << 1) | bit;
        }
        let byte = ctx;
        cm.finish_byte(byte);
        out.push(byte);
    }
    out
}

fn encode_tsc_v2(raw: &[u8]) -> Vec<u8> {
    let jb = jbase_encode(raw);
    let (jb_flag, stage1_slice): (u8, &[u8]) = if jb.len() < raw.len() {
        (1, &jb)
    } else {
        (0, raw)
    };

    let cm_bytes = cm_compress(stage1_slice);
    let mut payload = Vec::with_capacity(5 + cm_bytes.len());
    payload.push(jb_flag);
    payload.extend_from_slice(&(stage1_slice.len() as u32).to_be_bytes());
    payload.extend_from_slice(&cm_bytes);

    let (flags, wire_body) = if payload.len() < raw.len() {
        (FLAG_SAC_CM, payload)
    } else {
        (FLAG_STORE, raw.to_vec())
    };

    let mut out = Vec::with_capacity(26 + wire_body.len() + 8);
    out.extend_from_slice(MAGIC_HEADER);
    out.extend_from_slice(&VERSION_V2.to_be_bytes());
    out.extend_from_slice(&J_SELF_DIM.to_be_bytes());
    out.push(TOPOLOGY_RAW_AGNOSTIC);
    out.push(flags);
    out.extend_from_slice(&128u16.to_be_bytes());
    out.extend_from_slice(&42u16.to_be_bytes());
    out.extend_from_slice(&1000u32.to_be_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_be_bytes());
    out.extend_from_slice(&(wire_body.len() as u32).to_be_bytes());
    out.extend_from_slice(&wire_body);

    let crc = crc32_ieee(&out);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(MAGIC_TRAILER);
    out
}

fn decode_tsc_v2(blob: &[u8]) -> Result<Vec<u8>, String> {
    if blob.len() < 34 {
        return Err("Archive too short".to_string());
    }
    if &blob[0..4] != MAGIC_HEADER || &blob[blob.len() - 4..] != MAGIC_TRAILER {
        return Err("Invalid CTSC/STDC framing".to_string());
    }
    let crc_offset = blob.len() - 8;
    let stored_crc = u32::from_be_bytes(blob[crc_offset..crc_offset + 4].try_into().unwrap());
    let calc_crc = crc32_ieee(&blob[..crc_offset]);
    if stored_crc != calc_crc {
        return Err("CRC32 checksum mismatch".to_string());
    }

    let version = u16::from_be_bytes([blob[4], blob[5]]);
    if version != VERSION_V2 {
        return Err(format!("Unsupported version: 0x{:04X}", version));
    }
    let flags = blob[9];
    let raw_len = u32::from_be_bytes(blob[18..22].try_into().unwrap()) as usize;
    let comp_len = u32::from_be_bytes(blob[22..26].try_into().unwrap()) as usize;
    if 26 + comp_len != crc_offset {
        return Err("Payload length mismatch".to_string());
    }
    let body = &blob[26..26 + comp_len];

    if flags == FLAG_STORE {
        if body.len() != raw_len {
            return Err("Raw store length mismatch".to_string());
        }
        return Ok(body.to_vec());
    }
    if flags != FLAG_SAC_CM {
        return Err(format!("Unsupported flags: 0x{:02X}", flags));
    }
    if body.len() < 5 {
        return Err("Corrupt SAC_CM body".to_string());
    }
    let jb_flag = body[0];
    let stage1_len = u32::from_be_bytes(body[1..5].try_into().unwrap()) as usize;
    let stage1_out = cm_decompress(&body[5..], stage1_len);
    let raw_out = if jb_flag == 1 {
        jbase_decode(&stage1_out)?
    } else {
        stage1_out
    };
    if raw_out.len() != raw_len {
        return Err("Decoded length mismatch".to_string());
    }
    Ok(raw_out)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage:\n  {} c <in> <out.tsc>\n  {} d <in.tsc> <out>\n  {} v <in>", args[0], args[0], args[0]);
        process::exit(1);
    }
    match args[1].as_str() {
        "c" if args.len() == 4 => {
            let raw = fs::read(&args[2]).unwrap_or_else(|e| { eprintln!("Read error: {}", e); process::exit(1); });
            let t0 = Instant::now();
            let comp = encode_tsc_v2(&raw);
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &comp).unwrap_or_else(|e| { eprintln!("Write error: {}", e); process::exit(1); });
            println!("Compressed {} B -> {} B ({:.2}x) in {:.2} ms", raw.len(), comp.len(), raw.len() as f64 / comp.len().max(1) as f64, dt);
        }
        "d" if args.len() == 4 => {
            let blob = fs::read(&args[2]).unwrap_or_else(|e| { eprintln!("Read error: {}", e); process::exit(1); });
            let t0 = Instant::now();
            let out = decode_tsc_v2(&blob).unwrap_or_else(|e| { eprintln!("Decode error: {}", e); process::exit(1); });
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            fs::write(&args[3], &out).unwrap_or_else(|e| { eprintln!("Write error: {}", e); process::exit(1); });
            println!("Decompressed {} B -> {} B in {:.2} ms", blob.len(), out.len(), dt);
        }
        "v" if args.len() == 3 => {
            let raw = fs::read(&args[2]).unwrap_or_else(|e| { eprintln!("Read error: {}", e); process::exit(1); });
            let t0 = Instant::now();
            let comp = encode_tsc_v2(&raw);
            let t_enc = t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = Instant::now();
            let dec = decode_tsc_v2(&comp).unwrap_or_else(|e| { eprintln!("Decode error: {}", e); process::exit(1); });
            let t_dec = t1.elapsed().as_secs_f64() * 1000.0;
            if raw != dec {
                eprintln!("VERIFICATION FAILED: byte mismatch");
                process::exit(2);
            }
            println!(
                "VERIFIED BIT-EXACT: {} B -> {} B ({:.2}x, {:.3} bpc) | enc {:.2} ms, dec {:.2} ms",
                raw.len(),
                comp.len(),
                raw.len() as f64 / comp.len().max(1) as f64,
                (comp.len() as f64 * 8.0) / raw.len().max(1) as f64,
                t_enc,
                t_dec
            );
        }
        _ => {
            eprintln!("Invalid arguments.");
            process::exit(1);
        }
    }
}
