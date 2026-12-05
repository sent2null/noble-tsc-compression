TSC Hutter Prize CLI (v16.0.0 — Pure-DCC Rev v12.0)
=====================================================
Implements Rev v12.0 (Q1-Q5):
- Q1: Pure Raw UTF-8 (100 MB, zero WRT tokenization bleed)
- Q2: Dynamic PPM-D / CTW Trie (32 MiB DVE nodes) + 8-Stage/16-Ctx SSE + Skip-Grams
- Q3: 1 GiB Prose Pool (2^23 buckets) + 128 MiB Struct Pool + m>=6 3-hit admission
- Q4: 10 strictly orthogonal hash models + causal bit-update skipping
- Q5: Causal H_para page-centroid conditioning

Build & verify:
  cargo build --release
  tsc_hutter.exe v enwik8
