---
name: hik-app
description: Build, change, review or migrate a native Rust app using Human Interface Kit (HIK, hik-gpui). Use for product UI, custom themes and Liquid Glass, interaction, backend services, feature selection, packaging and upgrades, including requests that name only a control or behavior in a HIK app.
---

# Build with the product’s HIK kit

## Establish what ships

Read the product’s `AGENTS.md`, `DESIGN-SYSTEM.md`, Cargo manifest, lock and approved kit record. For maintenance, trace the affected task and skip onboarding. For a remake, preserve verified identity, data, shortcuts and recovery paths. Use isolated trial data.

On a new machine or before creating a product, follow the matching `scripts/hik/SETUP.md`. Run the read-only check first. Ask once about specific missing tools, install only approved items and verify a locked build. For Python tools, use the reported interpreter.

Find the resolved `hik-gpui` manifest in `cargo metadata --locked --offline --format-version 1`. Check `cargo tree --locked --offline -e normal -i hik-gpui -f "{p} {f}"` with the shipping target and feature flags. Find the kit guides beside that manifest, even if this skill was copied into the product. Use matching source or product tools for script paths. Keep the kit read-only. Sketch against the intended pin and confirm it after creation. If the kit is unavailable, locate the approved revision before relying on an API.

## Start with the task

Read `APP_GUIDE.md` for a short walkthrough and follow `CONSUMER.md` in order. On older pins use the local consumer guide and catalogue. Prove the riskiest integration with real input and a failure case. Find the closest working design before asking detailed questions. Before creating a permanent app, reuse its approved ID or confirm a new one under the developer’s namespace. Keep it through renames. Skip identity questions for disposable trials. Keep each real app in its own workspace. Run `cargo hik new` from a trusted HIK root. Use a new destination and keep the embedded kit. Supply permanent IDs with `--identifier`.

Use Rust and GPUI for UI. Use Rust for the entire backend wherever practical. Existing external services and development scripts are fine. Explain the trade-offs and get approval before introducing another product language or runtime. Enable only required services. Check shell, Compact, Pin and tray choices together when relevant. Start with one complete task using real content. Show the useful result and recovery before expanding.

## Choose a window frame

Pick the frame from the product’s task before sketching it. For a cardless tool use `ShellContent::new(tool).arrange(ShellArrangement::unified())` with `app-shell`.

| App shape | Frame preset | Surface behavior |
| --- | --- | --- |
| Sidebar, multiple sections or document views | `ShellArrangement::standard()` | Opaque title bar and optional rail around an inset, scrolling `bg_canvas` pane |
| Single-surface tool, instrument, deck or utility | `ShellArrangement::unified()` | Continuous `bg_shell` and texture below the title bar, with no card or gutter |
| Canvas, map, cinema or spatial workspace | `ShellArrangement::full_bleed()` | Content reaches all four edges behind a clear title bar, with an optional fade |

Unified and Full-bleed have no page padding or automatic scrolling. Keep controls clear of the bar in Full-bleed. For standard native Mac Glass groups omit arrangement. Choose Compact separately. Try **Library → Window frame → Frame presets** in the resolved kit.

## Combine a custom palette with Liquid Glass

Read `THEMES.md` beside the resolved manifest and inspect `src/tokens/liquid_glass.rs` for a working public recipe. On older pins check for `ThemeSpec` before relying on it. Keep a product's named themes in its Rust source, for example `src/theme.rs`. Each can inherit or change colors, type, control styling, motion, appearance, accent and materials independently.

- To give an existing palette native glass, keep its palette function and set `materials: NativeMaterials::GLASS` on the `ThemeSpec`. To offer both finishes, give the second definition its own stable key and name with `renamed`. The default `NativeMaterials::NONE` is matte. Choose `toolbar`, `sidebar`, `settings` and `tracking` separately when only some surfaces need glass.
- For generated colors, call `generate_custom_theme` inside the named theme's palette function. The separate `HikUiState::set_custom_theme` and `settings::custom_theme_row` apply a temporary matte override that suspends the selected theme's policies.
- In `HikApp::run`, call `HikUiState::register_theme` for each definition before `restore_theme` and window creation. Use `settings::theme_row()` in Appearance or `HikSelect::themes` for a standalone picker. Persist the stable key if the app saves preferences.
- Leave material rendering to HIK. Keep content opaque and verify native placement on a supported Mac, opaque fallbacks, reduced effects and switching back to a preset. Record intentional styling and timing changes in `DESIGN-SYSTEM.md`.

## Check HIK before every element

Include mockups, nested controls, narrow replacements and later edits.

1. Read `DESIGN.md`. Search **Start with the task** and **Find a primitive** in `README.md`. Follow `src/lib.rs` and `src/widgets/mod.rs` to the implementation. Check feature gates, roles, sizes, variants, defaults, slots, callbacks, adapters, examples and interaction tests.
2. Open **Current HIK** in the resolved kit’s `REFERENCES.md` and inspect the closest PNG at full size. Start with Home for the frame, Controls for widgets or Settings for sheets. Check the capture revision and platform. Use older recordings for the specific gestures they show. Follow `DESIGN.md`, `MACOS.md` and `WINDOWS.md` for the shared specification and native materials. Follow **Check the shell before the first preview** in `CONSUMER.md`.
3. Compose the app’s own layout, content, artwork and commands. For a distinctive look, read **Customise an existing design**. Check for a disabled feature or old pin before calling something missing. Show the user the gap and recommend the smallest reusable change. Ask before choosing a new primitive. Get approval for shared changes and departures from HIK.

Use these headings in the resolved README for common decisions.

- **Standard desktop shell**, **Choose a window frame**, **Arrange the window frame**, **Choose window controls** and **Compact view** cover window layout, Pin and Expand.
- **Sidebar rows**, **Lists and tables**, **Trees**, **Charts** and **Split views** cover navigation, keyed data and resizing.
- **Browsing and filters**, **Composable media cards** and **Size by artwork ratio** cover galleries.
- See **Numeric edits** for preview and commit, and **Composable Settings** for presentation and storage.
- Prefer a distinct, familiar monochrome SVG beside each Settings category label with `SettingsCategory::icon`. For larger sheets, offer `SettingsPlan::searchable(true)` and add common synonyms with `SettingsRow::keywords`.

## Verify one working task

After UI changes run `cargo hik-check` in the trusted generated app, or its supplied Python element check. From trusted HIK source, check independent pins with `cargo hik check` and `--strict` where available. See **Finish and hand off** in `CONSUMER.md` and `scripts/hik/CHECK.md`. Exercise rendered input separately. Check keyboard and pointer, focus return, resizing, interrupted actions, idle behavior and the relevant platform and appearance states. Resolve findings in context.

Record decisions, pin, features, exceptions, tests, native evidence, gaps and lessons in `DESIGN-SYSTEM.md`. For upgrades, audit first with trusted matching tools and follow `scripts/hik/UPGRADE.md`. Review the plan and backup before applying approved changes. Preserve local instructions and skill edits. Keep source control, kit upgrades and publication separate. Check older clients before switching to `update.json`. Follow **Distribution when requested** in `CONSUMER.md` and `scripts/hik/RELEASING.md` in the approved source checkout. Obtain explicit authorization to publish.
