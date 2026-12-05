NOBLE TSC HUTTER CLI (v13.0 - Rev v9.0 Gate 2B Breakthrough Build)

1. Push Cargo.toml, README_BUILD.txt, src/main.rs, and .github/workflows/build-exe.yml to GitHub.
2. GitHub Actions automatically builds:
   - tsc_hutter-windows-x64/tsc_hutter.exe
   - tsc_hutter-linux-x64/tsc_hutter
3. Run on enwik8 (100,000,000 bytes):
   tsc_hutter.exe v enwik8

Gate 2B Targets (Rev v9.0):
- Gate 2B-1: < 20,000,000 B (< 20.00 MB / > 5.00x) bit-exact
- Gate 2B-2: < 300.0 s encode AND < 300.0 s decode
- Gate 2B-3: < 95 KB standalone binary (Pure-DCC)
- Gate 2B-4: < 85.0% slot occupancy in Prose & Struct pools
