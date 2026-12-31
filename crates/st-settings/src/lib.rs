//! Settings for smarterterm.
//!
//! The file format is Windows Terminal's `settings.json` (JSON with comments), so its
//! documentation, colour schemes and habits carry over. Only the keys smarterterm acts on are
//! read; everything else in the file is ignored, not rejected.
//!
//! Nothing here touches GTK or the terminal engine: the app turns a [`Profile`] and a
//! [`ColorScheme`] into what those need.

mod actions;
mod agent;
pub mod edit;
mod jsonc;
mod newtab;
mod secrets;
mod ssh;
pub mod startup;

use std::path::{Path, PathBuf};

pub use actions::{Action, KeyBindings, KeyChord, Launch, Launched, Side, Snippet};
pub use agent::{AgentSettings, Delegation, KNOWN_AGENTS, KnownAgent, PanePosition, ResolvedAgent, TaskContext};
pub use newtab::NewTabEntry;
pub use secrets::{HIDDEN, hide_secrets};
pub use ssh::{SSH_SOURCE, SshConfig, SshHost};

use serde::Deserialize;

/// Where "Search the web" looks the selection up unless the settings say otherwise.
pub const DEFAULT_SEARCH_URL: &str = "https://www.google.com/search?q=%22%s%22";

/// The scheme used when a profile names none, as in Windows Terminal.
pub const DEFAULT_SCHEME: &str = "Monokai";
const DEFAULT_FONT_FACE: &str = "Monospace";
const DEFAULT_FONT_SIZE: f64 = 11.0;
const DEFAULT_HISTORY: usize = 9001;
/// Pixels between the text and each edge of a pane, as in Windows Terminal.
const DEFAULT_PADDING: f64 = 8.0;

/// An sRGB colour from a `#RRGGBB` (or `#RGB`) string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub u8, pub u8, pub u8);

impl Color {
    /// Parse `#RRGGBB`, `#RGB` or `#RRGGBBAA` (the alpha is ignored).
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if !hex.is_ascii() {
            return None;
        }
        let byte = |s: &str| u8::from_str_radix(s, 16).ok();
        match hex.len() {
            3 => {
                let digit = |i: usize| byte(&hex[i..=i]).map(|v| v * 17);
                Some(Color(digit(0)?, digit(1)?, digit(2)?))
            }
            6 | 8 => Some(Color(byte(&hex[0..2])?, byte(&hex[2..4])?, byte(&hex[4..6])?)),
            _ => None,
        }
    }

    /// `#rrggbb`, as the settings file writes colours.
    pub fn hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

/// A named set of terminal colours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorScheme {
    pub name: String,
    pub foreground: Color,
    pub background: Color,
    pub cursor: Color,
    pub selection_background: Color,
    /// The 16 ANSI colours: black, red, green, yellow, blue, purple, cyan, white, then the
    /// bright variants in the same order.
    pub ansi: [Color; 16],
    /// Whether the scheme is written in the settings file, so that it can be changed there
    /// (`false` for the built-in ones).
    pub in_file: bool,
}

impl ColorScheme {
    /// Every colour of a scheme: its key in the settings file and what to call it.
    pub const SLOTS: [(&'static str, &'static str); 20] = [
        ("foreground", "Foreground"),
        ("background", "Background"),
        ("cursorColor", "Cursor"),
        ("selectionBackground", "Selection"),
        ("black", "Black"),
        ("red", "Red"),
        ("green", "Green"),
        ("yellow", "Yellow"),
        ("blue", "Blue"),
        ("purple", "Purple"),
        ("cyan", "Cyan"),
        ("white", "White"),
        ("brightBlack", "Bright black"),
        ("brightRed", "Bright red"),
        ("brightGreen", "Bright green"),
        ("brightYellow", "Bright yellow"),
        ("brightBlue", "Bright blue"),
        ("brightPurple", "Bright purple"),
        ("brightCyan", "Bright cyan"),
        ("brightWhite", "Bright white"),
    ];

    /// The colour the settings file calls `key`; `None` for a key that is not one of [`Self::SLOTS`].
    pub fn get(&self, key: &str) -> Option<Color> {
        Some(match key {
            "foreground" => self.foreground,
            "background" => self.background,
            "cursorColor" => self.cursor,
            "selectionBackground" => self.selection_background,
            _ => self.ansi[Self::SLOTS[4..].iter().position(|(slot, _)| *slot == key)?],
        })
    }
}

/// How the cursor looks until a program asks for something else. Names are Windows Terminal's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CursorShape {
    Bar,
    Vintage,
    Underscore,
    DoubleUnderscore,
    FilledBox,
    EmptyBox,
}

/// What happens to a pane when its program ends. Names are Windows Terminal's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloseOnExit {
    /// Close if the program ended well (exit code 0); otherwise stay, showing the exit code.
    /// Windows Terminal's `"automatic"` and `"graceful"`.
    #[default]
    Automatic,
    /// Close whatever the exit code.
    Always,
    /// Stay until dismissed.
    Never,
}

impl<'de> Deserialize<'de> for CloseOnExit {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = CloseOnExit;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("\"automatic\", \"graceful\", \"always\" or \"never\"")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<CloseOnExit, E> {
                match value {
                    "automatic" | "graceful" => Ok(CloseOnExit::Automatic),
                    "always" => Ok(CloseOnExit::Always),
                    "never" => Ok(CloseOnExit::Never),
                    other => Err(E::invalid_value(serde::de::Unexpected::Str(other), &self)),
                }
            }

            // Older Windows Terminal settings: true closed on a clean exit, false never.
            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<CloseOnExit, E> {
                Ok(if value { CloseOnExit::Automatic } else { CloseOnExit::Never })
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub face: String,
    /// Size in points.
    pub size: f64,
    /// `font.weight`: how heavy the text is, from 1 to 1000 (400 is normal, 700 bold), given
    /// as a number or by Windows Terminal's names (`"light"`, `"semi-bold"`, …). `None` leaves
    /// it to the font.
    pub weight: Option<u16>,
    /// `font.axes`: settings of a variable font, such as `wght` 550 or `slnt` -8.
    pub axes: Vec<(String, f64)>,
    /// `font.features`: OpenType features turned on (1) or off (0), such as `liga` 0 or
    /// `ss01` 1.
    pub features: Vec<(String, u32)>,
}

impl Font {
    /// The font as a Pango description: the face, its weight in Pango's word for it, the
    /// size, and the axes after an `@`.
    pub fn description(&self) -> String {
        // Pango's names for weights, by the largest weight each still covers.
        const WORDS: [(u16, &str); 11] = [
            (150, "Thin"),
            (250, "Ultra-Light"),
            (325, "Light"),
            (365, "Semi-Light"),
            (390, "Book"),
            (450, ""),
            (550, "Medium"),
            (650, "Semi-Bold"),
            (750, "Bold"),
            (850, "Ultra-Bold"),
            (950, "Heavy"),
        ];
        let weight = self.weight.map_or("", |weight| WORDS.iter().find(|(up_to, _)| weight <= *up_to).map_or("Ultra-Heavy", |(_, word)| word));
        let mut description = if weight.is_empty() { format!("{} {}", self.face, self.size) } else { format!("{} {weight} {}", self.face, self.size) };
        if !self.axes.is_empty() {
            let axes: Vec<String> = self.axes.iter().map(|(axis, value)| format!("{axis}={value}")).collect();
            description.push_str(&format!(" @{}", axes.join(",")));
        }
        description
    }

    /// The OpenType features as Pango (and CSS) write them: `"liga" 0, "ss01" 1`.
    pub fn feature_settings(&self) -> String {
        self.features.iter().map(|(feature, value)| format!("\"{feature}\" {value}")).collect::<Vec<_>>().join(", ")
    }
}

/// One entry of the new-tab menu: what to run and how it looks.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub name: String,
    pub guid: Option<String>,
    /// The command line to run; `None` means the user's login shell.
    pub commandline: Option<String>,
    pub starting_directory: Option<PathBuf>,
    pub color_scheme: String,
    pub font: Font,
    pub cursor_shape: CursorShape,
    /// `cursorHeight`: how much of the cell the `vintage` cursor fills, in percent (1 to 100).
    /// 25 unless set.
    pub cursor_height: u8,
    /// `adjustIndistinguishableColors`: `"never"` or `"automatic"` (the default; Windows Terminal
    /// adjusts with it only in its high-contrast mode), `"indexed"` (the colour
    /// scheme's colours are drawn lighter or darker when they can hardly be told from their
    /// background) or `"always"` (every colour).
    pub adjust_colors: AdjustColors,
    /// Rows of scrollback to keep.
    pub history_size: usize,
    /// Whether smarterterm loads its shell integration into the profile's shell, so that
    /// prompts, command results and the working directory are reported. On unless turned off.
    pub shell_integration: bool,
    /// Whether commands that failed get a red mark beside them (`markFailedCommands`, our own
    /// setting). On unless turned off; needs shell integration.
    pub mark_failed_commands: bool,
    /// Room between the text and the edges of the pane, in pixels (`padding`).
    pub padding: Padding,
    /// `scrollbarState`: `"visible"` (the default) or `"always"` show the scrollbar, `"hidden"`
    /// leaves it out. (Windows 11 hides a "visible" one until the pointer is near; here both
    /// show it.)
    pub scrollbar: bool,
    /// `showMarksOnScrollbar`: failed commands marked on the scrollbar as well. On unless turned
    /// off (Windows Terminal's is off, but its marks are every prompt; ours only failures).
    pub marks_on_scrollbar: bool,
    /// `experimental.retroTerminalEffect`: scan lines over the text and a glow round it, as an
    /// old screen had. Off unless turned on.
    pub retro_effect: bool,
    /// `tabTitle`: the tab's title instead of the program's, until the program sets one (or
    /// for good, with `suppressApplicationTitle`).
    pub tab_title: Option<String>,
    /// `suppressApplicationTitle`: titles the program sets are not shown.
    pub suppress_application_title: bool,
    /// `bellStyle`: what the bell does.
    pub bell_style: BellStyle,
    /// `intenseTextStyle`: how bold ("intense") text is shown.
    pub intense_text_style: IntenseTextStyle,
    /// `snapOnInput`: typing scrolls back to the bottom. On unless turned off.
    pub snap_on_input: bool,
    /// `dragDropDelimiter`: what goes between the paths of several files dropped on a pane.
    /// A space unless set.
    pub drag_drop_delimiter: String,
    /// `answerbackMessage`: what a program that sends ENQ is answered. Nothing unless set.
    pub answerback: String,
    /// `experimental.repositionCursorWithMouse`: a click on the command being typed moves the
    /// cursor there. Off unless turned on.
    pub reposition_cursor: bool,
    pub close_on_exit: CloseOnExit,
    /// Where a generated profile came from (for example `smarterterm.shells`); `None` for
    /// profiles written by the user.
    pub source: Option<String>,
    /// The SSH host this profile is a shell on: a profile generated from the SSH configuration
    /// (`ssh HOST`), or one whose own command line is `ssh`, options and a destination. Its
    /// panes share one connection. `None` for every other profile, also for `ssh` with a
    /// command to run there.
    pub ssh: Option<SshHost>,
    /// `tmuxSession` (our own setting): a profile that is an SSH host opens in the tmux
    /// session of this name on the host instead of a plain shell, so that what runs there
    /// outlives the connection. `true` in the file means the session `smarterterm`. `None`
    /// for every profile that is not a host.
    pub tmux_session: Option<String>,
    /// `tabColor`: a colour that marks the tabs of this profile.
    pub tab_color: Option<Color>,
    /// `backgroundImage`: a picture behind the text, with `backgroundImageOpacity` (0 to 1)
    /// and `backgroundImageStretchMode`, as in Windows Terminal.
    pub background_image: Option<BackgroundImage>,
    /// `foreground`, `background` and `cursorColor`: colours of the profile's own, which go
    /// before its scheme's.
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    pub cursor_color: Option<Color>,
    /// `opacity`: how much of the pane's background colour hides what is behind the window,
    /// from 0 (nothing) to 100 (all of it, the default). Text stays as it is.
    pub opacity: u8,
    /// `unfocusedAppearance`: how the profile's panes look while they do not have the keyboard.
    /// `None` for the same look throughout.
    pub unfocused: Option<UnfocusedAppearance>,
    /// `hostSessions` (our own setting): a profile that is an SSH host opens in shells kept
    /// on the host by smarterterm's own helper (for hosts without tmux), which outlive the
    /// connection. False for every profile that is not a host; `tmuxSession` goes first.
    pub host_sessions: bool,
}

/// What a profile's panes look like while they do not have the keyboard, where that differs
/// (`unfocusedAppearance`): each part that is not given is the profile's own.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UnfocusedAppearance {
    pub color_scheme: Option<String>,
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    pub cursor_color: Option<Color>,
    pub cursor_shape: Option<CursorShape>,
    pub background_image: Option<BackgroundImage>,
    pub opacity: Option<u8>,
}

/// A picture behind a profile's text.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundImage {
    pub path: PathBuf,
    /// How much of it shows over the background colour: 1 is all of it.
    pub opacity: f64,
    pub stretch: StretchMode,
    /// `backgroundImageAlignment`: where it sits when it does not fill the pane exactly.
    pub alignment: Alignment,
}

/// `backgroundImageAlignment`: where a picture sits in the room left round it, as fractions:
/// 0 at the left or top, 0.5 in the middle (the default), 1 at the right or bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Alignment {
    pub x: f32,
    pub y: f32,
}

impl Default for Alignment {
    fn default() -> Self {
        Self { x: 0.5, y: 0.5 }
    }
}

impl Alignment {
    /// Windows Terminal's names: `"center"`, `"left"`, `"top"`, `"right"`, `"bottom"`,
    /// `"topLeft"`, `"topRight"`, `"bottomLeft"`, `"bottomRight"`.
    fn parse(name: &str) -> Option<Self> {
        let (x, y) = match name {
            "center" => (0.5, 0.5),
            "left" => (0.0, 0.5),
            "right" => (1.0, 0.5),
            "top" => (0.5, 0.0),
            "bottom" => (0.5, 1.0),
            "topLeft" => (0.0, 0.0),
            "topRight" => (1.0, 0.0),
            "bottomLeft" => (0.0, 1.0),
            "bottomRight" => (1.0, 1.0),
            _ => return None,
        };
        Some(Self { x, y })
    }
}

/// `backgroundImageStretchMode`: how the picture is fitted to the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StretchMode {
    /// At its own size, in the middle.
    None,
    /// Stretched to the pane's size, whatever that does to its shape.
    Fill,
    /// As large as fits whole, keeping its shape.
    Uniform,
    /// Covering the pane, keeping its shape; what does not fit is cut off.
    #[default]
    UniformToFill,
}

/// `launchMode`: how a new window opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchMode {
    #[default]
    Default,
    Maximized,
    Fullscreen,
    /// Without title bar and tab strip ("focus mode").
    Focus,
    MaximizedFocus,
}

