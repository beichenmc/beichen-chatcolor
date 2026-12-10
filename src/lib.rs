#![forbid(unsafe_code)]
//! `chatcolor` — Independent Rust/WASM chat color plugin for BeichenMC.
//!
//! Features:
//! - `/chatcolor` (`/cc`) interactive 27-slot GUI (all 16 MC colors, 5 modifiers, Rainbow preset,
//!   live preview, reset) + full CLI (`/chatcolor <color|hex|rainbow|default|clear> [modifiers...]`,
//!   `/chatcolor <player> <color> [modifiers...]`, `/chatcolor available|gui|reload`).
//! - Compatible `config.yml` schema (`settings.default-color`, `command-opens-gui`,
//!   `force-group-colors`, `ignore-symbol-prefixes`, `group-colors`, `custom-colors`).
//! - Persisted per-player color selections in `plugins/chatcolor/players.yml`.
//! - Rewrites `AsyncChat` at `Priority::High` (`ignore_cancelled = true`) using server-trusted
//!   `§` codes (`§c`, `§#RRGGBB`, `§l`, etc.), preserving `@team` / `!` symbol prefixes so it runs
//!   after vanish (`Low`) and game-mode team/spectator/FAQ chat listeners (`Normal`) and right
//!   before `plugins/chat` (`Highest`) renders the final global line.
//! - Performance gate: `GuiClick` and `MenuClose` listeners stay muted when 0 players have the GUI open.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::LazyLock;

use beichen_plugin_bindings::Guest;
use beichen_plugin_bindings::bindings;
use beichen_plugin_bindings::bindings::beichenmc::plugin::commands::{CommandSender, SenderKind};
use beichen_plugin_bindings::bindings::beichenmc::plugin::events::{
    self, Event, EventKind, GuiClickResult, GuiKind,
};
use beichen_plugin_bindings::bindings::beichenmc::plugin::types::{ChatTarget, GuiItem, Priority};
use beichen_plugin_bindings::bindings::beichenmc::plugin::{
    gui, inventory, log, player, server, storage,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

const CONFIG_FILE: &str = "config.yml";
const PLAYERS_FILE: &str = "players.yml";
const PREFIX: &str = "<gold>[ChatColor]</gold> <yellow>";

struct NamedColor {
    code: char,
    name: &'static str,
    display: &'static str,
    mm: &'static str,
    item: &'static str,
}

const COLORS: [NamedColor; 16] = [
    NamedColor { code: '0', name: "black", display: "Black", mm: "<black>", item: "minecraft:black_wool" },
    NamedColor { code: '1', name: "dark_blue", display: "Dark Blue", mm: "<dark_blue>", item: "minecraft:blue_wool" },
    NamedColor { code: '2', name: "dark_green", display: "Dark Green", mm: "<dark_green>", item: "minecraft:green_wool" },
    NamedColor { code: '3', name: "dark_aqua", display: "Dark Aqua", mm: "<dark_aqua>", item: "minecraft:cyan_wool" },
    NamedColor { code: '4', name: "dark_red", display: "Dark Red", mm: "<dark_red>", item: "minecraft:red_terracotta" },
    NamedColor { code: '5', name: "dark_purple", display: "Dark Purple", mm: "<dark_purple>", item: "minecraft:purple_wool" },
    NamedColor { code: '6', name: "gold", display: "Gold", mm: "<gold>", item: "minecraft:orange_wool" },
    NamedColor { code: '7', name: "gray", display: "Gray", mm: "<gray>", item: "minecraft:light_gray_wool" },
    NamedColor { code: '8', name: "dark_gray", display: "Dark Gray", mm: "<dark_gray>", item: "minecraft:gray_wool" },
    NamedColor { code: '9', name: "blue", display: "Blue", mm: "<blue>", item: "minecraft:light_blue_concrete" },
    NamedColor { code: 'a', name: "green", display: "Green", mm: "<green>", item: "minecraft:lime_wool" },
    NamedColor { code: 'b', name: "aqua", display: "Aqua", mm: "<aqua>", item: "minecraft:light_blue_wool" },
    NamedColor { code: 'c', name: "red", display: "Red", mm: "<red>", item: "minecraft:red_wool" },
    NamedColor { code: 'd', name: "light_purple", display: "Light Purple", mm: "<light_purple>", item: "minecraft:magenta_wool" },
    NamedColor { code: 'e', name: "yellow", display: "Yellow", mm: "<yellow>", item: "minecraft:yellow_wool" },
    NamedColor { code: 'f', name: "white", display: "White", mm: "<white>", item: "minecraft:white_wool" },
];

struct NamedModifier {
    code: char,
    name: &'static str,
    display: &'static str,
    item: &'static str,
    slot: i32,
}

const MODIFIERS: [NamedModifier; 5] = [
    NamedModifier { code: 'l', name: "bold", display: "Bold", item: "minecraft:anvil", slot: 18 },
    NamedModifier { code: 'o', name: "italic", display: "Italic", item: "minecraft:feather", slot: 19 },
    NamedModifier { code: 'n', name: "underlined", display: "Underlined", item: "minecraft:string", slot: 20 },
    NamedModifier { code: 'm', name: "strikethrough", display: "Strikethrough", item: "minecraft:iron_bars", slot: 21 },
    NamedModifier { code: 'k', name: "obfuscated", display: "Obfuscated", item: "minecraft:ender_eye", slot: 22 },
];

const RAINBOW_CODES: [char; 7] = ['c', '6', 'e', 'a', 'b', '9', 'd'];

#[derive(Debug, Clone, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Settings {
    default_color: String,
    default_color_enabled: bool,
    command_opens_gui: bool,
    force_group_colors: bool,
    ignore_symbol_prefixes: bool,
    notify_others: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_color: "&f".to_string(),
            default_color_enabled: true,
            command_opens_gui: true,
            force_group_colors: true,
            ignore_symbol_prefixes: true,
            notify_others: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Config {
    settings: Settings,
    /// Optional `group_name -> color_spec` (checked via `chatcolor.group.<group_name>`).
    group_colors: BTreeMap<String, String>,
    /// Optional `custom_name -> comma-separated color specs` (e.g. `fire: "&c,&6,&e"`).
    custom_colors: BTreeMap<String, String>,
}

const DEFAULT_CONFIG: &str = r#"# Chat color plugin configuration
version: 1.16.1
settings:
  event-priority: HIGH
  default-color: '&f'
  default-color-enabled: true
  command-opens-gui: true
  force-group-colors: true
  ignore-symbol-prefixes: true
  notify-others: true
group-colors: {}
custom-colors: {}
"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PlayerColor {
    /// Solid legacy code (`"a"`..`"f"`, `"0"`..`"9"`), hex (`"#RRGGBB"`), `"rainbow"`, or custom name.
    color: String,
    /// Modifier codes (`'l'`, `'o'`, `'n'`, `'m'`, `'k'`).
    #[serde(default)]
    modifiers: BTreeSet<char>,
}

