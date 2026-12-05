TSC Hutter Prize CLI (v12 - Rev v8.0 Gate 2B: <20.00 MB & <300 s)
======================================================================
Implements all four mandatory Rev v8.0 Pure-DCC directives (Q1-Q4):
  Q1: Atomic SUDP-L Pool (32B 24-state Byte-Tree Slots, 1-Slot-Per-Byte)
  Q2: Rolling 16M-State DMC w/ Stage 10 Cognopoptosis + 3-Stage Cascaded SSE
  Q3: 4-Cursor MatchModel (Long, Short, Case-Fold, Word) + Variable-Order PPM
  Q4: Reversible Causal Q[x] Pre-Normalization + Prefix-Only H_para Predictor

Build & Verify:
  cargo build --release
  tsc_hutter.exe v enwik8
