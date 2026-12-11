# HashOverlay LMU

HashOverlay is a local, read-only racing overlay for Le Mans Ultimate. It is built around the game's official shared-memory interface and keeps all telemetry, references and settings on your PC.

## Quick Start

1. Download and run the Settings installer from [GitHub Releases](https://github.com/gut0to/LMU-Overlay/releases). The separate ZIP contains the standalone overlay host.
2. Open **HashOverlay Settings** from the Start menu.
3. Choose a preset, adjust the widgets you want and press **Start overlay**.
4. Start Le Mans Ultimate and enter a session.

The Settings app confirms that the overlay window is ready before showing it as live. The overlay waits safely for LMU when the game is not running. By default, `F9` shows or hides it and `F10` enters layout edit mode.

The full guide is in [docs/usage.md](docs/usage.md). Widget availability and data sources are listed in [docs/widgets.md](docs/widgets.md).

## What It Does

- Transparent, always-on-top, click-through overlay with in-game drag, resize and snapping.
- Settings app with a widget catalog, search, category filters, presets, hotkeys, preview, import/export, hot reload and explicit host status.
- Core driving HUD: gear, speed, RPM, pedals, steering, input history, delta, timing, sectors and mini sectors.
- Local reference-lap analysis: PB/session references, predicted lap, bounded histories and coaching.
- Optional engineering and race widgets for fuel, tyres, brakes, electronics, energy, engine, weather, flags, position and scoring-derived views.
- Explicit unavailable states: data that LMU has not officially exposed is shown as `--`, never invented.

## Fair Play

HashOverlay opens `LMU_Data` with read-only access. It does not inject code, write game memory, automate input, alter vehicle behaviour, use a cloud backend or read hidden data. See [docs/telemetry-sources.md](docs/telemetry-sources.md) for the source boundary.

## Project Notes

The shared-memory layout is compared with the pyLMUSharedMemory MIT reference and covered by synthetic parser tests. Compatibility with a current game build requires checking its supplied header and testing in a live session; the automated tests do not establish either. Fields that are not available remain optional and render as `--`.

Architecture, development, release and live-LMU validation notes live in [docs/architecture.md](docs/architecture.md), [docs/development.md](docs/development.md), [docs/release.md](docs/release.md) and [docs/live-smoke-test.md](docs/live-smoke-test.md).

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening an issue or pull request.

## License

Licensed under the [MIT License](LICENSE).