impl Default for PlayerColor {
    fn default() -> Self {
        Self {
            color: "f".to_string(),
            modifiers: BTreeSet::new(),
        }
    }
}

impl PlayerColor {
    fn is_plain_default(&self) -> bool {
        (self.color.is_empty() || self.color.eq_ignore_ascii_case("f") || self.color == "default")
            && self.modifiers.is_empty()
    }

    fn display_label(&self) -> String {
        let base = if self.color.eq_ignore_ascii_case("rainbow") {
            "Rainbow".to_string()
        } else if self.color.starts_with('#') {
            self.color.to_uppercase()
        } else if let Some(c) = find_color(&self.color) {
            c.display.to_string()
        } else {
            self.color.clone()
        };
        if self.modifiers.is_empty() {
            base
        } else {
            let mods: Vec<&str> = self
                .modifiers
                .iter()
                .filter_map(|&ch| MODIFIERS.iter().find(|m| m.code == ch).map(|m| m.display))
                .collect();
            format!("{base} + {}", mods.join(", "))
        }
    }
}

#[derive(Default)]
struct Runtime {
    config: Config,
    /// Persisted `player_uuid -> PlayerColor`.
    players: BTreeMap<String, PlayerColor>,
    /// Players who currently have the `/chatcolor` GUI open (gates `GuiClick`/`MenuClose` listeners).
    open_guis: HashSet<String>,
}

static RUNTIME: LazyLock<Mutex<Option<Runtime>>> = LazyLock::new(|| Mutex::new(None));

fn find_color(token: &str) -> Option<&'static NamedColor> {
    let t = token
        .trim()
        .trim_start_matches('&')
        .trim_start_matches('§')
        .to_ascii_lowercase()
        .replace('-', "_");
    if t.len() == 1 {
        let ch = t.chars().next()?;
        return COLORS.iter().find(|c| c.code == ch);
    }
    COLORS.iter().find(|c| c.name == t || c.name.replace('_', "") == t)
}

fn find_modifier(token: &str) -> Option<&'static NamedModifier> {
    let t = token
        .trim()
        .trim_start_matches('&')
        .trim_start_matches('§')
        .to_ascii_lowercase();
    if t.len() == 1 {
        let ch = t.chars().next()?;
        return MODIFIERS.iter().find(|m| m.code == ch);
    }
    MODIFIERS
        .iter()
        .find(|m| m.name == t || (t == "underline" && m.code == 'n') || (t == "magic" && m.code == 'k'))
}

fn parse_hex(token: &str) -> Option<String> {
    let hex = token
        .trim()
        .strip_prefix("&#")
        .or_else(|| token.trim().strip_prefix('#'))?;
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(format!("#{}", hex.to_ascii_uppercase()))
    } else {
        None
    }
}

fn parse_hex_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.len() == 6 && bytes.iter().all(u8::is_ascii_hexdigit) {
        let s = std::str::from_utf8(bytes).ok()?;
        Some(format!("#{}", s.to_ascii_uppercase()))
    } else {
        None
    }
}

