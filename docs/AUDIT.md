# Release audit

Baseline: 2026-12-11, Windows x64, repository main at `587db8b`.
The workspace was clean. HashOverlay uses Rust, Win32/Direct2D and a
Tauri/React settings application. The host reads the local LMU shared-memory
mapping, produces snapshots and owns the overlay windows; Settings communicates
with it over a local named pipe. Configuration and lap references are stored
locally. See [architecture.md](architecture.md) and [widgets.md](widgets.md).

## Findings

| Priority | Finding | Status |
| --- | --- | --- |
| P1 | Windows workspace tests did not compile: the snapping test initialized a removed widget flag. | Corrected using existing defaults. |
| P1 | Six lap-engine tests supplied partial references after the minimum coverage rule was introduced. | Fixtures corrected; the incomplete-reference guard remains in place. |
| P1 | The installation guide instructed users to open Settings from the standalone host ZIP, which does not include it. | Corrected to use the Settings installer. |
| P1 | Current game layout, live telemetry and clean installation were not verified on this machine. | Open validation gate; no release approval claimed. |
| P2 | Release artifacts did not include a checksum manifest. | Added to the release workflow; execution in CI remains to be verified. |
| P2 | Exclusive fullscreen, monitor changes and long-running resource usage lack evidence for this build. | Manual checks pending. |
| P3 | Before/after resource measurements require a repeatable live driving session. | Deferred; no numbers asserted. |

The baseline frontend tests passed (92 tests), frontend production build passed,
and Rust production build passed. The first Rust workspace test failed to compile;
after that compilation issue was addressed it exposed the six fixture failures.
The initial sandbox could not write the Cargo cache; checks were rerun with access
to the installed cache. No real-game validation is implied by synthetic fixtures.

The game was absent from the configured local Steam library. The developer's
[v1.3 announcement](https://lemansultimate.com/le-mans-ultimate-releases-v1-3-update-with-final-elms-content-performance-updates/)
confirms shared-memory parameters can change. The installed game header and live
behavior must be checked against this parser before claiming current compatibility.
The existing [source research](research-lmu-shared-memory.md) records the limits
of available primary evidence; the reference implementation is not a substitute
for verifying the current game header.
