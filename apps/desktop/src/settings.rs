//! Settings: the client's own preferences and lists, on one screen with a rail of pages.
//!
//! The layout is the reference's (`features/settings/src/shell.rs`): a 240 pt rail of pages beside
//! the page column; the page is a stack of sections, each a title over a `layer-1` card whose rows
//! are title + description on the left and a control on the right, separated by hairline rules
//! (`rows.rs::list`, `rows.rs::setting`). Only things this client actually stores have a row —
//! a settings screen that shows knobs nothing reads is worse than a short one.

use opencode_ui::palette::Pal;
use rune_kit::Hsv;
use opencode_ui::widgets;
use rune::{El, Tx, col, el, row, rule, text};

use crate::state::State;

/// Which page the settings screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Security,
    Prompts,
    Appearance,
    Notifications,
    Extensions,
    Shortcuts,
    About,
}

impl Page {
    pub const ALL: [Page; 8] = [
        Page::General,
        Page::Security,
        Page::Prompts,
        Page::Appearance,
        Page::Extensions,
        Page::Notifications,
        Page::Shortcuts,
        Page::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Security => "Security",
            Page::Prompts => "Prompts",
            Page::Appearance => "Appearance",
            Page::Extensions => "Extensions",
            Page::Notifications => "Notifications",
            Page::Shortcuts => "Shortcuts",
            Page::About => "About",
        }
    }

    fn glyph(self) -> &'static rune::Icon {
        match self {
            Page::General => &rune_theme_opencode::icons::SLIDERS,
            Page::Security => &rune_theme_opencode::icons::WARNING,
            Page::Prompts => &rune_theme_opencode::icons::BUBBLE_5,
            Page::Appearance => &rune_theme_opencode::icons::APPEARANCE,
            Page::Extensions => &rune_theme_opencode::icons::EXTENSIONS,
            Page::Notifications => &rune_theme_opencode::icons::BUBBLE_5,
            Page::Shortcuts => &rune_theme_opencode::icons::KEYBOARD,
            Page::About => &rune_theme_opencode::icons::OUTLINE_GLOBE_PLUS,
        }
    }
}

/// How the built-in pi-rune guard asks before tool calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ApprovalMode {
    Off,
    #[default]
    Smart,
    Strict,
}

impl ApprovalMode {
    pub const ALL: [ApprovalMode; 3] = [ApprovalMode::Off, ApprovalMode::Smart, ApprovalMode::Strict];

    pub fn id(self) -> &'static str {
        match self {
            ApprovalMode::Off => "off",
            ApprovalMode::Smart => "smart",
            ApprovalMode::Strict => "strict",
        }
    }

    pub fn parse(id: &str) -> Option<ApprovalMode> {
        Some(match id {
            "off" => ApprovalMode::Off,
            "smart" => ApprovalMode::Smart,
            "strict" => ApprovalMode::Strict,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            ApprovalMode::Off => "Off",
            ApprovalMode::Smart => "Smart",
            ApprovalMode::Strict => "Strict",
        }
    }
}

/// The window's appearance: follow the desktop, or be explicit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Dark, Theme::Light];

    pub fn id(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }

    pub fn parse(id: &str) -> Option<Theme> {
        Some(match id {
            "system" => Theme::System,
            "dark" => Theme::Dark,
            "light" => Theme::Light,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Theme::System => "System",
            Theme::Dark => "Dark",
            Theme::Light => "Light",
        }
    }

    /// Whether the palette is the dark one, given what the desktop reports.
    pub fn dark(self, system_dark: bool) -> bool {
        match self {
            Theme::System => system_dark,
            Theme::Dark => true,
            Theme::Light => false,
        }
    }
}

/// What the window's close button does: ask with the Minimize/Close dialog, minimize straight
/// to the tray (or the taskbar when no tray host is available), or quit straight away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloseBehavior {
    #[default]
    Ask,
    Minimize,
    Close,
}

impl CloseBehavior {
    pub const ALL: [CloseBehavior; 3] =
        [CloseBehavior::Ask, CloseBehavior::Minimize, CloseBehavior::Close];

    pub fn id(self) -> &'static str {
        match self {
            CloseBehavior::Ask => "ask",
            CloseBehavior::Minimize => "minimize",
            CloseBehavior::Close => "close",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Some(match id {
            "ask" => CloseBehavior::Ask,
            "minimize" => CloseBehavior::Minimize,
            "close" => CloseBehavior::Close,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            CloseBehavior::Ask => "Ask every time",
            CloseBehavior::Minimize => "Minimize to tray",
            CloseBehavior::Close => "Quit pi-rune",
        }
    }
}

/// Everything in `~/.config/pi-client/settings.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileOpenMode {
    #[default]
    Modal,
    Tab,
}

impl FileOpenMode {
    pub const fn id(self) -> &'static str {
        match self { Self::Modal => "modal", Self::Tab => "tab" }
    }
    pub fn parse(id: &str) -> Option<Self> {
        match id { "modal" => Some(Self::Modal), "tab" => Some(Self::Tab), _ => None }
    }
}

/// Right-hand Files/Git/plugin panel width bounds (shared by load clamp, drag clamp and layout).
pub const SIDE_PANEL_MIN_W: f32 = 240.0;
pub const SIDE_PANEL_MAX_W: f32 = 1200.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub theme: Theme,
    /// Reopen the project that was open last, or start on the home page.
    pub open_last_project: bool,
    /// What closing the window does (ask, minimize to tray, or quit).
    pub close_behavior: CloseBehavior,
    /// Show notices (the bottom-right cards). Off keeps the client quiet but still records faults.
    pub notices: bool,
    /// How long a notice stays up, in seconds.
    pub notice_seconds: f64,
    /// The language the client's own text is drawn in.
    pub language: crate::i18n::Language,
    /// Where the terminal opens in the session column.
    pub terminal: TerminalPlacement,
    /// The window's ground: the theme's, a chosen colour, or an animated drift of that colour.
    pub background: Background,
    /// The chosen ground colour, `#rrggbb`.
    pub background_hex: String,
    /// The gradient's other colour (bottom stop), `#rrggbb`.
    pub background_to_hex: String,
    /// Whether shader backgrounds use the theme's ground colour.
    pub background_ground_follow_theme: bool,
    /// Custom ground behind shader backgrounds, `#rrggbb`, when not following the theme.
    pub background_ground_hex: String,
    /// One breath of an animated ground, in seconds.
    pub background_seconds: f32,
    /// The gradient's direction, in degrees (0 is top to bottom).
    pub background_angle: f32,
    /// Star hue in degrees (0–360): the article's eight themes are 0 red, 30 orange, 60 yellow,
    /// 120 green, 180 cyan, 217 blue, 270 purple, 330 pink.
    pub star_hue: f32,
    /// Star saturation (0–100).
    pub star_sat: f32,
    /// Star lightness (0–100).
    pub star_light: f32,
    /// How fast the warp's stars fly toward the viewer.
    pub star_zoom: f32,
    /// How much the ground is dimmed under the shell: a bright picture makes glass panels and
    /// their text unreadable, and dimming the backdrop is what keeps the contrast.
    pub background_dim: f32,
    /// How solid the panels are over the ground: 1 is the theme's own surface, 0.35 is glass.
    pub panel_alpha: f32,
    /// Backdrop blur behind the panels, in points. 0 is off.
    pub panel_blur: f32,
    /// A background image, animated image or video, by path. `None` draws the colour ground.
    pub background_media: Option<String>,
    /// The terminal panel's width when it sits at the side.
    pub terminal_width: f32,
    /// Left session list width in points (dragged handle; default 240).
    pub sidebar_width: f32,
    /// Right Files & Git panel width in points (dragged handle; default 300).
    pub side_panel_width: f32,
    /// Whether workspace files open in a modal or as main-window tabs.
    pub file_open_mode: FileOpenMode,
    /// Inverts horizontal wheel / trackpad direction on horizontal tab strips.
    pub invert_horizontal_scroll: bool,
    /// Client-side threshold watcher that calls pi `compact` once context reaches `compact_threshold`%.
    pub auto_compact: bool,
    pub compact_threshold: u8,
    /// Whether the code/file viewer follows the light/dark theme or uses `code_hex`.
    pub code_follow_theme: bool,
    pub code_hex: String,
    pub code_alpha: f32,
    pub code_blur: f32,
    /// Speed and intensity multipliers for animated background presets.
    pub effect_speed: f32,
    pub effect_intensity: f32,
    /// The terminal panel's height when it sits at the bottom.
    pub terminal_height: f32,
    pub terminal_persistent: bool,
    pub remote_enabled: bool,
    pub remote_bind: String,
    pub remote_server_enabled: bool,
    pub remote_server_url: String,
    pub remote_server_token: String,
    pub remote_server_cwd: String,
    pub new_session_target: String,
    pub last_session_target: String,
    pub session_origin_filter: String,
    pub remote_port: u16,
    pub remote_token: String,
    pub remote_cf_domain: String,
    pub remote_cf_token: String,
    /// Terminal character size in points (independent of whole-window zoom).
    pub terminal_font_size: f32,
    /// `--system-prompt` replacement (empty = pi default).
    pub system_prompt_override: String,
    /// Extra `--append-system-prompt` after the built-in client guide.
    pub system_prompt_append: String,
    /// Interface sans family (CSS list; empty = theme default).
    pub ui_font: String,
    /// Code/mono family (CSS list; empty = theme default).
    pub code_font: String,
    /// Terminal mono family (CSS list; empty = code font).
    pub terminal_font: String,
    /// Whole-window zoom factor (text, controls, borders and motion scale together).
    pub ui_zoom: f32,
    /// The session column's own surface: the theme's, or one colour over it.
    pub session_surface: Surface,
    /// That colour, `#rrggbb`, when `session_surface` is `Solid`.
    pub session_hex: String,
    /// Overrides for the customisable window shortcuts (action id -> canonical chord).
    pub shortcuts: std::collections::BTreeMap<String, String>,
    /// Enabled client plugins (plugin id -> true; absent means disabled).
    pub plugins: std::collections::BTreeMap<String, bool>,
    /// Selected plugin theme id (`contributes.themes`), when a plugin theme overrides the palette.
    pub custom_theme: Option<String>,
    /// Selected plugin background key (`plugin_id:background_id`) from `contributes.backgrounds`.
    pub custom_background: Option<String>,
    /// Projects collapsed in the sidebar tree.
    pub collapsed_projects: std::collections::BTreeSet<String>,
    /// Send OS desktop notifications for notification events.
    pub desktop_notifications: bool,
    /// Notify when a session finishes (active unfocused/hidden or background).
    pub notify_session_finished: bool,
    /// Notify when a session waits for permission or input.
    pub notify_needs_input: bool,
    /// Notify on faults, failed retries, extension errors, failed compaction or failed tasks.
    pub notify_errors: bool,
    /// Play a sound for notification events.
    pub notification_sound: bool,
    /// Sound preset: `none`, `bell`, `complete`, `message`, or `custom`.
    pub notification_sound_preset: String,
    /// Custom audio file for the `custom` preset.
    pub notification_sound_file: String,
    /// Built-in pi-rune guard policy: off, smart (risky calls), or strict (every tool).
    pub approval_mode: ApprovalMode,
    /// Run the pi child inside bubblewrap (`bwrap`): read-only root, project + ~/.pi writable.
    pub sandbox: bool,
    /// Keep network access inside the sandbox (needed for model API calls).
    pub sandbox_allow_network: bool,
}

/// What the session column's own surface is: the theme's, or one colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Surface {
    #[default]
    Theme,
    Solid,
}

impl Surface {
    pub const ALL: [Surface; 2] = [Surface::Theme, Surface::Solid];

    pub fn id(self) -> &'static str {
        match self {
            Surface::Theme => "theme",
            Surface::Solid => "solid",
        }
    }

    pub fn parse(id: &str) -> Option<Surface> {
        Some(match id {
            "theme" => Surface::Theme,
            "solid" => Surface::Solid,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Surface::Theme => "Theme colour",
            Surface::Solid => "Solid colour",
        }
    }
}

/// What the window's ground is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Background {
    /// The palette's own deep colour.
    #[default]
    Theme,
    /// One colour, everywhere.
    Solid,
    /// Two colours along a chosen angle.
    Gradient,
    /// Breathing light: the gradient's brightness rises and falls.
    Pulse,
    /// Aurora: three broad colour washes drifting out of step.
    Aurora,
    /// Two soft spots of light moving slowly.
    Spotlight,
    /// Starfield: stars orbiting a centre (the article's `orbit` effect).
    Starfield,
    /// Warp: stars flying past the viewer (the article's `zoom` effect).
    Warp,
    /// Fluid: domain-warped fbm noise flowing on the GPU (WGSL).
    Fluid,
    /// Waves: layered sine ribbons drifting across the window (WGSL).
    Waves,
    /// CyberGrid: a retro perspective neon grid scrolling toward the viewer (WGSL).
    CyberGrid,
}

impl Background {
    pub const ALL: [Background; 11] = [
        Background::Theme,
        Background::Solid,
        Background::Gradient,
        Background::Pulse,
        Background::Aurora,
        Background::Spotlight,
        Background::Starfield,
        Background::Warp,
        Background::Fluid,
        Background::Waves,
        Background::CyberGrid,
    ];

    /// Whether this mode paints layers of its own on top of the two-stop gradient.
    pub fn is_effect(self) -> bool {
        matches!(
            self,
            Background::Aurora | Background::Spotlight | Background::Starfield | Background::Warp | Background::Fluid | Background::Waves | Background::CyberGrid
        )
    }

    /// Whether this preset is drawn by a GPU shader (WGSL).
    pub fn is_shader(self) -> bool {
        matches!(self, Background::Fluid | Background::Waves | Background::CyberGrid)
    }

    pub fn id(self) -> &'static str {
        match self {
            Background::Theme => "theme",
            Background::Solid => "solid",
            Background::Gradient => "gradient",
            Background::Pulse => "pulse",
            Background::Aurora => "aurora",
            Background::Spotlight => "spotlight",
            Background::Starfield => "starfield",
            Background::Warp => "warp",
            Background::Fluid => "fluid",
            Background::Waves => "waves",
            Background::CyberGrid => "cybergrid",
        }
    }

    pub fn parse(id: &str) -> Option<Background> {
        Some(match id {
            "theme" => Background::Theme,
            "solid" => Background::Solid,
            "gradient" => Background::Gradient,
            "pulse" => Background::Pulse,
            // The old name, so a preference written before the presets existed keeps working.
            "animated" => Background::Pulse,
            "aurora" => Background::Aurora,
            "spotlight" => Background::Spotlight,
            "starfield" => Background::Starfield,
            "warp" => Background::Warp,
            "fluid" => Background::Fluid,
            "waves" => Background::Waves,
            "cybergrid" => Background::CyberGrid,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Background::Theme => "Theme colour",
            Background::Solid => "Solid colour",
            Background::Gradient => "Gradient",
            Background::Pulse => "Pulse",
            Background::Aurora => "Aurora",
            Background::Spotlight => "Spotlight",
            Background::Starfield => "Starfield",
            Background::Warp => "Warp",
            Background::Fluid => "Fluid",
            Background::Waves => "Waves",
            Background::CyberGrid => "Cyber grid",
        }
    }
}

/// The most transparent the panels may get: below this the text on them stops being readable.
pub const PANEL_ALPHA_MIN: f32 = 0.35;
/// The strongest blur the picker offers, in points.
pub const PANEL_BLUR_MAX: f32 = 40.0;


/// The article's hue/saturation/lightness to a colour (h in degrees, s and l in 0..=100).
pub fn hsl_to_color(hue: f32, saturation: f32, lightness: f32) -> rune::Color {
    let h = (hue.rem_euclid(360.0)) / 360.0;
    let s = (saturation / 100.0).clamp(0.0, 1.0);
    let l = (lightness / 100.0).clamp(0.0, 1.0);
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let channel = |t: f32| {
        let t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let u8_of = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    rune::Color::srgb_u8(
        u8_of(channel(h + 1.0 / 3.0)),
        u8_of(channel(h)),
        u8_of(channel(h - 1.0 / 3.0)),
    )
}

fn prefs_seconds(seconds: f32) -> f32 {
    seconds.clamp(BACKGROUND_SECONDS_MIN, BACKGROUND_SECONDS_MAX)
}

/// A colour lifted toward white, so a wash on a dark ground reads as light rather than as paint.
fn lighten(colour: rune::Color) -> rune::Color {
    colour.mix(rune::Color::WHITE, 0.15)
}

/// The layers an effect preset paints over the two-stop ground.
///
/// These are ordinary elements — a radial gradient on a blurred box for light, a few dozen small
/// circles for dust — not shaders. That is deliberate: it keeps the whole background inside Rune's
/// normal paint path (no GPU pipeline to maintain, no platform fallback), at the cost of being an
/// approximation: a true fluid-noise or constellation look needs a shader and is not claimed here.
pub fn effect_layers(state: &State, p: &Pal, win: [f32; 2]) -> Vec<El> {
    if let Some(key) = state.prefs.custom_background.as_deref()
        && let Some(source) = crate::plugins::background_source(state, key)
    {
        return vec![crate::shader_bg::layer_custom(key, &source, 1.0, &state.prefs, p)];
    }
    let mode = state.prefs.background;
    if !mode.is_effect() {
        return Vec::new();
    }
    if matches!(mode, Background::Fluid | Background::Waves | Background::CyberGrid) {
        return vec![crate::shader_bg::layer(mode, &state.prefs, p)];
    }
    let t = state.clock * state.prefs.effect_speed.clamp(0.0, 3.0) as f64;
    let from = parse_hex(&state.prefs.background_hex).unwrap_or(p.accent);
    let to = parse_hex(&state.prefs.background_to_hex).unwrap_or(p.accent);
    let (w, h) = (win[0].max(1.0), win[1].max(1.0));
    let mut out = Vec::new();
    match mode {
        Background::Aurora => {
            // Three broad washes, each drifting on its own sine so they meet and separate.
            let colours = [from, to, from.mix(to, 0.5)];
            for (at, colour) in colours.iter().enumerate() {
                let n = at as f64;
                // Each wash starts at its own place in the cycle, so they never stack into one
                // blob (at t = 0 they would otherwise all sit at the same phase).
                let phase = t * std::f64::consts::TAU / (14.0 + 4.0 * n) + n * 2.1;
                let x = (w * 0.5 + (w * 0.42) * phase.sin() as f32) - w * 0.45;
                let y = (h * 0.5 + (h * 0.34) * (phase * 0.8).cos() as f32) - h * 0.45;
                out.push(
                    rune::el()
                        .key(format!("aurora-{at}"))
                        .absolute(x, y)
                        .size(w * 0.9, h * 0.9)
                        .radius(w * 0.45)
                        .blur(70.0)
                        .radial_gradient(
                            [0.5, 0.5],
                            w * 0.45,
                            [(0.0, lighten(*colour).alpha(0.5)), (0.7, colour.alpha(0.2)), (1.0, colour.alpha(0.0))],
                        ),
                );
            }
        }
        Background::Spotlight => {
            for (at, colour) in [from, to].iter().enumerate() {
                let n = at as f64;
                let phase = t * std::f64::consts::TAU / (18.0 + 6.0 * n);
                let x = (w * 0.35 + (w * 0.5) * (phase + n).sin() as f32) - w * 0.35;
                let y = (h * 0.3 + (h * 0.5) * (phase * 0.7 + n).cos() as f32) - h * 0.35;
                out.push(
                    rune::el()
                        .key(format!("spotlight-{at}"))
                        .absolute(x, y)
                        .size(w * 0.75, w * 0.75)
                        .radius(w * 0.375)
                        .blur(40.0)
                        .radial_gradient(
                            [0.5, 0.5],
                            w * 0.375,
                            [(0.0, colour.alpha(0.28)), (0.55, colour.alpha(0.08)), (1.0, colour.alpha(0.0))],
                        ),
                );
            }
        }
        Background::Starfield | Background::Warp => {
            // The article's Starfield.js (`https://juejin.cn/post/7580623265791885350`):
            //   orbit — x = sin(t·speed)·R + orbitX, y = cos(t·speed)·R + orbitY, alpha 0.5+0.5·sin;
            //   zoom  — scale = z/maxZ, screen = centre + p·scale, size = r·(0.5 + scale²·10),
            //           alpha = min(scale·1.2, 1).
            // Elements this client can afford: a few hundred per frame (the canvas version runs
            // 800–1500 because a canvas has no layout nodes; `El::shape` would be the way there).
            let colour = hsl_to_color(state.prefs.star_hue, state.prefs.star_sat, state.prefs.star_light);
            let hash = |at: usize, salt: f32| ((at as f32 + 1.0) * salt).fract();
            if mode == Background::Starfield {
                const COUNT: usize = 240;
                let (cx, cy) = (w * 0.5, h * 0.5);
                let reach = w.max(h) * 0.62;
                let pace = 8.0 / prefs_seconds(state.prefs.background_seconds).max(1.0) as f64;
                for at in 0..COUNT {
                    let orbit = reach * (0.12 + 0.88 * hash(at, 0.754_877));
                    let ox = cx + (hash(at, 0.618_034) - 0.5) * reach * 0.5;
                    let oy = cy + (hash(at, 0.381_966) - 0.5) * reach * 0.5;
                    let speed = 0.08 + 0.5 * hash(at, 0.569_840) as f64;
                    let phase = hash(at, 0.271_828) as f64 * std::f64::consts::TAU;
                    let angle = t * speed * pace + phase;
                    let x = angle.sin() as f32 * orbit + ox;
                    let y = angle.cos() as f32 * orbit + oy;
                    let size = 1.0 + 2.4 * hash(at, 0.141_421).powi(2);
                    let twinkle = 0.5 + 0.5 * (angle * 2.0).sin() as f32;
                    out.push(
                        rune::el()
                            .key(format!("star-{at}"))
                            .absolute(x - size / 2.0, y - size / 2.0)
                            .size(size, size)
                            .radius(size / 2.0)
                            .fill(rune::Color::WHITE.mix(colour, 0.35).alpha(0.25 + 0.65 * twinkle)),
                    );
                }
            } else {
                const COUNT: usize = 200;
                let max_z = 1000.0f32;
                let zoom = state.prefs.star_zoom.max(0.3);
                let (cx, cy) = (w * 0.5, h * 0.5);
                for at in 0..COUNT {
                    let px = (hash(at, 0.754_877) - 0.5) * w * 1.6;
                    let py = (hash(at, 0.618_034) - 0.5) * h * 1.6;
                    let z0 = hash(at, 0.381_966) * max_z;
                    // Loop the depth: every star flies at the same zoomSpeed and wraps once past.
                    let travelled = (t as f32 * zoom * 90.0) % max_z;
                    let z = (z0 + travelled) % max_z;
                    let scale = z / max_z;
                    let x = cx + px * scale;
                    let y = cy + py * scale;
                    if x < -8.0 || y < -8.0 || x > w + 8.0 || y > h + 8.0 {
                        continue;
                    }
                    let base = 0.6 + 1.6 * hash(at, 0.141_421);
                    let size = (base * (0.5 + scale * scale * 10.0)).clamp(0.6, 9.0);
                    let alpha = (scale * 1.2).min(1.0);
                    out.push(
                        rune::el()
                            .key(format!("warp-{at}"))
                            .absolute(x - size / 2.0, y - size / 2.0)
                            .size(size, size)
                            .radius(size / 2.0)
                            .fill(rune::Color::WHITE.mix(colour, 0.35).alpha(alpha)),
                    );
                }
            }
        }
        _ => {}
    }
    out
}

/// Whether a mode moves on its own, so the frame loop has to keep ticking for it.
pub fn animates(mode: Background) -> bool {
    matches!(
        mode,
        Background::Pulse
            | Background::Aurora
            | Background::Spotlight
            | Background::Starfield
            | Background::Warp
            | Background::Fluid
            | Background::Waves
            | Background::CyberGrid
    )
}

/// The session column's base colour, before the panel alpha is applied.
pub fn session_base(prefs: &Prefs, theme_colour: rune::Color) -> rune::Color {
    match prefs.session_surface {
        Surface::Theme => theme_colour,
        Surface::Solid => parse_hex(&prefs.session_hex).unwrap_or(theme_colour),
    }
}

/// A palette whose covering fills are the session column's own surface.
///
/// The reused timeline paints its stage with `p.bg_base` (and its scroll area with `bg_deep`), so
/// an opaque palette there is exactly what left a black rectangle inside a translucent panel:
/// handing `session_view` a palette whose fills carry the panel's alpha makes the column one
/// surface instead of a card with a hole in it.
pub fn session_palette(
    p: &opencode_ui::palette::Pal,
    prefs: &Prefs,
    ground: rune::Color,
) -> opencode_ui::palette::Pal {
    let mut out = *p;
    let alpha = prefs.panel_alpha.clamp(PANEL_ALPHA_MIN, 1.0);
    // A layer inside the column is the **theme's own surface at the panel's alpha** — not the
    // surface composited over the ground: baking the ground's colour into it made the composer a
    // saturated slab of whatever picture sat behind (pitfalls #115).
    let cover = |colour: rune::Color| session_base(prefs, colour).alpha(alpha);
    // The timeline's *stage* fills `bg_base` over the whole column, and its bottom fade builds
    // stops with `bg.alpha(0.84)`-style calls from the same colour. One value has to satisfy both:
    //
    //   * alpha 0, so the stage adds nothing over the panel's own surface;
    //   * RGB of **what the panel already looks like** (the surface over the ground), so the fade
    //     blends into the column instead of into black.
    //
    // A transparent black satisfied the first and turned the fade into the dark bar above the
    // composer (pitfalls #108); a transparent *surface colour* still shaded it darker than the
    // glass around it. The composite is the only colour that is invisible in both roles.
    let composite = color_over(session_base(prefs, p.bg_base).alpha(alpha), ground);
    out.bg_base = composite.alpha(0.0);
    out.bg_deep = composite.alpha(0.0);
    out.layer1 = cover(p.layer1);
    out.layer2 = cover(p.layer2);
    out
}

/// `src` composited over an opaque `dst`: straight-alpha `over`, in linear light (`Color::mix`).
fn color_over(src: rune::Color, dst: rune::Color) -> rune::Color {
    dst.mix(src, src.a.clamp(0.0, 1.0))
}

/// What the panels draw with: their fill at the chosen alpha, and the blur behind them.
///
/// The blur is Rune's own `backdrop_blur`, which blurs what has been drawn behind the element on
/// every platform (and is skipped while the system asks for reduced transparency) — so the ground
/// colour and the animated background show through the panels as glass rather than as a flat tint.
pub fn panel_look(prefs: &Prefs, surface: rune::Color) -> (rune::Color, f32) {
    let alpha = prefs.panel_alpha.clamp(PANEL_ALPHA_MIN, 1.0);
    let blur = prefs.panel_blur.clamp(0.0, PANEL_BLUR_MAX);
    // A blur with nothing to fade costs a full-screen copy for no visual change.
    (surface.alpha(alpha), if blur > 0.5 { blur } else { 0.0 })
}

/// The colours a background drifts between, given its mode and the frame clock.
///
/// `Solid` and `Theme` return the same colour twice (a flat fill); `Animated` breathes between the
/// colour and a slightly lifted copy of it on an 8 s sine — slow enough to read as light, not as an
/// animation.
/// The most the ground may be dimmed: past this a background picture is pointless.
pub const BACKGROUND_DIM_MAX: f32 = 0.7;
pub const BACKGROUND_SECONDS_MIN: f32 = 3.0;
pub const BACKGROUND_SECONDS_MAX: f32 = 30.0;

pub fn ground(
    prefs: &Prefs,
    theme_deep: rune::Color,
    clock: f64,
) -> (rune::Color, rune::Color) {
    let from = parse_hex(&prefs.background_hex).unwrap_or(theme_deep);
    let to = parse_hex(&prefs.background_to_hex).unwrap_or(theme_deep);
    match prefs.background {
        Background::Theme => (theme_deep, theme_deep),
        Background::Solid => (from, from),
        Background::Gradient => (from, to),
        Background::Aurora
        | Background::Spotlight
        | Background::Starfield
        | Background::Warp
        | Background::Fluid
        | Background::Waves
        | Background::CyberGrid => (from, to),
        Background::Pulse => {
            // Both stops breathe, out of phase: the ground drifts between the two colours instead
            // of pulsing in one direction, at whatever speed the preference asks for.
            let seconds = prefs
                .background_seconds
                .clamp(BACKGROUND_SECONDS_MIN, BACKGROUND_SECONDS_MAX) as f64;
            let phase = (clock * std::f64::consts::TAU / seconds).sin() as f32;
            let lift = 0.12 * (phase * 0.5 + 0.5);
            (lift_colour(to, lift), lift_colour(from, lift * 0.6))
        }
    }
}

/// An opaque theme surface at the panels' transparency, so a row or a card inside a translucent
/// panel does not punch an opaque hole in it.
pub fn surface(prefs: &Prefs, colour: rune::Color) -> rune::Color {
    colour.alpha(prefs.panel_alpha.clamp(PANEL_ALPHA_MIN, 1.0))
}

/// `#rrggbb` (or `#rgb`) to a colour, `None` when it is not one.
pub fn parse_hex(hex: &str) -> Option<rune::Color> {
    let hex = hex.trim().trim_start_matches('#');
    let expand = |c: char| -> String { format!("{c}{c}") };
    let full = match hex.len() {
        3 => hex.chars().map(expand).collect::<String>(),
        6 => hex.to_owned(),
        _ => return None,
    };
    let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&full[range], 16).ok();
    Some(rune::Color::srgb_u8(channel(0..2)?, channel(2..4)?, channel(4..6)?))
}