impl LaunchMode {
    pub fn maximized(self) -> bool {
        matches!(self, LaunchMode::Maximized | LaunchMode::MaximizedFocus)
    }

    pub fn focus(self) -> bool {
        matches!(self, LaunchMode::Focus | LaunchMode::MaximizedFocus)
    }
}

/// Windows Terminal's size for a new window, used for whichever of `initialCols` and
/// `initialRows` is not given when the other is.
pub const DEFAULT_INITIAL_SIZE: (u16, u16) = (120, 30);

/// The tmux session on a host that smarterterm attaches to when no other name is given.
pub const DEFAULT_TMUX_SESSION: &str = "smarterterm";

impl Profile {
    /// The program and its arguments, split as a shell would split the command line.
    /// `None` if there is no command line or it cannot be split (unbalanced quotes).
    pub fn command(&self) -> Option<(String, Vec<String>)> {
        split_command_line(self.commandline.as_deref()?)
    }
}

/// Split a command line into the program and its arguments, as a shell would (quotes and
/// backslashes). `None` if it is empty or its quotes do not balance.
pub fn split_command_line(command_line: &str) -> Option<(String, Vec<String>)> {
    let mut words = shell_words::split(command_line).ok()?.into_iter();
    let program = words.next()?;
    Some((program, words.collect()))
}

/// What smarterterm needs to know about the machine to offer profiles without being told.
#[derive(Debug, Clone, Default)]
pub struct Machine {
    /// Contents of `/etc/shells`.
    pub etc_shells: String,
    /// `$SHELL`.
    pub login_shell: Option<String>,
    /// `$HOME`.
    pub home: Option<PathBuf>,
    /// Directories of `$PATH`, searched for programs that are not login shells.
    pub path: Vec<PathBuf>,
    /// The user's SSH configuration (`~/.ssh/config`), whose hosts become profiles.
    pub ssh: SshConfig,
    /// What other programs add to the settings, least important first.
    pub fragments: Vec<Fragment>,
}

/// A file another program put down to add to the settings (Windows Terminal's "fragment
/// extensions"): profiles of its own, changes to profiles that exist, colour schemes and
/// actions. The user's own settings file goes over all of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Fragment {
    /// The name of the directory the file is in, which is the program it belongs to: the
    /// `source` of its profiles, and what `disabledProfileSources` turns off.
    pub source: String,
    pub file: PathBuf,
    pub text: String,
}

/// A fragment larger than this is not read: it is settings, not data.
const FRAGMENT_MAX_BYTES: u64 = 1 << 20;

impl Fragment {
    /// The directories fragments are looked for in, least important first: `smarterterm/fragments`
    /// under each of `$XDG_DATA_DIRS` (programs installed for everyone), then under
    /// `$XDG_DATA_HOME` (the user's own).
    pub fn directories(data_home: Option<PathBuf>, data_dirs: Option<&std::ffi::OsStr>, home: Option<&Path>) -> Vec<PathBuf> {
        let absolute = |dir: &PathBuf| dir.is_absolute();
        let system: Vec<PathBuf> = match data_dirs.filter(|dirs| !dirs.is_empty()) {
            Some(dirs) => std::env::split_paths(dirs).filter(absolute).collect(),
            None => vec![PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")],
        };
        let own = data_home.filter(absolute).or_else(|| home.filter(|home| home.is_absolute()).map(|home| home.join(".local/share")));
        // The first of `$XDG_DATA_DIRS` is the most important of them: it is read last.
        let mut all: Vec<PathBuf> = Vec::new();
        for dir in system.into_iter().rev().chain(own) {
            let dir = dir.join("smarterterm").join("fragments");
            if !all.contains(&dir) {
                all.push(dir);
            }
        }
        all
    }

    /// The fragments in these directories: `PROGRAM/NAME.json` in each, in the order of their
    /// names. What cannot be read is left out.
    pub fn load(directories: &[PathBuf]) -> Vec<Fragment> {
        let sorted = |dir: &Path| {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
            entries.sort();
            entries
        };
        let mut fragments = Vec::new();
        for directory in directories {
            for program in sorted(directory) {
                let Some(source) = program.file_name().and_then(|name| name.to_str()).map(str::to_string) else { continue };
                for file in sorted(&program) {
                    let is_json = file.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
                    let small = std::fs::metadata(&file).is_ok_and(|meta| meta.is_file() && meta.len() <= FRAGMENT_MAX_BYTES);
                    if is_json && small && let Ok(text) = std::fs::read_to_string(&file) {
                        fragments.push(Fragment { source: source.clone(), file, text });
                    }
                }
            }
        }
        fragments
    }
}

/// A fragment as written.
#[derive(Debug, Default, Deserialize)]
struct RawFragment {
    #[serde(default)]
    profiles: Vec<serde_json::Value>,
    #[serde(default)]
    schemes: Vec<serde_json::Value>,
    #[serde(default)]
    actions: Vec<serde_json::Value>,
}

impl Machine {
    /// Read the real machine.
    pub fn detect() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        // The system-wide file is read for what it sets for every host, not for hosts to offer.
        let ssh = match home.as_deref().filter(|home| home.is_absolute()) {
            Some(home) => SshConfig::load(home).with_settings_of(SshConfig::load_file(Path::new("/etc/ssh"), "ssh_config", home)),
            None => SshConfig::default(),
        };
        Self {
            etc_shells: std::fs::read_to_string("/etc/shells").unwrap_or_default(),
            login_shell: std::env::var("SHELL").ok(),
            fragments: Fragment::load(&Fragment::directories(
                std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
                std::env::var_os("XDG_DATA_DIRS").as_deref(),
                home.as_deref(),
            )),
            home,
            ssh,
            path: std::env::var_os("PATH")
                .map(|p| std::env::split_paths(&p).collect())
                .unwrap_or_default(),
        }
    }

    fn find(&self, program: &str) -> Option<PathBuf> {
        self.path.iter().map(|dir| dir.join(program)).find(|p| p.is_file())
    }

    /// Whether a program of this name is on `$PATH`.
    pub fn has_program(&self, program: &str) -> bool {
        self.find(program).is_some()
    }
}

/// Shells offered as profiles when present, with the name shown for each.
const KNOWN_SHELLS: [(&str, &str); 8] = [
    ("bash", "Bash"),
    ("zsh", "Zsh"),
    ("fish", "fish"),
    ("nu", "Nushell"),
    ("pwsh", "PowerShell"),
    ("xonsh", "Xonsh"),
    ("elvish", "Elvish"),
    ("ksh", "Ksh"),
];

/// Interpreters offered as profiles when found on `$PATH`.
const KNOWN_INTERPRETERS: [(&str, &str); 2] = [("python3", "Python"), ("ipython3", "IPython")];

/// Agent programs with a terminal interface of their own, offered as profiles when found on
/// `$PATH`: a tab running the agent itself, beside the agent pane that talks to it over ACP.
const KNOWN_AGENT_PROGRAMS: [(&str, &str); 6] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("gemini", "Gemini CLI"),
    ("grok", "Grok"),
    ("copilot", "GitHub Copilot"),
    ("opencode", "OpenCode"),
];

/// `tabSwitcherMode`: what the keys for the next and the previous tab do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabSwitcherMode {
    /// They open a list of the tabs, the one used last first, which is walked through for as
    /// long as the key's Ctrl or Alt is held; letting go chooses.
    Mru,
    /// The same list, in the order of the tab row (Windows Terminal's default).
    InOrder,
    /// No list: the next tab of the row, at once, as Ubuntu's own Terminal does. Ours.
    #[default]
    Disabled,
}

/// The ways a copy offers the text besides plain (`copyFormatting`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CopyFormatting {
    /// As HTML, for documents, messages and web pages.
    pub html: bool,
    /// As Rich Text Format, for the word processors that take no HTML.
    pub rtf: bool,
}

impl CopyFormatting {
    /// What a `copyFormatting` value asks for; `None` for a value that is none of them.
    fn parse(value: &serde_json::Value) -> Option<Self> {
        let one = |kind: &str| match kind {
            "html" => Some(CopyFormatting { html: true, rtf: false }),
            "rtf" => Some(CopyFormatting { html: false, rtf: true }),
            _ => None,
        };
        match value {
            serde_json::Value::Bool(on) => Some(CopyFormatting { html: *on, rtf: *on }),
            serde_json::Value::String(kind) if kind == "all" => Some(CopyFormatting { html: true, rtf: true }),
            serde_json::Value::String(kind) if kind == "none" => Some(CopyFormatting::default()),
            serde_json::Value::String(kind) => one(kind),
            serde_json::Value::Array(kinds) => kinds.iter().try_fold(CopyFormatting::default(), |all, kind| {
                let kind = one(kind.as_str()?)?;
                Some(CopyFormatting { html: all.html || kind.html, rtf: all.rtf || kind.rtf })
            }),
            _ => None,
        }
    }
}

/// `adjustIndistinguishableColors`: which text colours are changed when they can hardly be told
/// from their background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AdjustColors {
    #[default]
    Never,
    Indexed,
    Always,
}

/// `bellStyle`: what the bell (BEL) does. Windows Terminal's names are `"audible"`, `"window"`,
/// `"taskbar"`, `"all"`, `"none"` or a list of the first three; here "taskbar" marks the tab
/// (and the window, for the desktop, when it is in the background).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BellStyle {
    /// The desktop's alert sound.
    pub audible: bool,
    /// The pane flashes.
    pub window: bool,
    /// The tab is marked until it is looked at.
    pub taskbar: bool,
}

impl Default for BellStyle {
    /// A sound and a marked tab, as before the setting was read (Windows Terminal's default is
    /// the sound alone).
    fn default() -> Self {
        Self { audible: true, window: false, taskbar: true }
    }
}

impl BellStyle {
    fn parse(value: &serde_json::Value) -> Option<Self> {
        let none = Self { audible: false, window: false, taskbar: false };
        let one = |name: &str| match name {
            "audible" => Some(Self { audible: true, ..none }),
            "window" | "visual" => Some(Self { window: true, ..none }),
            "taskbar" => Some(Self { taskbar: true, ..none }),
            "all" => Some(Self { audible: true, window: true, taskbar: true }),
            "none" => Some(none),
            _ => None,
        };
        match value {
            serde_json::Value::Bool(true) => Some(Self { audible: true, ..none }),
            serde_json::Value::Bool(false) => Some(none),
            serde_json::Value::String(name) => one(name),
            serde_json::Value::Array(names) => names.iter().try_fold(none, |all, name| {
                let one = one(name.as_str()?)?;
                Some(Self { audible: all.audible || one.audible, window: all.window || one.window, taskbar: all.taskbar || one.taskbar })
            }),
            _ => None,
        }
    }
}

/// `intenseTextStyle`: how text a program marks bold ("intense") is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntenseTextStyle {
    /// In the bold weight of the font.
    pub bold: bool,
    /// The first eight colours in their bright variants.
    pub bright: bool,
}

impl Default for IntenseTextStyle {
    /// Bold, as before the setting was read and as Ubuntu's Terminal does (Windows Terminal's
    /// default is `"bright"`).
    fn default() -> Self {
        Self { bold: true, bright: false }
    }
}

/// How the terminal behaves with the mouse, the clipboard and tabs: Windows Terminal's global
/// settings of these names.
#[derive(Debug, Clone, PartialEq)]
pub struct Interaction {
    /// `copyOnSelect`: what is selected is copied to the clipboard at once. Off unless turned on.
    pub copy_on_select: bool,
    /// `wordDelimiters`: the characters that end a word for a double click (white space always
    /// does). `None` for our own rule: letters, digits and the punctuation of paths and addresses.
    pub word_delimiters: Option<String>,
    /// `trimPaste`: white space at the end of a paste of one line is left out. On unless turned off.
    pub trim_paste: bool,
    /// `warning.multiLinePaste`: ask before pasting several lines to a program that has not
    /// asked for bracketed paste (which would run each line as it came). On unless turned off.
    pub warn_multi_line_paste: bool,
    /// `warning.largePaste`: ask before pasting more than [`LARGE_PASTE`] characters. On unless
    /// turned off.
    pub warn_large_paste: bool,
    /// `warning.confirmCloseAllTabs`: ask before closing a window that has more than one tab.
    /// On unless turned off.
    pub confirm_close_all_tabs: bool,
    /// `newTabPosition`: `"afterCurrentTab"` puts a new tab beside the one in use,
    /// `"afterLastTab"` (the default) at the end.
    pub new_tab_after_current: bool,
    /// `rowsToScroll`: rows moved by one step of the wheel; `None` (`"system"`) for the wheel's
    /// own amount.
    pub rows_to_scroll: Option<u32>,
    /// `focusFollowMouse`: the pane under the pointer gets the keyboard. Off unless turned on.
    pub focus_follows_mouse: bool,
    /// `experimental.detectURLs`: web and file addresses in the text are links (Ctrl+click),
    /// not only the hyperlinks programs make. On unless turned off.
    pub detect_urls: bool,
    /// `alwaysShowTabs`: the row of tabs under the header bar shows with a single tab too. Off
    /// unless turned on, as in Ubuntu's Terminal (Windows Terminal's default is on; with the tabs
    /// in the title bar they always show).
    pub always_show_tabs: bool,
    /// `disableAnimations`: no animations in the window. Off unless turned on.
    pub disable_animations: bool,
    /// `showTerminalTitleInTitlebar`: the window is titled with the tab's title; without it,
    /// "smarterterm". On unless turned off.
    pub terminal_title_in_titlebar: bool,
    /// `tabWidthMode`: `Some(true)` for tabs that share the row equally (`"equal"`),
    /// `Some(false)` for tabs as wide as their titles (`"titleLength"`, `"compact"`); `None`
    /// for the layout's own (equal under the header bar, by title in the title bar).
    pub equal_tabs: Option<bool>,
}

/// A paste longer than this many characters is asked about first (`warning.largePaste`), as in
/// Windows Terminal.
pub const LARGE_PASTE: usize = 5 * 1024;

impl Default for Interaction {
    fn default() -> Self {
        Self {
            copy_on_select: false,
            word_delimiters: None,
            trim_paste: true,
            warn_multi_line_paste: true,
            warn_large_paste: true,
            confirm_close_all_tabs: true,
            new_tab_after_current: false,
            rows_to_scroll: None,
            focus_follows_mouse: false,
            detect_urls: true,
            always_show_tabs: false,
            disable_animations: false,
            terminal_title_in_titlebar: true,
            equal_tabs: None,
        }
    }
}

