NOBLE TSC HUTTER PRIZE CLI — v18 (Revision v14.0)
==================================================
Architecture:
- Q1: Clean v12 Anchor (20-model 1-hit ContextPool, 3-stage SSE, 24-string XML pre-norm)
- Q2: Dynamic-Order Byte PPM-D (O8/6/5/4/3/2/1 w/ exclusion) + Order-16/24 MatchModel
- Q3: 1 GiB Prose Pool (2^23) + 256 MiB Struct Pool (2^21), zero l2_filter / decay
- Q4: Hardware L1/L2 prefetching + 4-way unrolled SIMD mixer/update loops (zero skipping)
- Q5: Gate 2B (<21.28 MB / >4.70x floor -> <20.00 MB, <300s, <95 KB, <85% pools)

Build & Run (Windows x64):
  cargo build --release
  target\release\tsc_hutter.exe v enwik8
