# Changelog

## 0.1.3 - 2026-12-10
- Skip no-op `players.yml` writes on GUI clicks and `/chatcolor` commands, hoist permission checks in `build_gui_items`, and shrink release WASM binary and stack size.

## 0.1.2 - 2026-12-10
- Release `RUNTIME` mutex before all host calls (`gui::open`, permission/player lookups, storage writes, chat sends) to prevent re-entrancy deadlocks and stale `MenuClose` eviction.
- Fix UTF-8 char-boundary panic in `parse_color_spec` on multi-byte sequences after `&#`/`§#`.
- Support named colors, `rainbow`, custom color names, and `#RRGGBB&l` / `color modifier` specs in `default-color` and `group-colors`.
- Fix `force-group-colors: false` precedence so group colors apply as fallback when a player has no personal color selected.
- Include configured `custom-colors` in `/chatcolor available` and tab-completion, and complete color names after an online player name.
