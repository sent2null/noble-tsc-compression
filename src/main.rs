// ============================================================================
// TOPOLOGICAL SALIENCE COMPRESSION (.tsc v2 / 0x0200) — STANDALONE CLI
// Grounded in: The TSC Codec Implementation Guide (Version 2.0)
// Zero external crate dependencies (pure Rust std) for minimal binary size.
// ============================================================================

use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::{Read, Write};
use std::process;
use std::time::Instant;

const TENSOR_DIM: usize = 64;
const TENSOR_SIZE: usize = 4096;
const CHUNK_SIZE: usize = 64;
const MAGIC_HEADER: &[u8; 4] = b"CTSC";
const MAGIC_TRAILER: &[u8; 4] = b"STDC";
const VERSION_V2: u16 = 0x0200;
const TOPOLOGY_MODE_RAW: u8 = 0x04;
const J_SELF_DEFAULT: u16 = 128;
const T_SEED_DEFAULT: u16 = 42;
const OMEGA_MAX_DEFAULT: u32 = 1000;

// ----------------------------------------------------------------------------
// 1. IEEE-802.3 CRC32 INVARIANT CHECKSUM
// ----------------------------------------------------------------------------
fn build_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

fn compute_crc32(bytes: &[u8]) -> u32 {
    let table = build_crc_table();
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        let idx = ((crc ^ (b as u32)) & 0xFF) as usize;
        crc = (crc >> 8) ^ table[idx];
    }
    crc ^ 0xFFFF_FFFF
}

// ----------------------------------------------------------------------------
// 2. SUDP-L 64x64 TRANSDUCER & VORONOI SALIENCE HASH (VSH)
// ----------------------------------------------------------------------------
fn transduce_bytes(bytes: &[u8]) -> [f64; TENSOR_SIZE] {
    let mut tensor = [0.0f64; TENSOR_SIZE];
    let mut bone = [0.0f64; TENSOR_DIM];
    let mut flesh = [0.0f64; TENSOR_DIM];

    for i in 0..TENSOR_DIM {
        let b_val = if i < bytes.len() { bytes[i] as f64 } else { 32.0 };
        bone[i] = b_val / 255.0;
        flesh[i] = ((i + 1) as f64 * 0.1).sin() * (b_val * 0.05).cos();
    }

    for r in 0..TENSOR_DIM {
        let b = bone[r];
        let row_offset = r * TENSOR_DIM;
        for c in 0..TENSOR_DIM {
            tensor[row_offset + c] = b * flesh[c];
        }
    }
    tensor
}

fn summarize_tensor(tensor: &[f64; TENSOR_SIZE]) -> (f32, f32, u64) {
    let mut sum = 0.0f64;
    let mut sq_sum = 0.0f64;
    for &v in tensor.iter() {
        sum += v;
        sq_sum += v * v;
    }
    let m_target = (sq_sum / TENSOR_SIZE as f64).sqrt() as f32;
    let b_target = (sum / TENSOR_SIZE as f64) as f32;

    let mut vsh_key: u64 = 0;
    for b in 0..64usize {
        let sign = if b % 2 == 0 { 1.0 } else { -1.0 };
        let proj = tensor[(b * 65) % TENSOR_SIZE] * sign;
        if proj >= 0.0 {
            vsh_key |= 1u64 << b;
        }
    }
    (m_target, b_target, vsh_key)
}

// ----------------------------------------------------------------------------
// 3. BINARY ENCODING HELPERS (BIG-ENDIAN + VARINT)
// ----------------------------------------------------------------------------
fn write_varint(buf: &mut Vec<u8>, mut val: u32) {
    while val >= 0x80 {
        buf.push(((val & 0x7F) as u8) | 0x80);
        val >>= 7;
    }
    buf.push((val & 0x7F) as u8);
}

fn read_varint(buf: &[u8], offset: &mut usize) -> Result<u32, String> {
    let mut result: u32 = 0;
    let mut shift: u32 = 0;
    loop {
        if *offset >= buf.len() {
            return Err("Unexpected EOF reading varint".to_string());
        }
        let b = buf[*offset];
        *offset += 1;
        result |= ((b & 0x7F) as u32) << shift;
        if (b & 0x80) == 0 {
            break;
        }
        shift += 7;
        if shift >= 35 {
            return Err("Varint overflow".to_string());
        }
    }
    Ok(result)
}

