TSC Hutter CLI v20 (Rev v16.0 — Locked v18 Anchor + Order-10/12 PPM-D)
=======================================================================

Changes vs. v18 (21,346,640 B / 4.68x locked anchor):
- Guardrail 1: Locked v18 20-model 1-hit ContextPool (1 GiB Prose / 256 MiB Struct),
  24-macro Q_MACROS (94,856,932 B), O16/24-MatchModel, linear 14-signal Layer-2, 3-stage SSE.
- Q1 (Single Isolated Upgrade): Extended PPM-D from Order-8 to Order-12 -> Order-10 ->
  Order-8 -> Order-6 -> Order-5 -> Order-4 -> Order-3 -> Order-2 -> Order-1 (96 MiB) w/ exclusion.
- Mechanical: Unchecked StateMap::p/update & PpmModel slot indexing.

Build & Verify (Windows x64 via GitHub Actions):
  tsc_hutter.exe v enwik8
