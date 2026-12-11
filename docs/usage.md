# Using HashOverlay

## Install and Drive

1. Download and run the Windows Settings installer from the releases page. The separate overlay ZIP contains the standalone host, not the Settings application.
2. Open **HashOverlay Settings** from the Start menu.
3. Select **Practice**, **Qualifying** or **Race**, then open **Widgets** to choose what is visible.
4. Use **Layout** to choose a surface, position its window on the screen map, then drag, resize, lock and snap widgets in the preview. Changes autosave after a short pause; the save indicator shows when they are persisted.
5. Select **Start overlay** and wait for Settings to report **Overlay live**.
6. Start Le Mans Ultimate and enter a session. The overlay reads LMU's built-in `LMU_Data` interface; no external telemetry plugin is required.

### Editing safely

The preview supports keyboard-first editing. Select a widget and use the arrow
keys to nudge it; hold `Shift` for 10-pixel steps. Hold `Alt` with an arrow to
resize it, and use `Ctrl+Z`, `Ctrl+Y` or `Ctrl+Shift+Z` for undo and redo.
`Ctrl+S` saves immediately. Settings warns before closing while changes are
still pending, and the editor keeps the last successfully saved configuration
as a recovery point.
The widget list and customization live in **HashOverlay Settings**, not inside LMU. LMU only provides the live data; use **Widgets**, **Layout** and **Appearance** in Settings, save, then start the overlay.

Settings only reports **Overlay live** after the overlay window and its local
control service are ready. The overlay displays **WAITING FOR LMU** until it
has a valid player sample. It never manufactures values while LMU is closed.

## In-Game Controls

- `F9`: show or hide the overlay.
- `F10`: toggle edit mode. In edit mode the overlay stops click-through so unlocked widgets can be moved and resized. Press `F10` again to race normally.
- `Shift+F10`: toggle coaching.
- `Ctrl+Shift+F9`: cycle the saved profiles.

All shortcuts can be changed in **Settings > Hotkeys**. Conflicting shortcuts are highlighted before saving.

The host supports F1–F12 with optional Ctrl, Shift and Alt modifiers. Other keys
leave the current binding unchanged. Conflict detection treats modifier order
and the Control/Ctrl spelling as equivalent.

While capturing a shortcut, Tab moves to the next control and Escape leaves the
shortcut unchanged. Modifier keys alone do not replace the shortcut.

## Finding Widgets and Recovering the Editor

The widget search matches names, identifiers, descriptions and telemetry
requirements. Combine it with a category filter; **Clear filters** resets both.
The result count and empty-state message help explain a filtered catalog.

Search also matches categories and availability status. Enter several words in
any order to require all of them, such as `lap fuel`; accents are optional. The
layout picker uses the same matching rules for widget names and identifiers.

Custom preset names keep focus while editing and use a fallback name if left
blank. Deleting a custom preset asks for confirmation.

The editor restores valid workspace dimensions and monitor origins from local
preferences. Corrupt preferences recover safe defaults, and unavailable browser
storage does not prevent editing. Use **Reset editor** to return to the default
workspace. Negative origins remain supported for monitors left of the primary.

## Surface and Window Editing

The surface map represents the selected monitor workspace. Click a surface to
select it, drag its rectangle to move the real overlay window, or focus it and
use the arrow keys for one-pixel movement. Hold `Shift` with an arrow for a
ten-pixel step. The inspector exposes exact screen X/Y, width and height.

The **Edit overlay** button in Settings enters the same native edit mode as
`F10`; **Exit edit mode** returns to click-through racing mode. The Settings
panel also provides **Show/Hide overlay** without stopping telemetry.

Workspace presets cover common 1080p, 1440p, ultrawide, 4K and extended-desktop
arrangements. Use the custom workspace fields for a different resolution or a
monitor whose Windows origin is negative. If a surface is outside the selected
workspace, use **Fit surfaces** to bring it back without changing its widgets.

Surface positions and sizes are persisted independently per surface. Duplicating
a surface copies its widget membership and layout overrides while offsetting the
new window so it remains visible during setup.