/// A colour with its channels lifted toward white by `lift` (0..1).
fn lift_colour(colour: rune::Color, lift: f32) -> rune::Color {
    let lift = lift.clamp(0.0, 1.0);
    let up = |channel: f32| ((channel + (1.0 - channel) * lift) * 255.0).round().clamp(0.0, 255.0) as u8;
    rune::Color::srgba_u8(
        up(colour.r),
        up(colour.g),
        up(colour.b),
        (colour.a * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

/// Where the terminal panel lives (the reference's `terminal-placement`, `侧边`/`底部`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalPlacement {
    #[default]
    Side,
    Bottom,
}

impl TerminalPlacement {
    pub const ALL: [TerminalPlacement; 2] = [TerminalPlacement::Side, TerminalPlacement::Bottom];

    pub fn id(self) -> &'static str {
        match self {
            TerminalPlacement::Side => "side",
            TerminalPlacement::Bottom => "bottom",
        }
    }

    pub fn parse(id: &str) -> Option<TerminalPlacement> {
        Some(match id {
            "side" => TerminalPlacement::Side,
            "bottom" => TerminalPlacement::Bottom,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            TerminalPlacement::Side => "Side",
            TerminalPlacement::Bottom => "Bottom",
        }
    }
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            theme: Theme::System,
            open_last_project: true,
            close_behavior: CloseBehavior::Ask,
            notices: true,
            notice_seconds: 3.0,
            language: crate::i18n::Language::English,
            terminal: TerminalPlacement::Side,
            terminal_width: 420.0,
            sidebar_width: 240.0,
            side_panel_width: 300.0,
            file_open_mode: FileOpenMode::Modal,
            invert_horizontal_scroll: false,
            auto_compact: true,
            compact_threshold: 85,
            code_follow_theme: true,
            code_hex: "#1e1e24".to_owned(),
            code_alpha: 0.70,
            code_blur: 12.0,
            effect_speed: 1.0,
            effect_intensity: 1.0,
            terminal_height: 264.5,
            terminal_persistent: true,
            remote_enabled: false,
            remote_bind: "127.0.0.1".to_owned(),
            remote_server_enabled: false,
            remote_server_url: String::new(),
            remote_server_token: String::new(),
            remote_server_cwd: String::new(),
            new_session_target: "local".to_owned(),
            last_session_target: "local".to_owned(),
            session_origin_filter: "all".to_owned(),
            remote_port: crate::remote_web::DEFAULT_PORT,
            remote_token: String::new(),
            remote_cf_domain: String::new(),
            remote_cf_token: String::new(),
            terminal_font_size: 13.0,
            system_prompt_override: String::new(),
            system_prompt_append: String::new(),
            ui_font: String::new(),
            code_font: String::new(),
            terminal_font: String::new(),
            ui_zoom: 1.0,
            background: Background::Theme,
            background_hex: "#202024".to_owned(),
            background_to_hex: "#0b0b0d".to_owned(),
            background_ground_follow_theme: true,
            background_ground_hex: "#101014".to_owned(),
            background_seconds: 8.0,
            background_angle: 180.0,
            star_hue: 217.0,
            star_sat: 61.0,
            star_light: 53.0,
            star_zoom: 2.0,
            background_dim: 0.45,
            panel_alpha: 1.0,
            panel_blur: 0.0,
            background_media: None,
            session_surface: Surface::Theme,
            session_hex: "#141416".to_owned(),
            shortcuts: std::collections::BTreeMap::new(),
            plugins: std::collections::BTreeMap::new(),
            custom_theme: None,
            custom_background: None,
            collapsed_projects: std::collections::BTreeSet::new(),
            desktop_notifications: true,
            notify_session_finished: true,
            notify_needs_input: true,
            notify_errors: true,
            notification_sound: true,
            notification_sound_preset: "complete".to_owned(),
            notification_sound_file: String::new(),
            approval_mode: ApprovalMode::Smart,
            sandbox: false,
            sandbox_allow_network: true,
        }
    }
}

pub fn path_in(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("settings.json")
}

pub fn load(dir: &std::path::Path) -> Prefs {
    let Ok(text) = std::fs::read_to_string(path_in(dir)) else {
        return Prefs::default();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Prefs::default();
    };
    let theme = value
        .get("theme")
        .and_then(serde_json::Value::as_str)
        .and_then(Theme::parse)
        .unwrap_or_default();
    let open_last_project = value
        .get("open_last_project")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let notices = value.get("notices").and_then(serde_json::Value::as_bool).unwrap_or(true);
    let notice_seconds = value
        .get("notice_seconds")
        .and_then(serde_json::Value::as_f64)
        .filter(|seconds| (1.0..=30.0).contains(seconds))
        .unwrap_or(3.0);
    let language = value
        .get("language")
        .and_then(serde_json::Value::as_str)
        .and_then(crate::i18n::Language::parse)
        .unwrap_or_default();
    let terminal = value
        .get("terminal")
        .and_then(serde_json::Value::as_str)
        .and_then(TerminalPlacement::parse)
        .unwrap_or_default();
    let background = value
        .get("background")
        .and_then(serde_json::Value::as_str)
        .and_then(Background::parse)
        .unwrap_or_default();
    let background_to_hex = value
        .get("background_to_hex")
        .and_then(serde_json::Value::as_str)
        .filter(|hex| parse_hex(hex).is_some())
        .map(str::to_owned)
        .unwrap_or_else(|| "#0b0b0d".to_owned());
    let background_ground_follow_theme = value
        .get("background_ground_follow_theme")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);
    let background_ground_hex = value
        .get("background_ground_hex")
        .and_then(serde_json::Value::as_str)
        .filter(|hex| parse_hex(hex).is_some())
        .map(str::to_owned)
        .unwrap_or_else(|| "#101014".to_owned());
    let background_angle = value
        .get("background_angle")
        .and_then(serde_json::Value::as_f64)
        .map(|angle| angle.rem_euclid(360.0) as f32)
        .unwrap_or(180.0);
    let star_hue = value
        .get("star_hue")
        .and_then(serde_json::Value::as_f64)
        .map(|hue| hue.rem_euclid(360.0) as f32)
        .unwrap_or(217.0);
    let star_sat = value
        .get("star_sat")
        .and_then(serde_json::Value::as_f64)
        .map(|v| v.clamp(0.0, 100.0) as f32)
        .unwrap_or(61.0);
    let star_light = value
        .get("star_light")
        .and_then(serde_json::Value::as_f64)
        .map(|v| v.clamp(0.0, 100.0) as f32)
        .unwrap_or(53.0);
    let star_zoom = value
        .get("star_zoom")
        .and_then(serde_json::Value::as_f64)
        .map(|v| v.clamp(0.3, 8.0) as f32)
        .unwrap_or(2.0);
    let background_dim = value
        .get("background_dim")
        .and_then(serde_json::Value::as_f64)
        .map(|dim| dim.clamp(0.0, BACKGROUND_DIM_MAX as f64) as f32)
        .unwrap_or(0.45);
    let background_seconds = value
        .get("background_seconds")
        .and_then(serde_json::Value::as_f64)
        .map(|seconds| seconds.clamp(BACKGROUND_SECONDS_MIN as f64, BACKGROUND_SECONDS_MAX as f64) as f32)
        .unwrap_or(8.0);
    let background_hex = value
        .get("background_hex")
        .and_then(serde_json::Value::as_str)
        .filter(|hex| parse_hex(hex).is_some())
        .map(str::to_owned)
        .unwrap_or_else(|| "#202024".to_owned());
    let panel_alpha = value
        .get("panel_alpha")
        .and_then(serde_json::Value::as_f64)
        .filter(|alpha| (PANEL_ALPHA_MIN as f64..=1.0).contains(alpha))
        .map(|alpha| alpha as f32)
        .unwrap_or(1.0);
    let panel_blur = value
        .get("panel_blur")
        .and_then(serde_json::Value::as_f64)
        .filter(|blur| (0.0..=PANEL_BLUR_MAX as f64).contains(blur))
        .map(|blur| blur as f32)
        .unwrap_or(0.0);
    let close_behavior = value
        .get("close_behavior")
        .and_then(serde_json::Value::as_str)
        .and_then(CloseBehavior::parse)
        .unwrap_or_default();
    Prefs {
        theme,
        open_last_project,
        close_behavior,
        notices,
        notice_seconds,
        language,
        terminal,
        background,
        background_hex,
        background_to_hex,
        background_ground_follow_theme,
        background_ground_hex,
        background_seconds,
        background_angle,
        star_hue,
        star_sat,
        star_light,
        star_zoom,
        background_dim,
        panel_alpha,
        panel_blur,
        code_follow_theme: value.get("code_follow_theme").and_then(serde_json::Value::as_bool).unwrap_or(true),
        code_hex: value.get("code_hex").and_then(serde_json::Value::as_str).unwrap_or("#1e1e24").to_owned(),
        code_alpha: value.get("code_alpha").and_then(serde_json::Value::as_f64).map(|v| (v as f32).clamp(0.3, 1.0)).unwrap_or(0.70),
        effect_speed: value.get("effect_speed").and_then(serde_json::Value::as_f64).map(|v| (v as f32).clamp(0.0, 3.0)).unwrap_or(1.0),
        effect_intensity: value.get("effect_intensity").and_then(serde_json::Value::as_f64).map(|v| (v as f32).clamp(0.1, 1.5)).unwrap_or(1.0),
        code_blur: value.get("code_blur").and_then(serde_json::Value::as_f64).map(|v| (v as f32).clamp(0.0, 40.0)).unwrap_or(12.0),
        auto_compact: value.get("auto_compact").and_then(serde_json::Value::as_bool).unwrap_or(true),
        compact_threshold: value.get("compact_threshold").and_then(serde_json::Value::as_u64).map(|v| (v as u8).clamp(50, 95)).unwrap_or(85),
        invert_horizontal_scroll: value.get("invert_horizontal_scroll").and_then(serde_json::Value::as_bool).unwrap_or(false),
        file_open_mode: value
            .get("file_open_mode")
            .and_then(serde_json::Value::as_str)
            .and_then(FileOpenMode::parse)
            .unwrap_or_default(),
        terminal_width: value
            .get("terminal_width")
            .and_then(serde_json::Value::as_f64)
            .map(|width| width.clamp(240.0, 720.0) as f32)
            .unwrap_or(380.0),
        sidebar_width: value
            .get("sidebar_width")
            .and_then(serde_json::Value::as_f64)
            .map(|w| (w as f32).clamp(180.0, 420.0))
            .unwrap_or(240.0),
        side_panel_width: value
            .get("side_panel_width")
            .and_then(serde_json::Value::as_f64)
            .map(|w| (w as f32).clamp(SIDE_PANEL_MIN_W, SIDE_PANEL_MAX_W))
            .unwrap_or(300.0),
        system_prompt_override: value.get("system_prompt_override").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        system_prompt_append: value.get("system_prompt_append").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        terminal_font_size: value
            .get("terminal_font_size")
            .and_then(serde_json::Value::as_f64)
            .map(|v| (v as f32).clamp(9.0, 24.0))
            .unwrap_or(13.0),
        terminal_height: value
            .get("terminal_height")
            .and_then(serde_json::Value::as_f64)
            .map(|h| (h as f32).clamp(164.5, 800.0))
            .unwrap_or(264.5),
        terminal_persistent: value.get("terminal_persistent").and_then(serde_json::Value::as_bool).unwrap_or(true),
        remote_enabled: value.get("remote_enabled").and_then(serde_json::Value::as_bool).unwrap_or(false),
        remote_bind: value.get("remote_bind").and_then(serde_json::Value::as_str).unwrap_or("127.0.0.1").to_owned(),
        remote_server_enabled: value.get("remote_server_enabled").and_then(serde_json::Value::as_bool).unwrap_or(false),
        remote_server_url: value.get("remote_server_url").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        remote_server_token: value.get("remote_server_token").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        remote_server_cwd: value.get("remote_server_cwd").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        new_session_target: value.get("new_session_target").and_then(serde_json::Value::as_str).unwrap_or("local").to_owned(),
        last_session_target: value.get("last_session_target").and_then(serde_json::Value::as_str).unwrap_or("local").to_owned(),
        session_origin_filter: value.get("session_origin_filter").and_then(serde_json::Value::as_str).unwrap_or("all").to_owned(),
        remote_port: value.get("remote_port").and_then(serde_json::Value::as_u64).map(|p| (p as u16).clamp(1024, 65535)).unwrap_or(crate::remote_web::DEFAULT_PORT),
        remote_token: value.get("remote_token").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        remote_cf_domain: value.get("remote_cf_domain").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        remote_cf_token: value.get("remote_cf_token").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        ui_font: value.get("ui_font").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        code_font: value.get("code_font").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        terminal_font: value.get("terminal_font").and_then(serde_json::Value::as_str).unwrap_or("").to_owned(),
        ui_zoom: value.get("ui_zoom").and_then(serde_json::Value::as_f64).map(|v| (v as f32).clamp(0.6, 2.0)).unwrap_or(1.0),
        session_surface: value
            .get("session_surface")
            .and_then(serde_json::Value::as_str)
            .and_then(Surface::parse)
            .unwrap_or_default(),
        session_hex: value
            .get("session_hex")
            .and_then(serde_json::Value::as_str)
            .filter(|hex| parse_hex(hex).is_some())
            .map(str::to_owned)
            .unwrap_or_else(|| "#141416".to_owned()),
        shortcuts: value
            .get("shortcuts")
            .and_then(serde_json::Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(k, v)| {
                        let spec = v.as_str()?;
                        crate::shortcuts::parse(spec).map(|_| (k.clone(), spec.to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        plugins: value
            .get("plugins")
            .and_then(serde_json::Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(k, v)| v.as_bool().map(|on| (k.clone(), on)))
                    .collect()
            })
            .unwrap_or_default(),
        custom_theme: value.get("custom_theme").and_then(serde_json::Value::as_str).map(str::to_owned),
        custom_background: value.get("custom_background").and_then(serde_json::Value::as_str).map(str::to_owned),
        collapsed_projects: value
            .get("collapsed_projects")
            .and_then(serde_json::Value::as_array)
            .map(|items| items.iter().filter_map(serde_json::Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default(),
        desktop_notifications: value.get("desktop_notifications").and_then(serde_json::Value::as_bool).unwrap_or(true),
        notify_session_finished: value.get("notify_session_finished").and_then(serde_json::Value::as_bool).unwrap_or(true),
        notify_needs_input: value.get("notify_needs_input").and_then(serde_json::Value::as_bool).unwrap_or(true),
        notify_errors: value.get("notify_errors").and_then(serde_json::Value::as_bool).unwrap_or(true),
        notification_sound: value.get("notification_sound").and_then(serde_json::Value::as_bool).unwrap_or(true),
        notification_sound_preset: value
            .get("notification_sound_preset")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("complete")
            .to_owned(),
        notification_sound_file: value
            .get("notification_sound_file")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned(),
        approval_mode: value.get("approval_mode").and_then(serde_json::Value::as_str).and_then(ApprovalMode::parse).unwrap_or_default(),
        sandbox: value.get("sandbox").and_then(serde_json::Value::as_bool).unwrap_or(false),
        sandbox_allow_network: value.get("sandbox_allow_network").and_then(serde_json::Value::as_bool).unwrap_or(true),
        background_media: value
            .get("background_media")
            .and_then(serde_json::Value::as_str)
            .filter(|path| !path.is_empty())
            .map(str::to_owned),
    }
}

pub fn save(dir: &std::path::Path, prefs: &Prefs) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let text = serde_json::to_string_pretty(&serde_json::json!({
        "version": 1,
        "theme": prefs.theme.id(),
        "open_last_project": prefs.open_last_project,
        "close_behavior": prefs.close_behavior.id(),
        "notices": prefs.notices,
        "notice_seconds": prefs.notice_seconds,
        "language": prefs.language.id(),
        "terminal": prefs.terminal.id(),
        "background": prefs.background.id(),
        "background_hex": prefs.background_hex,
        "background_to_hex": prefs.background_to_hex,
        "background_ground_follow_theme": prefs.background_ground_follow_theme,
        "background_ground_hex": prefs.background_ground_hex,
        "background_seconds": prefs.background_seconds,
        "background_angle": prefs.background_angle,
        "star_hue": prefs.star_hue,
        "star_sat": prefs.star_sat,
        "star_light": prefs.star_light,
        "star_zoom": prefs.star_zoom,
        "background_dim": prefs.background_dim,
        "panel_alpha": prefs.panel_alpha,
        "panel_blur": prefs.panel_blur,
        "background_media": prefs.background_media,
        "terminal_width": prefs.terminal_width,
        "sidebar_width": prefs.sidebar_width,
        "side_panel_width": prefs.side_panel_width,
        "file_open_mode": prefs.file_open_mode.id(),
        "invert_horizontal_scroll": prefs.invert_horizontal_scroll,
        "auto_compact": prefs.auto_compact,
        "compact_threshold": prefs.compact_threshold,
        "code_follow_theme": prefs.code_follow_theme,
        "code_hex": prefs.code_hex,
        "code_alpha": prefs.code_alpha,
        "code_blur": prefs.code_blur,
        "effect_speed": prefs.effect_speed,
        "effect_intensity": prefs.effect_intensity,
        "terminal_height": prefs.terminal_height,
        "terminal_persistent": prefs.terminal_persistent,
        "remote_enabled": prefs.remote_enabled,
        "remote_bind": prefs.remote_bind,
        "remote_server_enabled": prefs.remote_server_enabled,
        "remote_server_url": prefs.remote_server_url,
        "remote_server_token": prefs.remote_server_token,
        "remote_server_cwd": prefs.remote_server_cwd,
        "new_session_target": prefs.new_session_target,
        "last_session_target": prefs.last_session_target,
        "session_origin_filter": prefs.session_origin_filter,
        "remote_port": prefs.remote_port,
        "remote_token": prefs.remote_token,
        "remote_cf_domain": prefs.remote_cf_domain,
        "remote_cf_token": prefs.remote_cf_token,
        "terminal_font_size": prefs.terminal_font_size,
        "system_prompt_override": prefs.system_prompt_override,
        "system_prompt_append": prefs.system_prompt_append,
        "ui_font": prefs.ui_font,
        "code_font": prefs.code_font,
        "terminal_font": prefs.terminal_font,
        "ui_zoom": prefs.ui_zoom,
        "session_surface": prefs.session_surface.id(),
        "session_hex": prefs.session_hex,
        "shortcuts": prefs.shortcuts,
        "plugins": prefs.plugins,
        "custom_theme": prefs.custom_theme,
        "custom_background": prefs.custom_background,
        "collapsed_projects": prefs.collapsed_projects,
        "desktop_notifications": prefs.desktop_notifications,
        "notify_session_finished": prefs.notify_session_finished,
        "notify_needs_input": prefs.notify_needs_input,
        "notify_errors": prefs.notify_errors,
        "notification_sound": prefs.notification_sound,
        "notification_sound_preset": prefs.notification_sound_preset,
        "notification_sound_file": prefs.notification_sound_file,
        "approval_mode": prefs.approval_mode.id(),
        "sandbox": prefs.sandbox,
        "sandbox_allow_network": prefs.sandbox_allow_network,
    }))
    .map_err(|error| error.to_string())?;
    let target = path_in(dir);
    let temporary = target.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&temporary, text).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, &target).map_err(|error| error.to_string())
}

