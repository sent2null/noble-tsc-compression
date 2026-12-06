TSC Hutter CLI (v19-fix) - Immediate Fix Package
===================================================
Anchors on v18's 4.68x (21,346,640 B) core while keeping v19's non-regressing improvements:
1. Reverts q_pre_norm to v18's exact 24-macro XML table (94,856,932 B pre-norm stream).
2. Restores v18's full 20-model 1-hit ContextPool core (zero l2_seen filter) and L2_INPUTS=14 (removes sign-flipping bilinear cross-products).
3. Retains v19's StateMap/ContextPool unchecked fast-paths and H_para dual-worker wiring (Worker 1B + Worker 1C + Layer 2).

Build:
  cargo build --release
  ./target/release/tsc_hutter v enwik8