fn parse_color_spec(spec: &str, custom_colors: &BTreeMap<String, String>) -> PlayerColor {
    let mut out = PlayerColor::default();
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return out;
    }

    // Direct single-token or whitespace-separated names (e.g. "gold", "rainbow", "gold bold", "#FF8800 bold").
    if !trimmed.starts_with('&') && !trimmed.starts_with('§') {
        if let Some(hex) = parse_hex(trimmed) {
            out.color = hex;
            return out;
        }
        if trimmed.eq_ignore_ascii_case("rainbow") {
            out.color = "rainbow".to_string();
            return out;
        }
        if custom_colors.contains_key(trimmed) {
            out.color = trimmed.to_string();
            return out;
        }
        if let Some(c) = find_color(trimmed) {
            out.color = c.code.to_string();
            return out;
        }
        if trimmed.contains(char::is_whitespace) {
            let mut matched_any = false;
            for tok in trimmed.split_whitespace() {
                if tok.eq_ignore_ascii_case("rainbow") {
                    out.color = "rainbow".to_string();
                    matched_any = true;
                } else if let Some(hex) = parse_hex(tok) {
                    out.color = hex;
                    matched_any = true;
                } else if custom_colors.contains_key(tok) {
                    out.color = tok.to_string();
                    matched_any = true;
                } else if let Some(c) = find_color(tok) {
                    out.color = c.code.to_string();
                    matched_any = true;
                } else if let Some(m) = find_modifier(tok) {
                    out.modifiers.insert(m.code);
                    matched_any = true;
                }
            }
            if matched_any {
                return out;
            }
        }
    }

    let mut i = 0;
    let bytes = trimmed.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'#' && i + 7 <= bytes.len() {
            if let Some(hex) = parse_hex_bytes(&bytes[i + 1..i + 7]) {
                out.color = hex;
                i += 7;
                continue;
            }
            break;
        }
        if (bytes[i] == b'&' || bytes[i] == 0xC2) && i + 1 < bytes.len() {
            let next_idx = if bytes[i] == b'&' {
                i + 1
            } else if i + 2 < bytes.len() && bytes[i + 1] == 0xA7 {
                i + 2
            } else {
                i += 1;
                continue;
            };
            if next_idx >= bytes.len() {
                break;
            }
            if bytes[next_idx] == b'#'
                && next_idx + 7 <= bytes.len()
                && let Some(hex) = parse_hex_bytes(&bytes[next_idx + 1..next_idx + 7])
            {
                out.color = hex;
                i = next_idx + 7;
                continue;
            }
            let ch = (bytes[next_idx] as char).to_ascii_lowercase();
            if COLORS.iter().any(|c| c.code == ch) {
                out.color = ch.to_string();
            } else if MODIFIERS.iter().any(|m| m.code == ch) {
                out.modifiers.insert(ch);
            }
            i = next_idx + 1;
        } else {
            break;
        }
    }
    out
}

fn resolve_effective_color<F>(
    config: &Config,
    saved: Option<&PlayerColor>,
    mut has_group_perm: F,
) -> Option<PlayerColor>
where
    F: FnMut(&str) -> bool,
{
    let mut find_group = || {
        for (group, spec) in &config.group_colors {
            if has_group_perm(group) {
                return Some(parse_color_spec(spec, &config.custom_colors));
            }
        }
        None
    };
    if config.settings.force_group_colors {
        if let Some(gc) = find_group() {
            return Some(gc);
        }
        if let Some(pc) = saved {
            return Some(pc.clone());
        }
    } else {
        if let Some(pc) = saved {
            return Some(pc.clone());
        }
        if let Some(gc) = find_group() {
            return Some(gc);
        }
    }
    if config.settings.default_color_enabled {
        let def = parse_color_spec(&config.settings.default_color, &config.custom_colors);
        if !def.is_plain_default() {
            return Some(def);
        }
    }
    None
}

fn apply_color_to_message(msg: &str, pc: &PlayerColor, cfg: &Config) -> String {
    if pc.is_plain_default() {
        return msg.to_string();
    }
    let mut mod_prefix = String::new();
    for &m in &pc.modifiers {
        mod_prefix.push('§');
        mod_prefix.push(m);
    }

    // Built-in rainbow or custom multi-color cycle.
    if pc.color.eq_ignore_ascii_case("rainbow") {
        let mut out = String::with_capacity(msg.len() * 4);
        let mut idx = 0usize;
        for ch in msg.chars() {
            if ch.is_whitespace() {
                out.push(ch);
            } else {
                out.push('§');
                out.push(RAINBOW_CODES[idx % RAINBOW_CODES.len()]);
                out.push_str(&mod_prefix);
                out.push(ch);
                idx += 1;
            }
        }
        return out;
    }

    if let Some(custom) = cfg.custom_colors.get(&pc.color) {
        let stops: Vec<String> = custom
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| {
                if let Some(hex) = parse_hex(s) {
                    format!("§{hex}")
                } else if let Some(c) = find_color(s) {
                    format!("§{}", c.code)
                } else {
                    String::new()
                }
            })
            .filter(|s| !s.is_empty())
            .collect();
        if !stops.is_empty() {
            let mut out = String::with_capacity(msg.len() * 4);
            let mut idx = 0usize;
            for ch in msg.chars() {
                if ch.is_whitespace() {
                    out.push(ch);
                } else {
                    out.push_str(&stops[idx % stops.len()]);
                    out.push_str(&mod_prefix);
                    out.push(ch);
                    idx += 1;
                }
            }
            return out;
        }
    }

    if pc.color.starts_with('#') {
        return format!("§{}{mod_prefix}{msg}", pc.color);
    }
    if let Some(c) = find_color(&pc.color) {
        return format!("§{}{mod_prefix}{msg}", c.code);
    }
    if !mod_prefix.is_empty() {
        return format!("{mod_prefix}{msg}");
    }
    msg.to_string()
}

