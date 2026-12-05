TSC Hutter Prize CLI (v10.0 - Gate 2B: Multi-Perspective DCC + 256M/64M Coalesced Pools + Trie + 16K SSE)
=============================================================================================================

Architecture (per tsc_hutter_theory_core_handoff_spec_v6.pdf):
- Q1: 6-Perspective Parallel Layer-2 DCC Arbiter (b1, q_mode+bpos, match_tier+bpos, word_len+dipole, prev_punct+bpos, line_col)
- Q2: Causal Multi-Byte Word/Tag Prefix Continuation Trie (Prose/Struct/Meta) + Order-3/4/5 Word Chains + Casefold
- Q3: Restored 256 MiB Prose Pool + Isolated 64 MiB Structural Pool (64-byte cache-line coalesced Buckets)
- Q4: Deep Post-APM2 SSE (16,384 contexts) + Order-6/3 MatchModel fallback + distance decay
- Q5: Gate 3 (N-1 / H_para) strictly deferred until Gate 2B (<20.00 MB) is cleared.

Build:
  cargo build --release

Run (Verify bit-exact round-trip on enwik8):
  tsc_hutter.exe v enwik8
