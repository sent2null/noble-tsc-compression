TSC Hutter Prize CLI — v11 (Gate 2B: Bounded Q[x] + 512M/128M Pools + D3/D4/D5)
================================================================================

Implements all five mandatory directives from tsc_hutter_theory_core_handoff_spec_v7.pdf:
- D1: Bounded Q[x] (depth cap 4, \n\n auto-reset, [[...|display text]] pipe-split to PROSE_BASE)
- D2: Dual Pool Scaling (512 MiB Prose + 128 MiB Struct) AND 4-model pruning (24 -> 20 models)
- D3: Sparse capitalized-word, case-sensitive, and sentence-start DCCs in Layer 1B
- D4: 8-Perspective Layer-2 Arbiter (+word-gap, +trie-state) + stretched logit-domain blending
- D5: 4-way SIMD-unrolled dot_mix + top-10 fast bit-level re-probe for <300s throughput

Build via GitHub Actions (.github/workflows/build-exe.yml) or locally:
  cargo build --release

Benchmark on enwik8:
  tsc_hutter.exe v enwik8