fn has_color_perm(uid: &str, c: &NamedColor) -> bool {
    server::get_player_info(uid).is_some_and(|p| p.op)
        || player::has_permission(uid, "chatcolor.admin")
        || player::has_permission(uid, "chatcolor.color.*")
        || player::has_permission(uid, &format!("chatcolor.color.{}", c.name))
        || player::has_permission(uid, &format!("chatcolor.color.{}", c.name.replace('_', "-")))
        || player::has_permission(uid, &format!("chatcolor.color.{}", c.code))
}

fn has_modifier_perm(uid: &str, m: &NamedModifier) -> bool {
    server::get_player_info(uid).is_some_and(|p| p.op)
        || player::has_permission(uid, "chatcolor.admin")
        || player::has_permission(uid, "chatcolor.modifier.*")
        || player::has_permission(uid, &format!("chatcolor.modifier.{}", m.name))
        || player::has_permission(uid, &format!("chatcolor.modifier.{}", m.code))
}

fn has_hex_perm(uid: &str) -> bool {
    server::get_player_info(uid).is_some_and(|p| p.op)
        || player::has_permission(uid, "chatcolor.admin")
        || player::has_permission(uid, "chatcolor.use-hex-codes")
}

fn has_custom_perm(uid: &str, name: &str) -> bool {
    server::get_player_info(uid).is_some_and(|p| p.op)
        || player::has_permission(uid, "chatcolor.admin")
        || player::has_permission(uid, "chatcolor.custom.*")
        || player::has_permission(uid, &format!("chatcolor.custom.{name}"))
}

fn send_mm(target: &ChatTarget, mm: &str) {
    let json = beichen_plugin_fmt::minimessage_to_json(mm);
    server::send_chat(target, &json);
}

fn make_gui_item(slot: i32, item_id: &str, name_mm: &str, lore_mm: &[&str]) -> GuiItem {
    let mut stack = inventory::make_item(item_id, 1).unwrap_or_default();
    let name_json = beichen_plugin_fmt::minimessage_to_json(name_mm);
    stack = inventory::set_item_name(&stack, &name_json);
    let lore_json: Vec<String> = lore_mm
        .iter()
        .map(|l| beichen_plugin_fmt::minimessage_to_json(l))
        .collect();
    stack = inventory::set_item_lore(&stack, &lore_json);
    GuiItem { slot, stack }
}

fn build_gui_items(uid: &str, current: &PlayerColor) -> Vec<GuiItem> {
    let mut items = Vec::with_capacity(24);
    let is_super = server::get_player_info(uid).is_some_and(|p| p.op)
        || player::has_permission(uid, "chatcolor.admin");
    let all_colors = is_super || player::has_permission(uid, "chatcolor.color.*");
    let all_mods = is_super || player::has_permission(uid, "chatcolor.modifier.*");
    for (idx, c) in COLORS.iter().enumerate() {
        let allowed = all_colors
            || player::has_permission(uid, &format!("chatcolor.color.{}", c.name))
            || player::has_permission(uid, &format!("chatcolor.color.{}", c.name.replace('_', "-")))
            || player::has_permission(uid, &format!("chatcolor.color.{}", c.code));
        let selected = current.color.len() == 1
            && current.color.as_bytes()[0].eq_ignore_ascii_case(&(c.code as u8));
        let name = format!("<!italic>{}{}", c.mm, c.display);
        let status = if selected {
            "<!italic><green>Selected"
        } else if allowed {
            "<!italic><gray>Click to select"
        } else {
            "<!italic><red>Locked"
        };
        items.push(make_gui_item(idx as i32, c.item, &name, &[status]));
    }
    for m in &MODIFIERS {
        let allowed = all_mods
            || player::has_permission(uid, &format!("chatcolor.modifier.{}", m.name))
            || player::has_permission(uid, &format!("chatcolor.modifier.{}", m.code));
        let active = current.modifiers.contains(&m.code);
        let name = format!("<!italic><yellow>{}", m.display);
        let status = if active {
            "<!italic><green>Enabled (click to toggle)"
        } else if allowed {
            "<!italic><gray>Disabled (click to toggle)"
        } else {
            "<!italic><red>Locked"
        };
        items.push(make_gui_item(m.slot, m.item, &name, &[status]));
    }
    let rainbow_ok = is_super
        || player::has_permission(uid, "chatcolor.custom.*")
        || player::has_permission(uid, "chatcolor.custom.rainbow");
    let rainbow_sel = current.color.eq_ignore_ascii_case("rainbow");
    items.push(make_gui_item(
        24,
        "minecraft:nether_star",
        "<!italic><red>R</red><gold>a</gold><yellow>i</yellow><green>n</green><aqua>b</aqua><blue>o</blue><light_purple>w</light_purple>",
        &[if rainbow_sel {
            "<!italic><green>Selected"
        } else if rainbow_ok {
            "<!italic><gray>Click to select"
        } else {
            "<!italic><red>Locked"
        }],
    ));
    let preview_label = format!("<!italic><gray>Current: <white>{}", current.display_label());
    items.push(make_gui_item(
        25,
        "minecraft:name_tag",
        "<!italic><gold>Current Color",
        &[&preview_label],
    ));
    items.push(make_gui_item(
        26,
        "minecraft:barrier",
        "<!italic><red>Reset to Default",
        &["<!italic><gray>Click to clear your chat color"],
    ));
    items
}

