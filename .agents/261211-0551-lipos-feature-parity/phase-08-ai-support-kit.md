# Phase 08: AI support kit (runs alongside 01–07)

## Context Links
- [plan.md](plan.md) D1 · `tools/lipos-compiler/src/lower/names.rs` ("did you mean")

## Overview
Make AI agents write correct `.lps` from in-context material and compiler feedback, so a developer can port a
`.slint` file by asking an AI to rewrite it.

## Key Insights
- AI quality comes from in-context docs and the compile–fix loop, not from pretraining on a niche syntax.
- Agents porting from Slint will write Slint spellings; diagnostics that name the Lipos form close the loop
  without making the grammar Slint-like (D1).
- The Slint → Lipos table must list unsupported features explicitly, or an agent invents them.

## Requirements
- `docs/lps-syntax.md`: compact reference (each construct: syntax, one example, one common mistake), kept in
  sync with `docs/lps-language.md`.
- `docs/slint-to-lipos.md`: construct-by-construct table; "not supported" rows with the recommended workaround.
  Written from Slint's public MIT documentation and our own knowledge; no Slint source copied.
- `examples/`: ~20 small programs covering every feature, each compiled and frame-tested in CI.
- Diagnostics recognising Slint spellings (`in property`, `in-out property`, `<=>`, `callback x()` forms that
  differ, `VerticalLayout`, `HorizontalLayout`, `Rectangle`, `LineEdit`, `TouchArea` differences, kebab-case
  property names where Lipos differs) with the exact Lipos replacement.
- `llms.txt` at the repo root, and an agent skill/MCP guidance folder pointing at the docs above.
- Fix the outdated Cellos `CONTRIBUTING.md` claim ("mirrors Slint, migration ≈ 0") when Cellos switches.

## Architecture
- Slint-spelling detection lives in the parser's error recovery: it never accepts the Slint form.
- Example tests reuse `lipos-eject-tests` frames.

## Related Code Files
- `docs/`, `examples/`, `llms.txt`, `tools/lipos-compiler/src/{syntax/parser.rs,lower/names.rs}`,
  `tools/lipos-eject-tests`

## Implementation Steps
1. Skeleton docs and examples for existing features (now).
2. Each phase 01–07 adds its rows, examples and Slint-spelling diagnostics.
3. Evaluation: give an agent three representative `.slint` files and the kit; record which constructs failed;
   fix docs or diagnostics. Repeat after phase 07.

## Todo List
- [x] skeleton docs + llms.txt (`docs/lps-syntax.md`, `docs/slint-to-lipos.md`, `llms.txt`, `docs/ai/AGENTS.md`)
- [x] examples harness (`examples/`, frame hashes + behaviour tests)
- [x] Slint-spelling diagnostics (`slint_spellings_tests.rs`)
- [x] per-phase rows (01–07)
- [x] agent porting evaluation ([report](reports/porting-evaluation.md): 2, 1, 3 compile attempts)

## Success Criteria
- Every example compiles and renders in CI.
- Each Slint-spelling diagnostic has a compile-fail test showing the suggested Lipos form.
- Porting evaluation: the agent's output compiles after at most a few compiler round trips for all three
  files; failures traced to a missing feature are listed in the table as unsupported.

## Risk Assessment
- Low. Drift between docs and compiler is the main risk; CI compiling the examples catches it.
- Licensing: write the mapping from documentation and behaviour only; do not paste Slint code or style files.

## Security Considerations
None.

## Next Steps
Closed before phase 09 (dogfooding uses the kit to port the Slint apps).