fn write_u16_be(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn write_u32_be(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn write_u64_be(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn write_f32_be(buf: &mut Vec<u8>, v: f32) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn read_u16_be(buf: &[u8], offset: &mut usize) -> Result<u16, String> {
    if *offset + 2 > buf.len() {
        return Err("Unexpected EOF reading u16".to_string());
    }
    let val = u16::from_be_bytes([buf[*offset], buf[*offset + 1]]);
    *offset += 2;
    Ok(val)
}

fn read_u32_be(buf: &[u8], offset: &mut usize) -> Result<u32, String> {
    if *offset + 4 > buf.len() {
        return Err("Unexpected EOF reading u32".to_string());
    }
    let val = u32::from_be_bytes([
        buf[*offset],
        buf[*offset + 1],
        buf[*offset + 2],
        buf[*offset + 3],
    ]);
    *offset += 4;
    Ok(val)
}

fn read_u64_be(buf: &[u8], offset: &mut usize) -> Result<u64, String> {
    if *offset + 8 > buf.len() {
        return Err("Unexpected EOF reading u64".to_string());
    }
    let val = u64::from_be_bytes([
        buf[*offset],
        buf[*offset + 1],
        buf[*offset + 2],
        buf[*offset + 3],
        buf[*offset + 4],
        buf[*offset + 5],
        buf[*offset + 6],
        buf[*offset + 7],
    ]);
    *offset += 8;
    Ok(val)
}

fn read_f32_be(buf: &[u8], offset: &mut usize) -> Result<f32, String> {
    if *offset + 4 > buf.len() {
        return Err("Unexpected EOF reading f32".to_string());
    }
    let val = f32::from_be_bytes([
        buf[*offset],
        buf[*offset + 1],
        buf[*offset + 2],
        buf[*offset + 3],
    ]);
    *offset += 4;
    Ok(val)
}

// ----------------------------------------------------------------------------
// 4. PURE-RUST LOSSLESS LZSS BODY COMPRESSION (ZERO EXTERNAL CRATES)
// ----------------------------------------------------------------------------
fn lz_compress(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut pos = 0usize;
    let mut head: HashMap<u32, usize> = HashMap::new();
    let mut lit_start = 0usize;

    while pos < input.len() {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;

        if pos + 4 <= input.len() {
            let key = u32::from_le_bytes([input[pos], input[pos + 1], input[pos + 2], input[pos + 3]]);
            if let Some(&prev) = head.get(&key) {
                if pos > prev && pos - prev <= 65535 {
                    let dist = pos - prev;
                    let max_m = (input.len() - pos).min(258);
                    let mut mlen = 0usize;
                    while mlen < max_m && input[prev + mlen] == input[pos + mlen] {
                        mlen += 1;
                    }
                    if mlen >= 4 {
                        best_len = mlen;
                        best_dist = dist;
                    }
                }
            }
            head.insert(key, pos);
        }

        if best_len >= 4 {
            while lit_start < pos {
                let run = (pos - lit_start).min(127);
                out.push(run as u8);
                out.extend_from_slice(&input[lit_start..lit_start + run]);
                lit_start += run;
            }
            out.push(0x80 | ((best_len - 4) as u8).min(127));
            let clamped_len = best_len.min(131);
            *out.last_mut().unwrap() = 0x80 | ((clamped_len - 4) as u8);
            out.extend_from_slice(&(best_dist as u16).to_le_bytes());
            pos += clamped_len;
            lit_start = pos;
        } else {
            pos += 1;
        }
    }

    while lit_start < input.len() {
        let run = (input.len() - lit_start).min(127);
        out.push(run as u8);
        out.extend_from_slice(&input[lit_start..lit_start + run]);
        lit_start += run;
    }
    out
}

fn lz_decompress(input: &[u8], expected_len: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(expected_len);
    let mut i = 0usize;
    while i < input.len() {
        let tag = input[i];
        i += 1;
        if (tag & 0x80) == 0 {
            let run = tag as usize;
            if i + run > input.len() {
                return Err("Corrupt LZ literal stream".to_string());
            }
            out.extend_from_slice(&input[i..i + run]);
            i += run;
        } else {
            if i + 2 > input.len() {
                return Err("Corrupt LZ match stream".to_string());
            }
            let mlen = ((tag & 0x7F) as usize) + 4;
            let dist = u16::from_le_bytes([input[i], input[i + 1]]) as usize;
            i += 2;
            if dist == 0 || dist > out.len() {
                return Err("Invalid LZ match distance".to_string());
            }
            for _ in 0..mlen {
                let b = out[out.len() - dist];
                out.push(b);
            }
        }
    }
    Ok(out)
}

// ----------------------------------------------------------------------------
// 5. .TSC V2 (0x0200) ENCODE & DECODE PIPELINE
// ----------------------------------------------------------------------------
fn encode_raw_tsc(bytes: &[u8]) -> Vec<u8> {
    let sample_len = bytes.len().min(64);
    let mut sample = [0u8; 64];
    if !bytes.is_empty() {
        let step = (bytes.len() / sample_len.max(1)).max(1);
        for i in 0..sample_len {
            let idx = (i * step).min(bytes.len() - 1);
            sample[i] = bytes[idx];
        }
    }
    let (m_target, b_target, global_vsh) = summarize_tensor(&transduce_bytes(&sample[..sample_len]));

    let full_chunks = bytes.len() / CHUNK_SIZE;
    let tail_len = bytes.len() - full_chunks * CHUNK_SIZE;

    struct BasinEntry {
        offset: usize,
        count: usize,
        id: i32,
        vsh_key: u64,
    }

    let mut buckets: HashMap<u64, Vec<usize>> = HashMap::new();
    let mut entries: Vec<BasinEntry> = Vec::new();
    let mut chunk_to_entry = vec![0usize; full_chunks];

    for c in 0..full_chunks {
        let off = c * CHUNK_SIZE;
        let (_, _, vsh_key) = summarize_tensor(&transduce_bytes(&bytes[off..off + CHUNK_SIZE]));
        let bucket = buckets.entry(vsh_key).or_default();
        let mut found_idx = None;
        for &e_idx in bucket.iter() {
            let e_off = entries[e_idx].offset;
            if bytes[e_off..e_off + CHUNK_SIZE] == bytes[off..off + CHUNK_SIZE] {
                found_idx = Some(e_idx);
                break;
            }
        }
        if let Some(idx) = found_idx {
            entries[idx].count += 1;
            chunk_to_entry[c] = idx;
        } else {
            let idx = entries.len();
            entries.push(BasinEntry {
                offset: off,
                count: 1,
                id: -1,
                vsh_key,
            });
            bucket.push(idx);
            chunk_to_entry[c] = idx;
        }
    }

    let mut palette: Vec<(u64, usize)> = Vec::new();
    let mut chunk_basin_id = vec![-1i32; full_chunks];
    for c in 0..full_chunks {
        let e_idx = chunk_to_entry[c];
        if entries[e_idx].count >= 2 {
            if entries[e_idx].id == -1 {
                let new_id = palette.len() as i32;
                entries[e_idx].id = new_id;
                palette.push((entries[e_idx].vsh_key, entries[e_idx].offset));
            }
            chunk_basin_id[c] = entries[e_idx].id;
        }
    }

    let mut body = Vec::with_capacity(bytes.len() + 256);
    let mime = b"application/octet-stream";
    write_varint(&mut body, mime.len() as u32);
    body.extend_from_slice(mime);
    write_f32_be(&mut body, m_target);
    write_f32_be(&mut body, b_target);
    write_u64_be(&mut body, global_vsh);
    body.push(CHUNK_SIZE as u8);
    write_u32_be(&mut body, bytes.len() as u32);

    write_varint(&mut body, palette.len() as u32);
    for (vsh_key, off) in palette.iter() {
        write_u64_be(&mut body, *vsh_key);
        body.extend_from_slice(&bytes[*off..*off + CHUNK_SIZE]);
    }

    let mut lit_start: Option<usize> = None;
    let mut lit_len: usize = 0;

    let flush_literals = |b: &mut Vec<u8>, start: &mut Option<usize>, len: &mut usize| {
        if *len > 0 {
            if let Some(s) = *start {
                b.push(0x00);
                write_varint(b, *len as u32);
                b.extend_from_slice(&bytes[s..s + *len]);
            }
            *start = None;
            *len = 0;
        }
    };

    for c in 0..full_chunks {
        let b_id = chunk_basin_id[c];
        if b_id >= 0 {
            flush_literals(&mut body, &mut lit_start, &mut lit_len);
            body.push(0x01);
            write_varint(&mut body, b_id as u32);
        } else {
            if lit_start.is_none() {
                lit_start = Some(c * CHUNK_SIZE);
            }
            lit_len += CHUNK_SIZE;
        }
    }
    if tail_len > 0 {
        if lit_start.is_none() {
            lit_start = Some(full_chunks * CHUNK_SIZE);
        }
        lit_len += tail_len;
    }
    flush_literals(&mut body, &mut lit_start, &mut lit_len);

    let compressed_body = lz_compress(&body);
    let use_comp = compressed_body.len() < body.len();
    let flags: u8 = if use_comp { 0x01 } else { 0x00 };
    let wire_body = if use_comp { &compressed_body } else { &body };

    let mut frame = Vec::with_capacity(26 + wire_body.len() + 8);
    frame.extend_from_slice(MAGIC_HEADER);
    write_u16_be(&mut frame, VERSION_V2);
    write_u16_be(&mut frame, TENSOR_DIM as u16);
    frame.push(TOPOLOGY_MODE_RAW);
    frame.push(flags);
    write_u16_be(&mut frame, J_SELF_DEFAULT);
    write_u16_be(&mut frame, T_SEED_DEFAULT);
    write_u32_be(&mut frame, OMEGA_MAX_DEFAULT);
    write_u32_be(&mut frame, body.len() as u32);
    write_u32_be(&mut frame, wire_body.len() as u32);
    frame.extend_from_slice(wire_body);

    let crc = compute_crc32(&frame);
    write_u32_be(&mut frame, crc);
    frame.extend_from_slice(MAGIC_TRAILER);
    frame
}

fn decode_raw_tsc(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 34 {
        return Err("TSC binary corrupt: smaller than 34-byte frame".to_string());
    }
    if &data[data.len() - 4..] != MAGIC_TRAILER {
        return Err("TSC invariant failed: missing STDC trailer".to_string());
    }
    let payload = &data[..data.len() - 8];
    let expected_crc = u32::from_be_bytes([
        data[data.len() - 8],
        data[data.len() - 7],
        data[data.len() - 6],
        data[data.len() - 5],
    ]);
    if expected_crc != compute_crc32(payload) {
        return Err("TSC CRC32 mismatch: archive corrupted".to_string());
    }

    let mut off = 0usize;
    if &payload[0..4] != MAGIC_HEADER {
        return Err("Invalid TSC header: expected CTSC".to_string());
    }
    off += 4;

    let version = read_u16_be(payload, &mut off)?;
    let _j_self_dim = read_u16_be(payload, &mut off)?;
    let topo_mode = payload[off];
    let flags = payload[off + 1];
    off += 2;
    let _j_self = read_u16_be(payload, &mut off)?;
    let _t_seed = read_u16_be(payload, &mut off)?;
    let _omega_max = read_u32_be(payload, &mut off)?;
    let raw_body_len = read_u32_be(payload, &mut off)? as usize;
    let comp_body_len = read_u32_be(payload, &mut off)? as usize;

    if version != VERSION_V2 || topo_mode != TOPOLOGY_MODE_RAW {
        return Err(format!("Unsupported TSC version/mode: 0x{:04x}/{}", version, topo_mode));
    }
    if off + comp_body_len > payload.len() {
        return Err("Truncated TSC body".to_string());
    }

    let body_slice = &payload[off..off + comp_body_len];
    let body_owned: Vec<u8>;
    let body: &[u8] = if (flags & 0x01) != 0 {
        body_owned = lz_decompress(body_slice, raw_body_len)?;
        &body_owned
    } else {
        body_slice
    };

    let mut b_off = 0usize;
    let mime_len = read_varint(body, &mut b_off)? as usize;
    if b_off + mime_len > body.len() {
        return Err("Truncated MIME tag".to_string());
    }
    b_off += mime_len;
    let _m_target = read_f32_be(body, &mut b_off)?;
    let _b_target = read_f32_be(body, &mut b_off)?;
    let _global_vsh = read_u64_be(body, &mut b_off)?;
    if b_off >= body.len() {
        return Err("Truncated chunk size".to_string());
    }
    let chunk_size = body[b_off] as usize;
    b_off += 1;
    let original_length = read_u32_be(body, &mut b_off)? as usize;

    let basin_count = read_varint(body, &mut b_off)? as usize;
    let mut basins: Vec<&[u8]> = Vec::with_capacity(basin_count);
    for _ in 0..basin_count {
        let _vsh_key = read_u64_be(body, &mut b_off)?;
        if b_off + chunk_size > body.len() {
            return Err("Truncated Voronoi basin".to_string());
        }
        basins.push(&body[b_off..b_off + chunk_size]);
        b_off += chunk_size;
    }

    let mut out = Vec::with_capacity(original_length);
    while out.len() < original_length && b_off < body.len() {
        let op = body[b_off];
        b_off += 1;
        if op == 0x01 {
            let b_idx = read_varint(body, &mut b_off)? as usize;
            if b_idx >= basins.len() {
                return Err("Invalid basin index".to_string());
            }
            out.extend_from_slice(basins[b_idx]);
        } else if op == 0x00 {
            let lit_len = read_varint(body, &mut b_off)? as usize;
            if b_off + lit_len > body.len() {
                return Err("Truncated literal run".to_string());
            }
            out.extend_from_slice(&body[b_off..b_off + lit_len]);
            b_off += lit_len;
        } else {
            return Err(format!("Unknown TSC v2 opcode: 0x{:02x}", op));
        }
    }

    if out.len() != original_length {
        return Err(format!(
            "Length mismatch: expected {}, got {}",
            original_length,
            out.len()
        ));
    }
    Ok(out)
}

// ----------------------------------------------------------------------------
// 6. CLI ENTRYPOINT (c = compress, d = decompress, v = verify round-trip)
// ----------------------------------------------------------------------------
fn read_all(path: &str) -> Result<Vec<u8>, String> {
    let mut f = File::open(path).map_err(|e| format!("Failed to open '{}': {}", path, e))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read '{}': {}", path, e))?;
    Ok(buf)
}

fn write_all(path: &str, data: &[u8]) -> Result<(), String> {
    let mut f = File::create(path).map_err(|e| format!("Failed to create '{}': {}", path, e))?;
    f.write_all(data)
        .map_err(|e| format!("Failed to write '{}': {}", path, e))?;
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Noble TSC Codec v2.0 (CTSC/STDC)");
        eprintln!("Usage:");
        eprintln!("  {} c <input> <output.tsc>   Compress file", args[0]);
        eprintln!("  {} d <input.tsc> <output>   Decompress file", args[0]);
        eprintln!("  {} v <input>                Verify lossless round-trip", args[0]);
        process::exit(1);
    }

    let cmd = args[1].as_str();
    match cmd {
        "c" => {
            if args.len() < 4 {
                eprintln!("Usage: {} c <input> <output.tsc>", args[0]);
                process::exit(1);
            }
            let t0 = Instant::now();
            let raw = read_all(&args[2]).unwrap_or_else(|e| {
                eprintln!("{}", e);
                process::exit(1);
            });
            let enc = encode_raw_tsc(&raw);
            write_all(&args[3], &enc).unwrap_or_else(|e| {
                eprintln!("{}", e);
                process::exit(1);
            });
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "Compressed {} -> {} ({} B -> {} B, {:.2}x) in {:.2} ms",
                args[2],
                args[3],
                raw.len(),
                enc.len(),
                raw.len() as f64 / enc.len().max(1) as f64,
                elapsed
            );
        }
        "d" => {
            if args.len() < 4 {
                eprintln!("Usage: {} d <input.tsc> <output>", args[0]);
                process::exit(1);
            }
            let t0 = Instant::now();
            let enc = read_all(&args[2]).unwrap_or_else(|e| {
                eprintln!("{}", e);
                process::exit(1);
            });
            let dec = decode_raw_tsc(&enc).unwrap_or_else(|e| {
                eprintln!("Decode error: {}", e);
                process::exit(1);
            });
            write_all(&args[3], &dec).unwrap_or_else(|e| {
                eprintln!("{}", e);
                process::exit(1);
            });
            let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "Decompressed {} -> {} ({} B) in {:.2} ms [CRC32 OK]",
                args[2],
                args[3],
                dec.len(),
                elapsed
            );
        }
        "v" => {
            let raw = read_all(&args[2]).unwrap_or_else(|e| {
                eprintln!("{}", e);
                process::exit(1);
            });
            let t0 = Instant::now();
            let enc = encode_raw_tsc(&raw);
            let t_enc = t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = Instant::now();
            let dec = decode_raw_tsc(&enc).unwrap_or_else(|e| {
                eprintln!("Verify error: {}", e);
                process::exit(1);
            });
            let t_dec = t1.elapsed().as_secs_f64() * 1000.0;
            if dec == raw {
                println!(
                    "VERIFIED BIT-EXACT: {} B -> {} B ({:.2}x) | enc {:.2} ms, dec {:.2} ms",
                    raw.len(),
                    enc.len(),
                    raw.len() as f64 / enc.len().max(1) as f64,
                    t_enc,
                    t_dec
                );
            } else {
                eprintln!("PARITY FAILURE!");
                process::exit(1);
            }
        }
        _ => {
            eprintln!("Unknown command '{}'. Use 'c', 'd', or 'v'.", cmd);
            process::exit(1);
        }
    }
}