fn sync_gui_listeners() {
    let any = RUNTIME
        .lock()
        .as_ref()
        .is_some_and(|rt| !rt.open_guis.is_empty());
    events::set_listening(EventKind::GuiClick, any);
    events::set_listening(EventKind::MenuClose, any);
}

fn save_players_snapshot(players: &BTreeMap<String, PlayerColor>) {
    if let Ok(yaml) = serde_yaml::to_string(players) {
        let _ = storage::write_file(PLAYERS_FILE, yaml.as_bytes());
    }
}

fn save_players_from_runtime() {
    let yaml = {
        let guard = RUNTIME.lock();
        guard
            .as_ref()
            .and_then(|rt| serde_yaml::to_string(&rt.players).ok())
    };
    if let Some(yaml) = yaml {
        let _ = storage::write_file(PLAYERS_FILE, yaml.as_bytes());
    }
}

fn open_color_gui(uid: &str) {
    let current = RUNTIME
        .lock()
        .as_ref()
        .and_then(|rt| rt.players.get(uid).cloned())
        .unwrap_or_default();
    let items = build_gui_items(uid, &current);
    let title = beichen_plugin_fmt::minimessage_to_json("<gold><bold>Chat Color");
    // Open the GUI before registering `open_guis` so any synchronous `MenuClose`
    // for a previous screen cannot evict the newly opened GUI entry.
    gui::open(uid, &title, 3, &items);
    if let Some(rt) = RUNTIME.lock().as_mut() {
        rt.open_guis.insert(uid.to_string());
    }
    sync_gui_listeners();
}

fn load_config() -> Config {
    let text = match storage::read_config(CONFIG_FILE) {
        Some(t) => t,
        None => {
            let _ = storage::write_file(CONFIG_FILE, DEFAULT_CONFIG.as_bytes());
            DEFAULT_CONFIG.to_string()
        }
    };
    serde_yaml::from_str(&text).unwrap_or_default()
}

fn load_players() -> BTreeMap<String, PlayerColor> {
    storage::read_file(PLAYERS_FILE)
        .and_then(|b| std::str::from_utf8(&b).ok().map(str::to_string))
        .and_then(|s| serde_yaml::from_str(&s).ok())
        .unwrap_or_default()
}

struct ChatColorPlugin;

impl Guest for ChatColorPlugin {
    fn on_enable() {
        let config = load_config();
        let players = load_players();
        let count = players.len();
        // High + ignore_cancelled: runs after vanish (Low) and game-mode team/spectator/FAQ
        // handlers (Normal), and right before chat formatting (Highest), so color codes never leak
        // into MiniMessage/literal private channels or break plain-text matchers.
        events::register(EventKind::AsyncChat, Priority::High, true);
        events::register(EventKind::GuiClick, Priority::Normal, false);
        events::register(EventKind::MenuClose, Priority::Monitor, false);
        events::register(EventKind::PlayerQuit, Priority::Monitor, false);
        // Performance gate: mute GUI listeners until a player opens `/chatcolor`.
        events::set_listening(EventKind::GuiClick, false);
        events::set_listening(EventKind::MenuClose, false);

        *RUNTIME.lock() = Some(Runtime {
            config,
            players,
            open_guis: HashSet::new(),
        });
        log::log(
            log::Level::Info,
            &format!("[chatcolor] enabled ({count} saved player colors)"),
        );
    }

    fn on_disable() {
        if let Some(rt) = RUNTIME.lock().take() {
            save_players_snapshot(&rt.players);
        }
    }