## Choosing a Layout

The default layout is deliberately small: driving HUD, inputs, timing, relative/race information when available, fuel and flags. Turn on additional widgets one by one rather than placing everything on screen.

If you are upgrading an older installation, select a preset and press **Save** once. Existing configuration is preserved during migration, so widgets that were previously disabled do not turn on automatically. The Settings installer includes the matching overlay executable; start the overlay from the same Settings installation so both use `%APPDATA%\\HashOverlay\\hashoverlay.toml`.

Use the Widget Browser to search by name or filter by category. A widget can be enabled even if LMU does not currently expose its official data on your installed game version; it will show `--` until that data becomes available.

## Settings and Storage

Settings are stored in `%APPDATA%\HashOverlay\hashoverlay.toml`. You normally never need to edit it. The app supports export, import, reset, live preview and hot reload while the overlay is running. If a save cannot be reloaded by the running host, Settings shows the reload error so you can correct it instead of assuming the new layout is live.

If the configuration becomes unreadable, Settings preserves the damaged file
as `hashoverlay.toml.invalid.bak` and restores the last known-good version. The
Advanced page also exposes **Restore last good** when a manual rollback is
needed.

Personal-best reference laps are stored under `%APPDATA%\HashOverlay\laps` and keyed by track, track layout and car. Only valid non-pit laps can update a PB or coaching reference.

## Troubleshooting

If Settings does not reach **Overlay live**, close any stale HashOverlay process and start the overlay again from Settings. If the overlay stays on **WAITING FOR LMU**, start LMU first, enter a driving session, and make sure the game and HashOverlay run as the same Windows user. On older LMU builds, update the game so the built-in `LMU_Data` interface is available.

For source-level development and validation, see [development.md](development.md). For the exact data-source limits, see [telemetry-sources.md](telemetry-sources.md).

## Saving and Recovery

Settings queues saves, reloads, imports and defaults resets in order. Edits made
while a save is running remain in the editor and are saved after that write
finishes. Failed autosaves show a retry message instead of retrying continuously;
use **Save** to retry or reload after resolving an external configuration change.

Ctrl+S (or Cmd+S in a browser preview) saves the current settings. Starting the
overlay requires a successful save. Reloading, importing or resetting settings
temporarily pauses editor interactions while the replacement is loaded.

Browser environments that support `beforeunload` warn about unsaved edits when
leaving the page. Confirm the save indicator before closing the native app.

## Precise Layout Editing

Widget snapping selects the closest alignment across visible widgets; equal
distances resolve consistently regardless of catalog order. A snap distance of
zero permits exact alignments only. Tiny overlay windows also constrain widget
scale so the widget remains inside the surface.

Dragging and resizing work with scaled widgets. Escape stops an active drag at
its current position; losing pointer capture also ends it. Locked widgets and
the global layout lock disable geometry controls in the inspector. Unlock the
widget, or turn off the global lock, before editing its dimensions.

**Reset size** restores the selected widget's default dimensions. **Fit surfaces**
shrinks windows larger than the workspace before moving them inside its bounds.

## Reference Lap Files

Personal best references live in `%APPDATA%\HashOverlay\laps`. HashOverlay keeps
reading the older reference format and legacy filenames. A current reference
takes priority over a legacy file for the same track and car.

An invalid reference produces a load warning and is ignored; the reader does not
rewrite it or silently substitute an older lap. To recover, close the overlay,
back up the affected `.pb-lap` file outside the laps folder, then record a new
valid lap. Invalid telemetry cannot overwrite a valid reference already saved.

## Undo and Redo

**Undo** and **Redo** beside Save restore recent configuration edits. Ctrl+Z
undoes; Ctrl+Y or Ctrl+Shift+Z redoes. On macOS browser previews, Cmd+Z and
Cmd+Shift+Z also work. Text fields keep their native undo behavior.

