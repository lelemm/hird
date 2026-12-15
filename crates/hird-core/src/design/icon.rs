//! The icons: one table, name → codepoint in the bundled Nerd Font
//! (`UbuntuSansNerdFontPropo-Regular.ttf`, which every renderer ships), drawn at the slot's
//! glyph size (16; 12 in a meta line), always in the bundled icon face and never the user's
//! chosen text font. Codicons (U+EA60–EC5E) first; a glyph from another bundled set only
//! where Codicons have none, one set per icon. Every codepoint here was read from the font's
//! own glyph names and is checked on the `icons` state sheet.
//!
//! Not glyphs, each one shared asset: the provider logos, the running spinner, the wordmark.

macro_rules! icons {
    ($($konst:ident = $code:literal, $name:literal, $set:literal;)*) => {
        $(
            #[doc = concat!("`", $name, "` (", $set, ")")]
            pub const $konst: char = $code;
        )*
        /// Every icon: its name, its codepoint, the set it comes from.
        pub const TABLE: &[(&str, char, &str)] = &[$(($name, $code, $set)),*];
    };
}

icons! {
    // Actions.
    ADD_CIRCLE = '\u{F501}', "add-circle", "octicon";
    ADD = '\u{EA60}', "add", "codicon";
    COMMANDER = '\u{F4B5}', "commander", "octicon";
    GRIP = '\u{EB04}', "grip", "codicon";
    MORE_VERTICAL = '\u{F142}', "more-vertical", "font awesome";
    SEARCH = '\u{EA6D}', "search", "codicon";
    ORDER = '\u{F51A}', "order", "octicon";
    GROUP = '\u{EB86}', "group", "codicon";
    FILTER = '\u{EAF1}', "filter", "codicon";
    CLOSE = '\u{EA76}', "close", "codicon";
    MORE = '\u{EA7C}', "more", "codicon";
    CHECK = '\u{EAB2}', "check", "codicon";
    COPY = '\u{EBCC}', "copy", "codicon";
    LINK = '\u{EB15}', "link", "codicon";
    OPEN_EXTERNAL = '\u{EB14}', "open-external", "codicon";
    ATTACH = '\u{EC34}', "attach", "codicon";
    SEND = '\u{EC0F}', "send", "codicon";
    RETURN = '\u{EBEA}', "return", "codicon";
    REFRESH = '\u{EB37}', "refresh", "codicon";
    SYNC = '\u{EA77}', "sync", "codicon";
    DOWNLOAD = '\u{EA78}', "download", "codicon";
    TRASH = '\u{EA81}', "trash", "codicon";
    ARCHIVE = '\u{EA98}', "archive", "codicon";
    PIN = '\u{EB2B}', "pin", "codicon";
    PINNED = '\u{EBA0}', "pinned", "codicon";
    MUTE = '\u{EC08}', "mute", "codicon";
    UNMUTE = '\u{EAA2}', "unmute", "codicon";
    FORK = '\u{EA63}', "fork", "codicon";
    BELL = '\u{EAA2}', "bell", "codicon";
    CLEAR = '\u{EABF}', "clear", "codicon";
    MAIL_READ = '\u{EB1B}', "mail-read", "codicon";
    STOP_FILLED = '\u{F04D}', "stop-filled", "font awesome";
    STOP = '\u{EAD7}', "stop", "codicon";
    LOADING = '\u{EB19}', "loading", "codicon";
    PLAY = '\u{EB2C}', "play", "codicon";
    COLLAPSE_ALL = '\u{EAC5}', "collapse-all", "codicon";
    EXPAND_ALL = '\u{EB95}', "expand-all", "codicon";
    // Navigation and the window.
    BACK = '\u{EA9B}', "back", "codicon";
    FORWARD = '\u{EA9C}', "forward", "codicon";
    UP = '\u{EAA1}', "up", "codicon";
    DOWN = '\u{EA9A}', "down", "codicon";
    SIDEBAR = '\u{EBF3}', "sidebar", "codicon";
    SIDEBAR_OFF = '\u{EC02}', "sidebar-off", "codicon";
    SPLIT = '\u{EB56}', "split", "codicon";
    MONITOR = '\u{F108}', "monitor", "font awesome";
    SCREEN_FULL = '\u{EB4C}', "screen-full", "codicon";
    SCREEN_NORMAL = '\u{EB4D}', "screen-normal", "codicon";
    MINIMIZE = '\u{EABA}', "minimize", "codicon";
    MAXIMIZE = '\u{EAB9}', "maximize", "codicon";
    RESTORE = '\u{EABB}', "restore", "codicon";
    GEAR = '\u{EAF8}', "gear", "codicon";
    // Things.
    BRANCH = '\u{EA68}', "branch", "codicon";
    AHEAD = '\u{EAA0}', "ahead", "codicon";
    BEHIND = '\u{EA9D}', "behind", "codicon";
    PULL_REQUEST = '\u{EA64}', "pull-request", "codicon";
    DIFF = '\u{EAE1}', "diff", "codicon";
    PERSON = '\u{EA67}', "person", "codicon";
    PEOPLE = '\u{EA7E}', "people", "codicon";
    FOLDER = '\u{EA83}', "folder", "codicon";
    FOLDER_OPEN = '\u{EAF7}', "folder-open", "codicon";
    FILE = '\u{EA7B}', "file", "codicon";
    IMAGE = '\u{EAEA}', "image", "codicon";
    CODE = '\u{EAC4}', "code", "codicon";
    TERMINAL = '\u{EA85}', "terminal", "codicon";
    GLOBE = '\u{EB01}', "globe", "codicon";
    EYE = '\u{EA70}', "eye", "codicon";
    EYE_CLOSED = '\u{EAE7}', "eye-closed", "codicon";
    LOCK = '\u{EA75}', "lock", "codicon";
    UNLOCK = '\u{EB74}', "unlock", "codicon";
    CALENDAR = '\u{EAB0}', "calendar", "codicon";
    HISTORY = '\u{EA82}', "history", "codicon";
    MIC = '\u{EC12}', "mic", "codicon";
    CLOCK = '\u{F43A}', "clock", "octicon";
    SHIELD = '\u{EB53}', "shield", "codicon";
    LINUX = '\u{F17C}', "linux", "font awesome";
    WINDOWS = '\u{F17A}', "windows", "font awesome";
    MACOS = '\u{F179}', "macos", "font awesome";
    CPU = '\u{F2DB}', "cpu", "font awesome";
    MEMORY = '\u{EFC5}', "memory", "font awesome";
    DISK = '\u{F0A0}', "disk", "font awesome";
    BOT = '\u{EC20}', "bot", "codicon";
    BRAIN = '\u{F09D1}', "brain", "material design";
    MIC_OFF = '\u{F131}', "mic-off", "font awesome";
    SPEAKER = '\u{F028}', "speaker", "font awesome";
    EAR = '\u{F2A2}', "ear", "font awesome";
    HEADPHONES = '\u{F025}', "headphones", "font awesome";
    MIC_ON = '\u{EC1C}', "mic-on", "codicon";
    PHONE = '\u{F095}', "phone", "font awesome";
    BOLT = '\u{F0E7}', "bolt", "font awesome";
    COMMENT = '\u{EA6B}', "comment", "codicon";
    // Notices.
    INFO = '\u{EA74}', "info", "codicon";
    WARNING = '\u{EA6C}', "warning", "codicon";
    ERROR = '\u{EA87}', "error", "codicon";
    QUESTION = '\u{EB32}', "question", "codicon";
    BLOCKED = '\u{EABD}', "blocked", "codicon";
    // The mesh: a message out, in, both ways; the hub and its link.
    MESH_OUT = '\u{F46C}', "mesh-out", "octicon";
    MESH_IN = '\u{F424}', "mesh-in", "octicon";
    MESH_BOTH = '\u{EBCB}', "mesh-both", "codicon";
    HUB = '\u{EB50}', "hub", "codicon";
    CONNECTED = '\u{EB2D}', "connected", "codicon";
    DISCONNECTED = '\u{EAD0}', "disconnected", "codicon";
    // State marks (the running spinner is drawn).
    NEEDS_YOU = '\u{F12A}', "needs-you", "font awesome";
    PAUSED = '\u{EAD1}', "paused", "codicon";
    WAITING = '\u{F4E3}', "waiting", "octicon";
    BACKGROUND = '\u{EA85}', "background", "codicon";
    DONE = '\u{EAB2}', "done", "codicon";
    FAILED = '\u{EA76}', "failed", "codicon";
}