/// Everything read from the settings file, merged with what was found on the machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Profiles for the new-tab menu, in order. Never empty.
    pub profiles: Vec<Profile>,
    /// The profiles left out of `profiles` with `"hidden": true`.
    pub hidden_profiles: Vec<Profile>,
    /// Index into `profiles` of the one new tabs use.
    pub default_profile: usize,
    pub schemes: Vec<ColorScheme>,
    /// Which key does what: Windows Terminal's defaults with the file's changes applied.
    pub key_bindings: KeyBindings,
    /// Which agent the agent pane uses, and how it behaves.
    pub agent: AgentSettings,
    /// `"firstWindowPreference": "persistedWindowLayout"`: a new window opens with the tabs,
    /// panes and directories the last one was closed with.
    pub restore_layout: bool,
    /// `"restoreScrollback"` (our own setting): with the layout, what each pane showed is kept
    /// too (in files only the user can read) and put back. On unless turned off.
    pub restore_scrollback: bool,
    /// `"keepSessionsRunning": true` (experimental): panes run under a session host, so their
    /// programs carry on when the window closes and the next window shows them again.
    pub keep_running: bool,
    /// `"tmuxControlMode"`: `tmux -CC` typed in a pane opens its session as tabs and panes. On
    /// unless turned off; off, it is left alone, as in a terminal that knows nothing of it.
    pub tmux_control_mode: bool,
    /// `"showTabsInTitlebar"`: the tabs in the title bar, as Windows Terminal has them. Off by
    /// default: the window looks like Ubuntu's own Terminal, a header bar with the title and a
    /// row of tabs under it (Szymon's choice, 2026-11-27).
    pub tabs_in_titlebar: bool,
    /// `copyFormatting`: the ways a copy offers the text besides plain, each keeping its
    /// colours and styles (Windows Terminal's `true` or `"all"`, `"html"`, `"rtf"`, or a list
    /// of the two). None unless asked for.
    pub copy_formatting: CopyFormatting,
    /// `startupActions`: what the first window opens with instead of one tab of the default
    /// profile (see [`startup`]).
    pub startup_actions: Vec<startup::StartupAction>,
    /// `quakeHeightPercent` (our own setting): how much of the screen's height the quake
    /// window takes when it opens, from 10 to 100. 50 unless told otherwise.
    pub quake_height_percent: u8,
    /// `quakeHideOnFocusLoss` (our own setting): the quake window goes out of view when
    /// another window gets the keyboard. Off unless turned on.
    pub quake_hide_on_focus_loss: bool,
    /// `searchWebDefaultQueryUrl`: where "Search the web" looks the selection up, `%s` standing
    /// for the text. DuckDuckGo unless set (Windows Terminal's is Bing).
    pub search_web_url: String,
    /// `launchMode`: how a window opens, as in Windows Terminal.
    pub launch_mode: LaunchMode,
    /// `newTabMenu`: what the new-tab menu shows, in its order. Without the setting, every
    /// profile.
    pub new_tab_menu: Vec<NewTabEntry>,
    /// `tabSwitcherMode`: `"mru"`, `"inOrder"` or `"disabled"` (`true` and `false` are the
    /// first and the last, as in Windows Terminal).
    pub tab_switcher_mode: TabSwitcherMode,
    /// `initialCols` and `initialRows`: the size of a new window's first pane, in cells.
    /// `None` leaves the window at its usual size.
    pub initial_size: Option<(u16, u16)>,
    /// The mouse, the clipboard and tabs (see [`Interaction`]).
    pub interaction: Interaction,
    /// Problems found while loading, in plain words, for the user to see.
    pub warnings: Vec<String>,
    /// The file could not be read as JSON at all, so none of it is in these settings. While it
    /// is being edited that is no reason to drop the settings already in force.
    pub unparsed: bool,
    /// The file the settings were read from, if there was one.
    pub file: Option<PathBuf>,
}

// ---- the file as written ----

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSettings {
    default_profile: Option<String>,
    profiles: Option<RawProfiles>,
    #[serde(default)]
    schemes: Vec<serde_json::Value>,
    #[serde(default)]
    keybindings: Vec<serde_json::Value>,
    #[serde(default)]
    actions: Vec<serde_json::Value>,
    acp_agent: Option<String>,
    acp_custom_command: Option<String>,
    acp_model: Option<String>,
    acp_ollama_host: Option<String>,
    agent_pane_position: Option<PanePosition>,
    auto_error_detection_enabled: Option<bool>,
    auto_fix_enabled: Option<bool>,
    task_context_enabled: Option<bool>,
    agent_session_management: Option<bool>,
    first_window_preference: Option<String>,
    restore_scrollback: Option<bool>,
    keep_sessions_running: Option<bool>,
    tmux_control_mode: Option<bool>,
    show_tabs_in_titlebar: Option<bool>,
    launch_mode: Option<serde_json::Value>,
    quake_height_percent: Option<serde_json::Value>,
    quake_hide_on_focus_loss: Option<bool>,
    search_web_default_query_url: Option<String>,
    startup_actions: Option<String>,
    copy_formatting: Option<serde_json::Value>,
    tab_switcher_mode: Option<serde_json::Value>,
    new_tab_menu: Option<serde_json::Value>,
    initial_cols: Option<serde_json::Value>,
    initial_rows: Option<serde_json::Value>,
    copy_on_select: Option<bool>,
    word_delimiters: Option<String>,
    trim_paste: Option<bool>,
    #[serde(rename = "warning.multiLinePaste")]
    warn_multi_line_paste: Option<bool>,
    #[serde(rename = "warning.largePaste")]
    warn_large_paste: Option<bool>,
    #[serde(rename = "warning.confirmCloseAllTabs")]
    warn_close_all_tabs: Option<bool>,
    new_tab_position: Option<String>,
    rows_to_scroll: Option<serde_json::Value>,
    focus_follow_mouse: Option<bool>,
    #[serde(rename = "experimental.detectURLs")]
    detect_urls: Option<bool>,
    always_show_tabs: Option<bool>,
    disable_animations: Option<bool>,
    show_terminal_title_in_titlebar: Option<bool>,
    tab_width_mode: Option<String>,
    /// The older name of `tabSwitcherMode`.
    use_tab_switcher: Option<serde_json::Value>,
    /// Windows Terminal's list of profile generators that are not to run, by their source name.
    #[serde(default)]
    disabled_profile_sources: Vec<String>,
}

/// `profiles` is an object with `defaults` and `list`; very old files have just the list.
#[derive(Debug)]
enum RawProfiles {
    Split(Box<RawProfileGroups>),
    List(Vec<RawProfile>),
}

#[derive(Debug, Default, Deserialize)]
struct RawProfileGroups {
    #[serde(default)]
    defaults: RawProfile,
    #[serde(default)]
    list: Vec<RawProfile>,
}

// Written by hand instead of `#[serde(untagged)]`, which would try each form on a buffered copy
// and lose the line number of a mistake inside a profile.
impl<'de> Deserialize<'de> for RawProfiles {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};

        struct Either;
        impl<'de> serde::de::Visitor<'de> for Either {
            type Value = RawProfiles;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object with \"defaults\" and \"list\", or a list of profiles")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<RawProfiles, A::Error> {
                RawProfileGroups::deserialize(MapAccessDeserializer::new(map)).map(|g| RawProfiles::Split(Box::new(g)))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, seq: A) -> Result<RawProfiles, A::Error> {
                Vec::deserialize(SeqAccessDeserializer::new(seq)).map(RawProfiles::List)
            }
        }
        deserializer.deserialize_any(Either)
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProfile {
    name: Option<String>,
    guid: Option<String>,
    commandline: Option<String>,
    starting_directory: Option<String>,
    color_scheme: Option<RawSchemeRef>,
    font: Option<RawFont>,
    /// Older spelling of `font.face` and `font.size`.
    font_face: Option<String>,
    font_size: Option<f64>,
    cursor_shape: Option<CursorShape>,
    cursor_height: Option<serde_json::Value>,
    adjust_indistinguishable_colors: Option<serde_json::Value>,
    history_size: Option<usize>,
    shell_integration: Option<bool>,
    mark_failed_commands: Option<bool>,
    padding: Option<RawPadding>,
    scrollbar_state: Option<String>,
    show_marks_on_scrollbar: Option<bool>,
    #[serde(rename = "experimental.retroTerminalEffect")]
    retro_terminal_effect: Option<bool>,
    tab_title: Option<String>,
    suppress_application_title: Option<bool>,
    bell_style: Option<serde_json::Value>,
    intense_text_style: Option<String>,
    snap_on_input: Option<bool>,
    drag_drop_delimiter: Option<String>,
    answerback_message: Option<String>,
    #[serde(rename = "experimental.repositionCursorWithMouse")]
    reposition_cursor_with_mouse: Option<bool>,
    close_on_exit: Option<CloseOnExit>,
    tmux_session: Option<RawTmuxSession>,
    tab_color: Option<String>,
    background_image: Option<String>,
    background_image_opacity: Option<f64>,
    background_image_stretch_mode: Option<StretchMode>,
    background_image_alignment: Option<String>,
    host_sessions: Option<bool>,
    foreground: Option<String>,
    background: Option<String>,
    cursor_color: Option<String>,
    opacity: Option<serde_json::Value>,
    unfocused_appearance: Option<RawUnfocused>,
    hidden: Option<bool>,
    source: Option<String>,
    /// Set by the SSH profile generator, never read from the file.
    #[serde(skip)]
    ssh: Option<SshHost>,
}

/// `unfocusedAppearance` as written: the parts of a profile's look it may give anew.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUnfocused {
    color_scheme: Option<RawSchemeRef>,
    foreground: Option<String>,
    background: Option<String>,
    cursor_color: Option<String>,
    cursor_shape: Option<CursorShape>,
    background_image: Option<String>,
    background_image_opacity: Option<f64>,
    background_image_stretch_mode: Option<StretchMode>,
    background_image_alignment: Option<String>,
    opacity: Option<serde_json::Value>,
}

/// `opacity` as written: a number from 0 to 100; anything else is as if it were not there.
fn read_opacity(value: &Option<serde_json::Value>) -> Option<u8> {
    value.as_ref()?.as_f64().filter(|percent| (0.0..=100.0).contains(percent)).map(|percent| percent.round() as u8)
}

/// Room round the text, in pixels, on each side of the pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Padding {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Default for Padding {
    /// What Windows Terminal uses.
    fn default() -> Self {
        Self::all(DEFAULT_PADDING)
    }
}

impl Padding {
    pub fn all(px: f64) -> Self {
        Self { left: px, top: px, right: px, bottom: px }
    }

    /// The setting as Windows Terminal writes it: one number for every side, or all four.
    pub fn notation(&self) -> String {
        let Self { left, top, right, bottom } = *self;
        if left == top && top == right && right == bottom {
            format!("{left}")
        } else if left == right && top == bottom {
            format!("{left}, {top}")
        } else {
            format!("{left}, {top}, {right}, {bottom}")
        }
    }

    /// `"8"` for every side, `"8, 4"` for left and right then top and bottom, or
    /// `"left, top, right, bottom"`, as Windows Terminal reads `padding`. `None` if it is
    /// none of these or a side is negative.
    pub fn parse(text: &str) -> Option<Self> {
        let sides: Vec<f64> = text.split(',').map(|side| side.trim().parse::<f64>()).collect::<Result<_, _>>().ok()?;
        if sides.iter().any(|side| !side.is_finite() || *side < 0.0) {
            return None;
        }
        match sides[..] {
            [all] => Some(Self::all(all)),
            [across, down] => Some(Self { left: across, top: down, right: across, bottom: down }),
            [left, top, right, bottom] => Some(Self { left, top, right, bottom }),
            _ => None,
        }
    }
}

/// `padding` as written: Windows Terminal's string, or a plain number.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawPadding {
    Number(f64),
    Text(String),
}

impl RawPadding {
    fn read(self) -> Option<Padding> {
        match self {
            Self::Number(px) => Padding::parse(&px.to_string()),
            Self::Text(text) => Padding::parse(&text),
        }
    }
}

/// `tmuxSession`: on or off, or the session's name.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawTmuxSession {
    On(bool),
    Name(String),
}

impl RawTmuxSession {
    /// The session's name; `None` when turned off, or when the name is not one tmux and a
    /// remote shell both take as it is (letters, digits, `_` and `-`).
    fn read(&self) -> Option<String> {
        match self {
            Self::On(on) => on.then(|| DEFAULT_TMUX_SESSION.to_string()),
            Self::Name(name) => {
                let plain = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                plain.then(|| name.clone())
            }
        }
    }
}

/// A scheme name, or one name each for dark and light themes (smarterterm is dark for now).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawSchemeRef {
    Name(String),
    Pair { dark: String },
}

#[derive(Debug, Default, Clone, Deserialize)]
struct RawFont {
    face: Option<String>,
    size: Option<f64>,
    weight: Option<serde_json::Value>,
    axes: Option<serde_json::Map<String, serde_json::Value>>,
    features: Option<serde_json::Map<String, serde_json::Value>>,
}

impl RawFont {
    /// `weight` as a number: itself, or what Windows Terminal's name for it stands for.
    fn weight(&self) -> Option<u16> {
        match self.weight.as_ref()? {
            serde_json::Value::Number(number) => number.as_u64().filter(|weight| (1..=1000).contains(weight)).map(|weight| weight as u16),
            serde_json::Value::String(name) => Some(match name.to_lowercase().replace(['-', '_', ' '], "").as_str() {
                "thin" => 100,
                "extralight" | "ultralight" => 200,
                "light" => 300,
                "semilight" => 350,
                "normal" | "regular" => 400,
                "medium" => 500,
                "semibold" | "demibold" => 600,
                "bold" => 700,
                "extrabold" | "ultrabold" => 800,
                "black" | "heavy" => 900,
                "extrablack" | "ultrablack" => 950,
                _ => return None,
            }),
            _ => None,
        }
    }

    /// A four-letter tag of the font format, as `axes` and `features` are named by.
    fn is_tag(tag: &str) -> bool {
        tag.len() == 4 && tag.bytes().all(|b| b.is_ascii_alphanumeric())
    }

    fn axes(&self) -> Vec<(String, f64)> {
        let axes = self.axes.iter().flatten();
        axes.filter(|(axis, _)| Self::is_tag(axis)).filter_map(|(axis, value)| Some((axis.clone(), value.as_f64()?))).collect()
    }

