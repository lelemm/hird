//! The window's renderer (D128) and the tray (D127), as data: which renderers a build offers,
//! which one a start tries and what it falls back to, the line Settings shows about the one in
//! use, the window's own small display file, and what closing the window does.
//!
//! The decision table ([`plan`]):
//!
//! | Last start | First try | Then |
//! | --- | --- | --- |
//! | reached its first frame (or first start) | the choice | software, if that fails |
//! | the choice never reached a first frame (crashed or killed) | software | the choice |
//! | the choice is software | software | automatic |
//!
//! A renderer that did not reach its first frame stays *crashed* until the user picks a
//! renderer again in Settings, so a crashing driver cannot turn into a loop of crashing starts.

use serde_json::{Value, json};

/// A rendering backend the user can choose.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Renderer {
    /// YAAC picks: OpenGL through glow when the build has it, else wgpu's own choice.
    #[default]
    Auto,
    /// wgpu on Direct3D 12 (Windows).
    Direct3D12,
    /// wgpu on Vulkan.
    Vulkan,
    /// wgpu on OpenGL.
    WgpuGl,
    /// OpenGL through glow (egui's lighter renderer).
    Glow,
    /// Internal startup marker for Automatic on Mesa llvmpipe.
    Mesa,
    /// Software rendering: Direct3D 12 on WARP on Windows; wgpu's CPU adapter (lavapipe or
    /// llvmpipe) elsewhere.
    Software,
    /// Windows Presentation Foundation, using the YAAC window controller.
    WindowsWpf,
}

/// Which host the window runs on (the choices differ).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    /// Windows.
    Windows,
    /// Linux and the other Unixes.
    Unix,
}

impl Host {
    /// The host this was compiled for.
    pub const fn current() -> Host {
        if cfg!(windows) { Host::Windows } else { Host::Unix }
    }
}

/// The renderers compiled into this build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Built {
    /// OpenGL through glow.
    pub glow: bool,
    /// wgpu (Direct3D 12, Vulkan, OpenGL, and the software adapters).
    pub wgpu: bool,
    /// The packaged Windows WPF window is available.
    pub wpf: bool,
}

impl Renderer {
    /// Every renderer, in the dropdown's order.
    pub const ALL: [Renderer; 7] =
        [Renderer::Auto, Renderer::Direct3D12, Renderer::Vulkan, Renderer::WgpuGl, Renderer::Glow, Renderer::Software, Renderer::WindowsWpf];

    /// The stored id.
    pub fn id(self) -> &'static str {
        match self {
            Renderer::Auto => "auto",
            Renderer::Direct3D12 => "dx12",
            Renderer::Vulkan => "vulkan",
            Renderer::WgpuGl => "wgpu-gl",
            Renderer::Glow => "glow",
            Renderer::Mesa => "mesa",
            Renderer::Software => "software",
            Renderer::WindowsWpf => "windows-wpf",
        }
    }

    /// From a stored id.
    pub fn from_id(id: &str) -> Option<Renderer> {
        if id == "windows-compat" {
            return Some(Renderer::WindowsWpf);
        }
        Renderer::ALL.into_iter().find(|r| r.id() == id)
    }

    /// The dropdown's label.
    pub fn label(self, host: Host) -> &'static str {
        match (self, host) {
            (Renderer::Auto, _) => "Automatic",
            (Renderer::Direct3D12, _) => "Direct3D 12",
            (Renderer::Vulkan, _) => "Vulkan",
            (Renderer::WgpuGl, _) => "OpenGL (wgpu)",
            (Renderer::Glow, _) => "OpenGL (glow)",
            (Renderer::Mesa, _) => "Mesa llvmpipe",
            (Renderer::Software, Host::Windows) => "Software (WARP)",
            (Renderer::Software, Host::Unix) => "Software",
            (Renderer::WindowsWpf, _) => "Windows WPF",
        }
    }

    /// Whether `host` and `built` can run it.
    pub fn offered(self, host: Host, built: Built) -> bool {
        match self {
            Renderer::Auto => built.glow || built.wgpu,
            Renderer::Direct3D12 => host == Host::Windows && built.wgpu,
            Renderer::Vulkan | Renderer::WgpuGl | Renderer::Software => built.wgpu,
            Renderer::Glow => built.glow,
            Renderer::Mesa => false,
            Renderer::WindowsWpf => host == Host::Windows && built.wpf,
        }
    }

    /// Automatic prefers wgpu OpenGL on Windows (D132) and glow on Linux (P434).
    pub fn resolve(self, host: Host, built: Built) -> Renderer {
        match self {
            Renderer::Auto if host == Host::Unix && built.glow => Renderer::Glow,
            Renderer::Auto if built.wgpu => Renderer::WgpuGl,
            Renderer::Auto if built.glow => Renderer::Glow,
            other => other,
        }
    }
}

