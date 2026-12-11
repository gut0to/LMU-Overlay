# Release candidate report

## Starting point and changes

The clean checkout was updated to main at `587db8b`. The existing project has
a read-only shared-memory acquisition layer, Rust processing and renderer, and
a Tauri/React configuration app. See [AUDIT.md](AUDIT.md) for baseline findings.

The Windows snapping test used a removed configuration field and prevented
workspace tests from compiling. After fixing it, six tests exposed fixtures
that did not meet the existing minimum lap-coverage rule. The fixtures now
describe sufficiently complete laps; an additional test preserves rejection
of partial laps. Production coverage rules were not relaxed.

Settings now uses local system fonts, a neutral instrument-panel palette,
quieter controls and more direct labels. The main driving overlay separates
gear, speed and RPM when its width permits, and keeps a compact fallback.
Existing themes and saved widget settings remain available. The installation
guide now points to the installer, and the release workflow produces a
checksum manifest and gives CI read-only repository permission.

## Verification and artifacts

See [TESTING.md](TESTING.md) for the commands, results and manual scenarios.
The local standalone candidate is `dist/HashOverlay-overlay-candidate-x64.zip`;
the local installers are `settings/src-tauri/target/release/bundle/nsis/HashOverlay Settings_1.0.5_x64-setup.exe`
and `settings/src-tauri/target/release/bundle/msi/HashOverlay Settings_1.0.5_x64_en-US.msi`.
Their SHA-256 hashes are recorded in `dist/SHA256SUMS-candidate.txt`. These
generated files are not checked into the repository and retain the existing
1.0.5 manifest version, so they must not be confused with a new release. The
ZIP contains the host, not Settings. It was inspected as an archive; neither
installer was installed on a clean machine.
The checksum workflow is configured but has not been validated by a release
run. No installation in a clean environment, real game session, monitor/DPI
review or performance comparison has been completed.

## Release decision

**NO-GO for public release.** Compare the game header and telemetry with a real
session, complete the manual checklist and clean installation, verify the final
installer and checksums, and record extended stability and performance. The
launch drafts and capture checklist are in [launch](launch/).
