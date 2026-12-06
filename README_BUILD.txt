TSC Hutter CLI (v22 - Rev v18.0 Single-Point 64K Post-Arbiter APM/SSE)
=========================================================================
Anchored strictly on the frozen v21-fix Pure-DCC base (21,346,640 B / 4.68x)
with exactly one change: a 64K-context post-arbiter APM/SSE stage (sse4)
conditioned on (b1 >> 4, q_mode, match_len_tier, ppm_conf_tier, bpos) to clear
> 4.70x (< 21,276,595 B) bit-exact on enwik8.

Build via GitHub Actions:
  Replace Cargo.toml, README_BUILD.txt, and src/main.rs in your repo, push,
  download tsc_hutter-windows-x64, and run:
    tsc_hutter.exe v enwik8