/// The renderers offered, in order.
pub fn offered(host: Host, built: Built) -> Vec<Renderer> {
    Renderer::ALL.into_iter().filter(|r| r.offered(host, built)).collect()
}

/// What one start tries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Tried first (never [`Renderer::Auto`] when glow is built).
    pub first: Renderer,
    /// Tried if the first fails to initialise.
    pub fallback: Option<Renderer>,
    /// A final attempt after both of those fail.
    pub last: Option<Renderer>,
    /// Why the first is not the user's choice ("… did not finish starting last time").
    pub skipped: Option<String>,
}

/// Plans a start (the table in the module docs). `crashed` is the renderer that last failed to
/// reach a first frame, if any.
pub fn plan(choice: Renderer, host: Host, built: Built, crashed: Option<Renderer>) -> Plan {
    let choice = if choice.offered(host, built) { choice } else { Renderer::Auto };
    let first = choice.resolve(host, built);
    let software = Renderer::Software.offered(host, built).then_some(Renderer::Software);
    if host == Host::Unix && first == Renderer::Glow && built.wgpu {
        if crashed == Some(first) {
            return Plan {
                first: Renderer::Vulkan,
                fallback: software,
                last: None,
                skipped: Some(format!("{} did not finish starting last time", first.label(host))),
            };
        }
        if crashed == Some(Renderer::Vulkan) {
            return Plan { first, fallback: software, last: None, skipped: None };
        }
        let last = software.filter(|&r| crashed != Some(r));
        return Plan { first, fallback: Some(Renderer::Vulkan), last, skipped: None };
    }
    if first == Renderer::WindowsWpf {
        let auto = Renderer::Auto.resolve(host, built);
        let fallback = (built.wgpu || built.glow).then_some(auto);
        if crashed == Some(first) && let Some(auto) = fallback {
            return Plan { first: auto, fallback: software, last: None, skipped: Some(format!("{} did not finish starting last time", first.label(host))) };
        }
        return Plan { first, fallback, last: None, skipped: None };
    }
    if first == Renderer::Software {
        let auto = Renderer::Auto.resolve(host, built);
        return Plan { first, fallback: (auto != Renderer::Software).then_some(auto), last: None, skipped: None };
    }
    if crashed == Some(first)
        && let Some(sw) = software
    {
        let skipped = format!("{} did not finish starting last time", first.label(host));
        return Plan { first: sw, fallback: Some(first), last: None, skipped: Some(skipped) };
    }
    Plan { first, fallback: software, last: None, skipped: None }
}

/// The renderer that is running, for Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InUse {
    /// The renderer started.
    pub renderer: Renderer,
    /// The graphics backend wgpu ended up on ("Direct3D 12", "Vulkan"), when known.
    pub backend: Option<String>,
    /// The adapter's name, when known ("NVIDIA GeForce RTX 3060", "Microsoft Basic Render Driver").
    pub adapter: Option<String>,
    /// It draws on the CPU.
    pub software: bool,
    /// Why this is not the choice: the failure, or the crash.
    pub fell_back: Option<String>,
}

