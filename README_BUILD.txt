TSC Hutter CLI v22-mt (Rev v18.0 Step 2: Thread-Parallel Layer-1 Workers 1A-1D)
==============================================================================
Base: Exact v22 Pure-DCC predictor (21,281,064 B / 4.70x / 1.702 bpc).
Single Change: Deterministic thread-parallel Layer-1 Workers (1A-1D) with
cache-line-padded Release/Acquire barrier before Layer 2 (zero entropy change).
Build: GitHub Actions (.github/workflows/build-exe.yml) or `cargo build --release`
Run:   tsc_hutter.exe v enwik8
