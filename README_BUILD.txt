TSC Hutter CLI v21 (Rev v17.0 — Locked v18 Anchor + Orthogonal Word-Level PPM-D)
================================================================================
- Base: Locked v18 clean anchor (21,346,640 B / 4.68x / 1.708 bpc)
- Retired: Order-10/12 byte PPM-D (reverted to 48 MiB Order-8..O1 PPM-D)
- Single Isolated Upgrade: Orthogonal Word-Level PPM-D (Order-3/2/1 + cap_word1)
  with explicit exclusion, feeding Worker 1B (24 inputs) and Layer 2 (15 inputs)
- Guardrails: Exact 24-macro Q_MACROS (94.86 MB), 20-model 1-hit ContextPool
  (1 GiB Prose / 256 MiB Struct), Order-16/24 MatchModel, 3-stage SSE, zero WRT.

Build & Verify:
  cargo build --release
  tsc_hutter.exe v enwik8