Each widget drag, resize or surface drag is one action. Release the pointer or
press Escape before using history. Restored edits autosave normally. The editor
keeps the most recent 40 actions in memory; closing Settings, reloading,
importing or resetting the configuration clears history. A new edit after Undo
discards the abandoned redo branch.

If saving succeeds but the running overlay cannot reload, Settings retains the
saved revision and reports the reload warning. Resolve the host problem and
press Save to retry applying it. Starting the overlay waits for a successful
save and live reload result.

## Saved Setups and Widget Selections

In **Presets**, use **New from current** to capture the selected surface's widget
positions and visibility together with the shared appearance, units, timing and
coaching settings. Custom presets preserve saved positions when applied;
standard presets arrange the widgets automatically. Window placement and hotkeys
are not part of a custom preset. Shared settings can affect all surfaces.

Search presets by name, duplicate a setup before experimenting, or move entries
up and down to choose their order in the setup selector. The list supports 32
custom presets. Replacing a saved setup or deleting one asks for confirmation.
The highlighted custom preset matches the current selected surface's profile.

In **Widgets**, combine search, category, visibility and availability filters.
**Enable matching** and **Disable matching** change the available results on the
selected surface in a single undoable action. Widgets assigned to other surfaces
remain enabled there. Unavailable LMU widgets remain excluded from bulk actions.

## Recovering an Interrupted Editing Session

Pending changes have a local recovery draft in the Settings webview. On reopening,
choose **Restore draft for review** or **Discard draft** before editing. A warning
identifies drafts created before an external change to the configuration file.
Restoring validates the candidate and keeps automatic saving paused; review it
and choose **Save** to apply it. Undo can return to the loaded configuration.
Reload, import or reset replaces the recovered editor state.

Drafts belong to one configuration path, expire after 30 days and have a 4 MiB
character limit. They are local convenience copies, not exported backups. Storage
errors do not block editing or saving, but Settings warns when recovery cannot be
kept. Export important setups before closing if saving or local storage fails.

## Review TOML Before Importing

In **Advanced**, paste TOML and choose **Preview import**. Settings validates and
migrates it without changing the configuration file or contacting the overlay.
The review lists the setting path, current value and imported value. Large reviews
show the first 80 changed fields and the full change count. Text edits invalidate
the preview, so **Apply reviewed import** always uses the text you reviewed.

An import replaces the entire configuration, including surfaces and custom
presets. Export first to keep a backup; **Copy TOML** copies the text for saving
elsewhere. Validation errors appear beside the editor. Empty or larger-than-4-MiB
imports are rejected, and an import identical to current settings needs no apply.

## Arrange Widgets Precisely

In the layout inspector, choose another visible widget as a reference and align
edges or centers. **Match reference size** matches its visible dimensions even
when the two widgets use different scales. The reference itself never moves.

**Copy layout** keeps geometry inside Settings. Select a different widget or
surface, then paste position, size or full geometry. Paste preserves the target's
opacity, lock state and stacking order; geometry is constrained to its surface.
The internal layout clipboard lasts only until Settings closes.

Use the movement controls for 1-pixel or 10-pixel adjustments. Arrow keys on a
focused preview widget move 1 pixel, or 10 with Shift. These precision operations
ignore snapping; dragging continues to use the snap settings. A held arrow key
is one undo action after release. Locked widgets and the global edit lock prevent
placement changes.

**Bring to front** and **Send to back** change the widget's stacking order within
native limits. **Fit window to widgets** resizes only the selected surface to its
visible content, without moving its screen origin or its widgets. Widget edits
belong to their selected surface and leave other surfaces' inherited templates
unchanged.

## Host Readiness and Connection Failures

Settings now reads running, visibility and edit flags in one host request. The
status distinguishes **Overlay stopped** from **Host not responding**, so a stale
window cannot keep presenting old visibility or edit state as live. A failed
status check does not overwrite the separate save/import result message.

Client requests use a three-second transaction budget. If the host does not
respond, Settings reports the failure and remains usable; restart the host and
retry Save if the configuration was stored but could not be applied live. Polling
pauses while Settings is hidden and resumes when it becomes visible. Start and
Stop also refresh status when their operation completes.

