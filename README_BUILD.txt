TSC Hutter CLI — v21-fix (Clean v18 4.68x / 21,346,640 B Restore)
====================================================================

This package restores the exact v18 Pure-DCC anchor (21,346,640 B / 4.68x /
1.708 bpc) by retiring WordPpmModel (which injected +2,120 +256-initialized
Stage 8 SMGD weights across Layer-1B and Layer-2 DCC arbiters in v21) while
retaining the bit-identical unchecked StateMap fast-paths.

Build & Verify (Windows x64):
  cargo build --release
  target\release\tsc_hutter.exe v enwik8