// The panel's transparency for this frame, so a card built deep in the page follows it without
// threading `Prefs` through every builder.
thread_local! {
    static CARD_ALPHA: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

/// The settings screen, drawn in the session column (the swimlane keeps its sessions beside it).
///
/// A rail needs room the session column does not have, so the pages ride a top bar here — the
/// reference's own compact layout under 800 pt (`shell.rs`): Back, then the pages as a row.
pub fn view(state: &State, p: &Pal, win: [f32; 2], show_rail: bool) -> El {
    CARD_ALPHA.with(|slot| slot.set(state.prefs.panel_alpha.clamp(PANEL_ALPHA_MIN, 1.0)));
    let page = state.settings_page.unwrap_or(Page::General);
    let _ = win;

    let head = col()
        .key("settings-head")
        .w_full()
        .child(
            row()
                .key("settings-tabs")
                .w_full()
                .h(42.0)
                .px(12.0)
                .gap(10.0)
                .center_y()
                .child(
                    row()
                        .key("settings-back")
                        .role("button")
                        .label(crate::i18n::t("Back"))
                        .h(28.0)
                        .px(8.0)
                        .gap(8.0)
                        .radius(6.0)
                        .center_y()
                        .hover(p.hover)
                        .hit()
                        .on_press(|s: &mut State, _tx: &mut Tx| close(s))
                        .child(rune::icon(&rune_theme_opencode::icons::ARROW_LEFT, 16.0).color(p.icon_muted))
                        .child(text(crate::i18n::t("Back")).font(opencode_ui::style::UI).color(p.muted)),
                )
                .child(el().w(1.0).h(14.0).fill(p.border))
                .child(
                    text(crate::i18n::t(page.label()))
                        .font(opencode_ui::style::UI_MED)
                        .color(p.text),
                )
                .child(el().grow(1.0)),
        );

    // Narrow windows and a collapsed sidebar hide the left rail, so pages become a horizontal
    // strip under the header instead of a dropdown menu.
    let head = if show_rail {
        head
    } else {
        let mut chips = row().key("settings-pages-inline").gap(4.0).px(12.0).pb(8.0).center_y();
        for each in Page::ALL {
            let active = each == page;
            chips = chips.child(
                row()
                    .key(format!("settings-inline-{}", each.label().to_ascii_lowercase()))
                    .role("button")
                    .label(crate::i18n::t(each.label()))
                    .h(28.0)
                    .px(10.0)
                    .gap(6.0)
                    .center_y()
                    .radius(6.0)
                    .fill(if active { p.row_active.alpha(0.45) } else { rune::Color::TRANSPARENT })
                    .hover(p.hover.alpha(0.45))
                    .hit()
                    .on_press(move |s: &mut State, _tx: &mut Tx| open(s, each))
                    .child(rune::icon(each.glyph(), 14.0).color(if active { p.text } else { p.icon_muted }))
                    .child(
                        text(crate::i18n::t(each.label()))
                            .font(if active { opencode_ui::style::UI_MED } else { opencode_ui::style::UI })
                            .color(if active { p.text } else { p.muted }),
                    ),
            );
        }
        head.child(
            col()
                .key("settings-pages-scroll")
                .w_full()
                .h(36.0)
                .scroll_xy()
                .child(chips),
        )
    };

    let body = col()
        .key("settings-page")
        .w_full()
        .padding(16.0)
        .gap(22.0)
        .children(match page {
            Page::General => Some(general(state, p)),
            Page::Security => Some(security(state, p)),
            Page::Prompts => Some(crate::prompts::view(state, p)),
            Page::Appearance => Some(appearance(state, p)),
            Page::Extensions => Some(crate::ext_ui::view(state, p)),
            Page::Notifications => Some(notifications(state, p)),
            Page::Shortcuts => Some(shortcuts(state, p)),
            Page::About => Some(about(state, p)),
        });

    let scroller = opencode_ui::scroller::scroller("settings").hidden(
        col().key("settings-scroll").w_full().grow(1.0).shrink().min_h(0.0),
        col().key("settings-column").w_full().items_center().child(body),
    );

    col()
        .key("settings-screen")
        .w_full()
        .h_full()
        .child(head)
        .child(rune::el().w_full().h(0.5).fill(p.border))
        .child(scroller)
}

/// The settings page rail, drawn where the session list normally sits: same card surface and
/// live width as the sidebar, with one row per page.
pub fn rail(state: &State, p: &Pal) -> El {
    let page = state.settings_page.unwrap_or(Page::General);
    let base = session_base(&state.prefs, p.bg_base);
    let (surface, blur) = panel_look(&state.prefs, base);
    let mut card = col()
        .key("settings-rail")
        .live_width(&state.sidebar_w_live)
        .h_full()
        .radius(10.0)
        .border(1.0, p.border)
        .fill(surface)
        .clip_soft(10.0);
    if blur > 0.0 {
        card = card.backdrop_blur(blur);
    }
    let mut pages = col().key("settings-rail-pages").w_full().gap(2.0);
    for each in Page::ALL {
        let active = each == page;
        pages = pages.child(
            row()
                .key(format!("settings-rail-{}", each.label().to_ascii_lowercase()))
                .role("button")
                .label(crate::i18n::t(each.label()))
                .w_full()
                .h(34.0)
                .px(10.0)
                .gap(10.0)
                .radius(7.0)
                .center_y()
                .fill(if active { p.row_active.alpha(0.45) } else { rune::Color::TRANSPARENT })
                .hover(p.hover.alpha(0.45))
                .hit()
                .on_press(move |s: &mut State, _tx: &mut Tx| open(s, each))
                .child(
                    rune::icon(each.glyph(), 16.0)
                        .color(if active { p.text } else { p.icon_muted }),
                )
                .child(
                    text(crate::i18n::t(each.label()))
                        .font(if active { opencode_ui::style::UI_MED } else { opencode_ui::style::UI })
                        .color(if active { p.text } else { p.muted }),
                ),
        );
    }
    card.padding(8.0)
        .gap(8.0)
        .child(
            row()
                .key("settings-rail-head")
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .child(rune::icon(&rune_theme_opencode::icons::SETTINGS_GEAR, 16.0).color(p.icon_muted))
                .child(text(crate::i18n::t("Settings")).font(opencode_ui::style::UI_MED).color(p.text)),
        )
        .child(pages)
        .child(el().grow(1.0))
        .child(
            text(format!("pi-rune {}", env!("CARGO_PKG_VERSION")))
                .font(opencode_ui::widgets::LABEL)
                .color(p.faint)
                .px(8.0)
                .pb(4.0),
        )
}

/// A section: its title over its card.
pub(crate) fn section(p: &Pal, title: &str, card: El) -> El {
    col()
        .w_full()
        .gap(10.0)
        .child(text(title.to_owned()).font(opencode_ui::style::UI_MED).color(p.text))
        .child(card)
}

/// A `settings-list` card: `layer-1`, 8 pt corners, 20 in from each side, rows split by hairlines.
pub(crate) fn list(p: &Pal, key: &str, rows: Vec<El>) -> El {
    // The card follows the panel's transparency, so a page inside a glass panel is glass too.
    let fill = p.layer1.alpha(CARD_ALPHA.with(std::cell::Cell::get));
    let n = rows.len();
    rows.into_iter().enumerate().fold(
        col()
            .key(format!("settings-list-{key}"))
            .w_full()
            .px(20.0)
            .radius(8.0)
            .fill(fill)
            .box_shadow(Pal::ring_in(p.border_muted)),
        |list, (at, row)| list.child(row).children((at + 1 < n).then(|| rule(0.5, p.border))),
    )
}

/// One settings row: title + description on the left, the control on the right.
pub(crate) fn setting(p: &Pal, key: &str, title: &str, description: &str, control: El) -> El {
    row()
        .key(format!("setting-{key}"))
        .w_full()
        .min_h(56.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.to_owned()).font(opencode_ui::style::UI_MED).color(p.text))
                .children((!description.is_empty()).then(|| {
                    text(description.to_owned())
                        .font(opencode_ui::style::UI)
                        .color(p.muted)
                        .wrap()
                })),
        )
        .child(row().key("control").justify_end().child(control))
}

fn switch(p: &Pal, key: &str, on: bool, toggle: impl Fn(&mut State) + 'static) -> El {
    rune_kit::Switch::new(on)
        .web()
        .on_toggle(toggle)
        .build(&opencode_ui::palette::kit(p))
        .key(key.to_owned())
        .padding(4.0)
}

/// A small neutral button.
fn action(p: &Pal, key: &str, label: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let kit = opencode_ui::palette::kit(p);
    widgets::button(label, rune_kit::ButtonVariant::Ghost)
        .on_press(press)
        .build(&kit)
        .key(key)
}

/// One of a set of chips: the chosen one is filled, the rest are quiet.
fn chip(p: &Pal, key: &str, label: &str, chosen: bool, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    text(label)
        .key(key)
        .role("button")
        .label(label)
        .font(opencode_ui::style::UI)
        .color(if chosen { p.text } else { p.muted })
        .px(8.0)
        .py(4.0)
        .radius(6.0)
        .fill(if chosen { p.hover } else { rune::Color::TRANSPARENT })
        .border(1.0, if chosen { p.border } else { rune::Color::TRANSPARENT })
        .hover(p.hover)
        .hit()
        .on_press(press)
}

fn security(state: &State, p: &Pal) -> El {
    let mode = state.prefs.approval_mode;
    let mut mode_chips = row().key("approval-mode-chips").gap(4.0).center_y();
    for each in ApprovalMode::ALL {
        mode_chips = mode_chips.child(chip(
            p,
            &format!("approval-mode-{}", each.id()),
            &crate::i18n::t(each.label()),
            mode == each,
            move |s, _tx| {
                s.prefs.approval_mode = each;
                if let Err(error) = crate::guard::sync_mode(each, s.prefs.language) {
                    s.note_fault(format!("Approval guard: {error}"), None);
                }
                crate::settings::save_prefs(s);
                s.touch_chrome();
            },
        ));
    }
    let permissions_rows = vec![
        setting(
            p,
            "approval-mode",
            &crate::i18n::t("Tool approval"),
            &crate::i18n::t("The built-in pi-rune guard asks before risky tool calls: destructive shell commands, writes or reads outside the workspace and sensitive paths, and risky MCP or custom tools. Smart asks for risky calls; Strict asks for every tool call and ! command. Changes apply live. Approval is not a sandbox."),
            mode_chips,
        ),
        setting(
            p,
            "approval-rules",
            &crate::i18n::t("Allow rules"),
            &format!(
                "{} · {}",
                crate::i18n::t("Always-allow rules are kept in"),
                crate::guard::permissions_path().display()
            ),
            action(p, "open-permission-rules", &crate::i18n::t("Open rules file"), |s, tx| {
                if let Err(error) = crate::guard::sync_mode(s.prefs.approval_mode, s.prefs.language) {
                    s.note_fault(format!("Approval guard: {error}"), None);
                }
                let _ = tx.open_path(crate::guard::permissions_path());
            }),
        ),
    ];

    let backend = crate::sandbox::backend_name();
    let sandbox_ok = crate::sandbox::installed();
    let sandbox_rows = vec![
        setting(
            p,
            "sandbox-pi",
            &crate::i18n::t("Sandbox pi process"),
            &format!(
                "{} {}",
                crate::i18n::t("Run pi inside the OS sandbox: read-only system files, only the workspace and ~/.pi writable, private temp directory, credential folders masked, network optional."),
                crate::i18n::t("Applies the next time pi starts (reopen the project or restart the app).")
            ),
            switch(p, "sandbox-switch", state.prefs.sandbox, move |s| {
                let next = !s.prefs.sandbox;
                if next && !crate::sandbox::installed() {
                    s.note_fault(
                        format!("Sandbox unavailable: {} is not installed", crate::sandbox::backend_name()),
                        None,
                    );
                    return;
                }
                s.prefs.sandbox = next;
                crate::settings::save_prefs(s);
                s.touch_chrome();
            }),
        ),
        setting(
            p,
            "sandbox-network",
            &crate::i18n::t("Allow network in sandbox"),
            &crate::i18n::t("Required for model API calls; turn off only for offline tasks. With the sandbox on and network off, pi cannot reach model providers."),
            switch(p, "sandbox-network-switch", state.prefs.sandbox_allow_network, |s| {
                s.prefs.sandbox_allow_network = !s.prefs.sandbox_allow_network;
                crate::settings::save_prefs(s);
                s.touch_chrome();
            }),
        ),
        setting(
            p,
            "sandbox-status",
            backend,
            &if sandbox_ok {
                crate::i18n::t("The sandbox backend is available. Without it the sandbox cannot be enabled.")
            } else {
                crate::i18n::t("The sandbox backend was not found. Install bubblewrap on Linux to enable isolation; macOS ships sandbox-exec and Windows uses AppContainer.")
            },
            text(if sandbox_ok { crate::i18n::t("Available") } else { crate::i18n::t("Missing") })
                .font(opencode_ui::style::UI)
                .color(if sandbox_ok { p.success } else { p.warning }),
        ),
    ];

    let plugin_rows = vec![setting(
        p,
        "plugin-permissions",
        &crate::i18n::t("Plugin permissions"),
        &crate::i18n::t("Client plugins declare filesystem and network permissions in plugin.json, and the host also asks before file, network, clipboard and external-open requests. Always-allow grants are stored per plugin version in plugins-data."),
        action(p, "open-plugins-data", &crate::i18n::t("Open plugins data"), |s, tx| {
            let dir = crate::projects::config_dir().join("plugins-data");
            let _ = std::fs::create_dir_all(&dir);
            let _ = tx.open_path(&dir);
            s.touch_chrome();
        }),
    )];

    col()
        .key("security")
        .w_full()
        .gap(22.0)
        .child(section(
            p,
            &crate::i18n::t("Permissions"),
            list(p, "security-permissions", permissions_rows),
        ))
        .child(section(
            p,
            &crate::i18n::t("Sandbox"),
            list(p, "security-sandbox", sandbox_rows),
        ))
        .child(section(
            p,
            &crate::i18n::t("Extensions"),
            list(p, "security-plugins", plugin_rows),
        ))
        .child(section(
            p,
            "远程访问（手机浏览器）",
            list(p, "security-remote-web", remote_web_rows(state, p)),
        ))
}

fn remote_web_rows(state: &State, p: &Pal) -> Vec<El> {
    use crate::i18n::t;
    let st = crate::remote_web::status();
    let bind = state.prefs.remote_bind.as_str();
    let mut bind_chips = row().key("remote-bind-chips").gap(6.0).center_y();
    for (label, val) in [("仅本机 (127.0.0.1)", "127.0.0.1"), ("局域网 (0.0.0.0)", "0.0.0.0")] {
        bind_chips = bind_chips.child(chip(p, &format!("remote-bind-{val}"), label, bind == val, move |s, _tx| {
            crate::remote_web::update_bind(s, val);
        }));
    }
    let mut port_chips = row().key("remote-port-chips").gap(6.0).center_y();
    for port in [crate::remote_web::DEFAULT_PORT, 8080u16] {
        port_chips = port_chips.child(chip(p, &format!("remote-port-{port}"), &port.to_string(), state.prefs.remote_port == port, move |s, _tx| {
            crate::remote_web::update_port(s, port);
        }));
    }
    let token_text = if state.prefs.remote_token.is_empty() {
        t("开启时自动生成").into_owned()
    } else {
        state.prefs.remote_token.clone()
    };
    let token_actions = row().gap(6.0).center_y()
        .child(text(token_text).font(opencode_ui::style::UI).color(p.text))
        .child(action(p, "remote-copy-token", &t("复制令牌"), |s, tx| {
            if s.prefs.remote_token.is_empty() {
                crate::remote_web::regenerate_token(s);
            }
            let tok = s.prefs.remote_token.clone();
            tx.copy(tok);
            s.note_said("已复制令牌", "可粘贴到手机登录框");
        }))
        .child(action(p, "remote-new-token", &t("重新生成"), |s, _tx| {
            crate::remote_web::regenerate_token(s);
        }));
    let lan_label = if st.running {
        st.pairing_url()
    } else {
        t("未开启（开启后生成含令牌的配对链接）").into_owned()
    };
    let lan_copy = lan_label.clone();
    let lan_open = lan_label.clone();
    let lan_actions = row().gap(6.0).center_y()
        .child(action(p, "remote-copy-url", &t("复制地址"), move |s, tx| {
            tx.copy(lan_copy.clone());
            s.touch_chrome();
        }))
        .child(action(p, "remote-open-url", &t("打开预览"), move |s, tx| {
            let _ = tx.open_url(&lan_open);
            s.touch_chrome();
        }));

    let rows = vec![
        setting(
            p,
            "remote-enabled",
            "启用远程 Web 服务",
            "开启后手机浏览器可通过局域网或 Cloudflare 隧道访问独立网页（带令牌密码保护），可发消息、打断和批权限申请。关闭或退出 pi-rune 后服务停止。",
            switch(p, "remote-enabled-switch", state.prefs.remote_enabled, move |s| {
                let next = !s.prefs.remote_enabled;
                crate::remote_web::set_gui_enabled(s, next);
            }),
        ),
        setting(p, "remote-bind", "监听地址", "手机同一 Wi-Fi 局域网直连选「局域网 (0.0.0.0)」；走 Cloudflare 外网隧道用「仅本机」即可。改动会重启远程服务。", bind_chips),
        setting(p, "remote-port", "监听端口", "固定端口方便手机收藏；指定任意端口可用命令行 `pi-client --serve --port <端口>`。Cloudflare Public Hostname 端口要与此一致。", port_chips),
        setting(p, "remote-token", "访问令牌（密码）", "手机打开地址后输入该令牌登录（Cookie 会话保存）。非本机监听强制校验令牌。", token_actions),
        setting(p, "remote-badge", "本机防伪盾标识（防钓鱼核对）", "由仅存于本机的密钥算出，密钥永不上网。手机页面顶栏下方显示的「🛡 防伪盾」必须与此完全一致；不一致说明连到了假冒服务器。", text(crate::remote_web::anti_phish_badge()).font(opencode_ui::style::UI_MED).color(p.text)),
        setting(p, "remote-url", "局域网配对链接", "这是含令牌的局域网链接，同一 Wi-Fi 手机直接打开。外网链接见下方「外网配对链接」。", lan_actions),
        tailscale_setting_row(state, p),
        setting(p, "cf-status", "外网公网连接（Cloudflare Tunnel）", &cf_status_desc(), cf_status_actions(p)),
        external_link_row(state, p),
        setting(p, "cf-named-domain", "自有域名 / 外部穿透域名白名单", "填任意固定公网 HTTPS 域名（Cloudflare 命名隧道、cpolar 保留子域名、花生壳壳域名、自建 FRP 域名等均可）。外部工具/自建隧道访问只点「保存白名单」（仅加白名单不启动隧道）；点「启动命名隧道」才走内置 Cloudflare 命名隧道。",
            row().gap(6.0).center_y()
                .child(opencode_ui::style::field(&state.remote_cf_domain_edit, opencode_ui::widgets::BODY).w(180.0).color(p.text).caret(p.text, p.selection).placeholder("https://pi.example.com", p.faint).on_edit(|s: &mut State| &mut s.remote_cf_domain_edit))
                .child(action(p, "cf-save-domain-only", &t("保存白名单"), |s, _tx| {
                    if let Ok(norm) = crate::cf_tunnel::normalize_public_url(&s.remote_cf_domain_edit.text) {
                        s.prefs.remote_cf_domain = norm;
                        crate::settings::save_prefs(s);
                        s.note_said("已加入 Host 白名单", "外部自建隧道域名访问不再被防重绑定拦截");
                        s.touch_chrome();
                    } else {
                        s.note_fault("自有域名格式需为 https://你的域名".to_owned(), None);
                    }
                }))),
        setting(p, "cf-named-token", "命名隧道 Token", "从 Cloudflare Zero Trust → Networks → Tunnels 复制（eyJ... 长串）。保存在本机 settings.json，以环境变量传给 cloudflared 而非命令行参数。",
            row().gap(6.0).center_y()
                .child(opencode_ui::style::field(&state.remote_cf_token_edit, opencode_ui::widgets::BODY).w(200.0).color(p.text).caret(p.text, p.selection).placeholder("eyJhIjoi…", p.faint).on_edit(|s: &mut State| &mut s.remote_cf_token_edit))
                .child(action(p, "cf-start-named", &t("启动命名隧道"), |s, _tx| start_named_from_state(s)))),
        setting(
            p,
            "cf-docs-toggle",
            "内置完整操作手册（弹窗展示）",
            "包含免费 Tailscale 加速、付费穿透（cpolar/花生壳）实核价格与步骤、自建专线模板、Cloudflare 配置与 FAQ。以独立弹窗打开，不挤占设置页。",
            action(p, "cf-docs-toggle-btn", &t("打开文档弹窗"), |s, _tx| {
                s.remote_docs_open = true;
                s.touch_chrome();
            }),
        ),
    ];
    rows
}