An older running host may not support state snapshots. Restart the updated overlay
when Settings reports that compatibility error. A client connected to the host
server without sending any command can still stall that server; client timeouts
do not repair the server's synchronous accept/read loop.

## Use a Connected Windows Display

The layout editor lists connected Windows displays, including their primary flag,
physical desktop bounds and taskbar-free work area. Choose a display to set the
editor workspace. **Use work area, excluding taskbars** changes the usable bounds;
negative screen origins remain valid for monitors to the left or above primary.

Choosing a display does not move your overlays. Use **Fit selected surface to
workspace** to place only the selected window inside it. **Refresh connected
displays** detects monitor changes and keeps the existing workspace if a monitor
was removed. Workspace presets and manual dimensions remain available if Windows
discovery fails. Supported overlay dimensions are 280–1200 by 140–800 pixels;
the editor workspace can span a larger monitor or desktop.

## Configuration Backups

In **Advanced → Configuration Backups**, choose **Back up saved settings** to keep
a copy of the configuration currently on disk. Unsaved editor changes are excluded.
The five newest backups are retained beside the config in `hashoverlay.backups/`.
This is a managed local folder; export TOML elsewhere for long-term backups.

**Review backup** loads its text into the import editor without changing the saved
configuration. Choose **Preview import**, inspect the changed fields and then
**Apply reviewed import**. Importing and resetting automatically back up the current
saved configuration first. If the file changed externally or the backup cannot be
written, the destructive operation stops and leaves the active file untouched.
Existing migration `.bak` files retain their original contents.

## Manual Saving and Pending Changes

In **Advanced → Saving Changes**, turn off **Save changes automatically** to review
edits before writing them. The choice is kept for future sessions when browser
storage is available. A header notice identifies manual mode. Save or Ctrl+S applies
the pending setup. Explicit preset, import and reset actions still persist their
changes. Draft recovery remains active in manual mode.

Expand the pending-change summary to compare up to 20 fields with the last loaded
or saved setup. **Discard pending changes** returns to that baseline as an undoable
edit; Undo restores the discarded values. This does not reload external file edits.
Reload the config when another process changed it. With autosave enabled, Undo
behaves like any other edit and will save again after the debounce period.

Automatic saving waits until a drag, resize or held-arrow gesture ends, so a pause
inside the gesture does not persist an intermediate layout. Recovery review keeps
autosave paused until an explicit save, independently of the manual-mode preference.

## Import Only the Settings You Need

In **Advanced → Import and Export**, choose an import scope before previewing TOML:

- **Entire configuration** replaces all sections.
- **Appearance and units** copies the theme, units and per-widget styles.
- **Timing and coaching** copies reference timing and coaching preferences.
- **Hotkeys** copies only global keyboard bindings.
- **Saved presets** replaces built-in and custom preset definitions, keeping the active setup.
- **Surface layout and visibility** copies surfaces, geometry and widget membership,
  preserving appearance, options, performance mode and existing sampling rates.

Use a valid configuration file as the source. Preview shows the final result against
the current editor. Changing TOML, scope or editor settings invalidates the review.
Applying a scoped import also saves any pending editor changes preserved in that
result; inspect them first. Revision checks and automatic saved-file backups remain
in effect. Reviewing a backup starts with the full-configuration scope.

## Compare External Configuration Changes

Use **Advanced → Compare Saved File** after a save reports an external-file conflict.
The inspection reads the saved TOML without rewriting it, reloading the host,
changing your editor or accepting its revision. It lists local edits, changes made
on disk since the editor baseline, and paths changed differently on both sides.
Parent deletions can conflict with nested changes. Array positions are compared by
index, so reordered surfaces or presets may require closer inspection.

The view is a snapshot. Refresh after another process edits the file; changing the
editor hides obsolete comparison results. **Reload saved file** uses the normal
pending-change confirmation. Copy the saved TOML or review it through scoped import
without applying it automatically. Reload first when you need to accept an external
revision before saving. There is no force-overwrite or automatic merge action.