/// "In use: Direct3D 12 (WARP, software) · fell back because …".
pub fn in_use_line(u: &InUse, host: Host) -> String {
    format!("In use: {}", in_use_description(u, host))
}

/// The current renderer and any fallback, with no leading field label.
pub fn in_use_description(u: &InUse, host: Host) -> String {
    let name = in_use_name(u, host);
    match in_use_detail(u, host) {
        Some(detail) => format!("{name} · {detail}"),
        None => name,
    }
}

/// The current renderer's name for the value slot in Settings.
pub fn in_use_name(u: &InUse, host: Host) -> String {
    match (u.renderer, &u.backend) {
        (Renderer::Software, _) if host == Host::Windows => "Direct3D 12 (WARP, software)".to_owned(),
        (Renderer::Software, Some(b)) => format!("{b} (software)"),
        (Renderer::Auto, Some(b)) => b.clone(),
        (r, _) => {
            let mut s = r.label(host).to_owned();
            if u.software {
                s.push_str(" (software)");
            }
            s
        }
    }
}

/// Adapter and fallback explanation, when known.
pub fn in_use_detail(u: &InUse, host: Host) -> Option<String> {
    let adapter = u.adapter.as_deref().filter(|a| !a.is_empty() && !(u.renderer == Renderer::Software && host == Host::Windows));
    match (adapter, &u.fell_back) {
        (None, None) => None,
        (Some(adapter), None) => Some(adapter.to_owned()),
        (None, Some(why)) => Some(format!("fell back because {why}")),
        (Some(adapter), Some(why)) => Some(format!("{adapter} · fell back because {why}")),
    }
}

/// The window's display file: the renderer choice, and the start marker that catches a
/// renderer crashing the process. The window writes it itself (it is not the hub's cache, and
/// it must be readable before the window exists).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayFile {
    /// The user's choice.
    pub renderer: Renderer,
    /// Written before a renderer is initialised, cleared after its first frame: present at
    /// the next start means that start never got there.
    pub starting: Option<Renderer>,
    /// The renderer that last failed to reach a first frame; skipped until the user picks a
    /// renderer again.
    pub crashed: Option<Renderer>,
    /// A Mesa startup failure whose fallback message has yet to reach the footer.
    pub mesa_notice_pending: bool,
}