    fn on_event(_handler: u32, mut event: Event) -> Event {
        match &mut event {
            Event::AsyncChat(ev) => {
                if ev.cancelled || ev.message.is_empty() {
                    return event;
                }
                let snapshot = {
                    let guard = RUNTIME.lock();
                    guard.as_ref().map(|rt| {
                        (
                            rt.config.clone(),
                            rt.players.get(&ev.player).cloned(),
                        )
                    })
                };
                let Some((config, saved)) = snapshot else {
                    return event;
                };
                if config.settings.ignore_symbol_prefixes
                    && ev.message.starts_with(['@', '!', '/'])
                {
                    return event;
                }
                if let Some(pc) = resolve_effective_color(&config, saved.as_ref(), |group| {
                    player::has_permission(&ev.player, &format!("chatcolor.group.{group}"))
                }) {
                    ev.message = apply_color_to_message(&ev.message, &pc, &config);
                }
            }
            Event::GuiClick(ev) => {
                if ev.kind != GuiKind::Simple {
                    return event;
                }
                let is_open = RUNTIME
                    .lock()
                    .as_ref()
                    .is_some_and(|rt| rt.open_guis.contains(&ev.player));
                if !is_open {
                    return event;
                }
                ev.result = GuiClickResult::Cancel;
                let uid = ev.player.clone();
                let slot = ev.slot;

                if (0..16).contains(&slot) {
                    let c = &COLORS[slot as usize];
                    if !has_color_perm(&uid, c) {
                        send_mm(
                            &ChatTarget::Player(uid),
                            &format!("{PREFIX}<red>No permission for {}.</red>", c.display),
                        );
                        return event;
                    }
                    let label = {
                        let mut guard = RUNTIME.lock();
                        let Some(rt) = guard.as_mut() else {
                            return event;
                        };
                        let already_active = rt.players.get(&uid).map_or(c.code == 'f', |p| {
                            p.color.len() == 1
                                && p.color.as_bytes()[0].eq_ignore_ascii_case(&(c.code as u8))
                        });
                        if already_active {
                            return event;
                        }
                        let entry = rt.players.entry(uid.clone()).or_default();
                        entry.color = c.code.to_string();
                        entry.display_label()
                    };
                    save_players_from_runtime();
                    send_mm(
                        &ChatTarget::Player(uid.clone()),
                        &format!("{PREFIX}Set your color to: <white>{label}</white>!"),
                    );
                    open_color_gui(&uid);
                } else if let Some(m) = MODIFIERS.iter().find(|m| m.slot == slot) {
                    if !has_modifier_perm(&uid, m) {
                        send_mm(
                            &ChatTarget::Player(uid),
                            &format!("{PREFIX}<red>No permission for {}.</red>", m.display),
                        );
                        return event;
                    }
                    {
                        let mut guard = RUNTIME.lock();
                        let Some(rt) = guard.as_mut() else {
                            return event;
                        };
                        let entry = rt.players.entry(uid.clone()).or_default();
                        if !entry.modifiers.remove(&m.code) {
                            entry.modifiers.insert(m.code);
                        }
                    }
                    save_players_from_runtime();
                    open_color_gui(&uid);
                } else if slot == 24 {
                    if !has_custom_perm(&uid, "rainbow") {
                        send_mm(
                            &ChatTarget::Player(uid),
                            &format!("{PREFIX}<red>No permission for Rainbow.</red>"),
                        );
                        return event;
                    }
                    {
                        let mut guard = RUNTIME.lock();
                        let Some(rt) = guard.as_mut() else {
                            return event;
                        };
                        if rt
                            .players
                            .get(&uid)
                            .is_some_and(|p| p.color.eq_ignore_ascii_case("rainbow"))
                        {
                            return event;
                        }
                        let entry = rt.players.entry(uid.clone()).or_default();
                        entry.color = "rainbow".to_string();
                    }
                    save_players_from_runtime();
                    send_mm(
                        &ChatTarget::Player(uid.clone()),
                        &format!("{PREFIX}Set your color to: <white>Rainbow</white>!"),
                    );
                    open_color_gui(&uid);
                } else if slot == 26 {
                    let changed = RUNTIME
                        .lock()
                        .as_mut()
                        .is_some_and(|rt| rt.players.remove(&uid).is_some());
                    if changed {
                        save_players_from_runtime();
                    }
                    send_mm(
                        &ChatTarget::Player(uid.clone()),
                        &format!("{PREFIX}Your color has been cleared."),
                    );
                    if changed {
                        open_color_gui(&uid);
                    }
                }
            }
            Event::MenuClose(ev) => {
                let removed = RUNTIME
                    .lock()
                    .as_mut()
                    .is_some_and(|rt| rt.open_guis.remove(&ev.player));
                if removed {
                    sync_gui_listeners();
                }
            }
            Event::PlayerQuit(ev) => {
                let removed = RUNTIME
                    .lock()
                    .as_mut()
                    .is_some_and(|rt| rt.open_guis.remove(&ev.player));
                if removed {
                    sync_gui_listeners();
                }
            }
            _ => {}
        }
        event
    }