    fn features(&self) -> Vec<(String, u32)> {
        let features = self.features.iter().flatten();
        features.filter(|(feature, _)| Self::is_tag(feature)).filter_map(|(feature, value)| Some((feature.clone(), value.as_u64()? as u32))).collect()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawScheme {
    name: String,
    foreground: String,
    background: String,
    cursor_color: Option<String>,
    selection_background: Option<String>,
    black: String,
    red: String,
    green: String,
    yellow: String,
    blue: String,
    purple: String,
    cyan: String,
    white: String,
    bright_black: String,
    bright_red: String,
    bright_green: String,
    bright_yellow: String,
    bright_blue: String,
    bright_purple: String,
    bright_cyan: String,
    bright_white: String,
}

impl RawScheme {
    fn resolve(self) -> Result<ColorScheme, String> {
        let color = |text: &str| Color::parse(text).ok_or_else(|| format!("\"{text}\" is not a colour like #RRGGBB"));
        let foreground = color(&self.foreground)?;
        let background = color(&self.background)?;
        let ansi = [
            &self.black,
            &self.red,
            &self.green,
            &self.yellow,
            &self.blue,
            &self.purple,
            &self.cyan,
            &self.white,
            &self.bright_black,
            &self.bright_red,
            &self.bright_green,
            &self.bright_yellow,
            &self.bright_blue,
            &self.bright_purple,
            &self.bright_cyan,
            &self.bright_white,
        ];
        let mut resolved = [Color(0, 0, 0); 16];
        for (slot, text) in resolved.iter_mut().zip(ansi) {
            *slot = color(text)?;
        }
        Ok(ColorScheme {
            cursor: self.cursor_color.as_deref().map(color).transpose()?.unwrap_or(foreground),
            selection_background: self
                .selection_background
                .as_deref()
                .map(color)
                .transpose()?
                .unwrap_or(foreground),
            name: self.name,
            foreground,
            background,
            ansi: resolved,
            in_file: false,
        })
    }
}

impl RawProfile {
    /// Fill what this profile leaves unset from `base`.
    fn over(self, base: &RawProfile) -> RawProfile {
        RawProfile {
            // A generated SSH profile whose command line the user replaced is no longer "ssh HOST".
            ssh: self.ssh.or_else(|| base.ssh.clone().filter(|_| self.commandline.is_none())),
            name: self.name.or_else(|| base.name.clone()),
            guid: self.guid.or_else(|| base.guid.clone()),
            commandline: self.commandline.or_else(|| base.commandline.clone()),
            starting_directory: self.starting_directory.or_else(|| base.starting_directory.clone()),
            color_scheme: self.color_scheme.or_else(|| base.color_scheme.clone()),
            font: match (self.font, &base.font) {
                (Some(font), Some(base)) => Some(RawFont {
                    face: font.face.or_else(|| base.face.clone()),
                    size: font.size.or(base.size),
                    weight: font.weight.or_else(|| base.weight.clone()),
                    axes: font.axes.or_else(|| base.axes.clone()),
                    features: font.features.or_else(|| base.features.clone()),
                }),
                (font, base) => font.or_else(|| base.clone()),
            },
            font_face: self.font_face.or_else(|| base.font_face.clone()),
            font_size: self.font_size.or(base.font_size),
            cursor_shape: self.cursor_shape.or(base.cursor_shape),
            cursor_height: self.cursor_height.or_else(|| base.cursor_height.clone()),
            adjust_indistinguishable_colors: self.adjust_indistinguishable_colors.or_else(|| base.adjust_indistinguishable_colors.clone()),
            history_size: self.history_size.or(base.history_size),
            shell_integration: self.shell_integration.or(base.shell_integration),
            mark_failed_commands: self.mark_failed_commands.or(base.mark_failed_commands),
            padding: self.padding.or_else(|| base.padding.clone()),
            scrollbar_state: self.scrollbar_state.or_else(|| base.scrollbar_state.clone()),
            show_marks_on_scrollbar: self.show_marks_on_scrollbar.or(base.show_marks_on_scrollbar),
            retro_terminal_effect: self.retro_terminal_effect.or(base.retro_terminal_effect),
            tab_title: self.tab_title.or_else(|| base.tab_title.clone()),
            suppress_application_title: self.suppress_application_title.or(base.suppress_application_title),
            bell_style: self.bell_style.or_else(|| base.bell_style.clone()),
            intense_text_style: self.intense_text_style.or_else(|| base.intense_text_style.clone()),
            snap_on_input: self.snap_on_input.or(base.snap_on_input),
            drag_drop_delimiter: self.drag_drop_delimiter.or_else(|| base.drag_drop_delimiter.clone()),
            answerback_message: self.answerback_message.or_else(|| base.answerback_message.clone()),
            reposition_cursor_with_mouse: self.reposition_cursor_with_mouse.or(base.reposition_cursor_with_mouse),
            close_on_exit: self.close_on_exit.or(base.close_on_exit),
            tmux_session: self.tmux_session.or_else(|| base.tmux_session.clone()),
            host_sessions: self.host_sessions.or(base.host_sessions),
            tab_color: self.tab_color.or_else(|| base.tab_color.clone()),
            background_image: self.background_image.or_else(|| base.background_image.clone()),
            background_image_opacity: self.background_image_opacity.or(base.background_image_opacity),
            background_image_stretch_mode: self.background_image_stretch_mode.or(base.background_image_stretch_mode),
            background_image_alignment: self.background_image_alignment.or_else(|| base.background_image_alignment.clone()),
            foreground: self.foreground.or_else(|| base.foreground.clone()),
            background: self.background.or_else(|| base.background.clone()),
            cursor_color: self.cursor_color.or_else(|| base.cursor_color.clone()),
            opacity: self.opacity.or_else(|| base.opacity.clone()),
            unfocused_appearance: self.unfocused_appearance.or_else(|| base.unfocused_appearance.clone()),
            hidden: self.hidden.or(base.hidden),
            source: self.source.or_else(|| base.source.clone()),
        }
    }

    fn resolve(self, machine: &Machine) -> Profile {
        let font = self.font.unwrap_or_default();
        // (Windows Terminal's "desktopWallpaper" has no counterpart here.)
        let picture = |path: Option<&str>, opacity: Option<f64>, stretch: Option<StretchMode>, alignment: Option<&str>| {
            path.filter(|path| !path.trim().is_empty() && *path != "desktopWallpaper").map(|path| BackgroundImage {
                path: expand_home(path.strip_prefix("file://").unwrap_or(path), machine.home.as_deref()),
                opacity: opacity.unwrap_or(1.0).clamp(0.0, 1.0),
                stretch: stretch.unwrap_or_default(),
                alignment: alignment.and_then(Alignment::parse).unwrap_or_default(),
            })
        };
        let color = |text: &Option<String>| text.as_deref().and_then(Color::parse);
        // A command line written by hand that only opens a shell on a host is a host too.
        let ssh = self.ssh.or_else(|| {
            let (program, arguments) = split_command_line(self.commandline.as_deref()?)?;
            machine.ssh.host_of_command(&program, &arguments)
        });
        Profile {
            name: self.name.unwrap_or_else(|| "Profile".into()),
            guid: self.guid,
            commandline: self.commandline,
            starting_directory: self
                .starting_directory
                .as_deref()
                .map(|dir| expand_home(dir, machine.home.as_deref())),
            color_scheme: match self.color_scheme {
                Some(RawSchemeRef::Name(name)) | Some(RawSchemeRef::Pair { dark: name }) => name,
                None => DEFAULT_SCHEME.into(),
            },
            font: Font {
                weight: font.weight(),
                axes: font.axes(),
                features: font.features(),
                face: font.face.or(self.font_face).unwrap_or_else(|| DEFAULT_FONT_FACE.into()),
                size: font.size.or(self.font_size).unwrap_or(DEFAULT_FONT_SIZE),
            },
            cursor_shape: self.cursor_shape.unwrap_or(CursorShape::Bar),
            adjust_colors: match &self.adjust_indistinguishable_colors {
                Some(serde_json::Value::String(mode)) if mode == "indexed" => AdjustColors::Indexed,
                Some(serde_json::Value::String(mode)) if mode == "always" => AdjustColors::Always,
                Some(serde_json::Value::Bool(true)) => AdjustColors::Indexed,
                _ => AdjustColors::Never,
            },
            cursor_height: self.cursor_height.as_ref().and_then(|value| value.as_u64()).filter(|height| (1..=100).contains(height)).map_or(25, |height| height as u8),
            history_size: self.history_size.unwrap_or(DEFAULT_HISTORY),
            shell_integration: self.shell_integration.unwrap_or(true),
            mark_failed_commands: self.mark_failed_commands.unwrap_or(true),
            padding: self.padding.and_then(|p| p.read()).unwrap_or_default(),
            scrollbar: !self.scrollbar_state.is_some_and(|state| state.eq_ignore_ascii_case("hidden")),
            marks_on_scrollbar: self.show_marks_on_scrollbar.unwrap_or(true),
            retro_effect: self.retro_terminal_effect.unwrap_or(false),
            tab_title: self.tab_title.clone().filter(|title| !title.is_empty()),
            suppress_application_title: self.suppress_application_title.unwrap_or(false),
            bell_style: self.bell_style.as_ref().and_then(BellStyle::parse).unwrap_or_default(),
            intense_text_style: match self.intense_text_style.as_deref() {
                Some("bold") => IntenseTextStyle { bold: true, bright: false },
                Some("bright") => IntenseTextStyle { bold: false, bright: true },
                Some("all") => IntenseTextStyle { bold: true, bright: true },
                Some("none") => IntenseTextStyle { bold: false, bright: false },
                _ => IntenseTextStyle::default(),
            },
            snap_on_input: self.snap_on_input.unwrap_or(true),
            drag_drop_delimiter: self.drag_drop_delimiter.clone().unwrap_or_else(|| " ".into()),
            answerback: self.answerback_message.clone().unwrap_or_default(),
            reposition_cursor: self.reposition_cursor_with_mouse.unwrap_or(false),
            close_on_exit: self.close_on_exit.unwrap_or_default(),
            source: self.source,
            tmux_session: self.tmux_session.as_ref().and_then(RawTmuxSession::read).filter(|_| ssh.is_some()),
            host_sessions: self.host_sessions == Some(true) && ssh.is_some(),
            tab_color: self.tab_color.as_deref().and_then(Color::parse),
            background_image: picture(
                self.background_image.as_deref(),
                self.background_image_opacity,
                self.background_image_stretch_mode,
                self.background_image_alignment.as_deref(),
            ),
            foreground: color(&self.foreground),
            background: color(&self.background),
            cursor_color: color(&self.cursor_color),
            opacity: read_opacity(&self.opacity).unwrap_or(100),
            unfocused: self.unfocused_appearance.map(|unfocused| UnfocusedAppearance {
                opacity: read_opacity(&unfocused.opacity),
                color_scheme: unfocused.color_scheme.map(|scheme| match scheme {
                    RawSchemeRef::Name(name) | RawSchemeRef::Pair { dark: name } => name,
                }),
                foreground: color(&unfocused.foreground),
                background: color(&unfocused.background),
                cursor_color: color(&unfocused.cursor_color),
                cursor_shape: unfocused.cursor_shape,
                // A picture of its own; its opacity and fit are the profile's unless given too.
                background_image: picture(
                    unfocused.background_image.as_deref(),
                    unfocused.background_image_opacity.or(self.background_image_opacity),
                    unfocused.background_image_stretch_mode.or(self.background_image_stretch_mode),
                    unfocused.background_image_alignment.as_deref().or(self.background_image_alignment.as_deref()),
                ),
            }),
            ssh,
        }
    }
}

/// `~` and `~/x` mean the home directory, as in a shell.
fn expand_home(dir: &str, home: Option<&Path>) -> PathBuf {
    match (dir.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(dir),
    }
}

/// A new profile identity as Windows Terminal writes one: `{xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx}`,
/// a random (version 4) UUID.
pub fn new_guid() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    let random = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if random.is_err() {
        // Without /dev/urandom: the standard library's random hashing keys, stirred with the time.
        use std::hash::{BuildHasher, Hasher};
        for half in bytes.chunks_mut(8) {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
            half.copy_from_slice(&hasher.finish().to_le_bytes());
        }
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{{{}-{}-{}-{}-{}}}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// The colour schemes that ship with smarterterm: Windows Terminal's set, and ours (Monokai, the
/// default).
pub fn built_in_schemes() -> Vec<ColorScheme> {
    let parse = |text: &str| serde_json::from_str::<Vec<RawScheme>>(text).expect("the bundled colour schemes are valid");
    let mut raw = parse(include_str!("default-schemes.json"));
    raw.extend(parse(include_str!("our-schemes.json")));
    raw.into_iter()
        .map(|scheme| scheme.resolve().expect("the bundled colour schemes use valid colours"))
        .collect()
}

/// Profiles for the shells and interpreters found on the machine, and for the hosts of the
/// user's SSH configuration.
fn generated_profiles(machine: &Machine) -> Vec<RawProfile> {
    let listed: Vec<&Path> = machine
        .etc_shells
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(Path::new)
        .collect();
    let mut profiles = Vec::new();

    for (program, name) in KNOWN_SHELLS {
        // `/etc/shells` lists /bin/bash and /usr/bin/bash; one profile per shell is enough.
        let path = listed
            .iter()
            .rev()
            .find(|path| path.file_name().is_some_and(|f| f == program))
            .map(|path| path.to_path_buf())
            .or_else(|| machine.find(program));
        if let Some(path) = path {
            profiles.push(RawProfile {
                name: Some(name.into()),
                commandline: Some(path.to_string_lossy().into_owned()),
                source: Some("smarterterm.shells".into()),
                ..Default::default()
            });
        }
    }
    for (program, name) in KNOWN_INTERPRETERS {
        if let Some(path) = machine.find(program) {
            profiles.push(RawProfile {
                name: Some(name.into()),
                commandline: Some(path.to_string_lossy().into_owned()),
                source: Some("smarterterm.interpreters".into()),
                ..Default::default()
            });
        }
    }
    for (program, name) in KNOWN_AGENT_PROGRAMS {
        if let Some(path) = machine.find(program) {
            profiles.push(RawProfile {
                name: Some(name.into()),
                commandline: Some(path.to_string_lossy().into_owned()),
                source: Some("smarterterm.agents".into()),
                ..Default::default()
            });
        }
    }
    // As Windows Terminal's SSH generator does: one profile per host, running `ssh HOST`.
    if let Some(ssh) = machine.find("ssh") {
        for host in machine.ssh.hosts() {
            profiles.push(RawProfile {
                name: Some(format!("SSH - {}", host.name)),
                commandline: Some(shell_words::join([ssh.to_string_lossy().as_ref(), host.name.as_str()])),
                source: Some(SSH_SOURCE.into()),
                ssh: Some(host),
                ..Default::default()
            });
        }
    }
    profiles
}

impl Settings {
    /// Where the settings file lives: `$XDG_CONFIG_HOME/smarterterm/settings.json`, or under
    /// `~/.config`.
    pub fn path() -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
        Some(config.join("smarterterm").join("settings.json"))
    }

    /// The settings file as plain JSON (comments and trailing commas taken out), for programs
    /// that read settings of their own from it: the agent helper's custom model providers.
    /// `{}` when there is no file or it cannot be parsed.
    pub fn file_json() -> serde_json::Value {
        Self::path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&jsonc::to_json(&text)).ok())
            .filter(serde_json::Value::is_object)
            .unwrap_or_else(|| serde_json::json!({}))
    }

    /// Load the user's settings for this machine. A missing file is not an error: the result is
    /// then the generated profiles and the built-in schemes. A file that cannot be read or
    /// parsed gives the same, plus a warning saying what is wrong.
    pub fn load() -> Self {
        let machine = Machine::detect();
        let Some(path) = Self::path() else { return Self::parse("", &machine) };
        match std::fs::read_to_string(&path) {
            Ok(text) => Settings { file: Some(path), ..Self::parse(&text, &machine) },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::parse("", &machine),
            Err(err) => {
                let mut settings = Self::parse("", &machine);
                settings.warnings.push(format!("the settings file could not be read: {err}"));
                settings.file = Some(path);
                settings
            }
        }
    }

