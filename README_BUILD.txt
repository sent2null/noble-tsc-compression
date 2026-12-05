TSC Hutter Prize CLI (v9.0.0 - Gate 2B Pure-DCC Fractal Cascade + Causal L2 E-RAM)

Implements tsc_hutter_theory_core_handoff_spec_v5.pdf (Rev v5.0):
- Decision 1: Causal prefix-only L2 E-RAM Shards (Prose, Structural, Meta/Numeric)
- Decision 2: 2M-state DmcModel, 5 Indirect Context Models (icm1, icm2, icm_o4, icm_o6, icm_wbi),
              Order-10/14 sparse contexts, Partitioned Prose/Structural ContextPools, Post-APM2 SSE
- Decision 3: 5-mode Q[x] Stage 7 SAC, SMGD shifts, and Q_res dynamic weighting
- Decision 4: Gate 3 (N-1 / H_para) deferred until Gate 2B (< 20.00 MB) is cleared

Build:
  cargo build --release

Verify on enwik8:
  tsc_hutter.exe v enwik8