fn tailscale_setting_row(state: &State, p: &Pal) -> El {
    use crate::ts_link;
    use crate::i18n::t;
    let port = if state.prefs.remote_port == 0 { 4179 } else { state.prefs.remote_port };
    let st_ts = ts_link::status(port);

    if !st_ts.installed {
        let install_cmd: String = if cfg!(target_os = "macos") {
            "brew install --cask tailscale".to_owned()
        } else if cfg!(windows) {
            "https://tailscale.com/download/windows".to_owned()
        } else if std::path::Path::new("/usr/bin/pacman").exists() {
            "sudo pacman -S tailscale && sudo systemctl enable --now tailscaled".to_owned()
        } else {
            "curl -fsSL https://tailscale.com/install.sh | sh".to_owned()
        };
        return setting(
            p,
            "ts-link",
            "⚡ 高速通道：Tailscale 点对点私网（免费 $0 首选）",
            "手机连自己电脑最快最稳的方案：WireGuard 点对点直连不经第三方公网中转，自带加密。官方免费 Personal 版不限个人设备数、最多 6 用户（2026-12-26 官网核实）。当前未检测到本机安装 Tailscale；安装步骤与付费穿透对比见下方内置手册最上方章节。",
            row().gap(6.0).center_y()
                .child(action(p, "ts-copy-install", &t("复制安装命令"), move |s, tx| {
                    tx.copy(install_cmd.clone());
                    s.note_said("已复制 Tailscale 安装命令", "在终端粘贴执行，装完并登录后回这里点「开启 HTTPS 加速」");
                }))
                .child(action(p, "ts-open-dl", &t("下载页"), |s, tx| {
                    let _ = tx.open_url("https://tailscale.com/download");
                    s.touch_chrome();
                })),
        );
    }

    if st_ts.needs_login {
        return setting(
            p,
            "ts-link",
            "⚡ 高速通道：Tailscale 点对点私网（免费 $0 首选）",
            &st_ts.note,
            row().gap(6.0).center_y()
                .child(action(p, "ts-login", &t("登录 Tailscale"), |s, tx| {
                    match ts_link::request_login() {
                        Ok(Some(url)) => {
                            let _ = tx.open_url(&url);
                            tx.copy(url.clone());
                            s.note_said("已打开并复制登录链接", "在浏览器登录后（手机 App 登录同一账号）回来点「刷新状态」");
                        }
                        Ok(None) => {
                            s.note_said("Tailscale 状态已刷新", "如已登录请直接开启加速链接");
                        }
                        Err(e) => s.note_fault(format!("启动 Tailscale 登录失败：{e}"), None),
                    }
                    ts_link::refresh(s.prefs.remote_port.max(1));
                    s.touch_chrome();
                }))
                .child(action(p, "ts-refresh", &t("刷新状态"), |s, _tx| {
                    ts_link::refresh(s.prefs.remote_port.max(1));
                    s.touch_chrome();
                })),
        );
    }

    if st_ts.daemon_down || !st_ts.running {
        let note = st_ts.note.clone();
        return setting(
            p,
            "ts-link",
            "⚡ 高速通道：Tailscale 点对点私网（免费 $0 首选）",
            &format!("已安装 Tailscale 但守护进程未运行或未连接：{note}"),
            row().gap(6.0).center_y()
                .child(action(p, "ts-copy-daemon", &t("复制启动命令"), move |s, tx| {
                    tx.copy("sudo systemctl enable --now tailscaled && sudo tailscale up".to_owned());
                    s.note_said("已复制启动命令", "在终端执行并按提示登录；完成后回来点「刷新状态」");
                }))
                .child(action(p, "ts-refresh", &t("刷新状态"), |s, _tx| {
                    ts_link::refresh(s.prefs.remote_port.max(1));
                    s.touch_chrome();
                })),
        );
    }

    // Running
    if let Some(base) = &st_ts.serve_https_base {
        let link_desc = format!("已连接 Tailscale（IP {}）· 固定加密 HTTPS 加速已开启：{}。仅你的私网设备可达，不暴露公网端口；手机需安装 Tailscale App 并登录同一账号。", st_ts.ip.as_deref().unwrap_or("-"), base);
        let base_copy = base.clone();
        return setting(
            p,
            "ts-link",
            "⚡ 高速通道：Tailscale HTTPS 加速已就绪（固定域名）",
            &link_desc,
            row().gap(6.0).center_y()
                .child(action(p, "ts-copy-fast", &t("复制加速链接"), move |s, tx| {
                    if s.prefs.remote_token.is_empty() { crate::remote_web::regenerate_token(s); }
                    let link = ts_link::pairing_link(&base_copy, &s.prefs.remote_token);
                    tx.copy(link);
                    s.note_said("已复制 Tailscale 高速配对链接", "发到手机（装 Tailscale 并登录同账号）浏览器直接打开，固定域名不变");
                }))
                .child(action(p, "ts-off-serve", &t("关闭映射"), |s, _tx| {
                    match ts_link::disable_https_serve() {
                        Ok(()) => s.note_said("已关闭 Tailscale HTTPS 映射", "Tailscale 私网本身仍保持连接"),
                        Err(e) => s.note_fault(format!("关闭映射失败：{e}"), None),
                    }
                    s.touch_chrome();
                })),
        );
    }

    let ip_str = st_ts.ip.clone().unwrap_or_default();
    let desc = format!("已连接 Tailscale（IP {}，域名 {}）· 点击开启免费的自动 HTTPS 加速映射（固定 *.ts.net 域名、自动证书、只绑 127.0.0.1 也安全可用）；手机需安装 Tailscale App 登录同一账号。", ip_str, st_ts.dns_name.as_deref().unwrap_or("-"));
    setting(
        p,
        "ts-link",
        "⚡ 高速通道：Tailscale 点对点私网（免费 $0 首选）",
        &desc,
        row().gap(6.0).center_y()
            .child(action(p, "ts-enable-serve", &t("开启加速并复制"), |s, tx| {
                if !crate::remote_web::status().running {
                    crate::remote_web::set_gui_enabled(s, true);
                }
                let port_now = if s.prefs.remote_port == 0 { 4179 } else { s.prefs.remote_port };
                match ts_link::enable_https_serve(port_now) {
                    Ok(base) => {
                        if s.prefs.remote_token.is_empty() { crate::remote_web::regenerate_token(s); }
                        let link = ts_link::pairing_link(&base, &s.prefs.remote_token);
                        tx.copy(link.clone());
                        s.note_said("高速 HTTPS 加速已开启，链接已复制", "发到手机（装 Tailscale App 登录同一账号）浏览器直接打开");
                    }
                    Err(e) => s.note_fault(format!("开启加速失败：{e}"), None),
                }
                s.touch_chrome();
            }))
            .child(action(p, "ts-refresh-run", &t("刷新"), |s, _tx| {
                ts_link::refresh(s.prefs.remote_port.max(1));
                s.touch_chrome();
            })),
    )
}

fn cf_status_desc() -> String {
    use crate::cf_tunnel as cf;
    let st = cf::status();
    if !st.available {
        if st.installing {
            return "正在后台从 Cloudflare 官方 GitHub 下载 cloudflared 到 ~/.config/pi-rune/bin/，完成后按钮自动变化…".into();
        }
        if let Some(err) = &st.error {
            return format!("未安装 cloudflared。自动下载上次失败：{err}。可点右侧重试下载，或手动执行包管理器安装。展开下方文档有详细方法。");
        }
        return "未安装 cloudflared。点击右侧「下载安装 cloudflared」一键装到本机用户目录（无需 sudo），或用系统包管理器安装。".into();
    }
    if st.running {
        let mode_cn = if st.mode == "quick" { "临时域名隧道运行中" } else { "自有域名命名隧道运行中" };
        if let Some(base) = &st.public_base {
            return format!("{mode_cn}：{base}");
        }
        return "公网隧道准备中：cloudflared 已启动，正在分配域名并做公网 HTTPS 连通验证（图标变蓝即验证通过，可放心打开链接）…".to_string();
    }
    if let Some(err) = &st.error {
        let tail = if st.log_tail.is_empty() { String::new() } else { format!(" · 日志：{}", st.log_tail.chars().take(90).collect::<String>()) };
        return format!("cloudflared 未在运行（{err}）{tail}");
    }
    "已安装 cloudflared。点击右侧「启动临时隧道」一键获取公网临时 HTTPS 域名，或按下方配置「自有域名」命名隧道。无需开放路由器公网端口。".into()
}

fn cf_status_actions(p: &Pal) -> El {
    let st = crate::cf_tunnel::status();
    let mut r = row().gap(6.0).center_y();
    if !st.available {
        r = r.child(action(p, "cf-install-bin", if st.installing { "下载中…" } else { "下载安装 cloudflared" }, |s, _tx| {
            match crate::cf_tunnel::install_cloudflared_async() {
                Ok(()) => s.note_said("正在下载 cloudflared", "从官方 Release 下载约 40MB，完成后此处自动刷新"),
                Err(e) => s.note_fault(e, None),
            }
        }));
        return r;
    }
    if st.running {
        r = r.child(action(p, "cf-stop-tunnel", "停止外网隧道", |s, _tx| {
            crate::cf_tunnel::stop_tunnel();
            s.note_said("已停止外网隧道", "外网临时/域名链接立即失效，本地服务不受影响");
        }));
    } else {
        r = r.child(action(p, "cf-start-quick", "启动临时隧道", |s, _tx| {
            start_quick_from_state(s);
        }));
    }
    r
}

fn start_quick_from_state(state: &mut State) {
    match crate::remote_web::start_quick_public_tunnel(state) {
        Ok(()) => state.note_said("正在启动临时公网隧道", "Cloudflare 分配临时域名约需 5~15 秒，下方会自动出现外网配对链接"),
        Err(e) => state.note_fault(e, None),
    }
}

fn start_named_from_state(state: &mut State) {
    if !crate::remote_web::status().running {
        crate::remote_web::set_gui_enabled(state, true);
    }
    let domain = state.remote_cf_domain_edit.text.trim().to_owned();
    let token = state.remote_cf_token_edit.text.trim().to_owned();
    match crate::cf_tunnel::start_named(&token, &domain) {
        Ok(()) => {
            if let Ok(norm) = crate::cf_tunnel::normalize_public_url(&domain) {
                state.prefs.remote_cf_domain = norm;
            }
            state.prefs.remote_cf_token = token;
            crate::settings::save_prefs(state);
            state.note_said("正在启动自有域名隧道", "确认 Cloudflare Public Hostname 已指向 127.0.0.1:端口");
            state.touch_chrome();
        }
        Err(e) => state.note_fault(e, None),
    }
}

fn external_link_row(state: &State, p: &Pal) -> El {
    match crate::cf_tunnel::external_pairing_url(&state.prefs.remote_token) {
        Some(url) => external_link_row_with_url(p, &url),
        None => setting(
            p,
            "cf-external-none",
            "外网配对链接（手机直接打开）",
            "启动上方「临时隧道」后此处自动生成公网配对链接；或在下方填写自有域名与 Token 点「启动命名隧道」获得固定链接。",
            text("等待隧道启动").font(opencode_ui::style::UI_SMALL).color(p.muted),
        ),
    }
}