    /// Build settings from the text of a settings file (empty text means "no file").
    pub fn parse(text: &str, machine: &Machine) -> Self {
        let mut warnings = Vec::new();
        let mut unparsed = false;
        let raw: RawSettings = if text.trim().is_empty() {
            RawSettings::default()
        } else {
            serde_json::from_str(&jsonc::to_json(text)).unwrap_or_else(|err| {
                warnings.push(format!("the settings file is not used: error at line {}: {err}", err.line()));
                unparsed = true;
                RawSettings::default()
            })
        };

        // What other programs add. A program named in `disabledProfileSources` adds nothing.
        let mut fragment_schemes: Vec<serde_json::Value> = Vec::new();
        let mut fragment_actions: Vec<serde_json::Value> = Vec::new();
        let mut fragment_profiles: Vec<RawProfile> = Vec::new();
        let mut fragment_updates: Vec<(String, RawProfile)> = Vec::new();
        for fragment in machine.fragments.iter().filter(|fragment| !raw.disabled_profile_sources.contains(&fragment.source)) {
            let file = fragment.file.display();
            let read: RawFragment = match serde_json::from_str(&jsonc::to_json(&fragment.text)) {
                Ok(read) => read,
                Err(err) => {
                    warnings.push(format!("the fragment {file} is not used: error at line {}: {err}", err.line()));
                    continue;
                }
            };
            fragment_schemes.extend(read.schemes);
            // An action of a fragment is one for the command palette: the keys are the user's.
            fragment_actions.extend(read.actions.into_iter().map(|mut action| {
                if let Some(members) = action.as_object_mut() {
                    members.remove("keys");
                }
                action
            }));
            for value in read.profiles {
                let updates = value.get("updates").and_then(|updates| updates.as_str()).map(str::to_string);
                let profile = match serde_json::from_value::<RawProfile>(value) {
                    Ok(profile) => profile,
                    Err(err) => {
                        warnings.push(format!("a profile of the fragment {file} is not used: {err}"));
                        continue;
                    }
                };
                match updates {
                    // A change to a profile that exists says nothing about what it is.
                    Some(target) => fragment_updates.push((target, RawProfile { name: None, guid: None, source: None, ..profile })),
                    None if profile.name.is_none() => warnings.push(format!("a profile of the fragment {file} is not used: it has no \"name\"")),
                    None => {
                        let profile = RawProfile { source: Some(fragment.source.clone()), ..profile };
                        // A later fragment's profile of the same name goes over an earlier one.
                        match fragment_profiles.iter().position(|had| had.name == profile.name) {
                            Some(i) => fragment_profiles[i] = profile.over(&fragment_profiles[i]),
                            None => fragment_profiles.push(profile),
                        }
                    }
                }
            }
        }

        // Schemes: a fragment's replace built-in ones of the same name, and the user's replace
        // both.
        let mut schemes = built_in_schemes();
        let written = fragment_schemes.into_iter().map(|value| (value, false)).chain(raw.schemes.into_iter().map(|value| (value, true)));
        for (value, in_file) in written {
            let name = value.get("name").and_then(|n| n.as_str()).unwrap_or("?").to_string();
            let scheme = serde_json::from_value::<RawScheme>(value)
                .map_err(|err| err.to_string())
                .and_then(RawScheme::resolve);
            match scheme {
                Ok(scheme) => {
                    schemes.retain(|s| s.name != scheme.name);
                    schemes.push(ColorScheme { in_file, ..scheme });
                }
                Err(err) => warnings.push(format!("colour scheme \"{name}\" is not used: {err}")),
            }
        }

        // Profiles: the generated ones, each overridden by a user entry of the same name, then
        // the user's own, then other programs' (fragments), then the SSH hosts (as Windows
        // Terminal adds what it finds after what is listed, and so that the user's own profiles
        // keep their places and their Ctrl+Shift+number). `profiles.defaults` applies to all of
        // them. A fragment's change to a profile goes over what was generated and under what
        // the user wrote.
        let (defaults, mut listed) = match raw.profiles {
            Some(RawProfiles::Split(groups)) => (groups.defaults, groups.list),
            Some(RawProfiles::List(list)) => (RawProfile::default(), list),
            None => (RawProfile::default(), Vec::new()),
        };
        let disabled = |profile: &RawProfile| profile.source.as_ref().is_some_and(|source| raw.disabled_profile_sources.contains(source));
        let updated = |profile: RawProfile| {
            let meant = |target: &str| profile.guid.as_deref() == Some(target) || profile.name.as_deref() == Some(target);
            fragment_updates.iter().filter(|(target, _)| meant(target)).fold(profile.clone(), |profile, (_, update)| update.clone().over(&profile))
        };
        let (hosts, local): (Vec<RawProfile>, Vec<RawProfile>) =
            generated_profiles(machine).into_iter().filter(|profile| !disabled(profile)).map(&updated).partition(|profile| profile.ssh.is_some());
        let mut merged: Vec<RawProfile> = Vec::new();
        for generated in local {
            let same_name = listed.iter().position(|p| p.name == generated.name);
            merged.push(match same_name {
                Some(i) => listed.remove(i).over(&generated),
                None => generated,
            });
        }
        // The user's own profiles that a fragment has a change for: what the user wrote stays.
        for profile in &mut listed {
            let (guid, name) = (profile.guid.clone(), profile.name.clone());
            for (_, update) in fragment_updates.iter().filter(|(target, _)| guid.as_deref() == Some(target) || name.as_deref() == Some(target)) {
                *profile = std::mem::take(profile).over(update);
            }
        }
        merged.extend(listed);
        for generated in fragment_profiles.into_iter().map(&updated).chain(hosts) {
            // An entry of the user's with the same name (or guid) adjusts the profile where it is.
            let same = |p: &RawProfile| p.name == generated.name || (p.guid.is_some() && p.guid == generated.guid);
            match merged.iter().position(same) {
                Some(i) => merged[i] = std::mem::take(&mut merged[i]).over(&generated),
                None => merged.push(generated),
            }
        }

        let (hidden, shown): (Vec<RawProfile>, Vec<RawProfile>) =
            merged.into_iter().map(|profile| profile.over(&defaults)).partition(|profile| profile.hidden == Some(true));
        for profile in hidden.iter().chain(&shown) {
            if let Some(RawTmuxSession::Name(name)) = &profile.tmux_session
                && profile.tmux_session.as_ref().and_then(RawTmuxSession::read).is_none()
            {
                warnings.push(format!(
                    "profile \"{}\": tmuxSession \"{name}\" is not used: a session's name is letters, digits, _ and -",
                    profile.name.as_deref().unwrap_or("?")
                ));
            }
        }
        let hidden_profiles = hidden.into_iter().map(|profile| profile.resolve(machine)).collect();
        let mut profiles: Vec<Profile> = shown.into_iter().map(|profile| profile.resolve(machine)).collect();
        if profiles.is_empty() {
            // No known shell on the machine and nothing configured: fall back to the login shell.
            profiles.push(RawProfile { name: Some("Shell".into()), ..Default::default() }.over(&defaults).resolve(machine));
        }
        for profile in &mut profiles {
            if !schemes.iter().any(|s| s.name == profile.color_scheme) {
                warnings.push(format!(
                    "profile \"{}\" names the colour scheme \"{}\", which does not exist; using {DEFAULT_SCHEME}",
                    profile.name, profile.color_scheme
                ));
                profile.color_scheme = DEFAULT_SCHEME.into();
            }
            if let Some(unfocused) = &mut profile.unfocused
                && let Some(name) = unfocused.color_scheme.take_if(|name| !schemes.iter().any(|s| s.name == *name))
            {
                warnings.push(format!(
                    "profile \"{}\": unfocusedAppearance names the colour scheme \"{name}\", which does not exist; the profile's own is used",
                    profile.name
                ));
            }
        }

        let new_tab_menu = newtab::resolve(raw.new_tab_menu.as_ref(), &profiles, &mut warnings);

        // The default: what the file says (by guid or name), else the login shell, else the first.
        let by_setting = raw.default_profile.as_deref().and_then(|wanted| {
            let found = profiles
                .iter()
                .position(|p| p.guid.as_deref() == Some(wanted) || p.name == wanted);
            if found.is_none() {
                warnings.push(format!("defaultProfile \"{wanted}\" matches no profile"));
            }
            found
        });
        let by_login_shell = || {
            let login = machine.login_shell.as_deref()?;
            let login_name = Path::new(login).file_name()?;
            profiles.iter().position(|p| {
                p.command().is_some_and(|(program, _)| Path::new(&program).file_name() == Some(login_name))
            })
        };
        let default_profile = by_setting.or_else(by_login_shell).unwrap_or(0);

        let mut key_bindings = KeyBindings::default();
        warnings.extend(key_bindings.apply(&[], &fragment_actions).into_iter().map(|warning| format!("an action of a fragment: {warning}")));
        warnings.extend(key_bindings.apply(&raw.keybindings, &raw.actions));

        let non_empty = |text: Option<String>| text.filter(|t| !t.trim().is_empty());
        let agent = AgentSettings {
            agent: non_empty(raw.acp_agent),
            custom_command: non_empty(raw.acp_custom_command),
            model: non_empty(raw.acp_model),
            ollama_host: non_empty(raw.acp_ollama_host),
            pane_position: raw.agent_pane_position.unwrap_or_default(),
            error_detection: raw.auto_error_detection_enabled.unwrap_or(true),
            auto_fix: raw.auto_fix_enabled.unwrap_or(false),
            task_context: raw.task_context_enabled.unwrap_or(true),
            session_management: raw.agent_session_management.unwrap_or(false),
        };

        let restore_layout = match raw.first_window_preference.as_deref() {
            Some("persistedWindowLayout") => true,
            Some("defaultProfile") | None => false,
            Some(other) => {
                warnings.push(format!(
                    "\"firstWindowPreference\": \"{other}\" is not known; use \"defaultProfile\" or \"persistedWindowLayout\""
                ));
                false
            }
        };

        // Programs that outlive the window are only of use if the next window finds them again.
        let keep_running = raw.keep_sessions_running.unwrap_or(false);
        let tmux_control_mode = raw.tmux_control_mode.unwrap_or(true);
        let tabs_in_titlebar = raw.show_tabs_in_titlebar.unwrap_or(false);
        let copy_formatting = match &raw.copy_formatting {
            None => CopyFormatting::default(),
            Some(value) => CopyFormatting::parse(value).unwrap_or_else(|| {
                warnings.push(format!("\"copyFormatting\": {value} is not known; use true, false, \"all\", \"none\", \"html\", \"rtf\" or a list of the last two"));
                CopyFormatting::default()
            }),
        };
        let tab_switcher_mode = match raw.tab_switcher_mode.as_ref().or(raw.use_tab_switcher.as_ref()) {
            None => TabSwitcherMode::default(),
            Some(serde_json::Value::Bool(true)) => TabSwitcherMode::Mru,
            Some(serde_json::Value::Bool(false)) => TabSwitcherMode::Disabled,
            Some(serde_json::Value::String(mode)) if mode == "mru" => TabSwitcherMode::Mru,
            Some(serde_json::Value::String(mode)) if mode == "inOrder" => TabSwitcherMode::InOrder,
            Some(serde_json::Value::String(mode)) if mode == "disabled" => TabSwitcherMode::Disabled,
            Some(other) => {
                warnings.push(format!("\"tabSwitcherMode\": {other} is not known; use \"mru\", \"inOrder\" or \"disabled\""));
                TabSwitcherMode::default()
            }
        };
        let startup_actions = match raw.startup_actions.as_deref().map(startup::parse) {
            None => Vec::new(),
            Some(Ok(actions)) => actions,
            Some(Err(err)) => {
                warnings.push(format!("\"startupActions\" is not used: {err}"));
                Vec::new()
            }
        };
        let launch_mode = match raw.launch_mode {
            None => LaunchMode::Default,
            Some(value) => serde_json::from_value(value.clone()).unwrap_or_else(|_| {
                warnings.push(format!("\"launchMode\": {value} is not known; use \"default\", \"maximized\", \"fullscreen\", \"focus\" or \"maximizedFocus\""));
                LaunchMode::Default
            }),
        };
        // A size in cells, within what a screen can hold.
        let mut cells = |name: &str, value: &Option<serde_json::Value>, most: u64| match value {
            None => None,
            Some(value) => match value.as_u64().filter(|cells| (1..=most).contains(cells)) {
                Some(cells) => Some(cells as u16),
                None => {
                    warnings.push(format!("\"{name}\": {value} is not a number of cells from 1 to {most}"));
                    None
                }
            },
        };
        let (cols, rows) = (cells("initialCols", &raw.initial_cols, 1000), cells("initialRows", &raw.initial_rows, 500));
        let quake_height_percent = match &raw.quake_height_percent {
            None => 50,
            Some(value) => match value.as_u64().filter(|percent| (10..=100).contains(percent)) {
                Some(percent) => percent as u8,
                None => {
                    warnings.push(format!("\"quakeHeightPercent\": {value} is not a number from 10 to 100"));
                    50
                }
            },
        };
        let quake_hide_on_focus_loss = raw.quake_hide_on_focus_loss.unwrap_or(false);
        let search_web_url = match raw.search_web_default_query_url {
            Some(url) if url.contains("%s") && (url.starts_with("https://") || url.starts_with("http://")) => url,
            Some(url) => {
                warnings.push(format!("\"searchWebDefaultQueryUrl\": \"{url}\" is not used: it has to be a web address with %s for the text"));
                DEFAULT_SEARCH_URL.to_string()
            }
            None => DEFAULT_SEARCH_URL.to_string(),
        };
        let initial_size = (cols.is_some() || rows.is_some()).then(|| (cols.unwrap_or(DEFAULT_INITIAL_SIZE.0), rows.unwrap_or(DEFAULT_INITIAL_SIZE.1)));
        let restore_layout = restore_layout || keep_running;

        let restore_scrollback = raw.restore_scrollback.unwrap_or(true);
        let interaction = Interaction {
            copy_on_select: raw.copy_on_select.unwrap_or(false),
            word_delimiters: raw.word_delimiters.filter(|delimiters| !delimiters.is_empty()),
            trim_paste: raw.trim_paste.unwrap_or(true),
            warn_multi_line_paste: raw.warn_multi_line_paste.unwrap_or(true),
            warn_large_paste: raw.warn_large_paste.unwrap_or(true),
            confirm_close_all_tabs: raw.warn_close_all_tabs.unwrap_or(true),
            new_tab_after_current: match raw.new_tab_position.as_deref() {
                None | Some("afterLastTab") => false,
                Some("afterCurrentTab") => true,
                Some(other) => {
                    warnings.push(format!("\"newTabPosition\": \"{other}\" is not known; use \"afterLastTab\" or \"afterCurrentTab\""));
                    false
                }
            },
            rows_to_scroll: match &raw.rows_to_scroll {
                None => None,
                Some(serde_json::Value::String(system)) if system == "system" => None,
                Some(value) => match value.as_u64().filter(|rows| (1..=999).contains(rows)) {
                    Some(rows) => Some(rows as u32),
                    None => {
                        warnings.push(format!("\"rowsToScroll\": {value} is not \"system\" or a number of rows from 1 to 999"));
                        None
                    }
                },
            },
            focus_follows_mouse: raw.focus_follow_mouse.unwrap_or(false),
            detect_urls: raw.detect_urls.unwrap_or(true),
            always_show_tabs: raw.always_show_tabs.unwrap_or(false),
            disable_animations: raw.disable_animations.unwrap_or(false),
            terminal_title_in_titlebar: raw.show_terminal_title_in_titlebar.unwrap_or(true),
            equal_tabs: match raw.tab_width_mode.as_deref() {
                None => None,
                Some("equal") => Some(true),
                Some("titleLength" | "compact") => Some(false),
                Some(other) => {
                    warnings.push(format!("\"tabWidthMode\": \"{other}\" is not known; use \"equal\", \"titleLength\" or \"compact\""));
                    None
                }
            },
        };
        Settings { profiles, hidden_profiles, default_profile, schemes, key_bindings, agent, restore_layout, restore_scrollback, keep_running, tmux_control_mode, tabs_in_titlebar, launch_mode, tab_switcher_mode, new_tab_menu, initial_size, copy_formatting, startup_actions, quake_height_percent, quake_hide_on_focus_loss, search_web_url, interaction, warnings, unparsed, file: None }
    }

