//! `hird`: the window, and `hird hub`.
//!
//! ```text
//! hird                       open the window and attach to the selected hub
//! hird --hub <host[:port]>   attach to a remote hub over Tailscale for this launch
//! hird hub                   run the headless hub (no window, GPU, or font code)
//! hird quit | autostart … | remove-data
//!                            what the Windows installer runs (`install`, docs/install.md)
//! hird --demo [fleet|fresh]  the window on a scripted in-memory hub
//!      [--theme dark|light|system] [--host windows|linux]
//!      [--screenshots <dir> [--only 01,02] [--offscreen] [--zoom 1.25]]
//! hird --view-controller <fleet|fresh> <theme>
//!                            serve demo view frames over standard input and output
//! hird ... --renderer <id>   start on this renderer once (auto, dx12, vulkan, wgpu-gl, glow,
//!                            software); see `display`
//! ```
//!
//! `--host windows` pretends the host is Windows (the WSL settings are shown only there), so
//! those screens can be checked on Linux.
//!
//! Without the `desktop` feature, the binary can run headless and renderers such as Android
//! can use the window controller ([`view_protocol`]). The controller still uses egui's
//! `Context` headless.
#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

#[cfg(feature = "hub")]
pub mod attach;
#[cfg(feature = "hub")]
pub mod hubmode;
#[cfg(feature = "hub")]
pub mod install;
#[cfg(feature = "hub")]
mod yaac_import;
#[cfg(feature = "hub")]
mod yaac_restore;
#[cfg(feature = "hub")]
mod local_hub;
#[cfg(feature = "hub")]
mod ssh_hub;
#[cfg(feature = "hub")]
mod device_drafts;
#[cfg(feature = "hub")]
mod teams_consent;
#[cfg(feature = "hub")]
pub mod wsl_service;
#[cfg(feature = "hub")]
mod wsl_update;
#[cfg(feature = "hub")]
mod windows_update_record;
#[cfg(all(target_os = "linux", feature = "hub"))]
mod wsl_host_update;
#[cfg(all(target_os = "linux", feature = "hub"))]
mod linux_hub_update;

mod agents_ui;
mod app_icon;
mod app;
mod browser;
mod preview_agent;
mod preview_controller;
mod preview_ui;
mod file_pane;
mod planning;
mod btw;
mod file_pane_ui;
mod cards;
mod dashboard;
mod dashboard_ui;
mod commander;
mod composer;
mod dialog_ui;
mod dialogs;
mod display;
#[cfg(all(windows, feature = "renderer-benchmark"))]
mod renderer_benchmark;
mod files;
mod fonts;
mod images;
mod input_queue;
mod artifacts;
mod first_run;
mod folder_picker;
mod icons;
mod keyboard;
mod limits_ui;
mod logos;
mod markdown;
mod mermaid;
mod messages;
mod nav;
mod pr_ui;
mod schedules_ui;
mod desktop_ui;
mod desktop_frame;
mod screenshot;
mod seltext;
mod settings;
mod catalog_settings;
mod troubleshoot;
mod strip;
pub(crate) mod project_icons;
mod shell;
#[cfg(test)]
mod shell_continuity;
mod sidebar;
mod sidebar_cache;
mod skills_ui;
mod terminal;
mod terminal_ui;
mod theme;
mod theme_capture;
mod custom_themes;
mod thread;
mod timeline;
mod titlebar;
#[cfg(feature = "desktop")]
mod window_host;
mod tray;
pub mod platform;
mod updater;
mod updates_ui;
mod voice;
mod voice_call;
mod voice_language;
mod voice_audio;
mod voice_capture;
#[cfg(feature = "desktop")]
mod desktop_call;
mod widgets;
mod ux;
mod ux_sheet;
mod ux_dialog;
mod ux_side;
/// The established 960 × 600 split fixtures, in layout points.
pub(crate) const DESKTOP_SPLIT_FIXTURE_SIZE: [f32; 2] = [
    hird_core::design::shell::SPLIT_FROM,
    hird_core::design::shell::WINDOW_MIN_HEIGHT,
];

mod anchors;
#[cfg(feature = "wgpu")]
mod offscreen;
mod view_controller;
mod external_host;
mod tunnel_proxy;
pub mod view_protocol;

use std::process::ExitCode;

use hird_core::demo::Scenario;

/// This build, exchanged in `hub/hello`: the version plus a hash of what was built
/// (`build.rs`), so two builds of one version are told apart and a window replaces an older
/// hub instead of attaching to it as its own build.
pub const BUILD: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("HIRD_BUILD_ID"));