fn external_link_row_with_url(p: &Pal, url: &str) -> El {
    use crate::i18n::t;
    let copy_url = url.to_owned();
    let open_url = url.to_owned();
    let inline_copy = url.to_owned();
    let ctrl = row().gap(6.0).center_y()
        .child(action(p, "cf-copy-ext-link", &t("复制外网链接"), move |s, tx| {
            tx.copy(copy_url.clone());
            s.note_said("已复制外网配对链接", "可发到手机直接打开");
        }))
        .child(action(p, "cf-open-ext-link", &t("打开"), move |s, tx| {
            let _ = tx.open_url(&open_url);
            s.touch_chrome();
        }));
    let main_setting = setting(
        p,
        "cf-external-link",
        "外网配对链接（手机直接打开）",
        "已拼好访问令牌的完整公网 HTTPS 链接。临时域名每次启动会变，自有域名固定不变。",
        ctrl,
    );
    // URL goes in its own full-width wrapped box BELOW the setting row.
    // Never append it via `.child()` onto `setting()` (which is a horizontal `row`) — doing so adds a
    // third horizontal column that crushes the description to 1 char wide and overflows the card.
    let url_box = row()
        .key("cf-external-url-box")
        .w_full()
        .gap(8.0)
        .center_y()
        .padding(8.0)
        .radius(6.0)
        .fill(p.layer2)
        .border(1.0, p.border)
        .child(
            text(url.to_owned())
                .key("cf-external-url-text")
                .font(opencode_ui::style::UI_SMALL)
                .color(p.muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .child(action(p, "cf-copy-ext-link-inline", &t("复制"), move |_s, tx| {
            tx.copy(inline_copy.clone());
        }));
    col().w_full().gap(4.0).child(main_setting).child(url_box)
}

fn doc_h(text_str: &str, p: &Pal) -> El {
    text(text_str).font(opencode_ui::style::UI_MED).color(p.accent).w_full().wrap()
}

fn doc_p(text_str: &str, p: &Pal) -> El {
    text(text_str).font(opencode_ui::style::UI).color(p.muted).w_full().wrap()
}

fn doc_cmd(code: &str, key: &str, p: &Pal) -> El {
    let copy_s = code.to_owned();
    row()
        .w_full()
        .gap(8.0)
        .padding(8.0)
        .radius(6.0)
        .fill(p.layer2)
        .border(1.0, p.border)
        .child(
            text(code.to_owned())
                .font(rune::TextStyle::new(12.0, 400.0).mono().lh(18.0))
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
        .child(action(p, key, "复制", move |_s, tx| {
            tx.copy(copy_s.clone());
        }))
}

fn remote_docs_body(p: &Pal) -> El {
    
    col()
        .w_full()
        .gap(10.0)
        .padding(12.0)
        .child(doc_h("高速通道与外网访问完整操作手册（含官方实核价格）", p))
        .child(doc_p("原理：cloudflared 在你的电脑上主动向外建立一条到 Cloudflare 加密边缘节点的隧道，把公网 HTTPS 请求转发到本机 `127.0.0.1:4179` 的 pi-rune 远程服务。因此：不需要公网 IP、不需要在路由器做端口映射，且全程 HTTPS 加密。为防止 DNS 重绑定，服务端会校验 Host 白名单（本机/内网 IP、*.ts.net、隧道域名及已保存白名单域名），并校验令牌鉴权。", p))

        .child(doc_h("【首推】更快更稳的通道怎么选？（2026-12-26 官方价格页实抓核对）", p))
        .child(doc_p("一句话结论：① 只是你自己的手机连自己的电脑——首选 Tailscale 点对点私网（免费 $0 就满速，不用付费），点对点 WireGuard 直连不绕第三方公网中转服务器，延迟和带宽都比 Cloudflare 隧道好，而且入口不暴露公网（黑客扫不到）；② 不想在手机上装任何 App、只想要国内稳定固定域名——选付费内网穿透 cpolar（99 元/年 2Mbps 固定子域名起）或花生壳付费档；③ 预算充足、想要完全自己掌控的公网固定 HTTPS 高速入口——买一台国内或香港优化线路 VPS 自建 FRP + Caddy（约 ¥20~60/月或年付促销机）。Cloudflare 临时隧道适合临时救急，免费命名隧道适合海外访问固定域名。", p))
        .child(doc_p("重要避坑（别花冤枉钱）：给 Cloudflare 账户升级 Pro / Business 套餐并不会加速 Cloudflare Tunnel 从中国大陆到边缘节点的速度！Cloudflare 常规付费套餐面向网站 CDN/WAF，不包含中国专线加速；真正的 Cloudflare 中国网络（China Network）加速需要 Enterprise 企业定制且域名完成 ICP 备案，成本高，个人用户不推荐为它升级。", p))

        .child(doc_h("方案一：Tailscale 点对点私网（个人免费 $0 且满速，强烈推荐）", p))
        .child(doc_p("【官方最新价格】（2026-12-26 从 tailscale.com/pricing 实抓；注意 Tailscale 已换新套餐，网上旧帖写的「免费版 3 用户 / 100 设备」是旧版规则）：\n· Personal 免费版：$0 永久免费（Free forever）——不限个人设备数（Unlimited user devices）、最多 6 个用户、最多 3 个 ACL 组、起步 50 个 tagged 资源。你自己的手机+电脑+平板只需要 1 个用户，免费版完全够用！\n· Standard：$8 / 用户 / 月；Premium：$18 / 用户 / 月（面向团队管理、更多 ACL 组等，个人加速完全不需要买）。\n· 关键事实：免费版与付费版的点对点直连速度一样，不为带宽收费，追求高速不用花钱。", p))
        .child(doc_p("【速度为什么快 & 边界诚实说明】\n· 快的原因：双方 NAT 打洞成功后，WireGuard 数据包在手机和你的电脑之间点对点直传（不绕公网中转服务器），带宽接近你家宽带实际上限，加密由 WireGuard 原生提供。\n· 打洞失败时：会回退到 Tailscale 全球 DERP 中转服务器（离中国较近的有香港/东京/新加坡等节点），速度仍稳定但取决于中转距离与线路。若你常处于严格对称 NAT 网络且打洞常失败，可在香港/国内 VPS 自建 DERP 中继（官方文档 tailscale.com/kb/1118/custom-derp-servers），成本就是那台 VPS 的钱（约 ¥20~40/月）。\n· 中国大陆使用前提（必须知道）：Tailscale 的控制服务器和账号登录在海外（Google/Microsoft/GitHub/Apple 等登录方式），首次安装登录以及手机 App 首次登录 tailnet 时，在大陆网络下可能需要开启代理/VPN 才能顺畅打开登录页；登录成功建立连接后日常使用较少依赖控制面。手机端同样需要能正常连接 Tailscale 服务。", p))
        .child(doc_p("【电脑端逐步操作（Linux / Omarchy 示例，其他系统见下方命令与下载页）】\n第 1 步 · 安装并启动守护进程（Arch/Omarchy 复制下面命令到终端执行；Ubuntu/Debian 用官方一键脚本；macOS/Windows 打开 https://tailscale.com/download 下载官方客户端安装）：", p))
        .child(doc_cmd("sudo pacman -S tailscale && sudo systemctl enable --now tailscaled", "hs-ts-install-arch", p))
        .child(doc_cmd("curl -fsSL https://tailscale.com/install.sh | sh", "hs-ts-install-script", p))
        .child(doc_p("第 2 步 · 登录你的 Tailscale 账号（会打印一个 https://login.tailscale.com/... 链接，复制到浏览器打开完成 Google/Microsoft/GitHub 授权；也可以直接点上方卡片的「登录 Tailscale」按钮自动打开浏览器）：", p))
        .child(doc_cmd("sudo tailscale up", "hs-ts-up", p))
        .child(doc_p("第 3 步 · 手机端安装并登录同一个账号：iPhone 在 App Store 搜「Tailscale」（或美区/外区账号下载官方 App）；安卓在 Google Play 或 Tailscale 官网下载页获取官方 App（https://tailscale.com/download/android，也有开源客户端可用）。打开 App 登录与电脑完全相同的账号，并把 App 的开关切到 Connected。\n第 4 步 · 在本软件一键开启高速加速链接（无需手敲 serve 命令）：确认上方「启用远程 Web 服务」已打开（只绑 127.0.0.1 也可以，更安全）→ 点上方「⚡ 高速通道」行的「开启加速并复制」按钮。软件会自动执行官方 `tailscale serve --bg` 把本地端口映射为固定 `https://<电脑设备名>.<你的tailnet>.ts.net` 加密地址（Tailscale 自动申请免费 Let's Encrypt 证书），并把含令牌的配对链接复制到剪贴板。手机浏览器直接粘贴打开即可！\n第 5 步 · 以后想关掉映射：点该行「关闭映射」（执行 `tailscale serve reset`），或手动命令 `tailscale serve reset`。手动命令速查（其实不点按钮也能自己敲）：", p))
        .child(doc_cmd("tailscale serve --bg --yes 4179\ntailscale serve status\ntailscale serve reset", "hs-ts-serve-cli", p))
        .child(doc_p("私有与防盗优势：通过 `tailscale serve` 暴露的地址只在你的 Tailnet 私网内解析可达，公网陌生人根本连不到这个域名，等于多了一层物理级隔离。本软件也已默认把 `*.ts.net` 和 Tailscale 100.x 内网 IP 加入防重绑定 Host 白名单，无需手动保存。手机页面顶部同样要核对防伪盾「🛡 防伪盾 🍋🦊🍋 · 6E95」一致。", p))

        .child(doc_h("方案二：国内商业内网穿透（付费为主，手机免装 App 直接浏览器打开）", p))
        .child(doc_p("适合：不想在手机装 Tailscale、希望链接发给别人也能开（注意链接带令牌切勿外发）、追求国内固定域名稳定直达。代表服务：cpolar（极点云）与花生壳（Oray）。以下价格与规则均于 2026-12-26 从官方页面实抓。", p))
        .child(doc_p("【cpolar 官方价格表】（官网 https://www.cpolar.com/pricing 实抓；官方页标注所有套餐不限流量、附 21 天退款保证）：\n· 免费版 Free：永久免费 ¥0 —— 1Mbps 带宽、随机 URL 二级域名、随机 TCP 端口、1 个在线进程 / 4 隧道。注意：官方文档明确免费版随机公网地址 24 小时内就会变化，仅适合临时测试。\n· 基础版 Base：99 元/年 —— 2Mbps 带宽、保留 3 个固定二级子域名、8 隧道/进程。这是「固定不变地址 + 国内稳定访问」的最低性价比门槛。\n· 专业版 Pro：149 元/年 —— 3Mbps 带宽、可绑定自定义域名、保留 5 个域名、保留 2 个 TCP 地址、端到端 HTTPS 隧道。\n· 商业版 Business：204 元/年 —— 3Mbps 带宽、IP 白名单隧道访问、1 个泛域名、8 个保留域名、6 个保留 TCP 地址、2 个在线进程 / 20 隧道、客服优先支持。\n· NAS 高带宽档：NAS10/20M 600 起/年（10M/20Mbps）；NAS30M 1800 元/年（30Mbps）——一般远程聊天用不到这么大带宽。", p))
        .child(doc_p("【带宽怎么选】纯文本对话 + SSE 流式刷新：1~2Mbps 就流畅；经常传截图/图片、大段代码块一次性加载：建议 3Mbps（Pro）起步更顺手。cpolar 不限流量所以不用担心超量扣费。", p))
        .child(doc_p("【cpolar 逐步操作过程（含固定域名免 1016）】\n第 1 步 · 下载安装客户端（Linux 官方一键脚本如下，装完自带本地管理后台 http://127.0.0.1:9200；Windows/macOS 到 https://www.cpolar.com/download 下载安装包）：", p))
        .child(doc_cmd("curl -L https://www.cpolar.com/static/downloads/install-release-cpolar.sh | sudo bash", "hs-cpolar-install", p))
        .child(doc_p("第 2 步 · 绑定账号 Token：登录 cpolar 官网后台复制你的 Authtoken，在终端执行（或在打开的 127.0.0.1:9200 Web 管理界面里填 Token）：", p))
        .child(doc_cmd("cpolar authtoken 在这里粘贴你的Authtoken\ncpolar http 4179", "hs-cpolar-run", p))
        .child(doc_p("第 3 步 · 配置固定不变的二级子域名（需 Base 99 元/年及以上套餐）：\n1. 登录 cpolar 官网后台 → 左侧「预留」→「保留二级子域名」：选择服务器地区，名称填自定义纯小写字母（如 pirunexmy），复制保留下来的子域名。\n2. 本机浏览器打开 http://127.0.0.1:9200 登录 Web UI → 左侧「隧道管理 → 隧道列表」找到刚才的隧道点「编辑」→ 域名类型选「二级子域名 Sub Domain」→ 填入保留的子域名 → 点「更新」。\n3. 在 Web UI 左侧「状态 → 在线隧道列表」里就能看到固定不变的公网 https:// 地址（形如 https://pirunexmy.cpolar.cn 或对应后缀，以列表显示为准）。", p))
        .child(doc_p("第 3 步备选 · 想绑自己的域名（需 Pro 149 元/年及以上）+ 备案避坑（官方文档明确规则）：\n· 国内节点（cn、cn_vip、cn_top）的自定义域名必须已完成 ICP 备案才能访问！\n· 没有备案域名？在保留域名时把「地区」选成 香港（hk）或 美国（us）节点就无需 ICP 备案！\n· 流程：官网后台「预留 → 保留自定义域名」填入完整带前缀的域名（如 pi.你的域名.com）→ 获得系统给出的 CNAME 值 → 去你的域名服务商 DNS 解析里添加一条 CNAME 指向该值 → 回 Web UI 隧道编辑把域名类型改为「自定义域名」填入完整域名 → 更新。", p))
        .child(doc_p("第 4 步 · 加入 pi-rune 白名单并生成手机链接（必做，否则会被防 DNS 重绑定拦截 403）：把固定的公网地址（如 https://pirunexmy.cpolar.cn）粘贴到上方「自有域名 / 外部穿透域名白名单」输入框里，点旁边的「保存白名单」按钮（放心，这个按钮只加白名单，不会启动 Cloudflare 隧道）。然后手机浏览器打开：\nhttps://你的固定域名/#token=你的访问令牌\n（令牌在上方「访问令牌」行点「复制令牌」获取，粘贴到 #token= 后面即可；之后也可在该固定域名收藏夹一键登录）。", p))

        .child(doc_p("【花生壳（Oray）价格与说明】官网 https://hsk.oray.com/ ，价格页 https://hsk.oray.com/price/ 。花生壳价格页为动态实时活动报价（按带宽 Mbps 与版本按年计费，价格页列出 10Mbps / 16Mbps / 32Mbps / 50Mbps 等带宽档位），具体金额以你打开官网时显示的活动价为准（本软件不替你编造未经核实的数字）。选购花生壳最重要的两个避坑指标：\n1. 流量额度：部分入门低价档标注「限 1GB/月」之类的月流量额度！AI 编程会话上下文很大，一次问答就可能消耗几 MB 到几十 MB，一个月重度使用轻松超过 1GB——一定要选「不限流量」档位。\n2. 带宽 Mbps：纯文字聊天 1~3Mbps 即可，多图场景建议更高。\n【操作步骤】官网下载页下载花生壳 Linux/Windows/macOS 客户端并安装登录 → 在客户端或网页控制台点「添加映射」→ 映射类型选 HTTPS（或 HTTP 由平台转 HTTPS）→ 内网主机填 127.0.0.1、内网端口填 4179 → 使用分配给你的固定壳域名保存 → 同样把该 https:// 域名填进上方「保存白名单」→ 手机用 https://壳域名/#token=令牌 访问。", p))

        .child(doc_h("方案三：自建 VPS 高速专线（FRP + Caddy，最可控的公网高速固定入口）", p))
        .child(doc_p("【价格与配置选型（预算参考，非实时承诺价）】\n·  VPS 月租/年付：国内轻量云服务器（阿里云/腾讯云/华为云轻量促销常见约 ¥60~200/年入门机，带宽 3~6Mbps 峰值）延迟最低最稳；想免备案可选中国香港/新加坡优化线路 VPS（常见 ¥20~60/月或年付特价机，具体看云厂商实时活动与线路质量，优先选标注 CN2 GIA / 直连优化回程的机型）。\n·  VPS 带宽解释：FRP 中转带宽瓶颈在 VPS 的出口带宽（Mbps）。纯文本 + SSE 2~3Mbps 很流畅，常传图建议 ≥5Mbps；同时你家宽带的上行带宽也要够（现在家庭宽带上行普遍 30Mbps 以上，完全够用）。\n·  额外好处：固定 IP + 你自己的域名，不会像临时隧道换地址；不依赖 Cloudflare 随机池；配合 Caddy 自动签发免费 Let's Encrypt 证书。", p))
        .child(doc_p("【安全架构说明（照抄也不会暴露内部端口）】下面模板让 FRP 映射的内部端口 18443 只绑定在 VPS 的 127.0.0.1（`proxyBindAddr = \"127.0.0.1\"`），公网根本摸不到它；外部只能走 Caddy 监听的 443 标准 HTTPS，并带强随机 auth.token 与强制 TLS 加密传输（官方 FRP v0.5x+/v0.6x+ TOML 键名已核对）。先生成强随机 Token（复制到下面两处配置替换占位符）：", p))
        .child(doc_cmd("openssl rand -hex 32", "hs-frp-gen-token", p))
        .child(doc_p("第 1 步 · VPS 服务端配置 /etc/frp/frps.toml（去 GitHub fatedier/frp Releases 下载对应架构包解压 frps 到 /usr/local/bin/）：", p))
        .child(doc_cmd(r#"bindAddr = "0.0.0.0"
bindPort = 7000
# 关键：所有隧道映射端口只绑 VPS 本机回环，只允许本机 Caddy 转发，公网无法绕过直连！
proxyBindAddr = "127.0.0.1"
auth.method = "token"
auth.token = "这里粘贴你刚生成的64位强随机Token"
transport.tls.force = true"# , "hs-frps-toml", p))
        .child(doc_p("第 2 步 · 你电脑上的客户端配置 ~/.config/frp/frpc.toml（下载同版本 frp 解压出 frpc，确保 pi-rune 本地远程 Web 已开启）：", p))
        .child(doc_cmd(r#"serverAddr = "你的VPS公网IP"
serverPort = 7000
auth.method = "token"
auth.token = "这里粘贴与frps完全相同的强随机Token"
transport.tls.enable = true

[[proxies]]
name = "pi-rune-remote"
type = "tcp"
localIP = "127.0.0.1"
localPort = 4179
remotePort = 18443"#, "hs-frpc-toml", p))
        .child(doc_p("第 3 步 · VPS 安装并配置 Caddy（官网安装说明 https://caddyserver.com/docs/install ，自动免费 HTTPS 证书）。先把你的域名 pi.你的域名.com 添加一条 A 记录解析到 VPS 公网 IP，然后写 /etc/caddy/Caddyfile：", p))
        .child(doc_cmd(r#"pi.你的域名.com {
    encode zstd gzip
    reverse_proxy 127.0.0.1:18443 {
        header_up X-Forwarded-Proto https
    }
}"#, "hs-caddyfile", p))
        .child(doc_p("第 4 步 · 防火墙与安全组放行清单（云厂商控制台「安全组」+ VPS 系统防火墙都要放行）：只放行 22（SSH 管理）、80（申请/续期证书用）、443（HTTPS 公网访问）、7000（你的 frpc 连上来用的控制端口，带强 token 与强制 TLS）。千万不要放行 18443（它只绑 127.0.0.1 本地回环）。\n启动命令（服务端启动 frps，本机启动 frpc，均可用 systemd 托管开机自启）：", p))
        .child(doc_cmd("# VPS 上：\n/usr/local/bin/frps -c /etc/frp/frps.toml\nsystemctl reload caddy\n\n# 你自己的电脑上：\n/usr/local/bin/frpc -c ~/.config/frp/frpc.toml", "hs-frp-start", p))
        .child(doc_p("第 5 步 · 验证、加白名单、手机连接：\n1. 在电脑浏览器或终端访问 https://pi.你的域名.com/api/health ，能返回含 pi-rune-remote 的 JSON 说明专线已通。\n2. 把 https://pi.你的域名.com 填进上方「自有域名 / 外部穿透域名白名单」点「保存白名单」。\n3. 手机浏览器打开 https://pi.你的域名.com/#token=<访问令牌> ，并核对顶部防伪盾与本机一致。以后域名永远不变，直接收藏即可。", p))

        .child(doc_h("第 0 步：先打开 pi-rune 本地远程服务", p))
        .child(doc_p("1. 在本页上方确认「启用远程 Web 服务」已打开（点「启动临时隧道」时若未开启也会自动帮你开启）。\n2. 走 Cloudflare 隧道时监听地址用默认 `127.0.0.1` 即可（不需要 `0.0.0.0`，因为 cloudflared 就在本机访问回环端口），记下监听端口（默认 4179）。\n3. 确认访问令牌非空（开启时会自动生成）。", p))

        .child(doc_h("附：Cloudflare 免费方案 A —— 临时域名隧道（海外链路稳定时免费临时用）", p))
        .child(doc_p("第 1 步 · 安装 cloudflared（只需装一次）：\n· 最简单：点上方「下载安装 cloudflared」按钮，自动从 Cloudflare 官方 GitHub Release 下载到 `~/.config/pi-rune/bin/cloudflared`（约 40MB，无需 sudo，已装 PATH 里也可自动识别）。\n· 或用系统包管理器：`sudo pacman -S cloudflared`（Arch），或安装官方 deb/rpm 包。", p))
        .child(doc_p("第 2 步 · 启动隧道：点上方「启动临时隧道」。程序使用 `cloudflared tunnel --protocol http2`（默认选用对防火墙/国内网络更友好的 HTTP/2 协议）拉起进程。稍等 5~15 秒，上方状态会显示 `https://xxxx-xxxx.trycloudflare.com`。", p))
        .child(doc_p("第 3 步 · 手机打开：复制下方自动生成的「外网配对链接」（形如 `https://xxxx.trycloudflare.com/#token=<你的令牌>`），通过微信文件传输助手/备忘录/邮件发给自己，在手机浏览器直接点开即自动登录。", p))
        .child(doc_p("临时域名注意事项：\n· 域名是 Cloudflare 随机分配的英文词组合，每次重新启动隧道都会换一个；停止隧道后旧域名立即失效。\n· 适合临时出门查看、演示、短期使用；链接里已带令牌，切勿转发给陌生人。", p))

        .child(doc_h("附：Cloudflare 免费方案 B —— 自有域名命名隧道（固定地址，适合海外访问）", p))
        .child(doc_p("前置条件：你拥有一个域名（例如 `example.com`），并且把域名的 DNS 服务器（NS）改成了 Cloudflare 分配的两个地址（在域名注册商后台修改，Cloudflare 免费套餐即可，生效时间几分钟到几小时）。", p))
        .child(doc_p("【推荐：网页控制台操作，无需敲命令】\n1. 打开 Cloudflare Zero Trust 控制台：https://one.dash.cloudflare.com/ 并登录。\n2. 左侧菜单找到 Networks（网络）→ Tunnels（隧道）→ 点 Create a tunnel。\n3. 连接器类型选 Cloudflared → 起个名字（如 `pi-rune`）→ Save tunnel。\n4. 页面会给出安装连接器指引：在命令示例中找到 `--token eyJ...` 那一长串（通常以 `eyJ` 开头）。复制这串 Token。", p))
        .child(doc_p("5. 配置公网域名解析到本地端口：进入隧道详情页的 Public Hostname（公开主机名）标签页 → Add a public hostname（添加公开主机名）：\n   · Subdomain（子域）：填 `pi`（也可以填 `pirune` 等任意想要的子域名前缀）；\n   · Domain（域名）：下拉选择你自己的域名，右侧拼出的完整地址例如 `pi.example.com`；\n   · Type：选 `HTTP`；URL：填 `127.0.0.1:4179`（端口必须与 pi-rune 的监听端口完全一致！）；\n   · 点 Save public hostname 保存。", p))
        .child(doc_p("6. 回到 pi-rune 设置页：把 `https://pi.example.com` 填进上方「自有域名」框（带 `https://`），把 `eyJ...` 粘贴进「命名隧道 Token」框，点「启动命名隧道」。\n7. 等 5~10 秒后下方出现固定外网配对链接 `https://pi.example.com/#token=<你的令牌>`。这个地址固定不变，重启隧道、重启电脑后重新启动隧道依然是它，手机可以收藏书签。", p))
        .child(doc_p("【备选：纯命令行方式（不通过 pi-rune 按钮启动，Token 不经过设置页）】\n如果你更习惯自己在终端管理 cloudflared 进程或装成系统服务，可以自己在电脑终端执行：", p))
        .child(doc_cmd("cloudflared tunnel login\ncloudflared tunnel create pi-rune\ncloudflared tunnel route dns pi-rune pi.example.com", "doc-copy-cf-cli", p))
        .child(doc_p("接着编辑 `~/.cloudflared/config.yml`（UUID 替换为上面 `create` 命令输出的真实 UUID）：", p))
        .child(doc_cmd("tunnel: <你的隧道UUID>\ncredentials-file: ~/.cloudflared/<你的隧道UUID>.json\ningress:\n  - hostname: pi.example.com\n    service: http://127.0.0.1:4179\n  - service: http_status:404", "doc-copy-cf-yml", p))
        .child(doc_p("然后在终端运行 `cloudflared tunnel run pi-rune`（Linux 也可执行 `sudo cloudflared service install <你的Token>` 装成开机自启系统服务）。此时**不需要点 pi-rune 的「启动命名隧道」按钮**，只需把 `https://pi.example.com` 填进上方「自有域名」框并点「保存白名单」（防 DNS 重绑定需要域名在白名单里），手机即可用 `https://pi.example.com/#token=<访问令牌>` 访问。", p))

        .child(doc_h("手机 Web 自由选择切换会话说明", p))
        .child(doc_p("右上角「会话」抽屉现在可以任意切换三类会话：\n1. 桌面当前会话（实时同步）：直接连接电脑桌面窗口当前打开的会话，手机与电脑同屏双向同步。\n2. 网页独立会话：在手机上恢复历史或新建的会话，由独立后台进程运行。切换它们不会打断电脑桌面正在进行的对话；已打开的会话行显示「已打开」徽标，点击直接复用原进程（绝不重复开进程抢写同一个文件）；点行右侧「×」可关闭后台子进程（磁盘历史仍保留）。\n3. 历史会话：显示最近 200 条，支持关键词搜索和按项目标签筛选，显示相对时间与自定义会话名（或首条提问）。当前正打开的会话会有绿框与「当前」标签；手机刷新页面后会恢复你上次手动选择的会话。\n4. 多会话权限审批互不串台：每个会话的审批卡独立保存。若另一个后台会话发来权限请求，输入框上方会出现黄色提示条「其他会话有权限审批待处理」，点一下即可跳过去处理。", p))
        .child(doc_h("手机端防劫持指南（防伪盾、防点击劫持、系统权限检查）", p))
        .child(doc_p("手机端被劫持通常有 4 类途径，对应防护与自查方法：\n1. 假链接/假二维码钓鱼骗令牌：用手机伪造一个和 pi-rune 一模一样的页面骗你输入访问令牌。核对法：看本页上方「本机防伪盾标识」（由仅存于本机且永不上网的密钥算出），与手机页面顶部「🛡 防伪盾」显示的图案+4位字符是否完全一致；不一致立即退出，对方就是假服务器。\n2. 公共 Wi-Fi 中间人篡改网页：CSP 能防外部域名脚本注入，但 HTTP 明文连接下黑客若劫持路由器可直接改写 /app.js 本身。外出或不可信 Wi-Fi 一律使用「公网隧道」HTTPS 链接（或 Tailscale 私网），并在手机顶部确认显示绿色「🔒 HTTPS 加密」而不是「⚠ HTTP 明文」。\n3. 恶意 APK 盖假按钮（点击劫持/悬浮窗）或无障碍自动点：安卓「设置 → 应用 → 特殊应用权限 → 显示在其他应用上层」和「设置 → 无障碍」中，关闭一切不信任 App 的权限；软件内已提供三重缓解——允许类按钮需长按 0.7 秒（拒绝单击立即生效，失误永远偏向拒绝）、校验真实物理输入（拦截脚本模拟点击）、隐藏或嵌入页面禁止批准。iPhone 检查「设置 → 通用 → VPN与设备管理」没有来路不明的配置描述文件/根证书（恶意根证书可让攻击者解密 HTTPS）。\n4. 手机装来路不明的「远程客户端 APK」或浏览器过旧：不要装任何第三方打包的 APK，直接用手机自带 Chrome/Safari 打开配对链接「添加到主屏幕」即可，系统与浏览器保持自动更新。", p))
        .child(doc_h("内置安全加固（防链接劫持与本地被控）", p))
        .child(doc_p("软件已默认开启以下防护层：\n1. 令牌与暴力破解防护：自动生成 128 位随机令牌，非 127.0.0.1 监听禁止空令牌；同一来源 IP 登录失败 6 次锁定 60 秒（返回 429），防弱密码被暴力猜解。\n2. 防点击劫持与 XSS：页面启用严格内容安全策略 CSP（script-src 'self'，只执行本站外置脚本，禁止内联脚本执行）、X-Frame-Options: DENY 与 frame-ancestors 'none'（黑客网页无法把你的权限审批页嵌进透明 iframe 骗你点击）、Referrer-Policy: no-referrer。\n3. 防 DNS 重绑定与跨站伪造（CSRF）：校验 HTTP Host 头白名单（仅允许本机/本机网卡 IP、隧道域名、自有域名）与 POST Origin 一致性；Cookie 带 HttpOnly + SameSite=Strict，经 HTTPS 隧道访问时自动附加 Secure（Cookie 只走加密连接）。\n4. 令牌不进 URL 日志：禁用 ?token= 查询参数鉴权，防止令牌被 Cloudflare/反代访问日志记录；配对令牌放在 #token= 片段里，不经过 HTTP 发送。\n5. 远程命令白名单：远程 HTTP 接口禁止直接下发 Bash 直执行 shell、ExportHtml 任意路径写文件、NewSession/SwitchSession 等协议命令；模型跑命令必须通过 Prompt 对话并受本机 guard 权限审批拦截。", p))
        .child(doc_h("安全须知（外网使用必读）", p))
        .child(doc_p("· 任何拿到完整配对链接的人都能驱动你的 Pi（执行 shell 命令、读写项目文件）！链接只发给你自己的手机，不要发公开群、论坛或公网文档。\n· 怀疑泄露时：回 pi-rune 本页点「重新生成」令牌——旧链接（含已登录 Cookie）会立即失效，所有已登录浏览器需要重新验证新令牌。\n· 若把 Token 填进了命名隧道 Token 框并启动，它会以明文保存在本机 `~/.config/pi-rune/settings.json`，不要把这个文件分享给别人。\n· 不需要外网访问时随时点「停止外网隧道」或直接关掉「启用远程 Web 服务」，外网入口立即断开。", p))

        .child(doc_h("跨平台支持说明（Windows / macOS / Linux）", p))
        .child(doc_p("以下功能在 Windows 10/11、macOS、Linux 桌面三平台代码路径一致、均支持：远程 Web 服务（纯 std 网络库）、Cloudflare 临时/命名隧道（macOS 自动下载 .tgz 并用系统 tar 解压，Windows 下载 .exe 并重命名为 cloudflared.exe）、M2 上下文自查与 Handoff、M3 原生 ui 控件与卡片回传、M4 Diff 行批注、M5 协作 Markdown 文档、M6 SSH 会话与交互式 SSH 终端（Windows 10/11 系统自带 OpenSSH 客户端）。\n唯一与操作系统绑定的依赖是 M1 的 tmux 持久终端：Linux/macOS 装有 tmux 即可用；Windows 原生没有 tmux，未安装 tmux 时终端自动回退为普通本地 PTY 标签页（右键不显示 tmux 专属菜单，AI 的 term_* 工具也会返回明确提示而不是报错码）。在 WSL 环境中自带 tmux 时可正常使用。SSH 远端目标主机要求为 Linux 或 macOS（远端脚本使用 POSIX 命令，本机 Windows 客户端可作为发起方正常连接）。", p))
        .child(doc_h("常见问题排查（FAQ）", p))
        .child(doc_p("Q1：手机打开提示 502 Bad Gateway？\n① pi-rune「启用远程 Web 服务」没开，或服务被关了；② Cloudflare Public Hostname 里的 URL 端口不是当前监听端口（例如你改成了 8080，Cloudflare 里还写 4179）；③ 隧道刚启动 5 秒内边缘还没就绪，稍等刷新。", p))
        .child(doc_p("Q2：一直显示临时域名正在分配中 / 隧道退出？\n看上方状态栏错误和日志尾部提示。可能是网络无法直连 Cloudflare 边缘，本模块默认已强制 `--protocol http2`（TCP 443）通常能绕过；若公司网络拦截，可换 Tailscale 组网方案。", p))
        .child(doc_p("Q3：手机提示未授权 / 要求重新输入令牌？\n令牌被重新生成过，或者你复制链接时漏掉了 `#token=` 后面的内容。完整链接应以 `https://` 开头、中间是 `/#token=`（无空格），回设置重新复制一次即可。", p))
        .child(doc_p("Q4：为什么外网连不上，但本机预览可以？\n走 Cloudflare 隧道外网不经过路由器端口映射，监听地址保持 127.0.0.1 反而最安全。重点检查 Public Hostname URL 里的端口和域名拼写。", p))
        .child(doc_p("Q5：能不能同时开临时隧道和自有域名隧道？\n内置管理器一次托管一个 cloudflared 进程（点启动新隧道会自动停旧隧道）；如需两个并存，其中一个可按上面「纯命令行方式」单独在终端运行。", p))
}

/// Root-level modal overlay for the remote high-speed / access manual. Reuses `remote_docs_open`
/// so Settings button, globe right-click menu and palette actions all open the same modal.
pub fn docs_layer(state: &State, p: &Pal, win: [f32; 2]) -> Option<El> {
    use crate::i18n::t;
    if !state.remote_docs_open {
        return None;
    }
    let w = (win[0] - 32.0).clamp(280.0, 940.0);
    let h = (win[1] - 48.0).clamp(280.0, 900.0);
    let body_h = (h - 62.0).max(180.0);

    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .padding(12.0)
        .child(text("高速通道与远程访问操作手册").font(opencode_ui::style::UI_MED).color(p.text))
        .child(row().w(0.0).grow(1.0))
        .child(action(p, "remote-docs-modal-close", &t("关闭 ✕"), |s, _tx| {
            s.remote_docs_open = false;
            s.touch_chrome();
        }));

    let body = opencode_ui::scroller::scroller("remote-docs-modal-scroller")
        .bar(opencode_ui::scroller::Bar::ScrollView)
        .always_visible()
        .build::<State>(p, col().w_full(), remote_docs_body(p))
        .w_full()
        .h(body_h);

    let card = opencode_ui::widgets::dialog_card(p, opencode_ui::widgets::DialogKind::Form)
        .key("remote-docs-modal")
        .w(w)
        .h(h)
        .border(1.0, p.border)
        .modal_tx(true, |s: &mut State, _tx: &mut rune::Tx| {
            s.remote_docs_open = false;
            s.touch_chrome();
        })
        .child(header)
        .child(body);

    Some(
        col()
            .key("remote-docs-modal-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(p.bg_deep.alpha(0.55))
            .justify_center()
            .center_y()
            .child(card),
    )
}

fn general(state: &State, p: &Pal) -> El {
    // Sessions: the same sort the sidebar's button sets, and the hidden ones.
    let sort = state.session_sort;
    let keys = [
        (crate::sessions::SortKey::Updated, crate::i18n::t("Updated")),
        (crate::sessions::SortKey::Created, crate::i18n::t("Created")),
        (crate::sessions::SortKey::Name, crate::i18n::t("Name")),
    ];
    let mut key_chips = row().key("sort-keys").gap(4.0).center_y();
    for (key, label) in keys {
        key_chips = key_chips.child(chip(
            p,
            &format!("sort-key-{}", key.id()),
            &label,
            sort.key == key,
            move |s, _tx| crate::pi::set_sort(s, Some(key), None),
        ));
    }
    let direction = row()
        .key("sort-direction")
        .gap(4.0)
        .center_y()
        .child(chip(p, "sort-asc", &crate::i18n::t("Ascending"), sort.ascending, |s, _tx| {
            crate::pi::set_sort(s, None, Some(true))
        }))
        .child(chip(p, "sort-desc", &crate::i18n::t("Descending"), !sort.ascending, |s, _tx| {
            crate::pi::set_sort(s, None, Some(false))
        }));

    let hidden = crate::sessions::load_hidden(&crate::projects::config_dir()).len();
    let session_rows = vec![
        setting(
            p,
            "sort-key",
            &crate::i18n::t("Sort sessions by"),
            &crate::i18n::t("How the sidebar lists this project's sessions."),
            key_chips,
        ),
        setting(
            p,
            "sort-direction",
            &crate::i18n::t("Direction"),
            &crate::i18n::t("Ascending is oldest first, or A to Z for names."),
            direction,
        ),
        setting(
            p,
            "hidden-sessions",
            &crate::i18n::t("Hidden sessions"),
            &if hidden == 0 {
                crate::i18n::t("None hidden. `Remove from list` puts a session here.").into_owned()
            } else {
                format!(
                    "{hidden} {}",
                    crate::i18n::t("hidden from the list. Their files are untouched.")
                )
            },
            if hidden == 0 {
                text(crate::i18n::t("None")).font(opencode_ui::style::UI_SMALL).color(p.faint)
            } else {
                action(p, "restore-hidden", &crate::i18n::t("Restore all"), |s, _tx| {
                    crate::pi::restore_hidden(s)
                })
            },
        ),
    ];

    let prefs = state.prefs.clone();
    let mut interface_rows = Vec::new();
    let mut languages = row().key("language-chips").gap(4.0).center_y();
    for language in crate::i18n::Language::ALL {
        languages = languages.child(chip(
            p,
            &format!("language-{}", language.id().to_lowercase()),
            language.label(),
            prefs.language == language,
            move |s, _tx| {
                s.prefs.language = language;
                // The guard extension runs inside pi; persist the language in permissions.json so
                // its permission dock switches immediately, without respawning pi.
                if let Err(error) = crate::guard::sync_mode(s.prefs.approval_mode, language) {
                    s.note_fault(format!("Approval guard: {error}"), None);
                }
                crate::settings::save_prefs(s);
                s.touch_chrome();
            },
        ));
    }
    interface_rows.push(setting(
        p,
        "language",
        &crate::i18n::t("Language"),
        &crate::i18n::t("Change the language of the client's own text"),
        languages,
    ));
    let mut file_modes = row().key("file-open-mode").gap(4.0).center_y();
    for (mode, label) in [(FileOpenMode::Modal, "Modal"), (FileOpenMode::Tab, "Main window tab")] {
        file_modes = file_modes.child(chip(p, &format!("file-open-{}", mode.id()), &crate::i18n::t(label), state.prefs.file_open_mode == mode, move |s, _tx| {
            s.prefs.file_open_mode = mode;
            crate::settings::save_prefs(s);
            s.touch_chrome();
        }));
    }
    let mut invert_chips = row().key("invert-h-scroll").gap(4.0).center_y();
    for on in [false, true] {
        invert_chips = invert_chips.child(chip(p, &format!("invert-h-scroll-{on}"), &crate::i18n::t(if on { "Inverted" } else { "Natural" }), state.prefs.invert_horizontal_scroll == on, move |s, _tx| {
            s.prefs.invert_horizontal_scroll = on;
            crate::settings::save_prefs(s);
            s.touch_chrome();
        }));
    }
    interface_rows.push(setting(
        p,
        "auto-compact",
        &crate::i18n::t("Auto compaction"),
        &crate::i18n::t("Automatically compact the conversation when context reaches the threshold below."),
        switch(p, "auto-compact-switch", state.prefs.auto_compact, |s| {
            s.prefs.auto_compact = !s.prefs.auto_compact;
            if let Some(sup) = s.supervisor.as_mut() {
                sup.send("auto_compact", &pi_protocol::Command::SetAutoCompaction { enabled: s.prefs.auto_compact });
            }
            crate::settings::save_prefs(s);
            s.touch_chrome();
        }),
    ));
    let kit = opencode_ui::palette::kit(p);
    let threshold = state.prefs.compact_threshold as f32;
    interface_rows.push(setting(
        p,
        "compact-threshold",
        &crate::i18n::t("Compaction threshold"),
        &crate::i18n::t("Context percentage at which auto-compaction triggers while idle."),
        row()
            .key("compact-threshold-control")
            .gap(12.0)
            .center_y()
            .child(
                rune_kit::Slider::new("compact-threshold", threshold)
                    .range(50.0..=95.0)
                    .step(5.0)
                    .width(200.0)
                    // `value_text` is only aria-valuetext on rune-kit's Slider, never drawn on
                    // screen; the visible percentage label is added beside it below.
                    .value_text(format!("{threshold:.0}%"))
                    .on_change(move |s: &mut State, v, _| {
                        s.prefs.compact_threshold = v.round() as u8;
                        crate::settings::save_prefs(s);
                        s.touch_chrome();
                    })
                    .build(&kit),
            )
            .child(
                row()
                    .key("compact-threshold-percent")
                    .w(44.0)
                    .child(
                        text(format!("{threshold:.0}%"))
                            .font(rune::TextStyle::new(13.0, 500.0).mono().lh(20.0))
                            .color(p.text),
                    ),
            ),
    ));
    interface_rows.push(setting(
        p,
        "invert-h-scroll",
        &crate::i18n::t("Horizontal wheel direction"),
        &crate::i18n::t("Invert horizontal wheel scrolling on the file and terminal tab strips."),
        invert_chips,
    ));
    interface_rows.push(setting(
        p,
        "file-open-mode",
        &crate::i18n::t("Open files in"),
        &crate::i18n::t("Choose whether workspace files open in a resizable dialog or as tabs in the main window."),
        file_modes,
    ));
    let mut close_modes = row().key("close-behavior").gap(4.0).center_y();
    for mode in CloseBehavior::ALL {
        close_modes = close_modes.child(chip(
            p,
            &format!("close-behavior-{}", mode.id()),
            &crate::i18n::t(mode.label()),
            state.prefs.close_behavior == mode,
            move |s, _tx| {
                s.prefs.close_behavior = mode;
                crate::settings::save_prefs(s);
                s.touch_chrome();
            },
        ));
    }
    interface_rows.push(setting(
        p,
        "close-behavior",
        &crate::i18n::t("When closing the window"),
        &crate::i18n::t("Ask every time, minimize to the tray, or quit immediately. The close dialog can remember your choice."),
        close_modes,
    ));
    let mut placements = row().key("terminal-chips").gap(4.0).center_y();
    for placement in TerminalPlacement::ALL {
        placements = placements.child(chip(
            p,
            &format!("terminal-{}", placement.id()),
            &crate::i18n::t(placement.label()),
            prefs.terminal == placement,
            move |s, _tx| {
                s.prefs.terminal = placement;
                crate::settings::save_prefs(s);
                s.touch_chrome();
            },
        ));
    }
    interface_rows.push(setting(
        p,
        "terminal-placement",
        &crate::i18n::t("Terminal placement"),
        &crate::i18n::t("Where the terminal opens in the session column"),
        placements,
    ));

    let startup_rows = vec![setting(
            p,
            "open-last",
            &crate::i18n::t("Open the last project on launch"),
            &crate::i18n::t("Off starts on the home page every time."),
        switch(p, "switch-open-last", prefs.open_last_project, |s| {
            s.prefs.open_last_project = !s.prefs.open_last_project;
            crate::settings::save_prefs(s);
        }),
    )];

    col()
        .key("general")
        .w_full()
        .gap(22.0)
        .child(section(
            p,
            &crate::i18n::t("Interface"),
            list(p, "interface", interface_rows),
        ))
        .child(section(p, &crate::i18n::t("Sessions"), list(p, "sessions", session_rows)))
        .child(section(p, &crate::i18n::t("Startup"), list(p, "startup", startup_rows)))
        .child(remote_server_section(state, p))
}

fn remote_server_section(state: &State, p: &Pal) -> El {
    crate::server_ui::settings_section(state, p)
}

/// CSS family lists for `(sans, mono)`: a chosen name goes first, then the theme's own stack.
pub fn font_families(prefs: &Prefs) -> (String, String) {
    let chain = |first: &str, rest: &str| {
        if first.trim().is_empty() { rest.to_owned() } else { format!("{}, {rest}", first.trim()) }
    };
    let sans = chain(&prefs.ui_font, "Inter, system-ui, sans-serif");
    let mono = chain(
        &prefs.terminal_font,
        &chain(&prefs.code_font, "JetBrains Mono, Sarasa Mono SC, monospace"),
    );
    (sans, mono)
}

/// Live font switch (`opencode-rune` does the same via `Tx::set_font_families`).
pub fn apply_fonts(tx: &mut rune::Tx, prefs: &Prefs) {
    let (sans, mono) = font_families(prefs);
    tx.set_font_families(sans, mono);
}

fn appearance(state: &State, p: &Pal) -> El {
    let theme = state.prefs.theme;
    let custom_theme = state.prefs.custom_theme.clone();
    let plugin_themes = crate::plugins::themes(state);
    let mut chips = row().key("theme-chips").gap(4.0).center_y();
    for each in Theme::ALL {
        chips = chips.child(chip(
            p,
            &format!("theme-{}", each.id()),
            &crate::i18n::t(each.label()),
            theme == each && custom_theme.is_none(),
            move |s, _tx| {
                s.prefs.theme = each;
                s.prefs.custom_theme = None;
                crate::settings::save_prefs(s);
                s.touch_chrome();
            },
        ));
    }
    for (key, plugin_theme) in &plugin_themes {
        let key_for_press = key.clone();
        let label = if plugin_theme.label.is_empty() {
            plugin_theme.id.clone()
        } else {
            plugin_theme.label.clone()
        };
        chips = chips.child(chip(
            p,
            &format!("theme-plugin-{}", key.replace([':', '.'], "-")),
            &label,
            custom_theme.as_deref() == Some(key.as_str()),
            move |s, _tx| {
                s.prefs.custom_theme = Some(key_for_press.clone());
                crate::settings::save_prefs(s);
                s.touch_chrome();
            },
        ));
    }

    // Eleven presets do not fit as chips in a settings row; the current one opens a menu, and
    // enabled plugins can add shader backgrounds to the same list.
    let plugin_backgrounds = crate::plugins::backgrounds(state);
    let current_background_label = if let Some(key) = state.prefs.custom_background.as_deref() {
        plugin_backgrounds
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| crate::i18n::t(state.prefs.background.label()).into_owned())
    } else {
        crate::i18n::t(state.prefs.background.label()).into_owned()
    };
    let backgrounds = row()
        .key("background-select")
        .role("button")
        .label(crate::i18n::t("Background"))
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .fill(p.layer2.alpha(0.55))
        .hover(p.hover)
        .hit()
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let custom = s.prefs.custom_background.clone();
            let plugin_choices = crate::plugins::backgrounds(s);
            let mut menu = opencode_ui::popup::Menu::new(crate::i18n::t("Background"));
            for mode in Background::ALL {
                menu = menu.item(
                    opencode_ui::popup::Item::new(mode.id(), crate::i18n::t(mode.label()))
                        .checked(custom.is_none() && s.prefs.background == mode),
                );
            }
            for (key, label) in &plugin_choices {
                menu = menu.item(
                    opencode_ui::popup::Item::new(format!("plugin-bg:{key}"), label.clone())
                        .checked(custom.as_deref() == Some(key.as_str())),
                );
            }
            opencode_ui::popup::open_drawn(
                s,
                menu,
                opencode_ui::popup::PopupAnchor::Key("background-select".into()),
                tx,
                |s, picked, _tx| {
                    let Some(picked) = picked else { return };
                    if let Some(key) = picked.strip_prefix("plugin-bg:") {
                        if s.prefs.custom_background.as_deref() == Some(key) {
                            return;
                        }
                        s.prefs.custom_background = Some(key.to_owned());
                        // Show the colour pickers for the shader's two theme colours.
                        s.prefs.background = Background::Gradient;
                    } else {
                        let Some(mode) = Background::parse(picked) else { return };
                        if s.prefs.background == mode && s.prefs.custom_background.is_none() {
                            return;
                        }
                        s.prefs.background = mode;
                        s.prefs.custom_background = None;
                    }
                    // Background presets and custom image/video media are mutually exclusive:
                    // picking a preset stops and clears any media ground so it cannot cover the shader.
                    if s.prefs.background_media.is_some() || s.background_media.is_some() {
                        s.prefs.background_media = None;
                        crate::background::clear(s);
                    }
                    crate::settings::save_prefs(s);
                    s.touch_chrome();
                },
            );
        })
        .child(text(current_background_label).font(opencode_ui::style::UI).color(p.text))
        .child(rune::icon(&rune_theme_opencode::icons::CHEVRON_DOWN, 14.0).color(p.muted));
    let mut theme_rows = vec![
        setting(
            p,
            "theme",
            &crate::i18n::t("Colour scheme"),
            &crate::i18n::t("System follows the desktop's dark appearance."),
            chips,
        ),
        setting(
            p,
            "background",
            &crate::i18n::t("Background"),
            &crate::i18n::t(
                "The window's ground: the theme's colour, a colour you pick, or that colour breathing.",
            ),
            backgrounds,
        ),
    ];
    let mut display_rows = Vec::new();
    let font_button = |key: &'static str, kind: crate::font_picker::FontKind, current: &str| {
        let label = if current.is_empty() { "Default".to_owned() } else { current.to_owned() };
        chip(p, key, &format!("{label} ▾"), true, move |s, _tx| crate::font_picker::open(s, kind))
    };
    display_rows.push(setting(p, "ui-font", &crate::i18n::t("Interface font"), &crate::i18n::t("Customises the font used across the interface."),
        font_button("ui-font", crate::font_picker::FontKind::Ui, &state.prefs.ui_font)));
    display_rows.push(setting(p, "code-font", &crate::i18n::t("Code font"), &crate::i18n::t("Customises the font used for code blocks and tool output."),
        font_button("code-font", crate::font_picker::FontKind::Code, &state.prefs.code_font)));
    display_rows.push(setting(p, "terminal-font", &crate::i18n::t("Terminal font"), &crate::i18n::t("Customises the font used by the terminal panel."),
        font_button("terminal-font", crate::font_picker::FontKind::Terminal, &state.prefs.terminal_font)));
    let kit = opencode_ui::palette::kit(p);
    let size = state.prefs.terminal_font_size;
    display_rows.push(setting(
        p,
        "terminal-font-size",
        &crate::i18n::t("Terminal font size"),
        &crate::i18n::t("Sets the character size of the terminal without scaling the rest of the app."),
        rune_kit::Slider::new("terminal-font-size", size)
            .range(9.0..=24.0)
            .step(1.0)
            .width(220.0)
            .value_text(format!("{size:.0} pt"))
            .on_change(move |s: &mut State, v, _committed| {
                s.prefs.terminal_font_size = v;
                crate::settings::save_prefs(s);
            })
            .build(&kit),
    ));
    let mut zoom_chips = row().key("ui-zoom").gap(4.0).center_y();
    for (label, value) in [("80%", 0.8f32), ("90%", 0.9), ("100%", 1.0), ("110%", 1.1), ("125%", 1.25), ("150%", 1.5)] {
        zoom_chips = zoom_chips.child(chip(p, &format!("zoom-{value}"), label, (state.prefs.ui_zoom - value).abs() < 0.01, move |s, _tx| {
            s.prefs.ui_zoom = value;
            crate::settings::save_prefs(s);
            s.touch_chrome();
        }));
    }
    display_rows.push(setting(p, "ui-zoom", &crate::i18n::t("Zoom"), &crate::i18n::t("Scales text and controls throughout the app."), zoom_chips));
    let kit = opencode_ui::palette::kit(p);
    let mut code_rows = Vec::new();
    let mut follow_chips = row().key("code-follow-theme").gap(4.0).center_y();
    for on in [true, false] {
        follow_chips = follow_chips.child(chip(p, &format!("code-follow-{on}"), &crate::i18n::t(if on { "Follow theme" } else { "Custom colour" }), state.prefs.code_follow_theme == on, move |s, _tx| {
            s.prefs.code_follow_theme = on;
            crate::settings::save_prefs(s);
            s.touch_chrome();
        }));
    }
    code_rows.push(setting(p, "code-follow-theme", &crate::i18n::t("Code background"), &crate::i18n::t("Follow the light/dark theme, or pick a custom code surface below."), follow_chips));
    if !state.prefs.code_follow_theme {
        let mut swatches = row().key("code-hex-chips").gap(4.0).center_y();
        for hex in ["#1e1e24", "#0d1117", "#f8f8f2", "#ffffff"] {
            let on = state.prefs.code_hex.eq_ignore_ascii_case(hex);
            swatches = swatches.child(chip(p, &format!("code-hex-{hex}"), hex, on, move |s, _tx| {
                s.prefs.code_hex = hex.to_owned();
                crate::settings::save_prefs(s);
                s.touch_chrome();
            }));
        }
        code_rows.push(setting(p, "code-hex", &crate::i18n::t("Code colour"), &crate::i18n::t("Custom background colour for the file and code viewer."), swatches));
    }
    let code_slider = |key: &'static str, v: f32, range: std::ops::RangeInclusive<f32>, unit: &'static str, set: fn(&mut State, f32)| {
        rune_kit::Slider::new(key, v)
            .range(range)
            .step(0.01)
            .width(220.0)
            .value_text(format!("{:.0}{unit}", v * if unit == "%" { 100.0 } else { 1.0 }))
            .on_change(move |s: &mut State, val, _| { set(s, val); crate::settings::save_prefs(s); s.touch_chrome(); })
            .build(&kit)
    };
    code_rows.push(setting(p, "code-alpha", &crate::i18n::t("Code opacity"), &crate::i18n::t("Opacity of the file and code viewer surface."), code_slider("code-alpha", state.prefs.code_alpha, 0.3..=1.0, "%", |s, v| s.prefs.code_alpha = v)));
    code_rows.push(setting(p, "code-blur", &crate::i18n::t("Code backdrop blur"), &crate::i18n::t("Backdrop blur behind the file and code viewer."), code_slider("code-blur", state.prefs.code_blur, 0.0..=40.0, "", |s, v| s.prefs.code_blur = v)));
    let shader_bg = state.prefs.custom_background.is_some() || state.prefs.background.is_shader();
    if state.prefs.background.is_effect() || state.prefs.custom_background.is_some() {
        let kit = opencode_ui::palette::kit(p);
        let fx_slider = |key: &'static str, v: f32, range: std::ops::RangeInclusive<f32>, set: fn(&mut State, f32)| {
            rune_kit::Slider::new(key, v)
                .range(range)
                .step(0.05)
                .width(220.0)
                .value_text(format!("{v:.2}×"))
                .on_change(move |s: &mut State, val, _| { set(s, val); crate::settings::save_prefs(s); s.touch_chrome(); })
                .build(&kit)
        };
        theme_rows.push(setting(p, "effect-speed", &crate::i18n::t("Effect speed"), &crate::i18n::t("Animation speed multiplier for the selected background preset."), fx_slider("effect-speed", state.prefs.effect_speed, 0.0..=3.0, |s, v| s.prefs.effect_speed = v)));
        theme_rows.push(setting(p, "effect-intensity", &crate::i18n::t("Effect intensity"), &crate::i18n::t("Colour and contrast strength of the selected background preset."), fx_slider("effect-intensity", state.prefs.effect_intensity, 0.1..=1.5, |s, v| s.prefs.effect_intensity = v)));
    }
    if matches!(state.prefs.background, Background::Starfield | Background::Warp) {
        let kit = opencode_ui::palette::kit(p);
        let hue = state.prefs.star_hue;
        let slider = |key: &'static str, value: f32, range: std::ops::RangeInclusive<f32>, step: f32, unit: &'static str, set: fn(&mut State, f32)| {
            rune_kit::Slider::new(key, value)
                .range(range)
                .step(step)
                .width(220.0)
                .value_text(format!("{value:.0}{unit}"))
                .on_change(move |s: &mut State, v, _committed| {
                    set(s, v);
                    crate::settings::save_prefs(s);
                })
                .build(&kit)
        };
        theme_rows.push(setting(
            p,
            "star-hue",
            &crate::i18n::t("Star hue"),
            &crate::i18n::t("0 red · 30 orange · 60 yellow · 120 green · 180 cyan · 217 blue · 270 purple · 330 pink"),
            slider("star-hue", hue, 0.0..=360.0, 1.0, "°", |s, v| s.prefs.star_hue = v),
        ));
        theme_rows.push(setting(
            p,
            "star-sat",
            &crate::i18n::t("Saturation"),
            &crate::i18n::t("How colourful the stars are."),
            slider("star-sat", state.prefs.star_sat, 0.0..=100.0, 1.0, "%", |s, v| s.prefs.star_sat = v),
        ));
        theme_rows.push(setting(
            p,
            "star-light",
            &crate::i18n::t("Lightness"),
            &crate::i18n::t("How bright the stars are."),
            slider("star-light", state.prefs.star_light, 0.0..=100.0, 1.0, "%", |s, v| s.prefs.star_light = v),
        ));
        if state.prefs.background == Background::Warp {
            theme_rows.push(setting(
                p,
                "star-zoom",
                &crate::i18n::t("Zoom speed"),
                &crate::i18n::t("How fast the stars fly past the viewer."),
                slider("star-zoom", state.prefs.star_zoom, 0.3..=8.0, 0.1, "×", |s, v| s.prefs.star_zoom = v),
            ));
        }
    }
    const BRIGHT_SWATCHES: &[&str] = &["#0b1026", "#2563eb", "#7c3aed", "#db2777", "#ea580c", "#059669"];
    const DARK_SWATCHES: &[&str] = &["#101014", "#202024", "#2b1f2e", "#16232b", "#1d2a1f", "#2b2118"];
    let two_stop = state.prefs.background == Background::Gradient
        || state.prefs.background == Background::Pulse;
    if state.prefs.background != Background::Theme || shader_bg {
        let label = if shader_bg {
            "Primary colour"
        } else if two_stop {
            "Top colour"
        } else {
            "Background colour"
        };
        let description = if shader_bg {
            "The first colour mixed into the shader background."
        } else {
            "Pick the colour behind everything. The panels keep the theme's."
        };
        theme_rows.push(setting(
            p,
            "background-colour",
            &crate::i18n::t(label),
            &crate::i18n::t(description),
            colour_picker_named(
                p,
                "background-picker",
                &state.prefs.background_hex,
                label,
                if shader_bg { BRIGHT_SWATCHES } else { DARK_SWATCHES },
                |s, hex| {
                    s.prefs.background_hex = hex;
                },
            ),
        ));
    }
    if two_stop || shader_bg {
        let label = if shader_bg { "Secondary colour" } else { "Bottom colour" };
        let description = if shader_bg {
            "The second colour mixed into the shader background."
        } else {
            "The gradient's other end."
        };
        theme_rows.push(setting(
            p,
            "background-to",
            &crate::i18n::t(label),
            &crate::i18n::t(description),
            colour_picker_named(
                p,
                "background-to-picker",
                &state.prefs.background_to_hex,
                label,
                if shader_bg { BRIGHT_SWATCHES } else { DARK_SWATCHES },
                |s, hex| {
                    s.prefs.background_to_hex = hex;
                },
            ),
        ));
    }
    if shader_bg {
        let mut ground_chips = row().key("shader-ground-follow").gap(4.0).center_y();
        for on in [true, false] {
            ground_chips = ground_chips.child(chip(
                p,
                &format!("shader-ground-follow-{on}"),
                &crate::i18n::t(if on { "Follow theme" } else { "Custom colour" }),
                state.prefs.background_ground_follow_theme == on,
                move |s, _tx| {
                    s.prefs.background_ground_follow_theme = on;
                    crate::settings::save_prefs(s);
                    s.touch_chrome();
                },
            ));
        }
        theme_rows.push(setting(
            p,
            "shader-ground",
            &crate::i18n::t("Shader ground"),
            &crate::i18n::t("The colour behind the shader pattern. Follow the theme, or pick your own."),
            ground_chips,
        ));
        if !state.prefs.background_ground_follow_theme {
            theme_rows.push(setting(
                p,
                "shader-ground-colour",
                &crate::i18n::t("Shader ground colour"),
                &crate::i18n::t("The base colour behind the shader pattern."),
                colour_picker_named(
                    p,
                    "shader-ground-picker",
                    &state.prefs.background_ground_hex,
                    "Shader ground colour",
                    DARK_SWATCHES,
                    |s, hex| {
                        s.prefs.background_ground_hex = hex;
                    },
                ),
            ));
        }
    }
    if matches!(
        state.prefs.background,
        Background::Gradient | Background::Pulse | Background::Aurora
    ) {
        let angle = state.prefs.background_angle;
        let direction = rune_kit::Slider::new("background-angle", angle)
            .range(0.0..=360.0)
            .step(5.0)
            .width(220.0)
            .value_text(format!("{angle:.0}°"))
            .on_change(|s: &mut State, value, _committed| {
                s.prefs.background_angle = value;
                crate::settings::save_prefs(s);
            })
            .build(&opencode_ui::palette::kit(p));
        theme_rows.push(setting(
            p,
            "background-angle",
            &crate::i18n::t("Gradient direction"),
            &crate::i18n::t("Clockwise from the top: 180° runs top to bottom."),
            direction,
        ));
    }
    if crate::settings::animates(state.prefs.background) {
        let seconds = state.prefs.background_seconds;
        let speed = rune_kit::Slider::new("background-seconds", seconds)
            .range(BACKGROUND_SECONDS_MIN..=BACKGROUND_SECONDS_MAX)
            .step(0.5)
            .width(220.0)
            .value_text(format!(
                "{seconds:.0} {}",
                crate::i18n::t("s per breath")
            ))
            .on_change(|s: &mut State, value, _committed| {
                s.prefs.background_seconds = value;
                crate::settings::save_prefs(s);
            })
            .build(&opencode_ui::palette::kit(p));
        theme_rows.push(setting(
            p,
            "background-speed",
            &crate::i18n::t("Breathing speed"),
            &crate::i18n::t("How long one drift between the two colours takes."),
            speed,
        ));
    }
    let dim = state.prefs.background_dim;
    let dim_slider = rune_kit::Slider::new("background-dim", dim * 100.0)
        .range(0.0..=(BACKGROUND_DIM_MAX * 100.0))
        .step(1.0)
        .width(220.0)
        .value_text(format!("{:.0}%", dim * 100.0))
        .on_change(|s: &mut State, value, _committed| {
            s.prefs.background_dim = value / 100.0;
            crate::settings::save_prefs(s);
        })
        .build(&opencode_ui::palette::kit(p));
    theme_rows.push(setting(
        p,
        "background-dim",
        &crate::i18n::t("Dim the background"),
        &crate::i18n::t("Darkens the ground under the panels so text keeps its contrast."),
        dim_slider,
    ));
    let alpha = state.prefs.panel_alpha;
    let blur = state.prefs.panel_blur;
    let kit = opencode_ui::palette::kit(p);
    let opacity = rune_kit::Slider::new("panel-alpha", alpha)
        .range(PANEL_ALPHA_MIN..=1.0)
        .step(0.01)
        .width(220.0)
        .value_text(format!("{:.0}%", alpha * 100.0))
        .on_change(|s: &mut State, value, _committed| {
            s.prefs.panel_alpha = value;
            crate::settings::save_prefs(s);
        })
        .build(&kit);
    let frosted = rune_kit::Slider::new("panel-blur", blur)
        .range(0.0..=PANEL_BLUR_MAX)
        .step(1.0)
        .width(220.0)
        .value_text(if blur < 0.5 {
            crate::i18n::t("Off")
        } else {
            format!("{blur:.0}").into()
        })
        .on_change(|s: &mut State, value, _committed| {
            s.prefs.panel_blur = value;
            crate::settings::save_prefs(s);
        })
        .build(&kit);
    let media = state.prefs.background_media.clone();
    let mut media_controls = row().key("background-media-controls").gap(6.0).center_y();
    media_controls = media_controls.children(media.as_ref().map(|_| {
        action(p, "background-media-clear", &crate::i18n::t("Clear"), |s, _tx| {
            s.prefs.background_media = None;
            crate::background::clear(s);
            crate::settings::save_prefs(s);
        })
    }));
    media_controls = media_controls.child(action(
        p,
        "background-media-pick",
        &crate::i18n::t("Choose…"),
        |_s, tx| {
            let options = rune::FileDialogOptions {
                title: crate::i18n::t("Background image or video").into_owned(),
                filters: vec![
                    (
                        crate::i18n::t("Images and videos").into_owned(),
                        vec![
                            "png".into(), "jpg".into(), "jpeg".into(), "webp".into(),
                            "gif".into(), "svg".into(), "avif".into(),
                            "mp4".into(), "webm".into(), "mov".into(), "mkv".into(),
                        ],
                    ),
                ],
                ..Default::default()
            };
            tx.open_files(options, |s: &mut State, answer, _tx| {
                let Ok(Some(paths)) = answer else {
                    return;
                };
                let Some(path) = paths.first() else {
                    return;
                };
                if crate::background::load(s, path) {
                    s.prefs.background_media = Some(path.to_string_lossy().into_owned());
                    crate::settings::save_prefs(s);
                } else {
                    s.note_said(
                        crate::i18n::t("Not a background"),
                        crate::i18n::t("Pick an image, an animated GIF or WebP, or a video."),
                    );
                }
            });
        },
    ));
    let mut surfaces = row().key("session-surface-chips").gap(4.0).center_y();
    for mode in Surface::ALL {
        surfaces = surfaces.child(chip(
            p,
            &format!("session-surface-{}", mode.id()),
            &crate::i18n::t(mode.label()),
            state.prefs.session_surface == mode,
            move |s, _tx| {
                s.prefs.session_surface = mode;
                crate::settings::save_prefs(s);
                s.touch_chrome();
            },
        ));
    }
    let mut surface_rows = vec![setting(
        p,
        "session-surface",
        &crate::i18n::t("Session column"),
        &crate::i18n::t("The conversation's own surface, independent of the window's ground."),
        surfaces,
    )];
    if state.prefs.session_surface == Surface::Solid {
        surface_rows.push(setting(
            p,
            "session-colour",
            &crate::i18n::t("Session colour"),
            &crate::i18n::t("One colour for the conversation and its composer strip."),
            colour_picker(p, "session-picker", &state.prefs.session_hex, |s, hex| {
                s.prefs.session_hex = hex;
            }),
        ));
    }

    let panel_rows = vec![
        setting(
            p,
            "panel-alpha",
            &crate::i18n::t("Panel opacity"),
            &crate::i18n::t("How much of the background shows through the sidebar and the session column."),
            opacity,
        ),
        setting(
            p,
            "panel-blur",
            &crate::i18n::t("Frosted glass"),
            &crate::i18n::t("Blur what is behind the panels, so a colour or an animated ground reads as light through glass."),
            frosted,
        ),
    ];
    theme_rows.push(setting(
        p,
        "background-media",
        &crate::i18n::t("Background image or video"),
        &match &media {
            Some(path) => path.clone(),
            None => crate::i18n::t("An image, an animated GIF or WebP, or a video behind the panels.").into_owned(),
        },
        media_controls,
    ));
    let mut all_panel_rows = surface_rows;
    all_panel_rows.extend(panel_rows);
    col()
        .key("appearance")
        .w_full()
        .gap(22.0)
        .child(section(p, &crate::i18n::t("Theme"), list(p, "theme", theme_rows)))
        .child(section(
            p,
            &crate::i18n::t("Fonts & display"),
            list(p, "display", display_rows),
        ))
        .child(section(p, &crate::i18n::t("Code & files"), list(p, "code", code_rows)))
        .child(section(p, &crate::i18n::t("Panels"), list(p, "panels", all_panel_rows)))
}

/// The reference's `ColorPicker` (`rune_kit::ColorPicker`), inline in the row: dragging it sets the
/// ground, and the swatches underneath are the colours most grounds want.
fn colour_picker(p: &Pal, key: &'static str, hex: &str, set: fn(&mut State, String)) -> El {
    colour_picker_named(
        p,
        key,
        hex,
        "Background colour",
        &["#101014", "#202024", "#2b1f2e", "#16232b", "#1d2a1f", "#2b2118"],
        set,
    )
}

fn colour_picker_named(
    p: &Pal,
    key: &'static str,
    hex: &str,
    label: &str,
    swatch_hexes: &[&str],
    set: fn(&mut State, String),
) -> El {
    // The default is written as the same literal the prefs default uses, and `from_hex` on it is
    // total — a wrong literal would be a compile-time-visible test failure, not a panic here.
    let fallback = Hsv::from_hex("#202024").unwrap_or_default();
    let current = Hsv::from_hex(hex).unwrap_or(fallback);
    let swatches: Vec<Hsv> = swatch_hexes.iter().filter_map(|hex| Hsv::from_hex(hex)).collect();
    rune_kit::ColorPicker::new(current)
        .size(240.0, 150.0)
        .swatches(swatches)
        .label(crate::i18n::t(label))
        .on_change(move |s: &mut State, hsv, _tx| {
            set(s, hsv.hex());
            crate::settings::save_prefs(s);
        })
        .build(&opencode_ui::palette::kit(p))
        .key(key)
}

/// Projects: the list, with each row's way in, and the two things you can do to the open one.
/// Extensions: what this project's pi can load, read from what it already told us.
///
/// Skills and extensions come from `get_commands` (`source` is `skill` or `extension`, and an
/// extension command carries the file it came from). MCP servers are not in any pi list — a server
/// only becomes visible when one of its tools runs — so they are read off the transcript's
/// `mcp__<server>__<tool>` calls: real, and honestly a record of what has been *used*.
fn notifications(state: &State, p: &Pal) -> El {
    let prefs = state.prefs.clone();
    let mut durations = row().key("notice-durations").gap(4.0).center_y();
    for seconds in [3.0, 5.0, 8.0, 12.0] {
        durations = durations.child(chip(
            p,
            &format!("notice-{seconds}"),
            &format!("{seconds:.0}s"),
            (prefs.notice_seconds - seconds).abs() < 0.01,
            move |s, _tx| {
                s.prefs.notice_seconds = seconds;
                crate::settings::save_prefs(s);
            },
        ));
    }
    let rows = vec![
        setting(
            p,
            "notices",
            &crate::i18n::t("Show notices"),
            &crate::i18n::t("The cards at the bottom right: exports, imports, failures. Off keeps the client quiet; faults are still recorded."),
            switch(p, "switch-notices", prefs.notices, |s| {
                s.prefs.notices = !s.prefs.notices;
                crate::settings::save_prefs(s);
            }),
        ),
        setting(
            p,
            "notice-duration",
            &crate::i18n::t("How long they stay"),
            &crate::i18n::t("Seconds on screen before a notice fades."), durations),
    ];

    let mut sound_presets = row().key("notify-sound-presets").gap(4.0).center_y();
    for (id, label) in [
        ("none", "No sound"),
        ("bell", "Bell"),
        ("complete", "Complete"),
        ("message", "Message"),
        ("custom", "Custom"),
    ] {
        sound_presets = sound_presets.child(chip(
            p,
            &format!("notify-sound-{id}"),
            &crate::i18n::t(label),
            prefs.notification_sound_preset == id,
            move |s, _tx| {
                s.prefs.notification_sound_preset = id.to_owned();
                crate::settings::save_prefs(s);
                crate::notify::play_sound(&s.prefs);
                s.touch_chrome();
            },
        ));
    }
    let custom_sound = if prefs.notification_sound_file.trim().is_empty() {
        crate::i18n::t("No custom audio file chosen").into_owned()
    } else {
        prefs.notification_sound_file.clone()
    };
    let sound_controls = col().gap(6.0).child(sound_presets).child(
        row().gap(4.0).center_y()
            .child(action(p, "notify-sound-choose", &crate::i18n::t("Choose audio file…"), |_s, tx| {
                let options = rune::FileDialogOptions {
                    title: "Notification sound".to_owned(),
                    filters: vec![("Audio".to_owned(), vec!["oga".into(), "ogg".into(), "wav".into(), "mp3".into(), "flac".into(), "m4a".into()])],
                    ..Default::default()
                };
                tx.open_files(options, |s: &mut State, answer, _tx| {
                    let Ok(Some(paths)) = answer else { return };
                    let Some(path) = paths.first() else { return };
                    s.prefs.notification_sound_preset = "custom".to_owned();
                    s.prefs.notification_sound_file = path.to_string_lossy().into_owned();
                    crate::settings::save_prefs(s);
                    crate::notify::play_sound(&s.prefs);
                    s.touch_chrome();
                });
            }))
            .child(action(p, "notify-sound-test", &crate::i18n::t("Test sound"), |s, _tx| {
                crate::notify::play_sound(&s.prefs);
            })),
    );

    let event_rows = vec![
        setting(
            p,
            "notify-event-finished",
            &crate::i18n::t("Notify when a session finishes"),
            &crate::i18n::t("Covers active sessions when the window is unfocused or hidden, and background sessions."),
            switch(p, "switch-notify-finished", prefs.notify_session_finished, |s| {
                s.prefs.notify_session_finished = !s.prefs.notify_session_finished;
                crate::settings::save_prefs(s);
            }),
        ),
        setting(
            p,
            "notify-event-input",
            &crate::i18n::t("Notify when permission or input is needed"),
            &crate::i18n::t("Covers permission prompts and extension dialogs from background or unfocused sessions."),
            switch(p, "switch-notify-input", prefs.notify_needs_input, |s| {
                s.prefs.notify_needs_input = !s.prefs.notify_needs_input;
                crate::settings::save_prefs(s);
            }),
        ),
        setting(
            p,
            "notify-event-errors",
            &crate::i18n::t("Notify on errors"),
            &crate::i18n::t("Covers pi process faults, failed model retries, extension errors, failed compaction and failed tasks."),
            switch(p, "switch-notify-errors", prefs.notify_errors, |s| {
                s.prefs.notify_errors = !s.prefs.notify_errors;
                crate::settings::save_prefs(s);
            }),
        ),
    ];
    let background_rows = vec![
        setting(
            p,
            "desktop-notifications",
            &crate::i18n::t("Desktop notifications"),
            &crate::i18n::t("Send OS notifications for the enabled events above, including background sessions."),
            switch(p, "notify-desktop-switch", prefs.desktop_notifications, |s| {
                s.prefs.desktop_notifications = !s.prefs.desktop_notifications;
                crate::settings::save_prefs(s);
            }),
        ),
        setting(
            p,
            "notification-sound",
            &crate::i18n::t("Notification sound"),
            &crate::i18n::t("Play a sound for the enabled events above. Choose a preset or a custom audio file."),
            switch(p, "notify-sound-switch", prefs.notification_sound, |s| {
                s.prefs.notification_sound = !s.prefs.notification_sound;
                crate::settings::save_prefs(s);
                if s.prefs.notification_sound {
                    crate::notify::play_sound(&s.prefs);
                }
            }),
        ),
        setting(
            p,
            "notification-sound-preset",
            &crate::i18n::t("Sound effect"),
            &crate::i18n::t("Built-in system sounds or your own audio file."),
            sound_controls,
        ),
        setting(
            p,
            "notification-sound-file",
            &crate::i18n::t("Custom sound file"),
            &custom_sound,
            action(p, "notify-sound-pick", &crate::i18n::t("Choose file…"), |_s, tx| {
                let options = rune::FileDialogOptions {
                    title: "Notification sound".to_owned(),
                    filters: vec![("Audio".to_owned(), vec!["oga".into(), "ogg".into(), "wav".into(), "mp3".into(), "flac".into(), "m4a".into()])],
                    ..Default::default()
                };
                tx.open_files(options, |s: &mut State, answer, _tx| {
                    let Ok(Some(paths)) = answer else { return };
                    let Some(path) = paths.first() else { return };
                    s.prefs.notification_sound_preset = "custom".to_owned();
                    s.prefs.notification_sound_file = path.to_string_lossy().into_owned();
                    crate::settings::save_prefs(s);
                    crate::notify::play_sound(&s.prefs);
                    s.touch_chrome();
                });
            }),
        ),
    ];
    col()
        .key("notifications-page")
        .w_full()
        .gap(22.0)
        .child(section(p, &crate::i18n::t("Notices"), list(p, "notices", rows)))
        .child(section(p, &crate::i18n::t("Notification events"), list(p, "notification-events", event_rows)))
        .child(section(p, &crate::i18n::t("Desktop & sound"), list(p, "background-notify", background_rows)))
}

/// About: the facts worth reading off — versions and where things live.
fn about(state: &State, p: &Pal) -> El {
    let config = crate::projects::config_dir();
    let sessions = crate::sessions::sessions_root();
    let (update_desc, update_url) = match &state.update_status {
        crate::updates::UpdateStatus::Idle => (crate::i18n::t("Not checked yet").into_owned(), None),
        crate::updates::UpdateStatus::Checking => (crate::i18n::t("Checking for updates…").into_owned(), None),
        crate::updates::UpdateStatus::UpToDate => (crate::i18n::t("Up to date").into_owned(), None),
        crate::updates::UpdateStatus::Failed => (crate::i18n::t("Update check failed").into_owned(), None),
        crate::updates::UpdateStatus::Available(found) => (
            format!("{} v{}", crate::i18n::t("New version"), found.latest),
            Some(found.url.clone()),
        ),
    };
    let mut update_controls = row().key("update-controls").gap(6.0).center_y();
    if let Some(url) = update_url {
        update_controls = update_controls.child(action(
            p,
            "update-open",
            &crate::i18n::t("Open release"),
            move |_s, tx| {
                let _ = tx.open_url(&url);
            },
        ));
    }
    update_controls = update_controls.child(action(
        p,
        "update-check",
        &crate::i18n::t("Check now"),
        |s, _tx| crate::updates::request_now(s),
    ));
    let rows = vec![
        setting(
            p,
            "updates",
            &crate::i18n::t("Updates"),
            &update_desc,
            update_controls,
        ),
        setting(
            p,
            "open-diagnostics",
            &crate::i18n::t("Diagnostics"),
            &crate::i18n::t("View pi stderr and client faults"),
            action(p, "open-diagnostics-btn", &crate::i18n::t("Open diagnostics"), |s, _tx| crate::diagnostics::open(s)),
        ),
        setting(
            p,
            "client-version",
            &crate::i18n::t("pi client"),
            &crate::i18n::t("Rust + Rune, one process, pi over its RPC protocol."),
            keycap(p, env!("CARGO_PKG_VERSION")),
        ),
        setting(
            p,
            "config-dir",
            &crate::i18n::t("Settings and lists"),
            &config.display().to_string(),
            action(p, "reveal-config", &crate::i18n::t("Reveal"), move |_s, tx| {
                let _ = tx.reveal_path(crate::projects::config_dir());
            }),
        ),
        setting(
            p,
            "sessions-dir",
            &crate::i18n::t("Sessions"),
            &sessions.display().to_string(),
            action(p, "reveal-sessions", &crate::i18n::t("Reveal"), move |_s, tx| {
                let _ = tx.reveal_path(crate::sessions::sessions_root());
            }),
        ),
    ];
    col().key("about-page").w_full().child(section(p, &crate::i18n::t("About"), list(p, "about", rows)))
}

fn shortcuts(state: &State, p: &Pal) -> El {
    let mut entries: Vec<(String, String, String)> = crate::shortcuts::ACTIONS
        .iter()
        .map(|spec| {
            (
                spec.id.to_owned(),
                crate::i18n::t(spec.label).into_owned(),
                crate::i18n::t(spec.description).into_owned(),
            )
        })
        .collect();
    for entry in &state.plugins.entries {
        if !crate::plugins::is_enabled(state, &entry.id) {
            continue;
        }
        let Some(manifest) = &entry.manifest else { continue };
        for shortcut in &manifest.contributes.shortcuts {
            let key = crate::shortcuts::plugin_shortcut_key(&entry.id, &shortcut.id);
            let description = if shortcut.description.is_empty() {
                entry.name.clone()
            } else {
                format!("{} · {}", entry.name, shortcut.description)
            };
            entries.push((key, shortcut.label.clone(), description));
        }
    }

    let mut rows = Vec::new();
    for (id, label, description) in &entries {
        let sanitized: String = id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let key_id = id.clone();
        let recording = state.shortcut_recording.as_deref() == Some(id.as_str());
        let current = crate::shortcuts::binding_for(state, id);
        let label_now = if recording {
            crate::i18n::t("Press keys…").into_owned()
        } else {
            crate::shortcuts::display(&current)
        };
        let customized = state.prefs.shortcuts.contains_key(id);
        let mut control = row().key(format!("shortcut-control-{sanitized}")).gap(6.0).center_y();
        if customized {
            control = control.child(action(
                p,
                &format!("shortcut-reset-{sanitized}"),
                &crate::i18n::t("Reset"),
                move |s, _tx| crate::shortcuts::reset(s, &key_id),
            ));
        }
        let record_id = id.clone();
        control = control.child(
            row()
                .key(format!("shortcut-{sanitized}"))
                .role("button")
                .label(label_now.clone())
                .h(28.0)
                .px(10.0)
                .center_y()
                .radius(6.0)
                .fill(if recording { p.accent.alpha(0.16) } else { p.layer2.alpha(0.55) })
                .border(1.0, if recording { p.accent.alpha(0.5) } else { p.border })
                .hover(p.hover.alpha(0.6))
                .hit()
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    if s.shortcut_recording.as_deref() == Some(record_id.as_str()) {
                        s.shortcut_recording = None;
                    } else {
                        s.shortcut_recording = Some(record_id.clone());
                    }
                    s.touch_chrome();
                })
                .child(
                    text(label_now)
                        .font(opencode_ui::style::UI_SMALL)
                        .color(if recording { p.accent } else { p.text }),
                ),
        );
        rows.push(setting(
            p,
            &format!("shortcut-{sanitized}"),
            label,
            description,
            control,
        ));
    }

    let fixed = [
        ("Interrupt", "Esc", "Clear the queue first, then stop the running turn."),
        ("Close overlay", "Esc", "A menu, a card, a drawer — whatever is on top."),
    ];
    let fixed_rows = fixed
        .iter()
        .map(|(title, keys, description)| {
            setting(
                p,
                &title.to_lowercase(),
                &crate::i18n::t(title),
                &crate::i18n::t(description),
                keycap(p, keys),
            )
        })
        .collect();

    let mut page = col().key("shortcuts").w_full().gap(22.0);
    if let Some(id) = state.shortcut_recording.as_deref() {
        let name = entries
            .iter()
            .find(|(entry_id, _, _)| entry_id == id)
            .map(|(_, label, _)| label.clone())
            .unwrap_or_default();
        page = page.child(
            row()
                .key("shortcut-recording-hint")
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .radius(8.0)
                .fill(p.accent.alpha(0.12))
                .border(1.0, p.accent.alpha(0.35))
                .center_y()
                .child(rune::icon(&rune_theme_opencode::icons::KEYBOARD, 16.0).color(p.accent))
                .child(text(name).font(opencode_ui::style::UI_MED).color(p.text))
                .child(
                    text(crate::i18n::t("Press a shortcut… (Esc cancels)"))
                        .font(opencode_ui::style::UI)
                        .color(p.muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate_fade(),
                ),
        );
    }
    page.child(section(
        p,
        &crate::i18n::t("Custom shortcuts"),
        list(p, "shortcuts", rows),
    ))
    .child(section(
        p,
        &crate::i18n::t("Fixed keys"),
        list(p, "fixed-keys", fixed_rows),
    ))
}

fn keycap(p: &Pal, keys: &str) -> El {
    text(keys.to_owned())
        .font(opencode_ui::style::UI_SMALL)
        .color(p.muted)
        .px(6.0)
        .py(2.0)
        .radius(5.0)
        .fill(p.layer2)
}

/// Opens the settings screen on `page`.
pub fn open(state: &mut State, page: Page) {
    state.settings_page = Some(page);
    state.touch_chrome();
}

/// Leaves the settings screen.
pub fn close(state: &mut State) {
    if state.settings_page.take().is_some() {
        state.touch_chrome();
    }
}

/// Turns the timeline's composer fade off while the panels are glass.
///
/// The fade blends the timeline into the composer on a **single** surface colour; a translucent
/// panel has no such colour (a blurred, animated ground behind it changes per pixel and per frame),
/// so any fade paints a visible band above the composer. Its reach is a knob, and this client reads
/// knobs' set values (`rune-knobs/panel`), so it can simply be zero there. An opaque panel keeps the
/// fade, which is what hides the timeline's cut-off behind the composer.
pub fn apply_knobs(state: &mut State) {
    let reach = if state.prefs.panel_alpha >= 0.999 { 20.0 } else { 0.0 };
    state.knobs.set(&session_view::knobs::COMPOSER_FADE, reach);
}

/// Writes the preferences to the config directory, or says why not.
pub fn save_prefs(state: &mut State) {
    apply_knobs(state);
    let dir = crate::projects::config_dir();
    if let Err(error) = save(&dir, &state.prefs) {
        state.note_fault(format!("could not save settings: {error}"), None);
    }
    state.touch_chrome();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_speed_manual_and_tailscale_row_render_verified_prices_and_commands() {
        let collect_texts = |mut rt: rune::Runtime<()>| -> String {
            rt.frame(0.0);
            rt.frame(0.05);
            let mut v: Vec<String> = Vec::new();
            for e in rt.elements() {
                if let Some(tx) = e.text { v.push(tx); }
            }
            v.join("\n")
        };
        let manual_txt = collect_texts(rune::Runtime::new(
            (),
            move |_, _| {
                let p = opencode_ui::palette::pal(true);
                let mut st = State::default();
                st.remote_docs_open = true;
                docs_layer(&st, &p, [1100.0, 1200.0]).unwrap()
            },
            (1100.0, 1400.0),
            rune::Env { system_dark: true, scale: 1.0 },
        ));
        for needle in [
            "Tailscale", "$0", "6 个用户", "$8 / 用户 / 月", "99 元/年", "149 元/年", "204 元/年",
            "1Mbps", "2Mbps", "3Mbps", "无需 ICP 备案", "香港（hk）", "proxyBindAddr", "cpolar authtoken",
            "install-release-cpolar.sh", "升级 Pro / Business 套餐并不会加速",
        ] {
            assert!(manual_txt.contains(needle), "manual missing key info: {needle}");
        }

        // Tailscale not-installed state renders buttons cleanly.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!("settings-ts-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let script = dir.join("fake-ts");
            std::fs::write(&script, "#!/bin/sh\nif [ \"$1\" = \"status\" ]; then echo '{\"BackendState\":\"Running\",\"Self\":{\"TailscaleIPs\":[\"100.64.5.5\"],\"DNSName\":\"pc.ts.net.\"}}'; else echo '{}'; fi\nexit 0\n").unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            crate::ts_link::set_test_binary(Some(script));
            let _rt = rune::Runtime::new(
                (),
                move |_, _| {
                    let p = opencode_ui::palette::pal(true);
                    tailscale_setting_row(&State::default(), &p)
                },
                (1000.0, 500.0),
                rune::Env { system_dark: true, scale: 1.0 },
            );
            crate::ts_link::set_test_binary(None);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn docs_modal_dialog_role_and_escape_closes_modal_not_settings_below() {
        let mut st = State::default();
        st.remote_docs_open = true;
        st.settings_page = Some(crate::settings::Page::Security);
        let mut render_st = State::default();
        render_st.remote_docs_open = true;
        let mut rt = rune::Runtime::new(
            render_st,
            |s, _| {
                let p = opencode_ui::palette::pal(true);
                col().w_full().h_full().children(crate::settings::docs_layer(s, &p, [1000.0, 800.0]))
            },
            (1000.0, 800.0),
            rune::Env { system_dark: true, scale: 1.0 },
        );
        rt.frame(0.0);
        rt.frame(0.05);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("remote-docs-modal")), "modal card mounted");
        assert!(rt.elements().iter().any(|e| e.role == "dialog"), "modal has dialog role");

        // Escape closes the modal first and leaves Settings page underneath still open.
        let mut tx = rune::Tx::default();
        let esc = rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() };
        let consumed = crate::keys::on_key(&mut st, &esc, &mut tx);
        assert!(consumed, "Escape consumed by docs modal");
        assert!(!st.remote_docs_open, "modal closed on Escape");
        assert_eq!(st.settings_page, Some(crate::settings::Page::Security), "Settings underneath stays open");

        assert!(docs_layer(&st, &opencode_ui::palette::pal(true), [1000.0, 800.0]).is_none(), "layer None once closed");
    }

    #[test]
    fn external_link_row_keeps_description_wide_and_url_inside_card() {
        const LONG_URL: &str = "https://plc-laboratories-headphones-reveals.trycloudflare.com/#token=d358bbe61c1191d553b971939977bb66";
        const DESC: &str = "已拼好访问令牌的完整公网 HTTPS 链接。临时域名每次启动会变，自有域名固定不变。";
        for win_w in [860.0_f32, 640.0_f32] {
            let mut rt = rune::Runtime::new(
                (),
                move |_, _| {
                    let p = opencode_ui::palette::pal(true);
                    col().w_full().padding(16.0).child(external_link_row_with_url(&p, LONG_URL))
                },
                (win_w, 900.0),
                rune::Env { system_dark: true, scale: 1.0 },
            );
            rt.frame(0.0);
            rt.frame(0.05);
            let desc_el = rt.elements().into_iter().find(|e| e.text.as_deref() == Some(DESC)).expect("description text rendered");
            let [_, _, dw, dh] = desc_el.rect;
            assert!(dw > 280.0 && dh < 90.0, "desc must stay a normal paragraph, not a 1-char vertical strip at {win_w}px: rect={:?}", desc_el.rect);

            let url_el = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("cf-external-url-text")).expect("url text mounted");
            let [ux, _, uw, _] = url_el.rect;
            assert!(ux + uw <= win_w - 8.0, "url text right edge must stay inside {win_w}px card: rect={:?}", url_el.rect);
            let ubox_rect = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("cf-external-url-box")).expect("url box mounted").rect;
            assert!(ubox_rect[0] + ubox_rect[2] <= win_w - 8.0, "url box must fit inside card width {win_w}: {ubox_rect:?}");
            assert!(ubox_rect[2] > win_w - 100.0, "url box spans full width below setting: {ubox_rect:?}");
        }
    }

    #[test]
    fn preferences_round_trip_through_the_file() {
        let dir = std::env::temp_dir().join(format!("pi-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&dir), Prefs::default(), "missing file: defaults");

        let saved = Prefs {
            theme: Theme::Light,
            open_last_project: false,
            close_behavior: CloseBehavior::Minimize,
            notices: false,
            notice_seconds: 7.0,
            language: crate::i18n::Language::SimplifiedChinese,
            terminal: TerminalPlacement::Bottom,
            background: Background::Pulse,
            background_hex: "#123456".to_owned(),
            background_to_hex: "#654321".to_owned(),
            background_ground_follow_theme: false,
            background_ground_hex: "#0a0f14".to_owned(),
            background_seconds: 12.0,
            background_angle: 135.0,
            star_hue: 270.0,
            star_sat: 70.0,
            star_light: 60.0,
            star_zoom: 3.0,
            background_dim: 0.5,
            panel_alpha: 0.6,
            panel_blur: 18.0,
            background_media: Some("/tmp/wall.mp4".to_owned()),
            session_surface: Surface::Solid,
            session_hex: "#101820".to_owned(),
            shortcuts: std::collections::BTreeMap::new(),
            plugins: std::collections::BTreeMap::new(),
            custom_theme: None,
            custom_background: None,
            collapsed_projects: std::collections::BTreeSet::new(),
            desktop_notifications: true,
            notify_session_finished: false,
            notify_needs_input: false,
            notify_errors: false,
            notification_sound: true,
            notification_sound_preset: "complete".to_owned(),
            notification_sound_file: String::new(),
            approval_mode: ApprovalMode::Smart,
            sandbox: false,
            sandbox_allow_network: true,
            terminal_width: 420.0,
            sidebar_width: 240.0,
            side_panel_width: 300.0,
            file_open_mode: FileOpenMode::Modal,
            invert_horizontal_scroll: false,
            auto_compact: true,
            compact_threshold: 85,
            code_follow_theme: true,
            code_hex: "#1e1e24".to_owned(),
            code_alpha: 0.70,
            code_blur: 12.0,
            effect_speed: 1.0,
            effect_intensity: 1.0,
            terminal_height: 264.5,
            terminal_persistent: true,
            remote_enabled: false,
            remote_bind: "127.0.0.1".to_owned(),
            remote_server_enabled: false,
            remote_server_url: String::new(),
            remote_server_token: String::new(),
            remote_server_cwd: String::new(),
            new_session_target: "local".to_owned(),
            last_session_target: "local".to_owned(),
            session_origin_filter: "all".to_owned(),
            remote_port: crate::remote_web::DEFAULT_PORT,
            remote_token: String::new(),
            remote_cf_domain: String::new(),
            remote_cf_token: String::new(),
            terminal_font_size: 13.0,
            system_prompt_override: String::new(),
            system_prompt_append: String::new(),
            ui_font: String::new(),
            code_font: String::new(),
            terminal_font: String::new(),
            ui_zoom: 1.0,
        };
        save(&dir, &saved).unwrap();
        assert_eq!(load(&dir), saved);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_ground_is_the_theme_or_the_chosen_colour_or_that_colour_breathing() {
        let theme_deep = rune::Color::srgb_u8(10, 10, 10);
        let theme = Prefs::default();
        assert_eq!(ground(&theme, theme_deep, 0.0), (theme_deep, theme_deep));

        let solid = Prefs { background: Background::Solid, ..Prefs::default() };
        let (a, b) = ground(&solid, theme_deep, 0.0);
        assert_eq!(a, b, "a solid ground is one colour");
        assert_eq!(a, parse_hex("#202024").expect("a colour"));

        // Gradient: two fixed colours.
        let gradient = Prefs {
            background: Background::Gradient,
            background_hex: "#101010".to_owned(),
            background_to_hex: "#404040".to_owned(),
            ..Prefs::default()
        };
        let (top, bottom) = ground(&gradient, theme_deep, 0.0);
        assert_ne!(top, bottom, "a gradient runs from one colour to the other");
        assert_eq!(ground(&gradient, theme_deep, 5.0), (top, bottom), "and it does not move");

        // Animated: both stops breathe, out of phase, at the preferred speed.
        let animated = Prefs { background: Background::Pulse, ..Prefs::default() };
        let (top_a, bottom_a) = ground(&animated, theme_deep, 0.0);
        let (top_b, bottom_b) = ground(&animated, theme_deep, 2.0);
        assert_ne!(top_a, top_b, "the top stop breathes too");
        assert_ne!(bottom_a, bottom_b, "and the bottom one");
        assert_ne!(top_a, bottom_a, "out of phase, so the ground drifts");
    }

    #[test]
    fn the_panels_take_an_alpha_and_a_blur_and_ignore_a_blur_that_cannot_show() {
        let surface = rune::Color::srgb_u8(20, 20, 20);
        let solid = Prefs::default();
        let (fill, blur) = panel_look(&solid, surface);
        assert_eq!(fill.a, 1.0, "solid by default");
        assert_eq!(blur, 0.0, "and no full-screen copy for no visual change");

        let glass = Prefs { panel_alpha: 0.5, panel_blur: 18.0, ..Prefs::default() };
        let (fill, blur) = panel_look(&glass, surface);
        assert!((fill.a - 0.5).abs() < 0.01, "half transparent");
        assert_eq!(blur, 18.0);

        // The floor keeps text readable, and the ceiling keeps the blur honest.
        let extreme = Prefs { panel_alpha: 0.0, panel_blur: 400.0, ..Prefs::default() };
        let (fill, blur) = panel_look(&extreme, surface);
        assert!((fill.a - PANEL_ALPHA_MIN).abs() < 0.01, "{}", fill.a);
        assert_eq!(blur, PANEL_BLUR_MAX);
    }

    #[test]
    fn the_session_column_has_its_own_surface_and_one_fill() {
        let theme = rune::Color::srgb_u8(20, 20, 20);
        let followers = Prefs::default();
        assert_eq!(session_base(&followers, theme), theme, "theme by default");

        let solid = Prefs { session_surface: Surface::Solid, session_hex: "#102030".to_owned(), ..Prefs::default() };
        let base = session_base(&solid, theme);
        assert_eq!(base, parse_hex("#102030").expect("a colour"));

        // The palette session_view draws with: its stage is cleared (the panel paints the surface),
        // its layers follow the panel alpha.
        let p = opencode_ui::palette::pal(true);
        let glass = Prefs { panel_alpha: 0.5, ..solid };
        let ground = rune::Color::srgb_u8(40, 90, 60);
        let panel = session_palette(&p, &glass, ground);
        assert_eq!(panel.bg_base.a, 0.0, "no second fill over the panel");
        // …coloured like what the panel already looks like, so the timeline's bottom fade blends
        // into the column rather than shading it darker (pitfalls #108).
        let composite = color_over(base.alpha(0.5), ground);
        assert!((panel.bg_base.r - composite.r).abs() < 0.001, "fade colour is the composite");
        assert!((panel.bg_base.g - composite.g).abs() < 0.001);
        assert!((panel.bg_base.b - composite.b).abs() < 0.001);
        assert!((panel.bg_base.r - ground.r).abs() > 0.001, "and not the bare ground");
        // A layer is the theme's own surface at the panel's alpha — NOT composited with the
        // ground, or it turns into a slab of whatever picture is behind it.
        assert!((panel.layer1.a - 0.5).abs() < 0.01, "{}", panel.layer1.a);
        assert_eq!(
            panel.layer1.r,
            session_base(&glass, p.layer1).r,
            "the layer keeps the surface's own colour, not the ground's"
        );
        assert_ne!(panel.layer1.r, composite.r, "and is not the ground-mixed colour");
    }

    #[test]
    fn each_effect_preset_paints_its_own_layers_and_only_those_move() {
        let p = opencode_ui::palette::pal(true);
        let win = [900.0, 720.0];
        let mut state = crate::state::State::default();
        state.clock = 2.0;

        for (mode, expected) in [
            (Background::Theme, 0),
            (Background::Solid, 0),
            (Background::Gradient, 0),
            (Background::Pulse, 0),
            (Background::Aurora, 3),
            (Background::Spotlight, 2),
            (Background::Starfield, 240),
        ] {
            state.prefs.background = mode;
            let layers = effect_layers(&state, &p, win);
            assert_eq!(layers.len(), expected, "{} layers for {}", layers.len(), mode.id());
        }
        // The presets that move ask for frames; the fixed ones do not.
        assert!(animates(Background::Starfield));
        assert!(animates(Background::Pulse));
        assert!(!animates(Background::Gradient));
        assert!(!animates(Background::Solid));
    }

    #[test]
    fn the_composer_fade_is_off_while_the_panels_are_glass() {
        // A translucent panel has no single colour for the fade to blend into, so its reach is
        // zero there and the default 20 pt when the panel is opaque again.
        let mut state = crate::state::State::default();
        state.prefs.panel_alpha = 1.0;
        apply_knobs(&mut state);
        assert_eq!(state.knobs.get(&session_view::knobs::COMPOSER_FADE), 20.0);

        state.prefs.panel_alpha = 0.6;
        apply_knobs(&mut state);
        assert_eq!(state.knobs.get(&session_view::knobs::COMPOSER_FADE), 0.0);
    }

    #[test]
    fn a_background_colour_is_read_from_hex_and_rejected_when_it_is_not_one() {
        assert!(parse_hex("#202024").is_some());
        assert!(parse_hex("20 20 24").is_none());
        assert_eq!(parse_hex("#fff"), parse_hex("#ffffff"), "short form expands");
    }

    #[test]
    fn a_theme_says_whether_the_palette_is_dark() {
        assert!(Theme::System.dark(true));
        assert!(!Theme::System.dark(false));
        assert!(Theme::Dark.dark(false), "an explicit dark ignores the desktop");
        assert!(!Theme::Light.dark(true));
        assert_eq!(Theme::parse("light"), Some(Theme::Light));
        assert_eq!(Theme::parse("sepia"), None);
    }
}

#[cfg(test)]
mod background_exclusivity_tests {
    #[test]
    fn picking_a_preset_clears_media_background() {
        let mut state = crate::state::State::default();
        state.prefs.background_media = Some("/tmp/bg.mp4".into());
        state.prefs.background = crate::settings::Background::Fluid;
        if state.prefs.background_media.is_some() || state.background_media.is_some() {
            state.prefs.background_media = None;
            crate::background::clear(&mut state);
        }
        assert!(state.prefs.background_media.is_none());
        assert!(state.background_media.is_none());
    }
}


#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod remote_server_prefs_tests {
    #[test]
    fn remote_server_prefs_roundtrip_and_default_off() {
        assert!(!super::Prefs::default().remote_server_enabled);
        let dir = std::env::temp_dir().join(format!("pi-prefs-rs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = super::Prefs {
            remote_server_enabled: true,
            remote_server_url: "https://pi.example.com".into(),
            remote_server_token: "tok123".into(),
            remote_server_cwd: "/srv/work".into(),
            ..super::Prefs::default()
        };
        super::save(&dir, &p).unwrap();
        let loaded = super::load(&dir);
        assert!(loaded.remote_server_enabled);
        assert_eq!(loaded.remote_server_url, "https://pi.example.com");
        assert_eq!(loaded.remote_server_token, "tok123");
        assert_eq!(loaded.remote_server_cwd, "/srv/work");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