    fn on_command(sender: CommandSender, label: String, args: Vec<String>) -> bool {
        if !matches!(label.to_ascii_lowercase().as_str(), "chatcolor" | "cc") {
            return false;
        }
        let target_chat = match sender.kind {
            SenderKind::Console => ChatTarget::Console,
            SenderKind::Player => ChatTarget::Player(
                sender
                    .player
                    .clone()
                    .unwrap_or_else(|| sender.name.clone()),
            ),
        };
        let sender_uid = sender.player.as_deref();
        let is_admin = sender.kind == SenderKind::Console
            || sender_uid.is_some_and(|u| {
                player::has_permission(u, "chatcolor.admin")
                    || server::get_player_info(u).is_some_and(|p| p.op)
            });

        if RUNTIME.lock().is_none() {
            return true;
        }

        if args.is_empty() {
            if let Some(uid) = sender_uid {
                let (opens_gui, cur) = {
                    let guard = RUNTIME.lock();
                    let Some(rt) = guard.as_ref() else {
                        return true;
                    };
                    (
                        rt.config.settings.command_opens_gui,
                        rt.players.get(uid).cloned().unwrap_or_default(),
                    )
                };
                if opens_gui {
                    open_color_gui(uid);
                } else {
                    send_mm(
                        &target_chat,
                        &format!("{PREFIX}Current color: <white>{}</white>", cur.display_label()),
                    );
                }
            } else {
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}<gray>Usage: /chatcolor <player> <color|default> [modifiers...] | reload</gray>"),
                );
            }
            return true;
        }

        let first = args[0].to_ascii_lowercase();
        match first.as_str() {
            "reload" => {
                if !is_admin {
                    send_mm(&target_chat, &format!("{PREFIX}<red>No permission.</red>"));
                    return true;
                }
                let new_cfg = load_config();
                if let Some(rt) = RUNTIME.lock().as_mut() {
                    rt.config = new_cfg;
                }
                send_mm(&target_chat, &format!("{PREFIX}Reloaded configs!"));
                return true;
            }
            "gui" => {
                if let Some(uid) = sender_uid {
                    open_color_gui(uid);
                }
                return true;
            }
            "available" => {
                let custom_names: Vec<String> = RUNTIME
                    .lock()
                    .as_ref()
                    .map(|rt| rt.config.custom_colors.keys().cloned().collect())
                    .unwrap_or_default();
                let mut names: Vec<String> = COLORS.iter().map(|c| c.name.to_string()).collect();
                names.extend(custom_names);
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}Colors: <white>{}</white>, rainbow, #RRGGBB", names.join(", ")),
                );
                return true;
            }
            "clear" | "reset" | "default" => {
                if let Some(uid) = sender_uid {
                    let changed = RUNTIME
                        .lock()
                        .as_mut()
                        .is_some_and(|rt| rt.players.remove(uid).is_some());
                    if changed {
                        save_players_from_runtime();
                    }
                    send_mm(&target_chat, &format!("{PREFIX}Your color has been cleared."));
                }
                return true;
            }
            _ => {}
        }

        // Check if first arg is another online player (`/chatcolor <player> <color> [modifiers...]`).
        let (target_uid, target_name, color_args, changing_other) =
            if args.len() >= 2
                && let Some(info) = server::get_player_info(&args[0])
            {
                let is_other = sender_uid != Some(info.uuid.as_str());
                if is_other
                    && !is_admin
                    && !sender_uid
                        .is_some_and(|u| player::has_permission(u, "chatcolor.change.others"))
                {
                    send_mm(&target_chat, &format!("{PREFIX}<red>No permission.</red>"));
                    return true;
                }
                (info.uuid, info.name, &args[1..], is_other)
            } else if let Some(uid) = sender_uid {
                (uid.to_string(), sender.name.clone(), &args[..], false)
            } else {
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}<red>Player '{}' is not online.</red>", args[0]),
                );
                return true;
            };

        let color_tok = &color_args[0];
        if matches!(
            color_tok.to_ascii_lowercase().as_str(),
            "clear" | "reset" | "default"
        ) {
            let changed = RUNTIME
                .lock()
                .as_mut()
                .is_some_and(|rt| rt.players.remove(&target_uid).is_some());
            if changed {
                save_players_from_runtime();
            }
            send_mm(
                &target_chat,
                &format!("{PREFIX}Cleared chat color for <white>{target_name}</white>."),
            );
            return true;
        }

        let is_custom = RUNTIME
            .lock()
            .as_ref()
            .is_some_and(|rt| rt.config.custom_colors.contains_key(color_tok));

        let new_color = if color_tok.eq_ignore_ascii_case("rainbow") {
            if !changing_other && !is_admin && !has_custom_perm(&target_uid, "rainbow") {
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}<red>No permission for rainbow.</red>"),
                );
                return true;
            }
            "rainbow".to_string()
        } else if let Some(hex) = parse_hex(color_tok) {
            if !changing_other && !is_admin && !has_hex_perm(&target_uid) {
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}<red>You don't have permission to use hex codes.</red>"),
                );
                return true;
            }
            hex
        } else if let Some(c) = find_color(color_tok) {
            if !changing_other && !is_admin && !has_color_perm(&target_uid, c) {
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}<red>No permission for {}.</red>", c.display),
                );
                return true;
            }
            c.code.to_string()
        } else if is_custom {
            if !changing_other && !is_admin && !has_custom_perm(&target_uid, color_tok) {
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}<red>No permission for custom color {color_tok}.</red>"),
                );
                return true;
            }
            color_tok.clone()
        } else {
            send_mm(
                &target_chat,
                &format!("{PREFIX}<red>Invalid color: <yellow>{color_tok}</yellow>.</red>"),
            );
            return true;
        };

        let mut mods = BTreeSet::new();
        for tok in &color_args[1..] {
            let Some(m) = find_modifier(tok) else {
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}<red>Invalid modifier: <yellow>{tok}</yellow>.</red>"),
                );
                return true;
            };
            if !changing_other && !is_admin && !has_modifier_perm(&target_uid, m) {
                send_mm(
                    &target_chat,
                    &format!("{PREFIX}<red>No permission for {}.</red>", m.display),
                );
                return true;
            }
            mods.insert(m.code);
        }

        let pc = PlayerColor {
            color: new_color,
            modifiers: mods,
        };
        let label = pc.display_label();
        let (changed, notify_others) = {
            let mut guard = RUNTIME.lock();
            let Some(rt) = guard.as_mut() else {
                return true;
            };
            let changed = if rt.players.get(&target_uid) != Some(&pc) {
                rt.players.insert(target_uid.clone(), pc);
                true
            } else {
                false
            };
            (changed, rt.config.settings.notify_others)
        };
        if changed {
            save_players_from_runtime();
        }

        if changing_other {
            send_mm(
                &target_chat,
                &format!("{PREFIX}Set <red>{target_name}</red>'s color to: <white>{label}</white>!"),
            );
            if notify_others {
                send_mm(
                    &ChatTarget::Player(target_uid),
                    &format!("{PREFIX}<red>{}</red> set your color to: <white>{label}</white>!", sender.name),
                );
            }
        } else {
            send_mm(
                &target_chat,
                &format!("{PREFIX}Set your color to: <white>{label}</white>!"),
            );
        }
        true
    }

    fn on_tab_complete(_sender: CommandSender, label: String, args: Vec<String>) -> Vec<String> {
        if !matches!(label.to_ascii_lowercase().as_str(), "chatcolor" | "cc") {
            return Vec::new();
        }
        let pfx = args
            .last()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let custom_names: Vec<String> = RUNTIME
            .lock()
            .as_ref()
            .map(|rt| rt.config.custom_colors.keys().cloned().collect())
            .unwrap_or_default();
        if args.len() <= 1 {
            let mut opts: Vec<String> = COLORS.iter().map(|c| c.name.to_string()).collect();
            opts.extend(custom_names);
            opts.extend(["rainbow", "default", "clear", "gui", "available", "reload"].map(str::to_string));
            opts.into_iter().filter(|o| o.to_ascii_lowercase().starts_with(&pfx)).collect()
        } else if args.len() == 2 && server::get_player_info(&args[0]).is_some() {
            let mut opts: Vec<String> = COLORS.iter().map(|c| c.name.to_string()).collect();
            opts.extend(custom_names);
            opts.extend(["rainbow", "default", "clear"].map(str::to_string));
            opts.into_iter().filter(|o| o.to_ascii_lowercase().starts_with(&pfx)).collect()
        } else {
            MODIFIERS
                .iter()
                .map(|m| m.name.to_string())
                .filter(|m| m.starts_with(&pfx))
                .collect()
        }
    }

    fn on_task(_task_id: u32) {}
}