/// How the window starts.
pub(crate) struct Launch {
    pub demo: Option<Scenario>,
    pub theme: theme::ThemeChoice,
    pub shots: Option<screenshot::Shots>,
    pub host_windows: bool,
    #[cfg(feature = "hub")]
    pub attach: Option<attach::AttachConfig>,
    /// Saved hubs, loaded before starting the desktop renderer.
    #[cfg(feature = "hub")]
    pub desk_hubs: Option<app::DeskHubs>,
    /// The renderer in use and the stored choice (D128).
    pub display: display::DisplayState,
    /// The tray and close behaviour (D127).
    pub shell: tray::Shell,
    /// Put an icon in the tray (not for screenshots and tests).
    pub tray: bool,
    /// The in-app updater (D136, P436) for the real desktop window.
    pub updater: updater::Updater,
}

/// The entry point: `args` without the program name.
pub fn run(args: &[String]) -> ExitCode {
    // Started by `ssh` as SSH_ASKPASS during the hub's SSH setup: answer and exit.
    #[cfg(feature = "hub")]
    if let Some(code) = hird_hub::ssh::askpass::client_main() {
        return code;
    }
    if matches!(args.first().map(String::as_str), Some("--view-controller")) {
        return view_controller::stdio_main(
            args.get(1).map(String::as_str),
            args.get(2).map(String::as_str),
        );
    }
    if args.first().is_some_and(|a| a == "--version" || a == "-V") {
        println!("hird {BUILD}");
        return ExitCode::SUCCESS;
    }
    #[cfg(feature = "hub")]
    if let Some(code) = install::dispatch(args, BUILD) {
        return code;
    }
    if args.first().map(String::as_str) == Some("hub") {
        #[cfg(feature = "hub")]
        return hubmode::run(BUILD, &args[1..]);
        #[cfg(not(feature = "hub"))]
        {
            eprintln!("hird: this build has no hub (built without the `hub` feature)");
            return ExitCode::FAILURE;
        }
    }
    #[cfg(feature = "desktop")]
    return run_window(args);
    #[cfg(not(feature = "desktop"))]
    {
        if args.first().is_some_and(|a| a == "--help" || a == "-h") {
            #[cfg(feature = "hub")]
            println!("hird hub [--activate|--retire|--reclaim|--load] | hird import-yaac <export/hub> | hird quit | hird autostart on|off|status|sync [--start] | hird wsl-hub --distro <name> | hird local-daemon | hird --version | hird --view-controller <fleet|fresh> <theme>");
            #[cfg(not(feature = "hub"))]
            println!("hird --version | hird --view-controller <fleet|fresh> <theme>");
            return ExitCode::SUCCESS;
        }
        #[cfg(feature = "hub")]
        eprintln!("hird: this is a hub-only build. Use `hird hub` to start it.");
        #[cfg(not(feature = "hub"))]
        eprintln!("hird: this build has no window or hub.");
        ExitCode::FAILURE
    }
}

