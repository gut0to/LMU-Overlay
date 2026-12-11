# Testing and validation

Environment: Windows x64, Rust 1.98.1, Node 22.14.0 and npm 11.18.0.
Results below are from 2026-12-11. Automated fixtures are synthetic and do not
validate the game interface or the appearance of real driving data.

| Check | Result | Evidence |
| --- | --- | --- |
| `cargo fmt --all -- --check` | PASS | Workspace formatting check. |
| `cargo test --workspace` | PASS | Workspace tests after fixing the Windows test and lap fixtures. |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS | Strict workspace check after renderer edits. |
| `cargo build --workspace --release` | PASS | Production build after renderer edits. |
| `cargo test --manifest-path settings/src-tauri/Cargo.toml` | PASS | 31 native Settings tests. |
| `cargo clippy --manifest-path settings/src-tauri/Cargo.toml --all-targets -- -D warnings` | PASS | Native Settings strict check. |
| `cd settings; npm test` | PASS | 92 frontend tests after interface changes. |
| `cd settings; npm run build` | PASS | TypeScript and production frontend build. |
| `cd settings; npm run tauri build` | PASS | NSIS and MSI packages generated after rebuilding the host and frontend; clean installation not tested. |
| `cd settings; npm audit --audit-level=moderate` | PASS | Registry returned zero vulnerabilities. |

## Manual acceptance

| Scenario | Status | Evidence or next action |
| --- | --- | --- |
| App opened without game | NOT RUN | Verify waiting state and resource use in the packaged app. |
| Start game after app | NOT RUN | Verify automatic connection. |
| Real driving session | NOT RUN | Compare supported values with the game and installed header. |
| Session and lap transitions | NOT RUN | Check for stale or mixed values. |
| Close and reopen game | NOT RUN | Check disconnect and automatic reconnect. |
| Edit and restart | NOT RUN | Verify saved positions and preferences. |
| Monitor and DPI changes | NOT RUN | Check access and legibility, including negative coordinates. |
| Normal racing interaction | NOT RUN | Verify focus and click-through; exclusive fullscreen may prevent overlays. |
| Extended session | NOT RUN | Record resource use and duration. |
| Clean installation | NOT RUN | Install and uninstall on a clean supported Windows machine. |
| Visual review | NOT RUN | Browser isolation prevented access to the local server; inspect the actual app and overlay on Windows. |

Use [live-smoke-test.md](live-smoke-test.md) for the detailed procedure. A
successful automated build or test is not evidence for any NOT RUN scenario.