/// The icon called `name`.
pub fn get(name: &str) -> Option<char> {
    TABLE.iter().find(|(n, _, _)| *n == name).map(|(_, c, _)| *c)
}

/// Symbols in UI captions that use the bundled icon face instead of system fallback.
pub const CAPTION_SYMBOLS: &[(char, char)] = &[
    ('←', BACK), ('→', FORWARD), ('↑', AHEAD), ('↓', BEHIND), ('⇄', MESH_BOTH), ('⋯', MORE),
];

pub fn caption_symbol(symbol: char) -> Option<char> {
    CAPTION_SYMBOLS.iter().find(|(text, _)| *text == symbol).map(|(_, glyph)| *glyph)
}

/// Menu shortcuts use directional arrows for the Up and Down keys.
pub fn menu_caption_symbol(symbol: char) -> Option<char> {
    match symbol {
        '↑' => Some(UP),
        '↓' => Some(DOWN),
        _ => caption_symbol(symbol),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_codepoints_are_private_use() {
        let mut seen = std::collections::HashSet::new();
        for (name, code, set) in TABLE {
            assert!(seen.insert(*name), "{name} twice");
            assert!(!name.contains("chevron") && !name.contains("caret"));
            let c = u32::from(*code);
            assert!((0xE000..=0xF8FF).contains(&c) || (0xF0000..=0xFFFFD).contains(&c), "{name}: U+{c:04X} is outside the private use area");
            if *set == "codicon" {
                assert!((0xEA60..=0xEC5E).contains(&c), "{name}: U+{c:04X} is not a Codicon");
            }
        }
        assert_eq!(get("more"), Some(MORE));
        assert_eq!(get("nope"), None);
    }
}

pub fn mark_glyph(m: crate::attention::Mark) -> Option<char> {
    use crate::attention::Mark as M;
    match m {
        M::NeedsYou => Some(NEEDS_YOU),
        M::Paused => Some(PAUSED),
        M::Waiting => Some(WAITING),
        M::Background => Some(BACKGROUND),
        M::Done => Some(DONE),
        M::Failed => Some(FAILED),
        M::Running | M::Idle | M::Offline | M::Off => None,
    }
}