#[cfg(feature = "desktop")]
fn run_window(args: &[String]) -> ExitCode {
    let mut demo = None;
    let mut theme = theme::ThemeChoice::System;
    let mut shots_dir = None;
    let mut theme_file = None;
    let mut capture_file = None;
    let mut only: Option<Vec<String>> = None;
    let mut offscreen = false;
    let mut renderer_arg: Option<String> = None;
    let mut hub_arg = None;
    let mut host_windows = cfg!(windows) || std::env::var("HIRD_DEBUG_HOST").is_ok_and(|v| v == "windows");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--demo" => {
                demo = Some(Scenario::Fleet);
                match args.get(i + 1).map(String::as_str) {
                    Some("fresh") => {
                        demo = Some(Scenario::Fresh);
                        i += 1;
                    }
                    Some("tools") => {
                        demo = Some(Scenario::ToolShowcase);
                        i += 1;
                    }
                    Some("fleet") => i += 1,
                    _ => {}
                }
            }
            "--theme" => {
                theme = match args.get(i + 1).map(String::as_str) {
                    Some("dark") => theme::ThemeChoice::Dark,
                    Some("light") => theme::ThemeChoice::Light,
                    _ => theme::ThemeChoice::System,
                };
                i += 1;
            }
            "--host" => {
                host_windows = args.get(i + 1).is_some_and(|h| h == "windows");
                i += 1;
            }
            "--theme-file" => {
                theme_file = args.get(i + 1).map(std::path::PathBuf::from);
                i += 1;
            }
            "--capture-ui" => {
                capture_file = args.get(i + 1).map(std::path::PathBuf::from);
                i += 1;
            }
            "--screenshots" => {
                shots_dir = args.get(i + 1).map(std::path::PathBuf::from);
                i += 1;
            }
            "--hub" => {
                let Some(address) = args.get(i + 1).filter(|a| !a.starts_with('-')) else {
                    eprintln!("hird: --hub requires a Tailscale name or address");
                    return ExitCode::from(2);
                };
                hub_arg = Some(address.as_str());
                i += 1;
            }
            "--renderer" => {
                renderer_arg = args.get(i + 1).cloned();
                i += 1;
            }
            "--offscreen" => offscreen = true,
            "--zoom" => {
                match args.get(i + 1).and_then(|z| z.parse::<f32>().ok()).filter(|z| *z > 0.0) {
                    Some(z) => screenshot::set_zoom(z),
                    None => eprintln!("hird: --zoom needs a positive number"),
                }
                i += 1;
            }
            "--only" => {
                only = args.get(i + 1).map(|s| s.split(',').map(str::to_owned).collect());
                i += 1;
            }
            "--help" | "-h" => {
                println!("hird [--hub <host[:port]>] | hird hub [--activate|--retire|--reclaim|--load] | hird --version | hird import-yaac <export/hub> | hird quit [--wait-for <exe>] | hird autostart on|off|status|sync [--start] | hird remove-data | hird --demo [fleet|fresh] [--theme dark|light|system] [--host windows|linux] [--screenshots <dir> [--only 01,02] [--offscreen] [--zoom 1.25]] [--capture-ui <png> [--theme-file <json>]] [--renderer auto|dx12|vulkan|wgpu-gl|glow|software] | hird --view-controller <fleet|fresh> <theme>");
                return ExitCode::SUCCESS;
            }
            other => eprintln!("ignoring unknown argument {other}"),
        }
        i += 1;
    }
    if hub_arg.is_some() && (demo.is_some() || capture_file.is_some() || shots_dir.is_some()) {
        eprintln!("hird: --hub requires a live window");
        return ExitCode::from(2);
    }
    #[cfg(not(feature = "hub"))]
    if hub_arg.is_some() {
        eprintln!("hird: this build has no hub support");
        return ExitCode::FAILURE;
    }
    if let Some(output) = capture_file {
        if demo.is_none() {
            eprintln!("HIRD: --capture-ui requires --demo");
            return ExitCode::FAILURE;
        }
        return theme_capture::capture_cli(
            &output, theme_file.as_deref(), theme,
        );
    }
    let screenshot_theme = match theme_file.as_deref().filter(|_| shots_dir.is_some()) {
        Some(path) => match std::fs::read(path).map_err(|error| error.to_string()).and_then(|bytes| hird_core::themes::Theme::parse(&bytes)) {
            Ok(theme) => Some(theme),
            Err(error) => {
                eprintln!("HIRD: screenshot theme {}: {error}", path.display());
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };
    let shots = shots_dir.map(|d| {
        let _ = std::fs::create_dir_all(&d);
        let shots = screenshot::Shots::new(d, only.as_deref());
        match screenshot_theme {
            Some(theme) => shots.with_theme(theme),
            None => shots,
        }
    });
    if shots.is_some() && demo.is_none() {
        demo = Some(Scenario::Fleet);
    }
    // Without a window: the pictures do not depend on the display's size.
    if offscreen && shots.is_some() {
        #[cfg(feature = "wgpu")]
        {
            return offscreen::run(Launch {
                demo,
                theme,
                shots,
                host_windows,
                #[cfg(feature = "hub")]
                attach: None,
                #[cfg(feature = "hub")]
                desk_hubs: None,
                display: display::DisplayState::default(),
                shell: tray::Shell::new(),
                tray: false,
                updater: updater::Updater::off("Offline demo"),
            });
        }
        #[cfg(not(feature = "wgpu"))]
        {
            eprintln!("hird: --offscreen needs the wgpu renderer");
            return ExitCode::FAILURE;
        }
    }
    #[cfg(not(feature = "hub"))]
    if demo.is_none() {
        eprintln!("hird: this build has no hub; run it with --demo");
        return ExitCode::FAILURE;
    }
    #[cfg(feature = "hub")]
    let attach = if demo.is_none() {
        match attach::AttachConfig::from_env() {
            Ok(c) => Some(c),
            Err(e) => {
                eprintln!("hird: {e}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };
    // One window per user session (D127): a second `hird` shows the running one and exits.
    let shell = tray::Shell::new();
    #[cfg(feature = "hub")]
    if let Some(c) = &attach
        && tray::claim_instance(&c.paths, &shell) == tray::Claim::AlreadyOpen
    {
        eprintln!("hird: HIRD is already open; showing it");
        return ExitCode::SUCCESS;
    }
    #[cfg(feature = "hub")]
    let mut desk_hubs = attach.clone().map(app::DeskHubs::new);
    #[cfg(all(feature = "hub", target_os = "linux"))]
    let hub_arg = hub_arg.filter(|_| !updater::resuming_linux_window(BUILD));
    #[cfg(feature = "hub")]
    if let (Some(address), Some(desk)) = (hub_arg, &mut desk_hubs)
        && let Err(e) = desk.saved.select_remote_for_launch(address)
    {
        eprintln!("hird: {e}");
        return ExitCode::FAILURE;
    }
    // Install a previously verified update before opening the window (D136, P436).
    #[cfg(feature = "hub")]
    let updates = attach.as_ref().filter(|_| updater::ENABLED && shots.is_none()).map(|c| c.paths.data_dir.join("updates"));
    #[cfg(not(feature = "hub"))]
    let updates: Option<std::path::PathBuf> = None;
    let updater = match updates {
        #[cfg(not(target_os = "linux"))]
        Some(dir) => {
            // This PC's hub in WSL holds hird.exe and is stopped before Setup (P423).
            let before_install = || {
                #[cfg(feature = "hub")]
                if let Some(c) = &attach {
                    return wsl_update::before_install(&c.paths, BUILD);
                }
                Ok(())
            };
            match updater::at_start(&dir, BUILD, before_install) {
                updater::AtStart::Exit => return ExitCode::SUCCESS,
                updater::AtStart::Continue(notice) => updater::Updater::new(updater::Config::github(dir), BUILD, notice),
            }
        }
        #[cfg(target_os = "linux")]
        Some(dir) => {
            #[cfg(feature = "hub")]
            let local_selected = desk_hubs.as_ref().is_some_and(app::DeskHubs::local_hub_selected);
            #[cfg(not(feature = "hub"))]
            let local_selected = false;
            updater::Updater::for_linux(&dir, BUILD, local_selected)
        }
        None if !updater::ENABLED => updater::Updater::off("updates are offered on Windows and Linux"),
        None => updater::Updater::off("not checked in this window"),
    };
    // The renderer (D128): read before the window exists. Only a real start keeps a display
    // file; the demo uses one only in an explicit profile (`HIRD_CONFIG_DIR`).
    #[cfg(feature = "hub")]
    let display_path = attach.as_ref().map(|c| c.paths.config_dir.join("display.json"));
    #[cfg(not(feature = "hub"))]
    let display_path: Option<std::path::PathBuf> = None;
    let display_path = display_path.or_else(|| std::env::var_os("HIRD_CONFIG_DIR").filter(|d| !d.is_empty()).map(|d| std::path::PathBuf::from(d).join("display.json")));
    let store = display::Store::at(display_path);
    let (file, choice, plan) = display::prepare_start(
        &store, display::renderer_override(renderer_arg.as_deref()),
        hird_core::display::Host::current(), display::built(),
    );
    let size = if shots.is_some() { [1600.0, 1000.0] } else { [1440.0, 900.0] };
    let maximized = shots.is_none() && !titlebar::compositor_managed();
    #[cfg(all(windows, feature = "renderer-benchmark"))]
    let (size, maximized) = renderer_benchmark::configure(
        matches!(demo, Some(Scenario::Fleet)) && shots.is_none(),
    ).map_or((size, maximized), |size| (size, false));
    let base = move || eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("HIRD")
            .with_app_id("hird")
            // No system title bar: the window draws its own strip (D104, `titlebar`).
            .with_decorations(false)
            .with_resizable(true)
            .with_inner_size(size)
            // Hyprland places the window; screenshots keep their fixed size.
            .with_maximized(maximized)
            .with_icon(egui::IconData { rgba: app_icon::rgba(64), width: 64, height: 64 }),
        // Ctrl+V reaches the window as a key, so the clipboard is read off the UI thread and a
        // copied file list or bitmap can be attached (docs/06-attachments.md); Ctrl+C and
        // Ctrl+X are turned back into egui's copy and cut in `raw_input_hook`.
        clipboard_shortcuts: false,
        // The renderer is set per attempt (`display::run_window`); a failed attempt returns
        // here so the next one can run in this process.
        run_and_return: true,
        ..Default::default()
    };
    let tray = shots.is_none();
    let launch = Launch {
        demo,
        theme,
        shots,
        host_windows,
        #[cfg(feature = "hub")]
        attach: None,
        #[cfg(feature = "hub")]
        desk_hubs,
        display: display::DisplayState::default(),
        shell,
        tray,
        updater,
    };
    display::run_window(&base, &plan, choice, file, &store, launch)
}