bindings::export!(ChatColorPlugin with_types_in bindings);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_solid_hex_and_rainbow_colors_with_section_codes() {
        let cfg = Config::default();

        let pc = PlayerColor {
            color: "c".to_string(),
            modifiers: BTreeSet::from(['l']),
        };
        assert_eq!(apply_color_to_message("hello", &pc, &cfg), "§c§lhello");

        let hex = PlayerColor {
            color: "#FF8800".to_string(),
            modifiers: BTreeSet::new(),
        };
        assert_eq!(apply_color_to_message("hi", &hex, &cfg), "§#FF8800hi");

        let rb = PlayerColor {
            color: "rainbow".to_string(),
            modifiers: BTreeSet::new(),
        };
        assert_eq!(apply_color_to_message("ab c", &rb, &cfg), "§ca§6b §ec");
    }

    #[test]
    fn parses_named_hex_modifiers_custom_and_multibyte_safely() {
        let mut custom = BTreeMap::new();
        custom.insert("fire".to_string(), "&c,&6,&e".to_string());

        assert_eq!(parse_color_spec("gold", &custom).color, "6");
        assert_eq!(parse_color_spec("rainbow", &custom).color, "rainbow");
        assert_eq!(parse_color_spec("fire", &custom).color, "fire");

        let hex_mod = parse_color_spec("#ff8800&l&o", &custom);
        assert_eq!(hex_mod.color, "#FF8800");
        assert_eq!(hex_mod.modifiers, BTreeSet::from(['l', 'o']));

        let named_mod = parse_color_spec("aqua bold italic", &custom);
        assert_eq!(named_mod.color, "b");
        assert_eq!(named_mod.modifiers, BTreeSet::from(['l', 'o']));

        // Multi-byte UTF-8 after `&#` or `§#` must never panic.
        let _ = parse_color_spec("&#日本語テスト", &custom);
        let _ = parse_color_spec("§#🎉🎉🎉", &custom);
    }

    #[test]
    fn force_group_colors_controls_precedence_between_group_and_personal() {
        let mut cfg = Config::default();
        cfg.group_colors.insert("vip".to_string(), "gold".to_string());
        cfg.settings.default_color = "&7".to_string();
        let personal = PlayerColor {
            color: "a".to_string(),
            modifiers: BTreeSet::new(),
        };

        // force_group_colors = true: group beats personal.
        cfg.settings.force_group_colors = true;
        let forced = resolve_effective_color(&cfg, Some(&personal), |g| g == "vip").unwrap();
        assert_eq!(forced.color, "6");

        // force_group_colors = false: personal beats group, but group still beats default!
        cfg.settings.force_group_colors = false;
        let kept_personal = resolve_effective_color(&cfg, Some(&personal), |g| g == "vip").unwrap();
        assert_eq!(kept_personal.color, "a");
        let fallback_group = resolve_effective_color(&cfg, None, |g| g == "vip").unwrap();
        assert_eq!(fallback_group.color, "6");
        let fallback_default = resolve_effective_color(&cfg, None, |_| false).unwrap();
        assert_eq!(fallback_default.color, "7");
    }
}