impl DisplayFile {
    /// Parses the file; anything malformed is the default.
    pub fn parse(text: &str) -> DisplayFile {
        let Ok(v) = serde_json::from_str::<Value>(text) else { return DisplayFile::default() };
        let id = |key: &str| v.get(key).and_then(Value::as_str);
        let backend = |key| match id(key) {
            Some("mesa") => Some(Renderer::Mesa),
            other => other.and_then(Renderer::from_id),
        };
        DisplayFile {
            renderer: id("renderer").and_then(Renderer::from_id).unwrap_or_default(),
            starting: backend("starting"),
            crashed: backend("crashed"),
            mesa_notice_pending: v.get("mesaNoticePending").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    /// The file's text.
    pub fn to_text(&self) -> String {
        let mut v = json!({ "renderer": self.renderer.id() });
        if let Some(s) = self.starting {
            v["starting"] = json!(s.id());
        }
        if let Some(c) = self.crashed {
            v["crashed"] = json!(c.id());
        }
        if self.mesa_notice_pending {
            v["mesaNoticePending"] = json!(true);
        }
        v.to_string()
    }

    /// At start: a marker left by the previous start becomes a crash record.
    pub fn note_unfinished_start(&mut self) {
        if let Some(s) = self.starting.take() {
            if s == Renderer::Mesa {
                self.mesa_notice_pending = true;
            }
            if self.crashed != Some(Renderer::Mesa) {
                self.crashed = Some(s);
            }
        }
    }

    /// The user picked a renderer: a crash record is forgotten (they asked to try again).
    pub fn choose(&mut self, r: Renderer) {
        self.renderer = r;
        self.crashed = None;
        self.mesa_notice_pending = false;
    }
}

/// What closing the window does (the title bar's close button, Alt+F4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    /// Hide it to the tray; the process keeps running.
    Hide,
    /// Close the window process (the hub runs on either way).
    Quit,
}

/// D127: with the tray option on and a tray icon in place, close hides; Quit from the tray menu
/// (`quitting`) always quits.
pub fn on_close(tray_on_close: bool, tray_present: bool, quitting: bool) -> CloseAction {
    if tray_on_close && tray_present && !quitting { CloseAction::Hide } else { CloseAction::Quit }
}

/// The tray icon's tooltip.
pub fn tray_tooltip(need_you: usize) -> String {
    if need_you == 0 { "YAAC".to_owned() } else { format!("YAAC · {need_you} need you") }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Built = Built { glow: true, wgpu: true, wpf: true };

    #[test]
    fn the_dropdown_lists_what_the_build_and_host_offer() {
        let win = offered(Host::Windows, ALL);
        assert_eq!(win, Renderer::ALL);
        let labels: Vec<_> = win.iter().map(|r| r.label(Host::Windows)).collect();
        assert_eq!(labels, ["Automatic", "Direct3D 12", "Vulkan", "OpenGL (wgpu)", "OpenGL (glow)", "Software (WARP)", "Windows WPF"]);
        assert_eq!(offered(Host::Unix, ALL), [Renderer::Auto, Renderer::Vulkan, Renderer::WgpuGl, Renderer::Glow, Renderer::Software]);
        assert_eq!(offered(Host::Windows, Built { glow: true, wgpu: false, wpf: false }), [Renderer::Auto, Renderer::Glow]);
        for r in Renderer::ALL {
            assert_eq!(Renderer::from_id(r.id()), Some(r));
        }
    }

    #[test]
    fn a_start_tries_the_choice_then_software() {
        let p = plan(Renderer::Direct3D12, Host::Windows, ALL, None);
        assert_eq!(p, Plan { first: Renderer::Direct3D12, fallback: Some(Renderer::Software), last: None, skipped: None });
        // Automatic is OpenGL through wgpu in a build that has wgpu (D132), else glow.
        assert_eq!(plan(Renderer::Auto, Host::Windows, ALL, None).first, Renderer::WgpuGl);
        assert_eq!(plan(Renderer::Auto, Host::Windows, Built { glow: true, wgpu: false, wpf: false }, None).first, Renderer::Glow);
        // Software chosen: automatic is what is left to try.
        assert_eq!(plan(Renderer::Software, Host::Windows, ALL, None).fallback, Some(Renderer::WgpuGl));
        // Without wgpu there is nothing to fall back to.
        assert_eq!(plan(Renderer::Glow, Host::Windows, Built { glow: true, wgpu: false, wpf: false }, None).fallback, None);
        // A choice this host cannot run (a file copied from Windows) is automatic.
        assert_eq!(plan(Renderer::Direct3D12, Host::Unix, ALL, None).first, Renderer::Glow);
    }

    #[test]
    fn automatic_on_linux_prefers_glow_then_wgpu() {
        let start = plan(Renderer::Auto, Host::Unix, ALL, None);
        assert_eq!((start.first, start.fallback, start.last), (Renderer::Glow, Some(Renderer::Vulkan), Some(Renderer::Software)));
        let after_crash = plan(Renderer::Auto, Host::Unix, ALL, Some(Renderer::Glow));
        assert_eq!((after_crash.first, after_crash.fallback), (Renderer::Vulkan, Some(Renderer::Software)));
        assert!(after_crash.skipped.is_some());
        let after_vulkan_crash = plan(Renderer::Auto, Host::Unix, ALL, Some(Renderer::Vulkan));
        assert_eq!((after_vulkan_crash.first, after_vulkan_crash.fallback, after_vulkan_crash.last), (Renderer::Glow, Some(Renderer::Software), None));
    }

    #[test]
    fn a_renderer_that_crashed_the_last_start_is_skipped_and_says_why() {
        let p = plan(Renderer::Vulkan, Host::Windows, ALL, Some(Renderer::Vulkan));
        assert_eq!(p.first, Renderer::Software);
        assert_eq!(p.fallback, Some(Renderer::Vulkan));
        assert_eq!(p.skipped.as_deref(), Some("Vulkan did not finish starting last time"));
        // A crash of some other renderer does not matter.
        assert_eq!(plan(Renderer::Glow, Host::Windows, ALL, Some(Renderer::Vulkan)).first, Renderer::Glow);
        // Automatic resolved to OpenGL through wgpu, and that crashed.
        assert_eq!(plan(Renderer::Auto, Host::Windows, ALL, Some(Renderer::WgpuGl)).first, Renderer::Software);
    }

    #[test]
    fn wpf_is_explicit_migrates_the_legacy_id_and_can_fall_back() {
        let compat = Renderer::WindowsWpf;
        assert_eq!(Renderer::from_id("windows-compat"), Some(compat));
        assert_eq!(plan(compat, Host::Windows, ALL, None), Plan { first: compat, fallback: Some(Renderer::WgpuGl), last: None, skipped: None });
        assert_eq!(plan(compat, Host::Windows, ALL, Some(compat)).first, Renderer::WgpuGl);
        assert_eq!(plan(compat, Host::Unix, ALL, None).first, Renderer::Glow);
        assert_eq!(plan(compat, Host::Windows, Built { wpf: false, ..ALL }, None).first, Renderer::WgpuGl);
    }

    #[test]
    fn the_start_marker_becomes_a_crash_until_the_user_picks_again() {
        let mut f = DisplayFile { renderer: Renderer::Direct3D12, ..DisplayFile::default() };
        // Before initialising: the marker.
        f.starting = Some(Renderer::Direct3D12);
        let written = f.to_text();
        // That start never reached its first frame; the next one reads it back.
        let mut next = DisplayFile::parse(&written);
        next.note_unfinished_start();
        assert_eq!(next.crashed, Some(Renderer::Direct3D12));
        assert_eq!(next.starting, None);
        assert_eq!(plan(next.renderer, Host::Windows, ALL, next.crashed).first, Renderer::Software);
        // Picking a renderer in Settings clears it.
        next.choose(Renderer::Direct3D12);
        assert_eq!(next.crashed, None);
        assert_eq!(DisplayFile::parse("not json"), DisplayFile::default());
        assert_eq!(DisplayFile::parse(r#"{"renderer":"metal"}"#).renderer, Renderer::Auto);
    }

    #[test]
    fn the_in_use_line_is_never_silent_about_a_fallback() {
        let u = InUse {
            renderer: Renderer::Software,
            backend: Some("Direct3D 12".into()),
            adapter: Some("Microsoft Basic Render Driver".into()),
            software: true,
            fell_back: Some("Direct3D 12 failed to start: no adapter".into()),
        };
        assert_eq!(in_use_line(&u, Host::Windows), "In use: Direct3D 12 (WARP, software) · fell back because Direct3D 12 failed to start: no adapter");
        let gpu = InUse { renderer: Renderer::Vulkan, adapter: Some("Intel Arc".into()), ..InUse::default() };
        assert_eq!(in_use_line(&gpu, Host::Windows), "In use: Vulkan · Intel Arc");
        let lava = InUse { renderer: Renderer::Software, backend: Some("Vulkan".into()), adapter: Some("llvmpipe".into()), software: true, fell_back: None };
        assert_eq!(in_use_line(&lava, Host::Unix), "In use: Vulkan (software) · llvmpipe");
    }

    #[test]
    fn close_hides_to_the_tray_only_when_asked_and_possible() {
        assert_eq!(on_close(true, true, false), CloseAction::Hide);
        assert_eq!(on_close(true, true, true), CloseAction::Quit, "Quit in the tray menu");
        assert_eq!(on_close(true, false, false), CloseAction::Quit, "no tray on this desktop");
        assert_eq!(on_close(false, true, false), CloseAction::Quit);
        assert_eq!(tray_tooltip(0), "YAAC");
        assert_eq!(tray_tooltip(2), "YAAC · 2 need you");
    }
}

/// Shared pacing for the Windows CPU OpenGL renderer, selected after backend detection.
pub mod software_gl {
    use std::time::Duration;

    /// Minimum interval between follow-up frames (30 Hz).
    pub const FRAME: Duration = Duration::from_nanos(33_333_334);
    /// Minimum input quiet period before uncapped delivery resumes.
    pub const INPUT_BURST_GAP: Duration = Duration::from_millis(66);
    /// Minimum interval between animation wakeups (15 Hz).
    pub const ANIMATION: Duration = Duration::from_nanos(66_666_667);
    /// Minimum interval between timed UI updates.
    pub const TIMER: Duration = Duration::from_secs(1);

    /// Whether Auto should try Mesa first. Remote sessions use the window WGL probe
    /// because DXGI can list hardware that the remote desktop cannot use.
    pub fn should_try(auto: bool, d3d: Option<bool>, remote: bool, hardware_gl: bool) -> bool {
        auto && !hardware_gl && (remote || d3d == Some(false))
    }

    /// A specialized startup plan for the software-only Windows session.
    pub fn plan(crashed: Option<super::Renderer>) -> super::Plan {
        use super::Renderer::{Mesa, Software};
        let mesa_crashed = crashed == Some(Mesa);
        super::Plan {
            first: if mesa_crashed { Software } else { Mesa },
            fallback: (!mesa_crashed).then_some(Software),
            last: None,
            skipped: mesa_crashed.then(|| "Mesa llvmpipe did not finish starting last time".into()),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::display::Renderer;

        #[test]
        fn only_auto_on_a_conclusively_software_session_uses_mesa() {
            assert!(should_try(true, Some(false), false, false));
            assert!(!should_try(true, Some(true), false, false));
            assert!(!should_try(true, Some(false), false, true));
            assert!(!should_try(true, None, false, false));
            assert!(!should_try(false, Some(false), false, false));
        }

        #[test]
        fn remote_session_needs_a_usable_window_gl_context_even_with_enumerated_hardware() {
            assert!(should_try(true, Some(true), true, false));
            assert!(!should_try(true, Some(true), true, true));
            assert!(!should_try(true, Some(true), false, false));
        }

        #[test]
        fn failed_warp_recovery_keeps_mesa_disabled() {
            let mut file = crate::display::DisplayFile {
                starting: Some(Renderer::Mesa),
                ..Default::default()
            };
            file.note_unfinished_start();
            assert_eq!(plan(file.crashed).first, Renderer::Software);
            file.starting = Some(Renderer::Software);
            file.note_unfinished_start();
            assert_eq!(plan(file.crashed).first, Renderer::Software);
            let recovered = crate::display::DisplayFile::parse(&file.to_text());
            assert!(recovered.mesa_notice_pending);
            file.choose(Renderer::Auto);
            assert_eq!(plan(file.crashed).first, Renderer::Mesa);
        }

        #[test]
        fn mesa_failure_can_only_fall_back_to_warp() {
            assert_eq!(plan(None).first, Renderer::Mesa);
            assert_eq!(plan(None).fallback, Some(Renderer::Software));
            assert_eq!(plan(None).last, None);
            assert_eq!(plan(Some(Renderer::Mesa)).first, Renderer::Software);
            assert_eq!(plan(Some(Renderer::Mesa)).fallback, None);
            assert_eq!(plan(Some(Renderer::Glow)).first, Renderer::Mesa);
        }

        #[test]
        fn mesa_marker_roundtrips_independently_of_glow() {
            let mut display = crate::display::DisplayFile {
                starting: Some(Renderer::Mesa),
                ..Default::default()
            };
            display.note_unfinished_start();
            assert_eq!(crate::display::DisplayFile::parse(&display.to_text()), display);
            assert_eq!(display.crashed, Some(Renderer::Mesa));
            assert_eq!(Renderer::from_id("mesa"), None);
        }
    }
}
