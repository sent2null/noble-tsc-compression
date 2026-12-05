TSC Hutter Prize CLI (v15.0.0 - Gate 2B Rev v11.0)
==================================================
Build & Verify:
  cargo build --release
  tsc_hutter.exe v enwik8

Implements Rev v11.0 Mandatory Directives (Q1-Q5):
- Q1: 1-Byte-Only SAC WRT (top 80 glue words 0x80..0xCF; zero 2-byte tokens; native UTF-8 stems/suffixes)
- Q2: Order-8/6/5/4/3/2/1 exclusion/escape PPM + 4-stage context-rich SSE + stem/suffix MatchModel + 32M DMC
- Q3: 12-model Cognopoptosis pruning + 3-hit L2 admission extended to m >= 2 (<85% pools & <300s)
- Q4: Causal page-centroid H_para (N-1) lexical conditioning in Layer 1B