    /// Whether any profile lets what is behind the window show through its panes (`opacity`
    /// under 100): the window then has to leave its own background out.
    pub fn sees_through(&self) -> bool {
        self.profiles.iter().chain(&self.hidden_profiles).any(|profile| profile.opacity < 100 || profile.unfocused.as_ref().is_some_and(|unfocused| unfocused.opacity.is_some_and(|opacity| opacity < 100)))
    }

    pub fn default_profile(&self) -> &Profile {
        &self.profiles[self.default_profile]
    }

    /// The scheme a profile uses. Profile scheme names are checked while loading, so this only
    /// falls back to the default scheme for a name that came from elsewhere.
    pub fn scheme(&self, name: &str) -> &ColorScheme {
        self.schemes
            .iter()
            .find(|s| s.name == name)
            .or_else(|| self.schemes.iter().find(|s| s.name == DEFAULT_SCHEME))
            .expect("the built-in schemes include the default one")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> Machine {
        Machine {
            etc_shells: "# /etc/shells: valid login shells\n/bin/sh\n/bin/bash\n/usr/bin/bash\n/usr/bin/screen\n/bin/zsh\n/usr/bin/zsh\n".into(),
            login_shell: Some("/usr/bin/zsh".into()),
            home: Some("/home/user".into()),
            path: Vec::new(),
            ssh: SshConfig::default(),
            fragments: Vec::new(),
        }
    }

    fn fragment(source: &str, text: &str) -> Fragment {
        Fragment { source: source.into(), file: PathBuf::from(format!("/usr/share/smarterterm/fragments/{source}/it.json")), text: text.into() }
    }

    #[test]
    fn other_programs_add_profiles_schemes_and_actions() {
        let tool = fragment(
            "sometool",
            r##"{ // as Windows Terminal reads them
              "profiles": [
                { "name": "Some Tool", "guid": "{11111111-2222-3333-4444-555555555555}", "commandline": "sometool shell", "colorScheme": "Tool Night" },
                { "updates": "Bash", "fontSize": 15, "name": "Renamed" },
                { "updates": "{aaaaaaaa-0000-0000-0000-000000000000}", "fontSize": 9, "cursorShape": "underscore" },
                { "commandline": "nameless" }
              ],
              "schemes": [ { "name": "Tool Night", "background": "#101010", "foreground": "#e0e0e0", "black": "#000000", "red": "#111111", "green": "#222222", "yellow": "#333333", "blue": "#444444", "purple": "#555555", "cyan": "#666666", "white": "#777777", "brightBlack": "#888888", "brightRed": "#999999", "brightGreen": "#aaaaaa", "brightYellow": "#bbbbbb", "brightBlue": "#cccccc", "brightPurple": "#dddddd", "brightCyan": "#eeeeee", "brightWhite": "#ffffff" } ],
              "actions": [ { "command": { "action": "sendInput", "input": "sometool status\r" }, "name": "Tool status", "keys": "ctrl+t" } ]
            }"##,
        );
        let machine = Machine { fragments: vec![tool.clone()], ..machine() };
        let names = |settings: &Settings| settings.profiles.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        let named = |settings: &Settings, name: &str| settings.profiles.iter().find(|p| p.name == name).cloned().unwrap();

        // With no file of the user's: the profile after the machine's own, the change applied.
        let settings = Settings::parse("", &machine);
        assert_eq!(names(&settings), ["Bash", "Zsh", "Some Tool"]);
        let added = named(&settings, "Some Tool");
        assert_eq!((added.source.as_deref(), added.commandline.as_deref(), added.color_scheme.as_str()), (Some("sometool"), Some("sometool shell"), "Tool Night"));
        assert_eq!(named(&settings, "Bash").font.size, 15.0);
        assert!(!settings.scheme("Tool Night").in_file && settings.scheme("Tool Night").background == Color(0x10, 0x10, 0x10));
        assert_eq!(settings.warnings, ["a profile of the fragment /usr/share/smarterterm/fragments/sometool/it.json is not used: it has no \"name\""]);
        // Its action is known, and its key is not taken from the user (Ctrl+T is still ours to give).
        assert!(settings.key_bindings.snippets().iter().any(|snippet| snippet.name == "Tool status"));
        assert_eq!(settings.key_bindings, { let mut plain = Settings::parse("", &Machine { fragments: Vec::new(), ..machine.clone() }).key_bindings; plain.apply(&[], &[serde_json::json!({ "command": { "action": "sendInput", "input": "sometool status\r" }, "name": "Tool status" })]); plain });

        // The user's file goes over all of it: their own profile keeps what they wrote where a
        // fragment has a change for it, an entry of the fragment's name adjusts or hides it.
        let file = r##"{ "profiles": { "list": [
            { "name": "Mine", "guid": "{aaaaaaaa-0000-0000-0000-000000000000}", "fontSize": 20 },
            { "name": "Bash", "fontSize": 11 },
            { "guid": "{11111111-2222-3333-4444-555555555555}", "name": "Tool, my way", "colorScheme": "Campbell" } ] },
            "schemes": [ { "name": "Tool Night", "background": "#000033", "foreground": "#ffffff", "black": "#000000", "red": "#111111", "green": "#222222", "yellow": "#333333", "blue": "#444444", "purple": "#555555", "cyan": "#666666", "white": "#777777", "brightBlack": "#888888", "brightRed": "#999999", "brightGreen": "#aaaaaa", "brightYellow": "#bbbbbb", "brightBlue": "#cccccc", "brightPurple": "#dddddd", "brightCyan": "#eeeeee", "brightWhite": "#ffffff" } ] }"##;
        let settings = Settings::parse(file, &machine);
        assert_eq!(names(&settings), ["Bash", "Zsh", "Mine", "Tool, my way"]);
        assert_eq!((named(&settings, "Mine").font.size, named(&settings, "Mine").cursor_shape), (20.0, CursorShape::Underscore));
        assert_eq!(named(&settings, "Bash").font.size, 11.0);
        let adjusted = named(&settings, "Tool, my way");
        assert_eq!((adjusted.commandline.as_deref(), adjusted.color_scheme.as_str(), adjusted.source.as_deref()), (Some("sometool shell"), "Campbell", Some("sometool")));
        assert!(settings.scheme("Tool Night").in_file && settings.scheme("Tool Night").background == Color(0, 0, 0x33));
        let hidden = Settings::parse(r#"{ "profiles": { "list": [ { "name": "Some Tool", "hidden": true } ] } }"#, &machine);
        assert_eq!((names(&hidden), hidden.hidden_profiles.len()), (vec!["Bash".to_string(), "Zsh".to_string()], 1));

        // Turned off by its program's name, it adds nothing at all.
        let off = Settings::parse(r#"{ "disabledProfileSources": ["sometool"] }"#, &machine);
        assert!(names(&off) == ["Bash", "Zsh"] && off.warnings.is_empty() && off.scheme("Tool Night").name != "Tool Night" && named(&off, "Bash").font.size != 15.0);

        // A later fragment goes over an earlier one; one that cannot be read is said so and skipped.
        let later = fragment("sometool", r#"{ "profiles": [ { "name": "Some Tool", "commandline": "sometool --new" } ] }"#);
        let broken = fragment("broken", "{ \"profiles\": [\n oops ] }");
        let settings = Settings::parse("", &Machine { fragments: vec![tool, later, broken], ..machine });
        assert_eq!((named(&settings, "Some Tool").commandline.as_deref(), named(&settings, "Some Tool").color_scheme.as_str()), (Some("sometool --new"), "Tool Night"));
        assert!(settings.warnings.iter().any(|w| w.starts_with("the fragment /usr/share/smarterterm/fragments/broken/it.json is not used: error at line 2")), "{:?}", settings.warnings);
    }

    #[test]
    fn fragments_are_read_from_the_data_directories() {
        let root = std::env::temp_dir().join(format!("st-settings-fragments-{}", std::process::id()));
        let (system, own) = (root.join("usr/share"), root.join("home/.local/share"));
        let put = |base: &Path, relative: &str, text: &str| {
            let file = base.join("smarterterm/fragments").join(relative);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        put(&system, "beta/b.json", "{}");
        put(&system, "alpha/z.json", "{ }");
        put(&system, "alpha/a.JSON", "{  }");
        put(&system, "alpha/notes.txt", "not one");
        put(&system, "stray.json", "not in a program's directory");
        put(&own, "alpha/mine.json", "{   }");
        let dirs = Fragment::directories(None, Some(std::ffi::OsStr::new(&format!("relative/dir:{}:/nonexistent/share", system.display()))), Some(&root.join("home")));
        assert_eq!(dirs, [PathBuf::from("/nonexistent/share/smarterterm/fragments"), system.join("smarterterm/fragments"), own.join("smarterterm/fragments")]);
        let found: Vec<(String, String)> = Fragment::load(&dirs).into_iter().map(|f| (f.source, f.text)).collect();
        let pair = |source: &str, text: &str| (source.to_string(), text.to_string());
        assert_eq!(found, [pair("alpha", "{  }"), pair("alpha", "{ }"), pair("beta", "{}"), pair("alpha", "{   }")]);
        // Without the variables: the usual places, and the user's own under the home directory.
        assert_eq!(
            Fragment::directories(None, None, Some(Path::new("/home/user"))),
            ["/usr/share/smarterterm/fragments", "/usr/local/share/smarterterm/fragments", "/home/user/.local/share/smarterterm/fragments"].map(PathBuf::from)
        );
        assert_eq!(Fragment::directories(Some("/data".into()), Some(std::ffi::OsStr::new("")), None).last(), Some(&PathBuf::from("/data/smarterterm/fragments")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A machine with an `ssh` program and an SSH configuration. The folder that holds the
    /// stand-in for `ssh` is the caller's to remove.
    fn machine_with_ssh(config: &str, tag: &str) -> (Machine, PathBuf) {
        let dir = std::env::temp_dir().join(format!("st-settings-ssh-bin-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ssh"), "").unwrap();
        let ssh = SshConfig::parse(config, &mut |_| Vec::new());
        (Machine { path: vec![dir.clone()], ssh, ..machine() }, dir)
    }

    #[test]
    fn hosts_of_the_ssh_configuration_become_profiles() {
        let config = "Host build\n    HostName build.example.org\nHost *.example.org\n    User me\nHost my;box\nHost shared\n    ControlPath ~/.ssh/cm-%C\n";
        let (machine, dir) = machine_with_ssh(config, "profiles");
        let settings = Settings::parse("", &machine);
        let names: Vec<_> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Bash", "Zsh", "SSH - build", "SSH - my;box", "SSH - shared"]);
        let ssh = dir.join("ssh").to_string_lossy().into_owned();

        let build = &settings.profiles[2];
        assert_eq!(build.source.as_deref(), Some("Windows.Terminal.SSH"));
        assert_eq!(build.command(), Some((ssh.clone(), vec!["build".into()])));
        assert_eq!(build.ssh, Some(SshHost { name: "build".into(), options: Vec::new(), own_sharing: false, remote_command: false }));
        // A name a shell would trip over is quoted in the command line.
        assert_eq!(settings.profiles[3].command(), Some((ssh, vec!["my;box".into()])));
        assert!(settings.profiles[4].ssh.as_ref().unwrap().own_sharing);
        assert_eq!(settings.default_profile().name, "Zsh", "the default is still the login shell");
        assert!(settings.warnings.is_empty());

        // Without an `ssh` program there is nothing to run them with.
        let no_program = Machine { path: Vec::new(), ..machine };
        assert_eq!(Settings::parse("", &no_program).profiles.len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ssh_profiles_come_after_the_users_own_and_can_be_adjusted_or_turned_off() {
        let (machine, dir) = machine_with_ssh("Host build pi nas\n", "adjust");
        let text = r#"{ "profiles": { "list": [
            { "name": "Mine", "commandline": "htop" },
            { "name": "SSH - pi", "colorScheme": "Campbell" },
            { "name": "SSH - nas", "commandline": "ssh -t nas tmux new -A" },
            { "name": "SSH - build", "hidden": true }
        ] } }"#;
        let settings = Settings::parse(text, &machine);
        let names: Vec<_> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Bash", "Zsh", "Mine", "SSH - pi", "SSH - nas"]);
        let by_name = |name: &str| settings.profiles.iter().find(|p| p.name == name).unwrap();
        // Adjusted, it is still the host's profile; with a command line of the user's it is theirs.
        assert_eq!(by_name("SSH - pi").color_scheme, "Campbell");
        assert_eq!(by_name("SSH - pi").ssh.as_ref().map(|host| host.name.as_str()), Some("pi"));
        assert_eq!(by_name("SSH - nas").ssh, None);
        assert_eq!(by_name("SSH - nas").commandline.as_deref(), Some("ssh -t nas tmux new -A"));
        assert_eq!(settings.hidden_profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["SSH - build"]);
        assert!(by_name("Mine").ssh.is_none() && by_name("Bash").ssh.is_none());

        // Windows Terminal's switch for a generator, by its source name.
        let off = Settings::parse(r#"{ "disabledProfileSources": ["Windows.Terminal.SSH"] }"#, &machine);
        assert_eq!(off.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Bash", "Zsh"]);
        assert!(off.warnings.is_empty());
        let no_shells = Settings::parse(r#"{ "disabledProfileSources": ["smarterterm.shells", "Windows.Terminal.Wsl"] }"#, &machine);
        assert_eq!(no_shells.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["SSH - build", "SSH - pi", "SSH - nas"]);
        std::fs::remove_dir_all(dir).unwrap();
    }


    #[test]
    fn a_profile_whose_command_line_is_ssh_to_a_host_is_a_host() {
        let (machine, dir) = machine_with_ssh("Host build\nHost shared\n    ControlPath ~/.ssh/cm-%C\n", "written");
        let settings = Settings::parse(
            r#"{ "profiles": { "list": [
            { "name": "Box", "commandline": "ssh -p 2222 me@box" },
            { "name": "Logs", "commandline": "ssh box journalctl -f" },
            { "name": "Shared", "commandline": "ssh shared" },
            { "name": "SSH - build", "commandline": "ssh -A build" },
            { "name": "Tunnel", "commandline": "ssh -N -L 8080:localhost:80 box" },
            { "name": "Mosh", "commandline": "mosh box" }
        ] } }"#,
            &machine,
        );
        let by_name = |name: &str| settings.profiles.iter().find(|p| p.name == name).unwrap();
        let hand = by_name("Box").ssh.clone().unwrap();
        assert_eq!((hand.name.as_str(), hand.options.join(" "), hand.own_sharing), ("me@box", "-p 2222".into(), false));
        // The command line itself is kept as written: it is what the profile shows and runs.
        assert_eq!(by_name("Box").command(), Some(("ssh".into(), vec!["-p".into(), "2222".into(), "me@box".into()])));
        assert!(by_name("Shared").ssh.as_ref().unwrap().own_sharing);
        // A generated profile given options of the user's stays a host, with them.
        assert_eq!(by_name("SSH - build").ssh.as_ref().unwrap().options, ["-A"]);
        for other in ["Logs", "Tunnel", "Mosh", "Bash"] {
            assert_eq!(by_name(other).ssh, None, "{other}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_host_can_be_told_to_open_in_its_tmux_session() {
        let (machine, dir) = machine_with_ssh("Host build\nHost lab\nHost odd\n", "tmux");
        let settings = Settings::parse(
            r#"{ "profiles": { "list": [
            { "name": "SSH - build", "tmuxSession": true },
            { "name": "SSH - lab", "tmuxSession": "work-2" },
            { "name": "SSH - odd", "tmuxSession": "a b; rm" },
            { "name": "Box", "commandline": "ssh me@box", "tmuxSession": false },
            { "name": "Local", "commandline": "bash", "tmuxSession": true }
        ] } }"#,
            &machine,
        );
        let session = |name: &str| settings.profiles.iter().find(|p| p.name == name).unwrap().tmux_session.clone();
        assert_eq!(session("SSH - build").as_deref(), Some(DEFAULT_TMUX_SESSION));
        assert_eq!(session("SSH - lab").as_deref(), Some("work-2"));
        // A name a remote shell would read as more than a name is refused, and said.
        assert_eq!(session("SSH - odd"), None);
        assert!(settings.warnings.iter().any(|w| w.contains("SSH - odd") && w.contains("tmuxSession")), "{:?}", settings.warnings);
        assert_eq!(session("Box"), None);
        // Only a host has a session to open in.
        assert_eq!(session("Local"), None);
        // The same for shells kept by our own helper.
        let kept = Settings::parse(
            r#"{ "profiles": { "list": [ { "name": "SSH - lab", "hostSessions": true }, { "name": "Local", "commandline": "bash", "hostSessions": true } ] } }"#,
            &machine,
        );
        let keeps = |name: &str| kept.profiles.iter().find(|p| p.name == name).unwrap().host_sessions;
        assert!(keeps("SSH - lab") && !keeps("SSH - build") && !keeps("Local"));
        // For every host at once, from the defaults.
        let all = Settings::parse(r#"{ "profiles": { "defaults": { "tmuxSession": true }, "list": [] } }"#, &machine);
        assert!(all.profiles.iter().all(|p| p.tmux_session.is_some() == p.ssh.is_some()));
        assert!(all.profiles.iter().any(|p| p.tmux_session.is_some()));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_profile_can_look_different_without_the_keyboard() {
        let settings = Settings::parse(
            r##"{ "profiles": { "defaults": { "unfocusedAppearance": { "colorScheme": "Campbell" } }, "list": [
                { "name": "Plain" },
                { "name": "Own colours", "foreground": "#eeeeee", "background": "#102030", "cursorColor": "#f00", "backgroundImage": "~/a.png", "backgroundImageOpacity": 0.4,
                  "unfocusedAppearance": { "colorScheme": "No Such", "background": "#000000", "cursorShape": "emptyBox", "backgroundImage": "/b.png" } },
                { "name": "Just dimmer", "unfocusedAppearance": { "foreground": "#777777" } } ] } }"##,
            &machine(),
        );
        let named = |name: &str| settings.profiles.iter().find(|p| p.name == name).cloned().unwrap();
        // From the defaults, for a profile that says nothing of its own.
        assert_eq!(named("Plain").unfocused, Some(UnfocusedAppearance { color_scheme: Some("Campbell".into()), ..Default::default() }));
        assert_eq!((named("Plain").foreground, named("Plain").background, named("Plain").cursor_color), (None, None, None));
        let own = named("Own colours");
        assert_eq!((own.foreground, own.background, own.cursor_color), (Some(Color(0xee, 0xee, 0xee)), Some(Color(0x10, 0x20, 0x30)), Some(Color(0xff, 0, 0))));
        let unfocused = own.unfocused.unwrap();
        assert_eq!((unfocused.color_scheme, unfocused.foreground, unfocused.background, unfocused.cursor_shape), (None, None, Some(Color(0, 0, 0)), Some(CursorShape::EmptyBox)));
        assert_eq!(unfocused.background_image, Some(BackgroundImage { path: "/b.png".into(), opacity: 0.4, stretch: StretchMode::default(), alignment: Alignment::default() }));
        assert_eq!(named("Just dimmer").unfocused, Some(UnfocusedAppearance { foreground: Some(Color(0x77, 0x77, 0x77)), ..Default::default() }));
        // How much of the background hides what is behind the window.
        let see_through = Settings::parse(
            r#"{ "profiles": { "defaults": { "opacity": 80 }, "list": [
                { "name": "As the rest" }, { "name": "Glass", "opacity": 35.4, "useAcrylic": true, "unfocusedAppearance": { "opacity": 60 } },
                { "name": "Solid", "opacity": 100 }, { "name": "Wrong", "opacity": 140 }, { "name": "Words", "opacity": "half" } ] } }"#,
            &machine(),
        );
        let opacity = |name: &str| see_through.profiles.iter().find(|p| p.name == name).map(|p| (p.opacity, p.unfocused.as_ref().and_then(|u| u.opacity))).unwrap();
        assert_eq!((opacity("As the rest"), opacity("Glass"), opacity("Solid")), ((80, None), (35, Some(60)), (100, None)));
        assert_eq!((opacity("Wrong"), opacity("Words"), named("Plain").opacity), ((100, None), (100, None), 100));
        assert!(see_through.sees_through() && !settings.sees_through());
        assert_eq!(settings.warnings, ["profile \"Own colours\": unfocusedAppearance names the colour scheme \"No Such\", which does not exist; the profile's own is used"]);
    }

    #[test]
    fn a_profile_can_have_a_picture_behind_its_text() {
        let (machine, dir) = machine_with_ssh("", "picture");
        let settings = Settings::parse(
            r##"{ "profiles": { "defaults": { "backgroundImageOpacity": 0.25 }, "list": [
            { "name": "Pictured", "commandline": "bash", "backgroundImage": "~/wall.png", "backgroundImageStretchMode": "uniform", "backgroundImageAlignment": "bottomRight", "tabColor": "#ff8800" },
            { "name": "Loud", "commandline": "bash", "backgroundImage": "/srv/w.jpg", "backgroundImageOpacity": 7 },
            { "name": "Plain", "commandline": "bash" },
            { "name": "Desk", "commandline": "bash", "backgroundImage": "desktopWallpaper" }
        ] } }"##,
            &machine,
        );
        let picture = |name: &str| settings.profiles.iter().find(|p| p.name == name).unwrap().background_image.clone();
        let home = machine.home.unwrap();
        assert_eq!(picture("Pictured"), Some(BackgroundImage { path: home.join("wall.png"), opacity: 0.25, stretch: StretchMode::Uniform, alignment: Alignment { x: 1.0, y: 1.0 } }));
        assert_eq!(picture("Loud"), Some(BackgroundImage { path: "/srv/w.jpg".into(), opacity: 1.0, stretch: StretchMode::UniformToFill, alignment: Alignment::default() }));
        assert_eq!((picture("Plain"), picture("Desk")), (None, None));
        let tab_color = |name: &str| settings.profiles.iter().find(|p| p.name == name).unwrap().tab_color;
        assert_eq!((tab_color("Pictured"), tab_color("Plain")), (Some(Color(255, 136, 0)), None));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_font_can_be_given_a_weight_axes_and_features() {
        let machine = Machine::default();
        let settings = Settings::parse(
            r#"{ "profiles": { "defaults": { "font": { "face": "Recursive Mono", "size": 13, "features": { "liga": 0 } } }, "list": [
            { "name": "Heavy", "commandline": "bash", "font": { "weight": "semi-bold", "axes": { "CASL": 0.5, "slnt": -8 }, "features": { "ss01": 1, "calt": 0, "toolong": 1 } } },
            { "name": "Numbered", "commandline": "bash", "font": { "weight": 250 } },
            { "name": "Odd", "commandline": "bash", "font": { "weight": "enormous" } }
        ] } }"#,
            &machine,
        );
        let font = |name: &str| settings.profiles.iter().find(|p| p.name == name).unwrap().font.clone();
        let heavy = font("Heavy");
        assert_eq!((heavy.weight, heavy.face.as_str()), (Some(600), "Recursive Mono"));
        assert_eq!(heavy.description(), "Recursive Mono Semi-Bold 13 @CASL=0.5,slnt=-8");
        // A profile's own features replace the defaults' list; what is not a tag is left out.
        assert_eq!(heavy.feature_settings(), "\"calt\" 0, \"ss01\" 1");
        assert_eq!((font("Numbered").description().as_str(), font("Numbered").feature_settings().as_str()), ("Recursive Mono Ultra-Light 13", "\"liga\" 0"));
        assert_eq!((font("Odd").weight, font("Odd").description().as_str()), (None, "Recursive Mono 13"));
    }

    #[test]
    fn colours_parse() {
        assert_eq!(Color::parse("#0C0C0C"), Some(Color(12, 12, 12)));
        assert_eq!(Color::parse("#fa0"), Some(Color(255, 170, 0)));
        assert_eq!(Color::parse("#11223380"), Some(Color(0x11, 0x22, 0x33)));
        for bad in ["0C0C0C", "#12", "#GGGGGG", "#ąąą", ""] {
            assert_eq!(Color::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn ships_windows_terminals_schemes_and_monokai() {
        let schemes = built_in_schemes();
        assert_eq!(schemes.len(), 17);
        let monokai = schemes.iter().find(|s| s.name == "Monokai").unwrap();
        assert_eq!(monokai.background, Color(0x27, 0x28, 0x22));
        let campbell = schemes.iter().find(|s| s.name == "Campbell").unwrap();
        assert_eq!(campbell.background, Color(0x0C, 0x0C, 0x0C));
        assert_eq!(campbell.foreground, Color(0xCC, 0xCC, 0xCC));
        assert_eq!(campbell.ansi[1], Color(0xC5, 0x0F, 0x1F), "red");
        assert_eq!(campbell.ansi[15], Color(0xF2, 0xF2, 0xF2), "bright white");
    }

    #[test]
    fn without_a_file_profiles_come_from_the_machine() {
        let settings = Settings::parse("", &machine());
        let names: Vec<_> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
        // sh and screen are in /etc/shells but are not offered; each shell appears once.
        assert_eq!(names, ["Bash", "Zsh"]);
        assert_eq!(settings.profiles[0].commandline.as_deref(), Some("/usr/bin/bash"));
        assert_eq!(settings.default_profile().name, "Zsh", "the login shell is the default");
        assert_eq!(settings.default_profile().color_scheme, "Monokai");
        assert_eq!(settings.default_profile().cursor_shape, CursorShape::Bar);
        assert!(settings.warnings.is_empty());
    }

    #[test]
    fn reads_a_windows_terminal_style_file() {
        let text = r##"
        // my settings
        {
            "defaultProfile": "{2c4de342-38b7-51cf-b940-2309a097f518}",
            "copyOnSelect": true, // a key smarterterm does not know is ignored
            "profiles": {
                "defaults": { "font": { "face": "JetBrains Mono", "size": 12 }, "colorScheme": "One Half Dark" },
                "list": [
                    { "name": "Zsh", "cursorShape": "filledBox", "font": { "size": 14 }, "shellIntegration": false, "markFailedCommands": false, "padding": "4, 2", "scrollbarState": "hidden", "showMarksOnScrollbar": false, "experimental.retroTerminalEffect": true,
                      "tabTitle": "Z", "suppressApplicationTitle": true, "bellStyle": ["window", "taskbar"], "intenseTextStyle": "bright", "snapOnInput": false, "cursorHeight": 40, "adjustIndistinguishableColors": "always" },
                    { "name": "Bash", "hidden": true },
                    {
                        "guid": "{2c4de342-38b7-51cf-b940-2309a097f518}",
                        "name": "Build box",
                        "commandline": "ssh -t build 'tmux new -A -s main'",
                        "startingDirectory": "~/src",
                        "colorScheme": { "dark": "Mine", "light": "One Half Light" },
                        "historySize": 20000,
                        "padding": 0,
                    },
                ]
            },
            "schemes": [
                { "name": "Mine", "foreground": "#FFFFFF", "background": "#101010",
                  "black": "#000000", "red": "#FF0000", "green": "#00FF00", "yellow": "#FFFF00",
                  "blue": "#0000FF", "purple": "#FF00FF", "cyan": "#00FFFF", "white": "#C0C0C0",
                  "brightBlack": "#808080", "brightRed": "#FF8080", "brightGreen": "#80FF80",
                  "brightYellow": "#FFFF80", "brightBlue": "#8080FF", "brightPurple": "#FF80FF",
                  "brightCyan": "#80FFFF", "brightWhite": "#FFFFFF" },
            ],
        }"##;
        let settings = Settings::parse(text, &machine());
        assert_eq!(settings.warnings, Vec::<String>::new());

        let names: Vec<_> = settings.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Zsh", "Build box"], "Bash is hidden; generated profiles come first");

        // The user's "Zsh" entry adjusts the generated profile instead of replacing it.
        let zsh = &settings.profiles[0];
        assert_eq!(zsh.commandline.as_deref(), Some("/usr/bin/zsh"));
        assert_eq!(zsh.cursor_shape, CursorShape::FilledBox);
        assert_eq!(zsh.font, Font { face: "JetBrains Mono".into(), size: 14.0, weight: None, axes: Vec::new(), features: Vec::new() });
        assert_eq!(zsh.color_scheme, "One Half Dark");
        assert!(!zsh.shell_integration, "turned off in the file");

        let build = settings.default_profile();
        assert_eq!(build.name, "Build box");
        assert_eq!(
            build.command(),
            Some(("ssh".into(), vec!["-t".into(), "build".into(), "tmux new -A -s main".into()]))
        );
        assert_eq!(build.starting_directory.as_deref(), Some(Path::new("/home/user/src")));
        assert_eq!(build.history_size, 20000);
        assert_eq!(build.font.size, 12.0);
        assert!(build.shell_integration, "on unless turned off");
        assert!(build.mark_failed_commands && !zsh.mark_failed_commands, "on unless turned off, as Zsh does");
        assert!(build.scrollbar && build.marks_on_scrollbar && !zsh.scrollbar && !zsh.marks_on_scrollbar);
        assert!(!build.retro_effect && zsh.retro_effect, "the retro effect only where asked for");
        assert!(build.snap_on_input && build.tab_title.is_none() && !build.suppress_application_title);
        assert!(build.drag_drop_delimiter == " " && build.answerback.is_empty());
        assert_eq!((build.cursor_height, zsh.cursor_height), (25, 40));
        assert_eq!((build.adjust_colors, zsh.adjust_colors), (AdjustColors::Never, AdjustColors::Always));
        assert_eq!((build.bell_style, build.intense_text_style), (BellStyle::default(), IntenseTextStyle::default()));
        assert!(!zsh.snap_on_input && zsh.tab_title.as_deref() == Some("Z") && zsh.suppress_application_title);
        assert_eq!(zsh.bell_style, BellStyle { audible: false, window: true, taskbar: true });
        assert_eq!(zsh.intense_text_style, IntenseTextStyle { bold: false, bright: true });
        assert_eq!(BellStyle::parse(&serde_json::json!("none")), Some(BellStyle { audible: false, window: false, taskbar: false }));
        assert_eq!(BellStyle::parse(&serde_json::json!("all")), Some(BellStyle { audible: true, window: true, taskbar: true }));
        assert_eq!(zsh.padding, Padding { left: 4.0, top: 2.0, right: 4.0, bottom: 2.0 });
        assert_eq!(build.padding, Padding::all(0.0), "a plain number is read too");
        assert_eq!(settings.scheme(&build.color_scheme).background, Color(0x10, 0x10, 0x10));
        assert_eq!(settings.schemes.len(), 18);
        assert!(settings.scheme("Mine").in_file && !settings.scheme("Campbell").in_file);
    }

    #[test]
    fn padding_is_read_as_windows_terminal_writes_it() {
        assert_eq!(Padding::parse("8"), Some(Padding::all(8.0)));
        assert_eq!(Padding::parse(" 8 , 4 "), Some(Padding { left: 8.0, top: 4.0, right: 8.0, bottom: 4.0 }));
        assert_eq!(Padding::parse("1, 2, 3, 4.5"), Some(Padding { left: 1.0, top: 2.0, right: 3.0, bottom: 4.5 }));
        for bad in ["", "8,", "1, 2, 3", "-1", "a", "1, 2, 3, 4, 5", "inf"] {
            assert_eq!(Padding::parse(bad), None, "{bad:?}");
        }
        for padding in [Padding::all(8.0), Padding::parse("8, 4").unwrap(), Padding::parse("1, 2, 3, 4.5").unwrap()] {
            assert_eq!(Padding::parse(&padding.notation()), Some(padding));
        }
        let unreadable = Settings::parse(r#"{ "profiles": { "defaults": { "padding": "wide" } } }"#, &machine());
        assert!(unreadable.profiles.iter().all(|p| p.padding == Padding::default()), "an unreadable value is the default");
    }

    #[test]
    fn agent_settings_use_upstreams_names() {
        let defaults = Settings::parse("", &machine()).agent;
        assert_eq!(defaults, AgentSettings { error_detection: true, task_context: true, ..Default::default() });
        assert_eq!(defaults.pane_position, PanePosition::Bottom);

        let text = r#"{ "acpAgent": "custom:mock", "acpCustomCommand": "python3 mock.py", "acpModel": "",
                        "agentPanePosition": "right", "autoErrorDetectionEnabled": false, "autoFixEnabled": true,
                        "agentSessionManagement": true }"#;
        let agent = Settings::parse(text, &machine()).agent;
        assert_eq!(agent.agent.as_deref(), Some("custom:mock"));
        assert_eq!(agent.custom_command.as_deref(), Some("python3 mock.py"));
        assert_eq!(agent.model, None, "an empty model means none");
        assert_eq!(agent.pane_position, PanePosition::Right);
        assert!(!agent.error_detection && agent.auto_fix && agent.session_management);
    }

    #[test]
    fn key_bindings_come_from_the_file() {
        let text = r#"{ "keybindings": [ { "keys": "ctrl+t", "id": "Terminal.OpenNewTab" },
                                         { "keys": "ctrl+shift+t", "id": null } ] }"#;
        let settings = Settings::parse(text, &machine());
        let chord = |keys| KeyChord::parse(keys).unwrap();
        assert_eq!(settings.key_bindings.action_for(&chord("ctrl+t")), Some(Action::NewTab(None)));
        assert_eq!(settings.key_bindings.action_for(&chord("ctrl+shift+t")), None);
        assert_eq!(settings.key_bindings.action_for(&chord("ctrl+shift+w")), Some(Action::ClosePane));
        assert!(settings.warnings.is_empty());
    }

    #[test]
    fn a_broken_file_falls_back_and_says_why() {
        let settings = Settings::parse("{\n  \"profiles\": {\n    \"list\": [ { \"name\": 3 } ]\n  }\n}", &machine());
        assert_eq!(settings.profiles.len(), 2, "the generated profiles still work");
        let [warning] = settings.warnings.as_slice() else { panic!("{:?}", settings.warnings) };
        assert!(warning.contains("line 3"), "{warning}");
    }

    #[test]
    fn unknown_names_are_reported_not_fatal() {
        let text = r#"{ "defaultProfile": "Nope", "profiles": { "list": [ { "name": "Bash", "colorScheme": "Missing" } ] } }"#;
        let settings = Settings::parse(text, &machine());
        assert_eq!(settings.profiles[0].color_scheme, "Monokai");
        assert_eq!(settings.warnings.len(), 2);
        assert!(settings.warnings.iter().any(|w| w.contains("\"Missing\"")));
        assert!(settings.warnings.iter().any(|w| w.contains("\"Nope\"")));
    }

    #[test]
    fn a_machine_with_no_known_shell_still_gets_a_profile() {
        let settings = Settings::parse("", &Machine::default());
        assert_eq!(settings.profiles.len(), 1);
        assert_eq!(settings.default_profile().commandline, None, "meaning: run the login shell");
    }

    #[test]
    fn close_on_exit_takes_windows_terminals_names_and_the_old_booleans() {
        let text = r#"{ "profiles": { "defaults": { "closeOnExit": "always" }, "list": [
            { "name": "A", "commandline": "a" },
            { "name": "B", "commandline": "b", "closeOnExit": "never" },
            { "name": "C", "commandline": "c", "closeOnExit": "graceful" },
            { "name": "D", "commandline": "d", "closeOnExit": false }
        ] } }"#;
        let settings = Settings::parse(text, &machine());
        assert_eq!(settings.warnings, Vec::<String>::new());
        let by_name = |name: &str| settings.profiles.iter().find(|p| p.name == name).unwrap().close_on_exit;
        assert_eq!(by_name("A"), CloseOnExit::Always, "from the defaults");
        assert_eq!(by_name("B"), CloseOnExit::Never);
        assert_eq!(by_name("C"), CloseOnExit::Automatic);
        assert_eq!(by_name("D"), CloseOnExit::Never);
        assert_eq!(Settings::parse("", &machine()).default_profile().close_on_exit, CloseOnExit::Automatic);
    }

    #[test]
    fn the_first_window_preference_asks_for_the_last_layout() {
        let parse = |text: &str| Settings::parse(text, &machine());
        assert!(!parse("").restore_layout);
        assert!(parse(r#"{ "firstWindowPreference": "persistedWindowLayout" }"#).restore_layout);
        assert!(!parse(r#"{ "firstWindowPreference": "defaultProfile" }"#).restore_layout);
        assert!(parse("").restore_scrollback && !parse(r#"{ "restoreScrollback": false }"#).restore_scrollback);
        let odd = parse(r#"{ "firstWindowPreference": "everything" }"#);
        assert!(!odd.restore_layout && odd.warnings.iter().any(|w| w.contains("firstWindowPreference")));
        // Keeping sessions running implies finding them again.
        let kept = parse(r#"{ "keepSessionsRunning": true }"#);
        assert!(kept.keep_running && kept.restore_layout);
        assert!(!parse("").keep_running);
        assert!(parse("").tmux_control_mode && !parse(r#"{ "tmuxControlMode": false }"#).tmux_control_mode);
        assert!(!parse("").tabs_in_titlebar && parse(r#"{ "showTabsInTitlebar": true }"#).tabs_in_titlebar);
        assert_eq!(parse("").search_web_url, DEFAULT_SEARCH_URL);
        assert_eq!(parse(r#"{ "searchWebDefaultQueryUrl": "https://example.org/s?q=%s" }"#).search_web_url, "https://example.org/s?q=%s");
        let wrong = parse(r#"{ "searchWebDefaultQueryUrl": "file:///etc/%s" }"#);
        assert!(wrong.search_web_url == DEFAULT_SEARCH_URL && wrong.warnings.len() == 1);
        // The mouse, the clipboard and tabs: Windows Terminal's names and defaults.
        assert_eq!(parse("").interaction, Interaction::default());
        let set = parse(
            r#"{ "copyOnSelect": true, "wordDelimiters": " /", "trimPaste": false, "warning.multiLinePaste": false,
                 "warning.largePaste": false, "warning.confirmCloseAllTabs": false, "newTabPosition": "afterCurrentTab",
                 "rowsToScroll": 5, "focusFollowMouse": true, "experimental.detectURLs": false, "alwaysShowTabs": true,
                 "disableAnimations": true, "showTerminalTitleInTitlebar": false, "tabWidthMode": "titleLength" }"#,
        )
        .interaction;
        assert_eq!(
            set,
            Interaction {
                copy_on_select: true,
                word_delimiters: Some(" /".into()),
                trim_paste: false,
                warn_multi_line_paste: false,
                warn_large_paste: false,
                confirm_close_all_tabs: false,
                new_tab_after_current: true,
                rows_to_scroll: Some(5),
                focus_follows_mouse: true,
                detect_urls: false,
                always_show_tabs: true,
                disable_animations: true,
                terminal_title_in_titlebar: false,
                equal_tabs: Some(false),
            }
        );
        assert_eq!(parse(r#"{ "rowsToScroll": "system" }"#).interaction.rows_to_scroll, None);
        assert_eq!(parse(r#"{ "useTabSwitcher": true }"#).tab_switcher_mode, TabSwitcherMode::Mru, "the older name");
        let odd = parse(r#"{ "rowsToScroll": 0, "newTabPosition": "first" }"#);
        assert!(odd.warnings.len() == 2 && odd.interaction == Interaction::default(), "{:?}", odd.warnings);
        let switcher = |text: &str| parse(text).tab_switcher_mode;
        assert!(switcher("") == TabSwitcherMode::Disabled && switcher(r#"{ "tabSwitcherMode": "mru" }"#) == TabSwitcherMode::Mru && switcher(r#"{ "tabSwitcherMode": true }"#) == TabSwitcherMode::Mru);
        assert!(switcher(r#"{ "tabSwitcherMode": "disabled" }"#) == TabSwitcherMode::Disabled && switcher(r#"{ "tabSwitcherMode": false }"#) == TabSwitcherMode::Disabled);
        assert!(switcher(r#"{ "tabSwitcherMode": "inOrder" }"#) == TabSwitcherMode::InOrder && parse(r#"{ "tabSwitcherMode": "sideways" }"#).warnings.len() == 1);
        let copy = |text: &str| parse(text).copy_formatting;
        let (html, rtf, both) = (CopyFormatting { html: true, rtf: false }, CopyFormatting { html: false, rtf: true }, CopyFormatting { html: true, rtf: true });
        assert!(copy("") == CopyFormatting::default() && copy(r#"{ "copyFormatting": true }"#) == both && copy(r#"{ "copyFormatting": "all" }"#) == both);
        assert!(copy(r#"{ "copyFormatting": "html" }"#) == html && copy(r#"{ "copyFormatting": "rtf" }"#) == rtf && copy(r#"{ "copyFormatting": ["rtf", "html"] }"#) == both);
        assert!(copy(r#"{ "copyFormatting": "none" }"#) == CopyFormatting::default() && copy(r#"{ "copyFormatting": [] }"#) == CopyFormatting::default());
        assert!(parse(r#"{ "copyFormatting": "rtf" }"#).warnings.is_empty() && parse(r#"{ "copyFormatting": "pdf" }"#).warnings.len() == 1 && parse(r#"{ "copyFormatting": ["html", 3] }"#).warnings.len() == 1);
        // The quake window's height and manners.
        assert_eq!((parse("").quake_height_percent, parse("").quake_hide_on_focus_loss), (50, false));
        let quake = parse(r#"{ "quakeHeightPercent": 35, "quakeHideOnFocusLoss": true }"#);
        assert_eq!((quake.quake_height_percent, quake.quake_hide_on_focus_loss), (35, true));
        assert_eq!((parse(r#"{ "quakeHeightPercent": 5 }"#).quake_height_percent, parse(r#"{ "quakeHeightPercent": 5 }"#).warnings.len()), (50, 1));
        // What the first window opens with.
        assert!(parse("").startup_actions.is_empty());
        assert_eq!(parse(r#"{ "startupActions": "new-tab ; split-pane -H" }"#).startup_actions.len(), 2);
        let odd = parse(r#"{ "startupActions": "new-tab -p" }"#);
        assert!(odd.startup_actions.is_empty() && odd.warnings[0].contains("startupActions"));
        // How a window opens, and how large.
        assert_eq!((parse("").launch_mode, parse("").initial_size), (LaunchMode::Default, None));
        let sized = parse(r#"{ "launchMode": "maximizedFocus", "initialCols": 100, "initialRows": 40 }"#);
        assert_eq!((sized.launch_mode, sized.initial_size), (LaunchMode::MaximizedFocus, Some((100, 40))));
        assert!(sized.launch_mode.maximized() && sized.launch_mode.focus());
        assert_eq!(parse(r#"{ "initialRows": 50 }"#).initial_size, Some((120, 50)));
        let odd = parse(r#"{ "launchMode": "sideways", "initialCols": 0, "initialRows": "many" }"#);
        assert_eq!((odd.launch_mode, odd.initial_size, odd.warnings.len()), (LaunchMode::Default, None, 3));
    }
}
