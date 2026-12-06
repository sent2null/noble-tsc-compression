TSC Hutter CLI v23 (Revision v19.0 — Locked v22-mt Base + 128K Post-Arbiter sse5)
====================================================================================
Implements Revision v19.0 strictly as a single-point change on top of v22-mt
(21,281,064 B / 4.70x / 609.8 s enc / 538.0 s dec):
- Q1: Adds 128K-context post-arbiter APM/SSE stage (sse5) strictly after sse4,
  keyed on (b1 >> 2, word_len, dipole_type, prev_punct, bpos).
- Q2-Q5: Keeps v22-mt parallel Workers 1A-1D, 24-macro Q_MACROS (94.86 MB),
  1 GiB Prose / 256 MiB Struct pools, and Gate 3 (N-1) lock untouched.

Build & Verify (Windows x64 / Linux x64):
  cargo build --release
  tsc_hutter.exe v enwik8
