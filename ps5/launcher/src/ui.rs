//! 1920x1080 DualSense + Keyboard Win32/GDI TV interface for RecompLauncher PS5.
//!
//! Designed for casual players to install, configure, and play games 100% on PS5 with zero
//! external devices required:
//!   - Visual PlayStation DualSense button glyphs (Cross / Circle / Triangle / Square / L1 / R1 / L2 / R2)
//!   - Built-in DualSense On-Screen Keyboard (OSK) in Discover for live catalog search
//!   - Default "PS5 Ready Only" filter separating 100% on-PS5 titles from PC-compiled builders
//!   - Automatic 3-step Setup Wizard with USB/PS5 Auto-ROM Scanner + pure-Rust ISO9660/XDVDFS unpacker
//!   - Two-tab Game Settings screen: visual `recomplauncher.json` Game Options (406+ titles) + PS5 & Files
//!   - Explicit `◀ value ▶` vs `[X] ▸` affordances and Live Help panels across all menus

#[cfg(not(windows))]
pub fn run() -> i32 {
    eprintln!("RecompLauncher-PS5 UI requires Windows / PS5 Wine");
    0
}

#[cfg(windows)]
mod win_ui {
    use std::ffi::CString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        VK_BACK, VK_DOWN, VK_ESCAPE, VK_F2, VK_F3, VK_F4, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN,
        VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use crate::art::{self, ArtCache, DibImage, QrMatrix};
    use crate::catalog::{self, CatalogApp, Ps5Compat};
    use crate::config::{self, RemoteInput, RemoteInputStatus, UiSettings};
    use crate::disc::{self, AutoMatchCandidate, DetectedCatalogMatch, LocalStorageIndex};
    use crate::game_settings::{self, GameSettingRow};
    use crate::handoff::{self, DiagnosticTraceMode, HandoffRequest};
    use crate::i18n::{tr, Lang};
    use crate::install::InstallManager;
    use crate::library::{self, InputState, InstalledGame, SetupInput};
    use crate::web::WebCompanion;

    // XInput button bitmasks mapped to DualSense
    const UP: u16 = 0x0001;
    const DOWN: u16 = 0x0002;
    const LEFT: u16 = 0x0004;
    const RIGHT: u16 = 0x0008;
    const START: u16 = 0x0010;
    const L1: u16 = 0x0100;
    const R1: u16 = 0x0200;
    const L2: u16 = 0x0400;
    const R2: u16 = 0x0800;
    const CROSS: u16 = 0x1000;
    const CIRCLE: u16 = 0x2000;
    const SQUARE: u16 = 0x4000;
    const TRIANGLE: u16 = 0x8000;

    const STICK_THRESHOLD: i16 = 18000;
    const REPEAT_DELAY_TICKS: u8 = 13;
    const REPEAT_INTERVAL_TICKS: u8 = 4;
    const LIST_ROWS: usize = 7;
    const BROWSER_ROWS: usize = 10;
    const CONFIRM_TIMEOUT: Duration = Duration::from_secs(3);
    const LAUNCH_SPLASH_TICKS: u8 = 8;

    const ORIGIN_FILTERS: &[&str] = &[
        "All", "N64", "GC / Wii", "Xbox", "PS2", "PS1 / PSP", "Nintendo", "PC", "Other",
    ];

    const OSK_ROWS: [[&str; 10]; 4] = [
        ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
        ["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"],
        ["A", "S", "D", "F", "G", "H", "J", "K", "L", "-"],
        ["Z", "X", "C", "V", "B", "N", "M", "SPACE", "DEL", "DONE"],
    ];

    const BG_RGB: (u8, u8, u8) = (13, 21, 28);
    const CARD_RGB: (u8, u8, u8) = (22, 34, 43);

    fn rgb(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    type ReadPad = unsafe extern "system" fn(u32, *mut PadState) -> u32;

    #[repr(C)]
    #[derive(Default)]
    struct PadState {
        packet: u32,
        buttons: u16,
        triggers: [u8; 2],
        sticks: [i16; 4],
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Tab {
        Library,
        MyFiles,
        Discover,
        WebQr,
        Settings,
    }

    impl Tab {
        const ALL: [Tab; 5] = [Tab::Library, Tab::MyFiles, Tab::Discover, Tab::WebQr, Tab::Settings];

        fn next(self) -> Self {
            match self {
                Tab::Library => Tab::MyFiles,
                Tab::MyFiles => Tab::Discover,
                Tab::Discover => Tab::WebQr,
                Tab::WebQr => Tab::Settings,
                Tab::Settings => Tab::Library,
            }
        }

        fn prev(self) -> Self {
            match self {
                Tab::Library => Tab::Settings,
                Tab::MyFiles => Tab::Library,
                Tab::Discover => Tab::MyFiles,
                Tab::WebQr => Tab::Discover,
                Tab::Settings => Tab::WebQr,
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Screen {
        Main,
        SetupWizard,
        GameDetails,
        FileBrowser,
        ScanFolders,
        LaunchResult,
        Launching,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CompatFilter {
        NoPcCompilers,
        VerifiedOnly,
        All,
    }

    impl CompatFilter {
        fn next(self) -> Self {
            match self {
                CompatFilter::NoPcCompilers => CompatFilter::VerifiedOnly,
                CompatFilter::VerifiedOnly => CompatFilter::All,
                CompatFilter::All => CompatFilter::NoPcCompilers,
            }
        }

        fn matches(self, c: Ps5Compat) -> bool {
            match self {
                CompatFilter::NoPcCompilers => !c.is_known_pc_only(),
                CompatFilter::VerifiedOnly => c.is_verified_ps5(),
                CompatFilter::All => true,
            }
        }

        fn label_key(self) -> &'static str {
            match self {
                CompatFilter::NoPcCompilers => "Filter: No PC Compilers",
                CompatFilter::VerifiedOnly => "Filter: Verified PS5",
                CompatFilter::All => "Filter: All Catalog",
            }
        }
    }

    #[derive(Clone)]
    struct DiagnosticModal {
        title: String,
        log_line: String,
        advice: String,
        game_idx: Option<usize>,
        is_pc_only: bool,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DetailTab {
        GameOptions,
        Ps5AndFiles,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BrowserPurpose {
        PickSetupInput,
        AddScanFolder,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PendingConfirm {
        ExitApp,
        UninstallGame,
        ClearShaderCache,
    }

    #[derive(Clone, Copy)]
    enum PsBtn {
        Cross,
        Circle,
        Triangle,
        Square,
    }

    #[derive(Clone, Copy)]
    enum LegendKey {
        Btn(PsBtn),
        Pill(&'static str),
    }

    #[derive(Clone)]
    struct BrowserItem {
        label: String,
        path: PathBuf,
        is_dir: bool,
        size: u64,
        ext_match: bool,
    }

    #[derive(Clone)]
    struct LaunchBanner {
        title: String,
        subtitle: String,
        art_key: String,
    }

    enum PendingHandoff {
        Game(usize),
        PrepareTool(usize),
    }

    #[derive(Default)]
    struct OskState {
        active: bool,
        row: usize,
        col: usize,
    }

    struct AppState {
        tab: Tab,
        screen: Screen,
        ui: UiSettings,
        paths: Vec<String>,
        games: Vec<InstalledGame>,
        lib_idx: usize,

        // Discover catalog & DualSense OSK
        catalog_shared: Arc<Mutex<Vec<CatalogApp>>>,
        catalog_status: Arc<Mutex<String>>,
        catalog_dirty: Arc<std::sync::atomic::AtomicBool>,
        catalog_items: Vec<CatalogApp>,
        filtered_indices: Vec<usize>,
        origin_idx: usize,
        compat_filter: CompatFilter,
        search_query: String,
        sort_alpha: bool,
        disc_idx: usize,
        osk: OskState,

        // From My Files (reverse folder/ROM/ISO/NUP/Xbox matcher)
        local_index_shared: Arc<Mutex<LocalStorageIndex>>,
        local_scan_dirty: Arc<std::sync::atomic::AtomicBool>,
        local_scanning: Arc<std::sync::atomic::AtomicBool>,
        local_index: LocalStorageIndex,
        detected_matches: Vec<DetectedCatalogMatch>,
        my_files_filtered: Vec<usize>,
        my_files_filter: CompatFilter,
        my_files_idx: usize,

        // Full-screen diagnostic / PC-compiler explanation modal (never a silent return to menu!)
        diag_modal: Option<DiagnosticModal>,

        // Guided 3-step Setup Wizard
        wizard_game_idx: usize,
        wizard_row: usize,
        wizard_candidates: Vec<AutoMatchCandidate>,
        wizard_scanned: bool,

        // Two-tab Game Details (Game Options + PS5 & Files)
        detail_game_idx: usize,
        detail_tab: DetailTab,
        detail_row: usize,
        detail_setting_rows: Vec<GameSettingRow>,
        detail_input_target: Option<String>,

        // File browser
        browser_purpose: BrowserPurpose,
        browser_return: Screen,
        browser_highlight_exts: Vec<String>,
        browser_dir: Option<PathBuf>,
        browser_items: Vec<BrowserItem>,
        browser_idx: usize,

        // Scan folders
        folder_idx: usize,

        // Settings
        settings_idx: usize,
        framegen: u8,
        show_fps: bool,
        toasts: bool,
        remote: RemoteInput,
        remote_status: RemoteInputStatus,
        diag_mode: DiagnosticTraceMode,
        storage_line: String,

        // Background services
        installer: InstallManager,
        art: ArtCache,
        web: Option<WebCompanion>,
        qr: Option<QrMatrix>,

        // Input / feedback / lifecycle
        read_pad: Option<ReadPad>,
        prev_buttons: Option<u16>,
        hold_dir: u16,
        hold_ticks: u8,
        poll_ticks: u16,
        confirm: Option<(PendingConfirm, Instant)>,
        status_msg: String,
        launch_banner: Option<LaunchBanner>,
        pending_handoff: Option<PendingHandoff>,
        launch_ticks: u8,
        should_quit: bool,
    }

    impl AppState {
        fn new() -> Self {
            let ui = config::load_ui_settings(&config::ui_settings_file());
            let paths = config::load_or_init_paths(&config::paths_file());
            let games = library::scan_library(&paths);
            let profile = config::runtime_profile_file();
            let framegen = config::read_framegen_setting(&profile);
            let show_fps = config::read_show_fps_setting(&profile);
            let toasts = config::read_toasts_setting(&profile);
            let remote = config::read_remote_input_setting(&profile);
            let remote_status = config::read_remote_input_status().unwrap_or_default();
            let diag_mode = handoff::read_diag_once();

            let cached = catalog::load_cached_catalog();
            let initial_apps = cached.as_ref().map(|c| c.apps.clone()).unwrap_or_default();
            let initial_note = cached
                .as_ref()
                .map(|c| c.status_note.clone())
                .unwrap_or_else(|| "Fetching catalog...".into());

            let catalog_shared = Arc::new(Mutex::new(initial_apps.clone()));
            let catalog_status = Arc::new(Mutex::new(initial_note));
            let catalog_dirty = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let installer = InstallManager::default();
            let web = WebCompanion::start(Arc::clone(&catalog_shared), installer.clone());
            let qr = web.as_ref().and_then(|w| art::encode_qr(&w.qr_url));
            if let Some(w) = &web {
                println!("RecompLauncher-PS5: Web Companion at {} (PIN {})", w.url, w.pin);
            }

            let read_pad = unsafe {
                load_proc("xinput1_4.dll", "XInputGetState")
                    .or_else(|| load_proc("xinput1_3.dll", "XInputGetState"))
                    .map(|addr| std::mem::transmute::<usize, ReadPad>(addr))
            };

            let last_meta = config::take_last_launch_meta();
            let last_exit = config::take_last_exit_report();
            let mut initial_lib_idx = 0usize;
            let (initial_screen, initial_modal, status_msg) = if let Some(meta) = last_meta {
                let gidx = games
                    .iter()
                    .position(|g| g.id.eq_ignore_ascii_case(&meta.game_id))
                    .or_else(|| games.iter().position(|g| g.name.eq_ignore_ascii_case(&meta.game_name)));
                if let Some(pos) = gidx {
                    initial_lib_idx = pos;
                }
                if meta.is_setup_tool {
                    let prep_ok = gidx.is_some_and(|pos| games[pos].is_prepare_done());
                    if prep_ok {
                        let msg = match ui.language {
                            Lang::Pl => format!(
                                "Przygotowanie {} zakonczone! Pliki gotowe — nacisnij X aby uruchomic gre.",
                                meta.game_name
                            ),
                            _ => format!(
                                "{} files prepared! Press X to launch the game now.",
                                meta.game_name
                            ),
                        };
                        (Screen::Main, None, msg)
                    } else {
                        let log_err = last_exit
                            .as_ref()
                            .map(|r| r.log_error.clone())
                            .filter(|s| !s.is_empty())
                            .or_else(config::read_latest_session_error_hint)
                            .unwrap_or_default();
                        let dur = last_exit
                            .as_ref()
                            .map(|r| r.duration_s.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or("?");
                        let modal = build_exit_modal(ui.language, &format!("{} Setup", meta.game_name), dur, &log_err, gidx);
                        (Screen::LaunchResult, Some(modal), String::new())
                    }
                } else if let Some(rep) = last_exit {
                    let modal = build_exit_modal(ui.language, &rep.game, &rep.duration_s, &rep.log_error, gidx);
                    (Screen::LaunchResult, Some(modal), String::new())
                } else {
                    (Screen::Main, None, String::new())
                }
            } else if let Some(rep) = last_exit {
                let clean_name = rep.game.strip_suffix(" Setup").unwrap_or(&rep.game);
                let gidx = games.iter().position(|g| g.name.eq_ignore_ascii_case(clean_name));
                if let Some(pos) = gidx {
                    initial_lib_idx = pos;
                }
                let modal = build_exit_modal(ui.language, &rep.game, &rep.duration_s, &rep.log_error, gidx);
                (Screen::LaunchResult, Some(modal), String::new())
            } else {
                (Screen::Main, None, String::new())
            };

            let mut state = Self {
                tab: if games.is_empty() { Tab::Discover } else { Tab::Library },
                screen: initial_screen,
                ui,
                paths,
                games,
                lib_idx: initial_lib_idx,
                catalog_shared,
                catalog_status,
                catalog_dirty,
                catalog_items: initial_apps,
                filtered_indices: Vec::new(),
                origin_idx: 0,
                compat_filter: CompatFilter::NoPcCompilers,
                search_query: String::new(),
                sort_alpha: false,
                disc_idx: 0,
                osk: OskState::default(),
                local_index_shared: Arc::new(Mutex::new(LocalStorageIndex::default())),
                local_scan_dirty: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                local_scanning: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                local_index: LocalStorageIndex::default(),
                detected_matches: Vec::new(),
                my_files_filtered: Vec::new(),
                my_files_filter: CompatFilter::NoPcCompilers,
                my_files_idx: 0,
                diag_modal: initial_modal,
                wizard_game_idx: 0,
                wizard_row: 0,
                wizard_candidates: Vec::new(),
                wizard_scanned: false,
                detail_game_idx: 0,
                detail_tab: DetailTab::GameOptions,
                detail_row: 0,
                detail_setting_rows: Vec::new(),
                detail_input_target: None,
                browser_purpose: BrowserPurpose::PickSetupInput,
                browser_return: Screen::SetupWizard,
                browser_highlight_exts: Vec::new(),
                browser_dir: None,
                browser_items: Vec::new(),
                browser_idx: 0,
                folder_idx: 0,
                settings_idx: 0,
                framegen,
                show_fps,
                toasts,
                remote,
                remote_status,
                diag_mode,
                storage_line: config::storage_summary_line(),
                installer,
                art: ArtCache::new(CARD_RGB),
                web,
                qr,
                read_pad,
                prev_buttons: None,
                hold_dir: 0,
                hold_ticks: 0,
                poll_ticks: 0,
                confirm: None,
                status_msg,
                launch_banner: None,
                pending_handoff: None,
                launch_ticks: 0,
                should_quit: false,
            };
            state.rebuild_catalog_filter();
            state.spawn_catalog_fetch(false);
            state.spawn_local_files_scan();
            state
        }

        fn spawn_local_files_scan(&self) {
            if self.local_scanning.swap(true, std::sync::atomic::Ordering::AcqRel) {
                return;
            }
            let shared = Arc::clone(&self.local_index_shared);
            let dirty = Arc::clone(&self.local_scan_dirty);
            let scanning = Arc::clone(&self.local_scanning);
            let extra = self.paths.clone();
            thread::spawn(move || {
                let idx = disc::scan_local_storage(&extra);
                if let Ok(mut g) = shared.lock() {
                    *g = idx;
                }
                scanning.store(false, std::sync::atomic::Ordering::Release);
                dirty.store(true, std::sync::atomic::Ordering::Release);
            });
        }

        fn rebuild_my_files_matches(&mut self) {
            self.detected_matches = disc::match_catalog_to_local_copies(&self.catalog_items, &self.local_index);
            let flt = self.my_files_filter;
            self.my_files_filtered = self
                .detected_matches
                .iter()
                .enumerate()
                .filter(|(_, m)| flt.matches(m.compat))
                .map(|(i, _)| i)
                .collect();
            if self.my_files_idx >= self.my_files_filtered.len() {
                self.my_files_idx = self.my_files_filtered.len().saturating_sub(1);
            }
        }

        fn open_pc_only_modal(&mut self, game_idx: usize) {
            let Some(g) = self.games.get(game_idx) else { return };
            let lang = self.lang();
            let prep_reason = g
                .prepare_step()
                .map(|p| {
                    if !p.label.is_empty() {
                        format!("prepare: {}", p.label)
                    } else {
                        format!("prepare: {}", p.program.join(", "))
                    }
                })
                .unwrap_or_else(|| format!("Executable: {}", g.executable_rel));
            let advice = match lang {
                Lang::Pl => "Ta rekompilacja zawiera kompilator kodu PC (np. zig / clang / cmake / ps2x_build), ktory wymaga uruchamiania podprocesow (zablokowane w Wine na PS5).\n\nCo mozesz zrobic:\n• Zbuduj pliki gry raz na PC (folder wynikowy np. extracted/ lub ps2EntryRunner.exe) i skopiuj do folderu gry na PS5.\n• Albo nacisnij Kwadrat, aby odinstalowac ten tytul i wrocic do gier oznaczonych jako PEWNE NA PS5.".into(),
                _ => "This recompilation ships a PC code compiler (e.g. zig / clang / cmake / ps2x_build) which spawns child processes (unsupported in PS5 Wine).\n\nWhat you can do:\n• Run its one-time preparation once on a PC and copy the resulting folder back to PS5.\n• Or press Square to uninstall it cleanly and pick a PS5 VERIFIED title instead.".into(),
            };
            self.diag_modal = Some(DiagnosticModal {
                title: format!("{} — {}", g.name, tr(lang, "PC COMPILER")),
                log_line: prep_reason,
                advice,
                game_idx: Some(game_idx),
                is_pc_only: true,
            });
            self.screen = Screen::LaunchResult;
        }

        fn lang(&self) -> Lang {
            self.ui.language
        }

        fn spawn_catalog_fetch(&self, force: bool) {
            let shared = Arc::clone(&self.catalog_shared);
            let status = Arc::clone(&self.catalog_status);
            let dirty = Arc::clone(&self.catalog_dirty);
            if let Ok(mut st) = status.lock() {
                *st = "Refreshing recomplauncher.com...".into();
            }
            thread::spawn(move || {
                match catalog::fetch_catalog(force) {
                    Ok(snap) => {
                        let count = snap.apps.len();
                        if let Ok(mut guard) = shared.lock() {
                            *guard = snap.apps;
                        }
                        if let Ok(mut st) = status.lock() {
                            *st = format!("{} ({count})", snap.status_note);
                        }
                    }
                    Err(e) => {
                        if let Ok(mut st) = status.lock() {
                            *st = e;
                        }
                    }
                }
                dirty.store(true, std::sync::atomic::Ordering::Release);
            });
        }

        fn reload_library(&mut self) {
            self.paths = config::load_or_init_paths(&config::paths_file());
            self.games = library::scan_library(&self.paths);
            if self.lib_idx >= self.games.len() {
                self.lib_idx = self.games.len().saturating_sub(1);
            }
            if self.detail_game_idx >= self.games.len() {
                self.detail_game_idx = self.games.len().saturating_sub(1);
            }
            if self.wizard_game_idx >= self.games.len() {
                self.wizard_game_idx = self.games.len().saturating_sub(1);
            }
            self.storage_line = config::storage_summary_line();
        }

        fn rebuild_catalog_filter(&mut self) {
            let origin = ORIGIN_FILTERS[self.origin_idx];
            let q = self.search_query.trim().to_ascii_lowercase();
            let flt = self.compat_filter;
            let mut indices: Vec<usize> = self
                .catalog_items
                .iter()
                .enumerate()
                .filter(|(_, a)| {
                    let compat_ok = flt.matches(a.ps5_compat());
                    let origin_ok = origin == "All" || a.origin_bucket() == origin;
                    let q_ok = q.is_empty()
                        || a.display_name().to_ascii_lowercase().contains(&q)
                        || a.origin.to_ascii_lowercase().contains(&q)
                        || a.blurb.to_ascii_lowercase().contains(&q)
                        || a.id.to_ascii_lowercase().contains(&q);
                    compat_ok && origin_ok && q_ok
                })
                .map(|(i, _)| i)
                .collect();

            if self.sort_alpha {
                indices.sort_by(|&a, &b| {
                    self.catalog_items[a]
                        .display_name()
                        .to_ascii_lowercase()
                        .cmp(&self.catalog_items[b].display_name().to_ascii_lowercase())
                });
            } else {
                indices.sort_by(|&a, &b| {
                    self.catalog_items[b]
                        .downloads
                        .cmp(&self.catalog_items[a].downloads)
                        .then_with(|| self.catalog_items[b].stars.cmp(&self.catalog_items[a].stars))
                });
            }
            self.filtered_indices = indices;
            if self.disc_idx >= self.filtered_indices.len() {
                self.disc_idx = self.filtered_indices.len().saturating_sub(1);
            }
        }

        fn is_installed_app(&self, app_id: &str) -> Option<usize> {
            self.games.iter().position(|g| g.id.eq_ignore_ascii_case(app_id))
        }

        fn has_update(&self, game: &InstalledGame) -> Option<&CatalogApp> {
            let cat = self.catalog_items.iter().find(|a| a.id.eq_ignore_ascii_case(&game.id))?;
            if !cat.version.trim().is_empty()
                && !game.version.trim().is_empty()
                && !cat.version.eq_ignore_ascii_case(&game.version)
                && game.version != "local"
            {
                Some(cat)
            } else {
                None
            }
        }

        fn check_confirm(&mut self, kind: PendingConfirm, prompt: &str) -> bool {
            let now = Instant::now();
            if let Some((prev, at)) = self.confirm {
                if prev == kind && now.duration_since(at) <= CONFIRM_TIMEOUT {
                    self.confirm = None;
                    return true;
                }
            }
            self.confirm = Some((kind, now));
            self.status_msg = prompt.to_owned();
            false
        }

        fn active_wizard_input(&self) -> Option<SetupInput> {
            let g = self.games.get(self.wizard_game_idx)?;
            let inputs = g.setup_inputs();
            if let Some(missing) = inputs
                .iter()
                .find(|inp| matches!(g.input_status(inp), InputState::Missing))
            {
                return Some(missing.clone());
            }
            inputs.into_iter().next()
        }

        fn run_wizard_autoscan(&mut self) {
            let Some(g) = self.games.get(self.wizard_game_idx) else {
                self.wizard_candidates.clear();
                self.wizard_scanned = true;
                return;
            };
            if let Some(inp) = self.active_wizard_input() {
                let spec = g.match_spec_for(&inp);
                self.wizard_candidates = disc::auto_scan_storage(&spec);
            } else {
                self.wizard_candidates.clear();
            }
            self.wizard_scanned = true;
            self.wizard_row = 0;
        }

        fn open_setup_wizard(&mut self, game_idx: usize) {
            if game_idx >= self.games.len() {
                return;
            }
            self.wizard_game_idx = game_idx;
            self.wizard_row = 0;
            self.wizard_candidates.clear();
            self.wizard_scanned = false;
            self.screen = Screen::SetupWizard;
            if self.games[game_idx].needs_setup() {
                self.run_wizard_autoscan();
            }
        }

        fn open_game_details(&mut self, game_idx: usize) {
            if game_idx >= self.games.len() {
                return;
            }
            self.detail_game_idx = game_idx;
            self.detail_setting_rows = game_settings::load_game_setting_rows(&self.games[game_idx]);
            self.detail_tab = if self.detail_setting_rows.is_empty() {
                DetailTab::Ps5AndFiles
            } else {
                DetailTab::GameOptions
            };
            self.detail_row = 0;
            self.screen = Screen::GameDetails;
        }

        fn open_browser(
            &mut self,
            purpose: BrowserPurpose,
            return_screen: Screen,
            highlight_exts: Vec<String>,
            start_dir: Option<PathBuf>,
        ) {
            self.browser_purpose = purpose;
            self.browser_return = return_screen;
            self.browser_highlight_exts = highlight_exts;
            self.browser_dir = start_dir;
            self.refresh_browser();
            self.screen = Screen::FileBrowser;
        }

        fn refresh_browser(&mut self) {
            self.browser_items.clear();
            let lang = self.lang();
            if let Some(dir) = &self.browser_dir {
                let parent = dir.parent().map(Path::to_path_buf);
                self.browser_items.push(BrowserItem {
                    label: ".. (Up)".into(),
                    path: parent.unwrap_or_default(),
                    is_dir: true,
                    size: 0,
                    ext_match: false,
                });
                if self.browser_purpose == BrowserPurpose::AddScanFolder {
                    self.browser_items.push(BrowserItem {
                        label: format!("[+] Select THIS folder: {}", dir.display()),
                        path: dir.clone(),
                        is_dir: false,
                        size: 0,
                        ext_match: true,
                    });
                } else if self.browser_purpose == BrowserPurpose::PickSetupInput {
                    self.browser_items.push(BrowserItem {
                        label: format!("[+] Use THIS folder: {}", dir.display()),
                        path: dir.clone(),
                        is_dir: false,
                        size: 0,
                        ext_match: false,
                    });
                }
                if let Ok(rd) = fs::read_dir(dir) {
                    let mut entries: Vec<BrowserItem> = rd
                        .flatten()
                        .filter_map(|e| {
                            let p = e.path();
                            let meta = e.metadata().ok()?;
                            let name = e.file_name().to_string_lossy().into_owned();
                            if name.starts_with('.') {
                                return None;
                            }
                            if self.browser_purpose == BrowserPurpose::AddScanFolder && !meta.is_dir() {
                                return None;
                            }
                            let ext = p
                                .extension()
                                .map(|x| x.to_string_lossy().to_ascii_lowercase())
                                .unwrap_or_default();
                            let ext_match = !meta.is_dir()
                                && if !self.browser_highlight_exts.is_empty() {
                                    self.browser_highlight_exts
                                        .iter()
                                        .any(|want| want.eq_ignore_ascii_case(&ext))
                                } else {
                                    matches!(
                                        ext.as_str(),
                                        "iso" | "xiso" | "z64" | "n64" | "v64" | "gcm" | "rvz"
                                            | "wbfs" | "chd" | "cue" | "bin" | "wad" | "pk3" | "zip"
                                    )
                                };
                            Some(BrowserItem {
                                label: name,
                                path: p,
                                is_dir: meta.is_dir(),
                                size: if meta.is_file() { meta.len() } else { 0 },
                                ext_match,
                            })
                        })
                        .collect();
                    entries.sort_by(|a, b| {
                        b.is_dir
                            .cmp(&a.is_dir)
                            .then_with(|| b.ext_match.cmp(&a.ext_match))
                            .then_with(|| a.label.to_ascii_lowercase().cmp(&b.label.to_ascii_lowercase()))
                    });
                    self.browser_items.extend(entries);
                }
            } else {
                let uploads = config::uploads_dir();
                let drives: [(&str, PathBuf); 5] = match lang {
                    Lang::Pl => [
                        ("Pendrive USB  (E:\\  /mnt/usb0)", PathBuf::from(r"E:\")),
                        ("Dysk zewnetrzny USB / NVMe  (D:\\  /mnt/ext1)", PathBuf::from(r"D:\")),
                        ("Pliki wyslane z telefonu  (Panel WWW)", uploads),
                        ("Pamiec wewnetrzna PS5  (F:\\  /data)", PathBuf::from(r"F:\")),
                        ("Folder aplikacji  (C:\\RecompLauncher)", PathBuf::from(r"C:\RecompLauncher")),
                    ],
                    _ => [
                        ("USB Pendrive  (E:\\  /mnt/usb0)", PathBuf::from(r"E:\")),
                        ("External USB / NVMe Drive  (D:\\  /mnt/ext1)", PathBuf::from(r"D:\")),
                        ("Phone Uploads  (Web Companion)", uploads),
                        ("PS5 Internal Storage  (F:\\  /data)", PathBuf::from(r"F:\")),
                        ("App Storage  (C:\\RecompLauncher)", PathBuf::from(r"C:\RecompLauncher")),
                    ],
                };
                for (label, p) in drives {
                    if p.is_dir() {
                        self.browser_items.push(BrowserItem {
                            label: label.into(),
                            path: p,
                            is_dir: true,
                            size: 0,
                            ext_match: false,
                        });
                    }
                }
            }
            self.browser_idx = 0;
        }

        fn place_input_and_report(&mut self, game_idx: usize, inp_id: &str, src: &Path) {
            let lang = self.lang();
            if let Some(g) = self.games.get(game_idx).cloned() {
                if let Some(inp) = g.setup_inputs().into_iter().find(|i| i.id == inp_id) {
                    match self.installer.start_place_input(g, inp, src.to_path_buf()) {
                        Ok(()) => {
                            self.status_msg = match lang {
                                Lang::Pl => "Kopiowanie / rozpakowywanie pliku gry w tle (L2+R2 aby anulowac)...".into(),
                                _ => "Copying / unpacking game file in background (L2+R2 to cancel)...".into(),
                            };
                        }
                        Err(e) => self.status_msg = e,
                    }
                }
            }
        }

        fn begin_launch(&mut self, handoff_kind: PendingHandoff) {
            let (title, subtitle, art_key) = match &handoff_kind {
                PendingHandoff::Game(idx) => {
                    let Some(g) = self.games.get(*idx) else { return };
                    let ctrl = g.input_mode.resolve(g.pe_info.has_gamepad_api).label_key();
                    (
                        g.name.clone(),
                        format!(
                            "{}  ·  {}  ·  {}",
                            g.pe_info.arch_badge(),
                            g.pe_info.api_badge(),
                            tr(self.lang(), ctrl)
                        ),
                        g.art_key(),
                    )
                }
                PendingHandoff::PrepareTool(idx) => {
                    let Some(g) = self.games.get(*idx) else { return };
                    (
                        format!("{} — {}", g.name, tr(self.lang(), "Setup Wizard")),
                        "PS5 Automatic File Preparation".into(),
                        g.art_key(),
                    )
                }
            };
            self.launch_banner = Some(LaunchBanner {
                title,
                subtitle,
                art_key,
            });
            self.pending_handoff = Some(handoff_kind);
            self.launch_ticks = LAUNCH_SPLASH_TICKS;
            self.screen = Screen::Launching;
        }

        fn execute_pending_handoff(&mut self, hwnd: HWND) {
            let Some(kind) = self.pending_handoff.take() else {
                self.screen = Screen::Main;
                return;
            };
            let result = match kind {
                PendingHandoff::Game(idx) => {
                    if let Some(g) = self.games.get(idx) {
                        let (exe, work_dir, args, env_pairs) = g.resolve_launch_plan();
                        if !exe.is_file() {
                            Err(format!("Executable missing: {}", exe.display()))
                        } else {
                            let req = HandoffRequest {
                                display_name: &g.name,
                                exe_path: &exe,
                                work_dir: Some(&work_dir),
                                arguments: args.as_deref(),
                                extra_env: &env_pairs,
                                input_mode: g.input_mode,
                                graphics_override: g.graphics_override,
                                is_setup_tool: false,
                            };
                            config::save_last_launch_meta(&g.id, &g.name, false);
                            handoff::write_game_handoff(&req).map(|_| ())
                        }
                    } else {
                        Err("Selected game not found".into())
                    }
                }
                PendingHandoff::PrepareTool(idx) => {
                    if let Some(g) = self.games.get_mut(idx) {
                        let has_done_marker = g
                            .prepare_step()
                            .is_some_and(|p| !p.done.is_empty());
                        if !has_done_marker {
                            g.prepare_completed = true;
                        }
                        g.discovered_local = false;
                        let _ = library::upsert_installed_game(g.clone());
                        g.resolve_prepare_plan().and_then(|(exe, work_dir, args, env_pairs)| {
                            let title = format!("{} Setup", g.name);
                            let req = HandoffRequest {
                                display_name: &title,
                                exe_path: &exe,
                                work_dir: Some(&work_dir),
                                arguments: args.as_deref(),
                                extra_env: &env_pairs,
                                input_mode: handoff::PcInputMode::MouseKeyboard,
                                graphics_override: handoff::GraphicsOverride::Auto,
                                is_setup_tool: true,
                            };
                            config::save_last_launch_meta(&g.id, &g.name, true);
                            handoff::write_game_handoff(&req).map(|_| ())
                        })
                    } else {
                        Err("Selected game not found".into())
                    }
                }
            };

            match result {
                Ok(()) => {
                    self.should_quit = true;
                    unsafe { DestroyWindow(hwnd) };
                }
                Err(e) => {
                    self.status_msg = e;
                    self.screen = Screen::Main;
                }
            }
        }

        fn handle_button(&mut self, btn: u16, hwnd: HWND) {
            if self.screen == Screen::Launching {
                return;
            }
            if let Some((_, at)) = self.confirm {
                if Instant::now().duration_since(at) > CONFIRM_TIMEOUT {
                    self.confirm = None;
                }
            }

            match self.screen {
                Screen::Main => self.handle_main_button(btn, hwnd),
                Screen::SetupWizard => self.handle_wizard_button(btn),
                Screen::GameDetails => self.handle_detail_button(btn),
                Screen::FileBrowser => self.handle_browser_button(btn),
                Screen::ScanFolders => self.handle_folders_button(btn),
                Screen::LaunchResult => self.handle_launch_result_button(btn),
                Screen::Launching => {}
            }
        }

        fn handle_launch_result_button(&mut self, btn: u16) {
            if btn & CIRCLE != 0 {
                self.diag_modal = None;
                self.screen = Screen::Main;
                self.tab = Tab::Library;
                return;
            }
            let Some(modal) = self.diag_modal.clone() else {
                self.screen = Screen::Main;
                return;
            };
            if btn & CROSS != 0 && !modal.is_pc_only {
                if let Some(gidx) = modal.game_idx {
                    if gidx < self.games.len() {
                        self.diag_modal = None;
                        self.open_game_details(gidx);
                        return;
                    }
                }
            }
            if btn & SQUARE != 0 {
                if let Some(gidx) = modal.game_idx {
                    if let Some(target) = self.games.get(gidx).cloned() {
                        match library::uninstall_game(&target, self.ui.auto_backup_saves) {
                            Ok(()) => {
                                self.status_msg = format!("Uninstalled {}.", target.name);
                                self.reload_library();
                                self.diag_modal = None;
                                self.screen = Screen::Main;
                                self.tab = Tab::Library;
                            }
                            Err(e) => self.status_msg = e,
                        }
                    }
                }
            }
        }

        fn handle_main_button(&mut self, btn: u16, hwnd: HWND) {
            if self.tab == Tab::Discover && self.osk.active {
                self.handle_osk_button(btn);
                return;
            }

            if btn & R1 != 0 {
                self.tab = self.tab.next();
                self.confirm = None;
                return;
            }
            if btn & L1 != 0 {
                self.tab = self.tab.prev();
                self.confirm = None;
                return;
            }
            if btn & CROSS != 0 {
                if let Some((PendingConfirm::ExitApp, at)) = self.confirm {
                    if Instant::now().duration_since(at) <= CONFIRM_TIMEOUT {
                        self.confirm = None;
                        self.should_quit = true;
                        unsafe { DestroyWindow(hwnd) };
                        return;
                    }
                }
            }
            if btn & CIRCLE != 0 {
                if self.tab == Tab::Discover && !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.rebuild_catalog_filter();
                    return;
                }
                let prompt = tr(self.lang(), "Confirm Exit? Press X again");
                self.confirm = Some((PendingConfirm::ExitApp, Instant::now()));
                self.status_msg = prompt.to_owned();
                return;
            }

            match self.tab {
                Tab::Library => self.handle_library_tab(btn),
                Tab::MyFiles => self.handle_my_files_tab(btn),
                Tab::Discover => self.handle_discover_tab(btn),
                Tab::WebQr => {
                    if btn & TRIANGLE != 0 {
                        self.reload_library();
                        self.spawn_catalog_fetch(true);
                        self.spawn_local_files_scan();
                        self.status_msg = match self.lang() {
                            Lang::Pl => "Odswiezono biblioteke, dyski i katalog.".into(),
                            _ => "Refreshed library, storage, and catalog.".into(),
                        };
                    }
                }
                Tab::Settings => self.handle_settings_tab(btn, hwnd),
            }
        }

        fn handle_my_files_tab(&mut self, btn: u16) {
            if btn & TRIANGLE != 0 {
                self.spawn_local_files_scan();
                self.status_msg = tr(self.lang(), "Scanning USB & PS5 drives...").to_owned();
                return;
            }
            if btn & SQUARE != 0 {
                self.my_files_filter = self.my_files_filter.next();
                self.my_files_idx = 0;
                self.rebuild_my_files_matches();
                self.status_msg = tr(self.lang(), self.my_files_filter.label_key()).to_owned();
                return;
            }
            if self.my_files_filtered.is_empty() {
                return;
            }
            if btn & UP != 0 {
                self.my_files_idx = if self.my_files_idx == 0 {
                    self.my_files_filtered.len() - 1
                } else {
                    self.my_files_idx - 1
                };
            } else if btn & DOWN != 0 {
                self.my_files_idx = (self.my_files_idx + 1) % self.my_files_filtered.len();
            } else if btn & LEFT != 0 {
                self.my_files_idx = self.my_files_idx.saturating_sub(LIST_ROWS);
            } else if btn & RIGHT != 0 {
                self.my_files_idx = (self.my_files_idx + LIST_ROWS).min(self.my_files_filtered.len() - 1);
            } else if btn & CROSS != 0 {
                let m = self.detected_matches[self.my_files_filtered[self.my_files_idx]].clone();
                let app = self.catalog_items[m.app_idx].clone();
                if let Some(lib_pos) = self.is_installed_app(&app.id) {
                    if self.games[lib_pos].needs_pc_build() {
                        self.open_pc_only_modal(lib_pos);
                        return;
                    }
                    if self.games[lib_pos].needs_setup() {
                        if let Err(e) = self.installer.start_auto_link(
                            self.games[lib_pos].clone(),
                            m.matched_copy.clone(),
                            m.matched_keys.clone(),
                        ) {
                            self.status_msg = e;
                        } else {
                            self.status_msg = match self.lang() {
                                Lang::Pl => format!("Podlaczanie {} w tle (L2+R2 aby anulowac)...", m.matched_copy_name),
                                _ => format!("Linking {} in background (L2+R2 to cancel)...", m.matched_copy_name),
                            };
                        }
                        return;
                    }
                    self.lib_idx = lib_pos;
                    if self.games[lib_pos].needs_prepare() {
                        self.open_setup_wizard(lib_pos);
                    } else {
                        self.tab = Tab::Library;
                    }
                    return;
                }
                if self.installer.is_busy() {
                    self.status_msg = match self.lang() {
                        Lang::Pl => "Trwa juz pobieranie lub kopiowanie pliku (L2+R2 aby anulowac).".into(),
                        _ => "A download or file copy is already in progress (L2+R2 to cancel).".into(),
                    };
                    return;
                }
                match self.installer.start_install_with_autolink(
                    app.clone(),
                    PathBuf::from(&self.ui.install_root),
                    self.ui.auto_backup_saves,
                    Some((m.matched_copy.clone(), m.matched_keys.clone())),
                ) {
                    Ok(()) => {
                        self.status_msg = match self.lang() {
                            Lang::Pl => format!("Pobieranie {} (automatycznie podlaczy {})...", app.display_name(), m.matched_copy_name),
                            _ => format!("Installing {} (will auto-link {})...", app.display_name(), m.matched_copy_name),
                        };
                    }
                    Err(e) => self.status_msg = e,
                }
            }
        }

        fn handle_osk_button(&mut self, btn: u16) {
            if btn & CIRCLE != 0 || btn & TRIANGLE != 0 || btn & START != 0 {
                self.osk.active = false;
                return;
            }
            if btn & UP != 0 {
                self.osk.row = if self.osk.row == 0 { 3 } else { self.osk.row - 1 };
                return;
            }
            if btn & DOWN != 0 {
                self.osk.row = (self.osk.row + 1) % 4;
                return;
            }
            if btn & LEFT != 0 {
                self.osk.col = if self.osk.col == 0 { 9 } else { self.osk.col - 1 };
                return;
            }
            if btn & RIGHT != 0 {
                self.osk.col = (self.osk.col + 1) % 10;
                return;
            }
            if btn & SQUARE != 0 {
                self.search_query.pop();
                self.disc_idx = 0;
                self.rebuild_catalog_filter();
                return;
            }
            if btn & R2 != 0 {
                if self.search_query.len() < 36 {
                    self.search_query.push(' ');
                    self.disc_idx = 0;
                    self.rebuild_catalog_filter();
                }
                return;
            }
            if btn & L2 != 0 {
                self.search_query.clear();
                self.disc_idx = 0;
                self.rebuild_catalog_filter();
                return;
            }
            if btn & CROSS != 0 {
                let key = OSK_ROWS[self.osk.row][self.osk.col];
                match key {
                    "DONE" => {
                        self.osk.active = false;
                    }
                    "DEL" => {
                        self.search_query.pop();
                        self.disc_idx = 0;
                        self.rebuild_catalog_filter();
                    }
                    "SPACE" => {
                        if self.search_query.len() < 36 {
                            self.search_query.push(' ');
                            self.disc_idx = 0;
                            self.rebuild_catalog_filter();
                        }
                    }
                    ch => {
                        if self.search_query.len() < 36 {
                            self.search_query.push_str(&ch.to_ascii_lowercase());
                            self.disc_idx = 0;
                            self.rebuild_catalog_filter();
                        }
                    }
                }
            }
        }

        fn handle_library_tab(&mut self, btn: u16) {
            if self.games.is_empty() {
                if btn & CROSS != 0 {
                    self.tab = Tab::Discover;
                }
                return;
            }
            if btn & UP != 0 {
                self.lib_idx = if self.lib_idx == 0 { self.games.len() - 1 } else { self.lib_idx - 1 };
            } else if btn & DOWN != 0 {
                self.lib_idx = (self.lib_idx + 1) % self.games.len();
            } else if btn & CROSS != 0 {
                if self.games[self.lib_idx].needs_pc_build() {
                    self.open_pc_only_modal(self.lib_idx);
                } else if self.games[self.lib_idx].needs_setup() || self.games[self.lib_idx].needs_prepare() {
                    self.open_setup_wizard(self.lib_idx);
                } else {
                    self.begin_launch(PendingHandoff::Game(self.lib_idx));
                }
            } else if btn & TRIANGLE != 0 || btn & START != 0 {
                self.open_game_details(self.lib_idx);
            } else if btn & SQUARE != 0 {
                let g = &mut self.games[self.lib_idx];
                g.favorite = !g.favorite;
                g.discovered_local = false;
                let _ = library::upsert_installed_game(g.clone());
                let id = g.id.clone();
                self.reload_library();
                if let Some(pos) = self.games.iter().position(|x| x.id == id) {
                    self.lib_idx = pos;
                }
            }
        }

        fn handle_discover_tab(&mut self, btn: u16) {
            if btn & R2 != 0 {
                self.origin_idx = (self.origin_idx + 1) % ORIGIN_FILTERS.len();
                self.disc_idx = 0;
                self.rebuild_catalog_filter();
                return;
            }
            if btn & L2 != 0 {
                self.origin_idx = if self.origin_idx == 0 {
                    ORIGIN_FILTERS.len() - 1
                } else {
                    self.origin_idx - 1
                };
                self.disc_idx = 0;
                self.rebuild_catalog_filter();
                return;
            }
            if btn & TRIANGLE != 0 {
                self.osk.active = true;
                return;
            }
            if btn & SQUARE != 0 {
                self.compat_filter = self.compat_filter.next();
                self.disc_idx = 0;
                self.rebuild_catalog_filter();
                self.status_msg = tr(self.lang(), self.compat_filter.label_key()).to_owned();
                return;
            }
            if btn & START != 0 {
                self.sort_alpha = !self.sort_alpha;
                self.rebuild_catalog_filter();
                self.status_msg = if self.sort_alpha {
                    tr(self.lang(), "Sort: A-Z").to_owned()
                } else {
                    tr(self.lang(), "Sort: Popular").to_owned()
                };
                return;
            }
            if self.filtered_indices.is_empty() {
                return;
            }
            if btn & UP != 0 {
                self.disc_idx = if self.disc_idx == 0 {
                    self.filtered_indices.len() - 1
                } else {
                    self.disc_idx - 1
                };
            } else if btn & DOWN != 0 {
                self.disc_idx = (self.disc_idx + 1) % self.filtered_indices.len();
            } else if btn & LEFT != 0 {
                self.disc_idx = self.disc_idx.saturating_sub(LIST_ROWS);
            } else if btn & RIGHT != 0 {
                self.disc_idx = (self.disc_idx + LIST_ROWS).min(self.filtered_indices.len() - 1);
            } else if btn & CROSS != 0 {
                let app = self.catalog_items[self.filtered_indices[self.disc_idx]].clone();
                if let Some(lib_pos) = self.is_installed_app(&app.id) {
                    self.lib_idx = lib_pos;
                    self.tab = Tab::Library;
                    return;
                }
                if self.installer.is_busy() {
                    self.status_msg = match self.lang() {
                        Lang::Pl => "Trwa juz pobieranie innej gry.".into(),
                        _ => "An installation is already in progress.".into(),
                    };
                    return;
                }
                let auto_match = self.detected_matches.iter().find(|m| {
                    self.catalog_items
                        .get(m.app_idx)
                        .is_some_and(|a| a.id.eq_ignore_ascii_case(&app.id))
                }).map(|m| (m.matched_copy.clone(), m.matched_keys.clone()));
                match self.installer.start_install_with_autolink(
                    app.clone(),
                    PathBuf::from(&self.ui.install_root),
                    self.ui.auto_backup_saves,
                    auto_match,
                ) {
                    Ok(()) => {
                        self.status_msg = match self.lang() {
                            Lang::Pl => format!("Pobieranie i instalacja: {}...", app.display_name()),
                            _ => format!("Installing {}...", app.display_name()),
                        };
                    }
                    Err(e) => self.status_msg = e,
                }
            }
        }

        fn wizard_rows_count(&self) -> usize {
            let Some(g) = self.games.get(self.wizard_game_idx) else {
                return 0;
            };
            if g.needs_setup() {
                let shown_matches = self.wizard_candidates.len().min(4);
                shown_matches + 3
            } else if g.needs_prepare() {
                3
            } else if !g.setup_inputs().is_empty() {
                4
            } else {
                3
            }
        }

        fn handle_wizard_button(&mut self, btn: u16) {
            if btn & CIRCLE != 0 {
                self.screen = Screen::Main;
                self.tab = Tab::Library;
                return;
            }
            let total = self.wizard_rows_count();
            if total == 0 {
                self.screen = Screen::Main;
                return;
            }
            if btn & UP != 0 {
                self.wizard_row = if self.wizard_row == 0 { total - 1 } else { self.wizard_row - 1 };
                return;
            }
            if btn & DOWN != 0 {
                self.wizard_row = (self.wizard_row + 1) % total;
                return;
            }
            if btn & CROSS == 0 {
                return;
            }

            let Some(g) = self.games.get(self.wizard_game_idx).cloned() else {
                self.screen = Screen::Main;
                return;
            };
            if g.needs_setup() {
                let shown = self.wizard_candidates.len().min(4);
                if self.wizard_row < shown {
                    let cand = self.wizard_candidates[self.wizard_row].clone();
                    if let Some(inp) = self.active_wizard_input() {
                        self.place_input_and_report(self.wizard_game_idx, &inp.id, &cand.path);
                        self.wizard_row = 0;
                        if self.games.get(self.wizard_game_idx).is_some_and(|x| x.needs_setup()) {
                            self.run_wizard_autoscan();
                        }
                    }
                } else {
                    match self.wizard_row - shown {
                        0 => {
                            self.run_wizard_autoscan();
                            let found = self.wizard_candidates.len();
                            self.status_msg = match self.lang() {
                                Lang::Pl => format!("Przeskanowano USB/PS5: znaleziono {found} pasujacych plikow."),
                                _ => format!("Scanned USB & PS5 storage: {found} matching file(s) found."),
                            };
                        }
                        1 => {
                            if let Some(inp) = self.active_wizard_input() {
                                self.detail_game_idx = self.wizard_game_idx;
                                self.detail_input_target = Some(inp.id.clone());
                                self.open_browser(
                                    BrowserPurpose::PickSetupInput,
                                    Screen::SetupWizard,
                                    inp.extensions,
                                    None,
                                );
                            }
                        }
                        _ => {
                            self.screen = Screen::Main;
                            self.tab = Tab::WebQr;
                        }
                    }
                }
            } else if g.needs_prepare() {
                match self.wizard_row {
                    0 => {
                        self.begin_launch(PendingHandoff::PrepareTool(self.wizard_game_idx));
                    }
                    1 => {
                        if let Some(inp) = self.active_wizard_input() {
                            self.detail_game_idx = self.wizard_game_idx;
                            self.detail_input_target = Some(inp.id.clone());
                            self.open_browser(
                                BrowserPurpose::PickSetupInput,
                                Screen::SetupWizard,
                                inp.extensions,
                                None,
                            );
                        }
                    }
                    _ => {
                        self.screen = Screen::Main;
                        self.tab = Tab::Library;
                    }
                }
            } else {
                let has_inputs = !g.setup_inputs().is_empty();
                match self.wizard_row {
                    0 => self.begin_launch(PendingHandoff::Game(self.wizard_game_idx)),
                    1 => self.open_game_details(self.wizard_game_idx),
                    2 if has_inputs => {
                        if let Some(inp) = self.active_wizard_input() {
                            self.detail_game_idx = self.wizard_game_idx;
                            self.detail_input_target = Some(inp.id.clone());
                            self.open_browser(
                                BrowserPurpose::PickSetupInput,
                                Screen::SetupWizard,
                                inp.extensions,
                                None,
                            );
                        }
                    }
                    _ => {
                        self.screen = Screen::Main;
                        self.tab = Tab::Library;
                    }
                }
            }
        }

        fn handle_settings_tab(&mut self, btn: u16, hwnd: HWND) {
            const SETTINGS_ROWS: usize = 11;
            if btn & UP != 0 {
                self.settings_idx = if self.settings_idx == 0 {
                    SETTINGS_ROWS - 1
                } else {
                    self.settings_idx - 1
                };
                return;
            }
            if btn & DOWN != 0 {
                self.settings_idx = (self.settings_idx + 1) % SETTINGS_ROWS;
                return;
            }
            let delta: i32 = if btn & RIGHT != 0 || btn & CROSS != 0 {
                1
            } else if btn & LEFT != 0 {
                -1
            } else {
                0
            };
            if delta == 0 {
                return;
            }

            let prof = config::runtime_profile_file();
            match self.settings_idx {
                0 => {
                    self.ui.language = if delta > 0 {
                        self.ui.language.next()
                    } else {
                        self.ui.language.prev()
                    };
                    let _ = config::save_ui_settings(&config::ui_settings_file(), &self.ui);
                }
                1 => {
                    let roots = config::candidate_install_roots();
                    if !roots.is_empty() {
                        let cur = roots
                            .iter()
                            .position(|r| r.eq_ignore_ascii_case(&self.ui.install_root))
                            .unwrap_or(0);
                        let next = if delta > 0 {
                            (cur + 1) % roots.len()
                        } else if cur == 0 {
                            roots.len() - 1
                        } else {
                            cur - 1
                        };
                        self.ui.install_root = roots[next].clone();
                        let _ = config::save_ui_settings(&config::ui_settings_file(), &self.ui);
                    }
                }
                2 => {
                    self.ui.auto_backup_saves = !self.ui.auto_backup_saves;
                    let _ = config::save_ui_settings(&config::ui_settings_file(), &self.ui);
                }
                3 => {
                    const FGS: [u8; 4] = [0, 2, 3, 4];
                    let pos = FGS.iter().position(|&v| v == self.framegen).unwrap_or(0);
                    let next = if delta > 0 { (pos + 1) % 4 } else { (pos + 3) % 4 };
                    self.framegen = FGS[next];
                    let _ = config::write_framegen_setting(&prof, self.framegen);
                }
                4 => {
                    self.show_fps = !self.show_fps;
                    let _ = config::write_show_fps_setting(&prof, self.show_fps);
                }
                5 => {
                    self.toasts = !self.toasts;
                    let _ = config::write_toasts_setting(&prof, self.toasts);
                }
                6 => {
                    self.remote = if delta > 0 {
                        self.remote.next()
                    } else {
                        self.remote.prev()
                    };
                    let _ = config::write_remote_input_setting(&prof, self.remote);
                }
                7 => {
                    self.diag_mode = if delta > 0 {
                        self.diag_mode.next()
                    } else {
                        self.diag_mode.prev()
                    };
                    let _ = handoff::write_diag_once(self.diag_mode);
                }
                8 if btn & CROSS != 0 => {
                    self.folder_idx = 0;
                    self.screen = Screen::ScanFolders;
                }
                9 if btn & CROSS != 0 => {
                    if self.check_confirm(
                        PendingConfirm::ClearShaderCache,
                        "Clear all shader caches? Press X again to confirm.",
                    ) {
                        let (files, bytes) = config::clear_shader_cache();
                        self.status_msg = format!(
                            "Cleared {files} cache file(s) ({}).",
                            config::format_bytes_human(bytes)
                        );
                    }
                }
                10 if btn & CROSS != 0 => {
                    let _ = config::request_app_restart();
                    self.should_quit = true;
                    unsafe { DestroyWindow(hwnd) };
                }
                _ => {}
            }
        }

        fn handle_detail_button(&mut self, btn: u16) {
            if btn & CIRCLE != 0 {
                self.screen = Screen::Main;
                self.confirm = None;
                return;
            }
            if btn & (L1 | R1 | L2 | R2) != 0 {
                self.detail_tab = match self.detail_tab {
                    DetailTab::GameOptions => DetailTab::Ps5AndFiles,
                    DetailTab::Ps5AndFiles => DetailTab::GameOptions,
                };
                self.detail_row = 0;
                self.confirm = None;
                return;
            }

            match self.detail_tab {
                DetailTab::GameOptions => self.handle_detail_game_options(btn),
                DetailTab::Ps5AndFiles => self.handle_detail_ps5_files(btn),
            }
        }

        fn handle_detail_game_options(&mut self, btn: u16) {
            let total = self.detail_setting_rows.len();
            if total == 0 {
                return;
            }
            if btn & UP != 0 {
                self.detail_row = if self.detail_row == 0 { total - 1 } else { self.detail_row - 1 };
                return;
            }
            if btn & DOWN != 0 {
                self.detail_row = (self.detail_row + 1) % total;
                return;
            }
            let delta = if btn & RIGHT != 0 || btn & CROSS != 0 {
                1
            } else if btn & LEFT != 0 {
                -1
            } else {
                0
            };
            if delta == 0 {
                return;
            }
            let row = self.detail_setting_rows[self.detail_row].clone();
            if let Some(g) = self.games.get_mut(self.detail_game_idx) {
                match game_settings::step_game_setting(g, &row, delta) {
                    Ok(new_lbl) => {
                        self.status_msg = format!("{} = {new_lbl}", row.setting.label);
                        self.detail_setting_rows = game_settings::load_game_setting_rows(g);
                    }
                    Err(e) => self.status_msg = e,
                }
            }
        }

        fn handle_detail_ps5_files(&mut self, btn: u16) {
            const PS5_DETAIL_ROWS: usize = 9;
            if btn & UP != 0 {
                self.detail_row = if self.detail_row == 0 {
                    PS5_DETAIL_ROWS - 1
                } else {
                    self.detail_row - 1
                };
                return;
            }
            if btn & DOWN != 0 {
                self.detail_row = (self.detail_row + 1) % PS5_DETAIL_ROWS;
                return;
            }
            let delta: i32 = if btn & RIGHT != 0 || btn & CROSS != 0 {
                1
            } else if btn & LEFT != 0 {
                -1
            } else {
                0
            };
            if delta == 0 {
                return;
            }

            match self.detail_row {
                0 if btn & CROSS != 0 => {
                    if self.games[self.detail_game_idx].needs_pc_build() {
                        self.open_pc_only_modal(self.detail_game_idx);
                    } else if self.games[self.detail_game_idx].needs_setup()
                        || self.games[self.detail_game_idx].needs_prepare()
                    {
                        self.open_setup_wizard(self.detail_game_idx);
                    } else {
                        self.begin_launch(PendingHandoff::Game(self.detail_game_idx));
                    }
                }
                1 if btn & CROSS != 0 => {
                    self.open_setup_wizard(self.detail_game_idx);
                }
                2 => {
                    let next_exe = {
                        let gcur = &self.games[self.detail_game_idx];
                        if gcur.available_exes.len() > 1 {
                            let cur = gcur
                                .available_exes
                                .iter()
                                .position(|e| e == &gcur.executable_rel)
                                .unwrap_or(0);
                            let next = if delta > 0 {
                                (cur + 1) % gcur.available_exes.len()
                            } else if cur == 0 {
                                gcur.available_exes.len() - 1
                            } else {
                                cur - 1
                            };
                            Some(gcur.available_exes[next].clone())
                        } else {
                            None
                        }
                    };
                    if let Some(exe_rel) = next_exe {
                        let gmut = &mut self.games[self.detail_game_idx];
                        gmut.executable_rel = exe_rel;
                        gmut.pe_info = handoff::inspect_pe(&gmut.exe_path());
                        gmut.discovered_local = false;
                        let _ = library::upsert_installed_game(gmut.clone());
                    }
                }
                3 => {
                    let gmut = &mut self.games[self.detail_game_idx];
                    gmut.input_mode = if delta > 0 {
                        gmut.input_mode.next()
                    } else {
                        gmut.input_mode.prev()
                    };
                    gmut.discovered_local = false;
                    let _ = library::upsert_installed_game(gmut.clone());
                }
                4 => {
                    let gmut = &mut self.games[self.detail_game_idx];
                    gmut.graphics_override = if delta > 0 {
                        gmut.graphics_override.next()
                    } else {
                        gmut.graphics_override.prev()
                    };
                    gmut.discovered_local = false;
                    let _ = library::upsert_installed_game(gmut.clone());
                }
                5 if btn & CROSS != 0 => {
                    match library::backup_game_saves(&self.games[self.detail_game_idx]) {
                        Ok(Some(p)) => self.status_msg = format!("Saves backed up: {}", p.display()),
                        Ok(None) => self.status_msg = "No save files found yet for this game.".into(),
                        Err(e) => self.status_msg = e,
                    }
                }
                6 if btn & CROSS != 0 => {
                    match library::restore_latest_backup(&self.games[self.detail_game_idx]) {
                        Ok(n) => self.status_msg = format!("Restored {n} save file(s) from latest backup."),
                        Err(e) => self.status_msg = e,
                    }
                }
                7 if btn & CROSS != 0 => {
                    let id = self.games[self.detail_game_idx].id.clone();
                    if let Some(app) = self.catalog_items.iter().find(|a| a.id.eq_ignore_ascii_case(&id)).cloned() {
                        match self.installer.start_install(
                            app.clone(),
                            PathBuf::from(&self.ui.install_root),
                            self.ui.auto_backup_saves,
                        ) {
                            Ok(()) => {
                                self.status_msg = format!("Updating {}...", app.display_name());
                                self.screen = Screen::Main;
                            }
                            Err(e) => self.status_msg = e,
                        }
                    } else {
                        self.status_msg = "Not linked to a catalog entry (local folder).".into();
                    }
                }
                8 if btn & CROSS != 0 => {
                    let prompt = tr(self.lang(), "Confirm Uninstall? Press X again");
                    if self.check_confirm(PendingConfirm::UninstallGame, prompt) {
                        let target = self.games[self.detail_game_idx].clone();
                        match library::uninstall_game(&target, self.ui.auto_backup_saves) {
                            Ok(()) => {
                                self.status_msg = format!("Uninstalled {}.", target.name);
                                self.reload_library();
                                self.screen = Screen::Main;
                            }
                            Err(e) => self.status_msg = e,
                        }
                    }
                }
                _ => {}
            }
        }

        fn handle_browser_button(&mut self, btn: u16) {
            if btn & CIRCLE != 0 {
                if let Some(cur) = self.browser_dir.clone() {
                    self.browser_dir = cur.parent().map(Path::to_path_buf);
                    self.refresh_browser();
                } else {
                    self.screen = self.browser_return;
                }
                return;
            }
            if self.browser_items.is_empty() {
                return;
            }
            if btn & UP != 0 {
                self.browser_idx = if self.browser_idx == 0 {
                    self.browser_items.len() - 1
                } else {
                    self.browser_idx - 1
                };
            } else if btn & DOWN != 0 {
                self.browser_idx = (self.browser_idx + 1) % self.browser_items.len();
            } else if btn & CROSS != 0 {
                let item = self.browser_items[self.browser_idx].clone();
                if item.label.starts_with("..") {
                    self.browser_dir = if item.path.as_os_str().is_empty() {
                        None
                    } else {
                        Some(item.path)
                    };
                    self.refresh_browser();
                } else if item.is_dir {
                    self.browser_dir = Some(item.path);
                    self.refresh_browser();
                } else {
                    match self.browser_purpose {
                        BrowserPurpose::AddScanFolder => {
                            let s = item.path.to_string_lossy().into_owned();
                            if !self.paths.iter().any(|p| p.eq_ignore_ascii_case(&s)) {
                                self.paths.push(s.clone());
                                let _ = config::save_paths(&config::paths_file(), &self.paths);
                                self.reload_library();
                                self.spawn_local_files_scan();
                                self.status_msg = format!("Added scan folder: {s}");
                            }
                            self.screen = Screen::ScanFolders;
                        }
                        BrowserPurpose::PickSetupInput => {
                            if let Some(inp_id) = self.detail_input_target.clone() {
                                let gidx = self.detail_game_idx;
                                self.place_input_and_report(gidx, &inp_id, &item.path);
                            }
                            self.screen = self.browser_return;
                            if self.screen == Screen::SetupWizard {
                                self.wizard_row = 0;
                                if self.games.get(self.wizard_game_idx).is_some_and(|x| x.needs_setup()) {
                                    self.run_wizard_autoscan();
                                }
                            }
                        }
                    }
                }
            }
        }

        fn handle_folders_button(&mut self, btn: u16) {
            if btn & CIRCLE != 0 {
                self.screen = Screen::Main;
                return;
            }
            let total = self.paths.len() + 1;
            if btn & UP != 0 {
                self.folder_idx = if self.folder_idx == 0 { total - 1 } else { self.folder_idx - 1 };
            } else if btn & DOWN != 0 {
                self.folder_idx = (self.folder_idx + 1) % total;
            } else if btn & CROSS != 0 && self.folder_idx == self.paths.len() {
                self.open_browser(BrowserPurpose::AddScanFolder, Screen::ScanFolders, Vec::new(), None);
            } else if btn & SQUARE != 0 && self.folder_idx < self.paths.len() && self.paths.len() > 1 {
                let removed = self.paths.remove(self.folder_idx);
                let _ = config::save_paths(&config::paths_file(), &self.paths);
                self.reload_library();
                if self.folder_idx >= self.paths.len() {
                    self.folder_idx = self.paths.len();
                }
                self.status_msg = format!("Removed scan folder: {removed}");
            }
        }

        fn poll_pad_and_services(&mut self, hwnd: HWND) -> bool {
            let mut needs_redraw = false;

            if self.screen == Screen::Launching {
                if self.launch_ticks > 0 {
                    self.launch_ticks -= 1;
                } else {
                    self.execute_pending_handoff(hwnd);
                }
                return true;
            }

            if self.catalog_dirty.swap(false, std::sync::atomic::Ordering::AcqRel) {
                if let Ok(guard) = self.catalog_shared.lock() {
                    self.catalog_items = guard.clone();
                }
                self.rebuild_catalog_filter();
                self.rebuild_my_files_matches();
                needs_redraw = true;
            }
            if self.local_scan_dirty.swap(false, std::sync::atomic::Ordering::AcqRel) {
                if let Ok(guard) = self.local_index_shared.lock() {
                    self.local_index = guard.clone();
                }
                self.rebuild_my_files_matches();
                needs_redraw = true;
            }
            if self.art.take_dirty() {
                needs_redraw = true;
            }
            if self.installer.is_busy() {
                needs_redraw = true;
            }
            if self.installer.take_completed() {
                let snap = self.installer.snapshot();
                if let Some(err) = snap.error {
                    self.status_msg = format!("{} — {err}", snap.app_name);
                } else {
                    self.reload_library();
                    let note_suffix = if snap.completion_note.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", snap.completion_note)
                    };
                    if let Some(pos) = self.is_installed_app(&snap.app_id) {
                        self.lib_idx = pos;
                        if self.games[pos].needs_pc_build() {
                            self.open_pc_only_modal(pos);
                        } else if self.games[pos].needs_setup() || self.games[pos].needs_prepare() {
                            self.status_msg = match self.lang() {
                                Lang::Pl => format!("Gotowe: {}{note_suffix}! Kontynuuj w kreatorze.", snap.app_name),
                                _ => format!("Updated {}{note_suffix}! Continue in Setup Wizard.", snap.app_name),
                            };
                            self.open_setup_wizard(pos);
                        } else {
                            self.tab = Tab::Library;
                            self.screen = Screen::Main;
                            self.status_msg = match self.lang() {
                                Lang::Pl => format!("Gotowe: {}{note_suffix}! Nacisnij X aby grac.", snap.app_name),
                                _ => format!("Ready: {}{note_suffix}! Press X to play.", snap.app_name),
                            };
                        }
                    } else {
                        self.status_msg = format!("Done: {}{note_suffix}", snap.app_name);
                    }
                }
                needs_redraw = true;
            }
            let (web_dirty, web_restart) = match &self.web {
                Some(w) => (w.take_dirty(), w.take_restart_requested()),
                None => (false, false),
            };
            if web_dirty {
                self.reload_library();
                needs_redraw = true;
            }
            if web_restart {
                self.should_quit = true;
                unsafe { DestroyWindow(hwnd) };
                return false;
            }

            self.poll_ticks = self.poll_ticks.wrapping_add(1);
            if self.poll_ticks % 80 == 0 {
                if let Some(rs) = config::read_remote_input_status() {
                    self.remote_status = rs;
                    if self.tab == Tab::Settings {
                        needs_redraw = true;
                    }
                }
            }

            if let Some(read_pad) = self.read_pad {
                let mut pad = PadState::default();
                let ok = unsafe { read_pad(0, &mut pad) } == 0;
                if ok {
                    let mut mask = pad.buttons & (UP | DOWN | LEFT | RIGHT | START | L1 | R1 | CROSS | CIRCLE | SQUARE | TRIANGLE);
                    if pad.triggers[0] > 140 {
                        mask |= L2;
                    }
                    if pad.triggers[1] > 140 {
                        mask |= R2;
                    }
                    if pad.sticks[0] < -STICK_THRESHOLD {
                        mask |= LEFT;
                    } else if pad.sticks[0] > STICK_THRESHOLD {
                        mask |= RIGHT;
                    }
                    if pad.sticks[1] > STICK_THRESHOLD {
                        mask |= UP;
                    } else if pad.sticks[1] < -STICK_THRESHOLD {
                        mask |= DOWN;
                    }

                    let prev = self.prev_buttons.unwrap_or(mask);
                    let pressed = mask & !prev;
                    self.prev_buttons = Some(mask);

                    // Instant non-blocking cancel for active background download / copy / disc unpack via L2 + R2
                    if self.installer.is_busy()
                        && (mask & (L2 | R2)) == (L2 | R2)
                        && (pressed & (L2 | R2)) != 0
                    {
                        self.installer.request_cancel();
                        self.status_msg = match self.lang() {
                            Lang::Pl => "Anulowanie operacji w tle...".into(),
                            _ => "Cancelling background task...".into(),
                        };
                        return true;
                    }

                    if pressed != 0 {
                        self.handle_button(pressed, hwnd);
                        self.hold_dir = mask & (UP | DOWN | LEFT | RIGHT);
                        self.hold_ticks = 0;
                        needs_redraw = true;
                    } else {
                        let cur_dir = mask & (UP | DOWN | LEFT | RIGHT);
                        if cur_dir != 0 && cur_dir == self.hold_dir {
                            self.hold_ticks = self.hold_ticks.saturating_add(1);
                            if self.hold_ticks >= REPEAT_DELAY_TICKS
                                && (self.hold_ticks - REPEAT_DELAY_TICKS) % REPEAT_INTERVAL_TICKS == 0
                            {
                                self.handle_button(cur_dir, hwnd);
                                needs_redraw = true;
                            }
                        } else {
                            self.hold_dir = cur_dir;
                            self.hold_ticks = 0;
                        }
                    }
                }
            }
            needs_redraw
        }
    }

    // ---- Win32 GDI Primitives & PlayStation DualSense Glyphs ---------------

    fn wide(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    unsafe fn make_font(height: i32, weight: u32) -> HFONT {
        let face = wide("Segoe UI");
        CreateFontW(
            -height,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_SWISS) as u32,
            face.as_ptr(),
        )
    }

    unsafe fn fill_rect_rgb(dc: HDC, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let br = CreateSolidBrush(color);
        let rc = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        FillRect(dc, &rc, br);
        DeleteObject(br as HGDIOBJ);
    }

    unsafe fn round_card(dc: HDC, x: i32, y: i32, w: i32, h: i32, r: i32, fill: u32, border: u32) {
        let br = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID as i32, 1, border);
        let old_b = SelectObject(dc, br as HGDIOBJ);
        let old_p = SelectObject(dc, pen as HGDIOBJ);
        RoundRect(dc, x, y, x + w, y + h, r, r);
        SelectObject(dc, old_b);
        SelectObject(dc, old_p);
        DeleteObject(br as HGDIOBJ);
        DeleteObject(pen as HGDIOBJ);
    }

    unsafe fn draw_text(
        dc: HDC,
        font: HFONT,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: u32,
        flags: u32,
    ) {
        let old = SelectObject(dc, font as HGDIOBJ);
        SetTextColor(dc, color);
        let mut rc = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        let wtext = wide(text);
        DrawTextW(dc, wtext.as_ptr(), (wtext.len() - 1) as i32, &mut rc, flags | DT_NOPREFIX);
        SelectObject(dc, old);
    }

    /// Draw a crisp PlayStation DualSense button glyph using pure GDI vector shapes (zero font issues!).
    unsafe fn draw_ps_icon(dc: HDC, cx: i32, cy: i32, r: i32, btn: PsBtn) {
        let sym_col = match btn {
            PsBtn::Cross => rgb(104, 181, 255),
            PsBtn::Circle => rgb(255, 110, 128),
            PsBtn::Triangle => rgb(82, 229, 184),
            PsBtn::Square => rgb(238, 130, 238),
        };
        let bg_br = CreateSolidBrush(rgb(20, 30, 38));
        let ring_pen = CreatePen(PS_SOLID as i32, 2, sym_col);
        let old_b = SelectObject(dc, bg_br as HGDIOBJ);
        let old_p = SelectObject(dc, ring_pen as HGDIOBJ);
        Ellipse(dc, cx - r, cy - r, cx + r, cy + r);

        let sym_pen = CreatePen(PS_SOLID as i32, 2, sym_col);
        SelectObject(dc, sym_pen as HGDIOBJ);
        SelectObject(dc, GetStockObject(NULL_BRUSH));
        let ir = (r * 52 / 100).max(4);
        match btn {
            PsBtn::Cross => {
                MoveToEx(dc, cx - ir, cy - ir, null_mut());
                LineTo(dc, cx + ir + 1, cy + ir + 1);
                MoveToEx(dc, cx + ir, cy - ir, null_mut());
                LineTo(dc, cx - ir - 1, cy + ir + 1);
            }
            PsBtn::Circle => {
                Ellipse(dc, cx - ir, cy - ir, cx + ir, cy + ir);
            }
            PsBtn::Triangle => {
                let pts = [
                    POINT { x: cx, y: cy - ir },
                    POINT { x: cx + ir, y: cy + ir - 1 },
                    POINT { x: cx - ir, y: cy + ir - 1 },
                ];
                Polygon(dc, pts.as_ptr(), 3);
            }
            PsBtn::Square => {
                Rectangle(dc, cx - ir, cy - ir, cx + ir, cy + ir);
            }
        }
        SelectObject(dc, old_b);
        SelectObject(dc, old_p);
        DeleteObject(bg_br as HGDIOBJ);
        DeleteObject(ring_pen as HGDIOBJ);
        DeleteObject(sym_pen as HGDIOBJ);
    }

    unsafe fn draw_key_pill(dc: HDC, font: HFONT, x: i32, y: i32, h: i32, label: &str) -> i32 {
        let w = (label.len() as i32 * 10 + 20).max(38);
        round_card(dc, x, y, w, h, 8, rgb(28, 44, 56), rgb(96, 134, 152));
        draw_text(dc, font, label, x, y, w, h, rgb(232, 245, 248), DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        w
    }

    unsafe fn draw_legend_row(dc: HDC, fonts: &Fonts, mut x: i32, y: i32, items: &[(LegendKey, &str)]) {
        for &(key, label) in items {
            match key {
                LegendKey::Btn(btn) => {
                    draw_ps_icon(dc, x + 13, y + 14, 13, btn);
                    x += 32;
                }
                LegendKey::Pill(txt) => {
                    let pw = draw_key_pill(dc, fonts.small, x, y + 1, 26, txt);
                    x += pw + 8;
                }
            }
            let lw = (label.len() as i32 * 10 + 18).max(48);
            draw_text(dc, fonts.small, label, x, y, lw, 28, rgb(216, 232, 238), DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            x += lw + 14;
        }
    }

    unsafe fn draw_cta_button(
        dc: HDC,
        fonts: &Fonts,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        btn: Option<PsBtn>,
        label: &str,
        bg: u32,
        border: u32,
        fg: u32,
    ) {
        round_card(dc, x, y, w, h, 12, bg, border);
        let text_x = if let Some(b) = btn {
            draw_ps_icon(dc, x + 28, y + h / 2, 15, b);
            x + 54
        } else {
            x + 18
        };
        draw_text(
            dc,
            fonts.bold,
            label,
            text_x,
            y,
            w - (text_x - x) - 14,
            h,
            fg,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    unsafe fn draw_badge(
        dc: HDC,
        font: HFONT,
        text: &str,
        x: i32,
        y: i32,
        bg: u32,
        fg: u32,
    ) -> i32 {
        let w = ((text.len() as i32) * 10 + 22).max(56);
        round_card(dc, x, y, w, 28, 8, bg, bg);
        draw_text(dc, font, text, x, y, w, 28, fg, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        w + 8
    }

    unsafe fn draw_dib(dc: HDC, img: &DibImage, bx: i32, by: i32, bw: i32, bh: i32) {
        if img.width == 0 || img.height == 0 || bw <= 0 || bh <= 0 {
            return;
        }
        let sx = bw as f64 / img.width as f64;
        let sy = bh as f64 / img.height as f64;
        let factor = sx.min(sy);
        let dw = ((img.width as f64 * factor).round() as i32).max(1);
        let dh = ((img.height as f64 * factor).round() as i32).max(1);
        let dx = bx + (bw - dw) / 2;
        let dy = by + (bh - dh) / 2;

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = img.width as i32;
        bmi.bmiHeader.biHeight = img.height as i32;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        SetStretchBltMode(dc, COLORONCOLOR as i32);
        StretchDIBits(
            dc,
            dx,
            dy,
            dw,
            dh,
            0,
            0,
            img.width as i32,
            img.height as i32,
            img.bgra_bottom_up.as_ptr() as *const _,
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }

    unsafe fn draw_qr(dc: HDC, qr: &QrMatrix, x: i32, y: i32, box_px: i32) {
        let quiet = 4usize;
        let modules = qr.size + quiet * 2;
        let cell = (box_px / modules as i32).max(2);
        let actual = cell * modules as i32;
        let ox = x + (box_px - actual) / 2;
        let oy = y + (box_px - actual) / 2;
        round_card(dc, x, y, box_px, box_px, 16, rgb(255, 255, 255), rgb(255, 255, 255));
        let black = CreateSolidBrush(rgb(14, 23, 29));
        for row in 0..qr.size {
            for col in 0..qr.size {
                if qr.is_dark(col, row) {
                    let rc = RECT {
                        left: ox + (col + quiet) as i32 * cell,
                        top: oy + (row + quiet) as i32 * cell,
                        right: ox + (col + quiet + 1) as i32 * cell,
                        bottom: oy + (row + quiet + 1) as i32 * cell,
                    };
                    FillRect(dc, &rc, black);
                }
            }
        }
        DeleteObject(black as HGDIOBJ);
    }

    struct Fonts {
        title: HFONT,
        heading: HFONT,
        body: HFONT,
        bold: HFONT,
        small: HFONT,
        mono: HFONT,
    }

    impl Fonts {
        unsafe fn new() -> Self {
            Self {
                title: make_font(36, FW_BOLD),
                heading: make_font(27, FW_BOLD),
                body: make_font(22, FW_NORMAL),
                bold: make_font(22, FW_SEMIBOLD),
                small: make_font(18, FW_NORMAL),
                mono: make_font(19, FW_SEMIBOLD),
            }
        }
    }

    impl Drop for Fonts {
        fn drop(&mut self) {
            unsafe {
                for f in [self.title, self.heading, self.body, self.bold, self.small, self.mono] {
                    DeleteObject(f as HGDIOBJ);
                }
            }
        }
    }

    struct Theme {
        bg: u32,
        card: u32,
        card_sel: u32,
        border: u32,
        mint: u32,
        cyan: u32,
        snow: u32,
        muted: u32,
        warn: u32,
        danger: u32,
    }

    impl Theme {
        fn dark() -> Self {
            Self {
                bg: rgb(BG_RGB.0, BG_RGB.1, BG_RGB.2),
                card: rgb(CARD_RGB.0, CARD_RGB.1, CARD_RGB.2),
                card_sel: rgb(33, 55, 68),
                border: rgb(42, 66, 80),
                mint: rgb(125, 232, 188),
                cyan: rgb(104, 198, 255),
                snow: rgb(240, 248, 250),
                muted: rgb(156, 183, 196),
                warn: rgb(246, 193, 119),
                danger: rgb(238, 112, 146),
            }
        }
    }

    unsafe fn paint_frame(dc: HDC, w: i32, h: i32, app: &AppState) {
        let fonts = Fonts::new();
        let th = Theme::dark();
        SetBkMode(dc, TRANSPARENT as i32);
        fill_rect_rgb(dc, 0, 0, w, h, th.bg);

        if app.screen == Screen::Launching {
            paint_launching(dc, w, h, app, &fonts, &th);
            return;
        }

        // Top header bar
        fill_rect_rgb(dc, 0, 0, w, 90, rgb(17, 29, 37));
        fill_rect_rgb(dc, 0, 88, w, 2, th.border);
        draw_text(dc, fonts.title, "RecompLauncher", 44, 18, 340, 52, th.mint, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        // Tabs bar with explicit [L1] ... [R1] bumper pills
        let lang = app.lang();
        let mut tx = 356;
        let l1w = draw_key_pill(dc, fonts.small, tx, 30, 30, "L1");
        tx += l1w + 8;
        for tab in Tab::ALL {
            let label = match tab {
                Tab::Library => tr(lang, "Library").to_owned(),
                Tab::MyFiles => {
                    let n = app.my_files_filtered.len();
                    if n > 0 {
                        format!("{} ({n})", tr(lang, "My Files"))
                    } else {
                        tr(lang, "My Files").to_owned()
                    }
                }
                Tab::Discover => tr(lang, "Discover").to_owned(),
                Tab::WebQr => tr(lang, "Web Companion").to_owned(),
                Tab::Settings => tr(lang, "Settings").to_owned(),
            };
            let active = app.screen == Screen::Main && app.tab == tab;
            let tw = (label.len() as i32 * 12 + 30).max(112);
            let accent_border = if !active && tab == Tab::MyFiles && !app.my_files_filtered.is_empty() {
                th.cyan
            } else if active {
                th.mint
            } else {
                th.border
            };
            round_card(
                dc,
                tx,
                21,
                tw,
                48,
                10,
                if active { th.mint } else { th.card },
                accent_border,
            );
            draw_text(
                dc,
                fonts.bold,
                &label,
                tx,
                21,
                tw,
                48,
                if active { th.bg } else { th.snow },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            tx += tw + 8;
        }
        let _ = draw_key_pill(dc, fonts.small, tx, 30, 30, "R1");

        // Free storage summary on far right
        draw_text(
            dc,
            fonts.small,
            &app.storage_line,
            w - 430,
            25,
            390,
            40,
            th.muted,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Active download / extraction progress banner (visible across all screens)
        let mut top_y = 106;
        let prog = app.installer.snapshot();
        if prog.active {
            round_card(dc, 44, top_y, w - 88, 60, 10, rgb(22, 42, 48), th.mint);
            let bar_w = w - 132;
            let spd = if prog.speed_bps > 1024.0 {
                format!(" · {:.1} MiB/s", prog.speed_bps / (1024.0 * 1024.0))
            } else {
                String::new()
            };
            let line = if prog.total_bytes > 0 {
                let pct = ((prog.done_bytes as f64 / prog.total_bytes as f64) * 100.0).clamp(0.0, 100.0) as i32;
                let done_h = config::format_bytes_human(prog.done_bytes);
                let total_h = config::format_bytes_human(prog.total_bytes);
                format!("{} — {}  {done_h} / {total_h} ({pct}%{spd})", prog.app_name, prog.stage)
            } else {
                format!("{} — {}", prog.app_name, prog.stage)
            };
            let cancel_hint = match lang {
                Lang::Pl => "[L2+R2] Anuluj",
                _ => "[L2+R2] Cancel",
            };
            let cancel_w = 188;
            draw_text(
                dc,
                fonts.bold,
                &line,
                66,
                top_y + 7,
                bar_w - cancel_w - 16,
                26,
                th.snow,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            round_card(
                dc,
                66 + bar_w - cancel_w,
                top_y + 6,
                cancel_w,
                27,
                7,
                rgb(64, 28, 34),
                th.danger,
            );
            draw_text(
                dc,
                fonts.small,
                cancel_hint,
                66 + bar_w - cancel_w,
                top_y + 6,
                cancel_w,
                27,
                th.danger,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            fill_rect_rgb(dc, 66, top_y + 40, bar_w, 10, th.bg);
            if prog.total_bytes > 0 {
                let pct = ((prog.done_bytes as f64 / prog.total_bytes as f64) * 100.0).clamp(0.0, 100.0) as i32;
                let fill_w = (bar_w * pct / 100).max(8);
                fill_rect_rgb(dc, 66, top_y + 40, fill_w, 10, th.mint);
            } else {
                // Indeterminate animated slider while verifying/unpacking .7z/finalizing
                let seg_w = (bar_w / 4).max(80);
                let phase = ((app.poll_ticks as i32 * 14) % (bar_w - seg_w).max(1)).max(0);
                fill_rect_rgb(dc, 66 + phase, top_y + 40, seg_w, 10, th.cyan);
            }
            top_y += 72;
        }

        // Main content area
        let content_h = h - top_y - 104;
        match app.screen {
            Screen::Main => match app.tab {
                Tab::Library => paint_library(dc, w, top_y, content_h, app, &fonts, &th),
                Tab::MyFiles => paint_my_files(dc, w, top_y, content_h, app, &fonts, &th),
                Tab::Discover => {
                    paint_discover(dc, w, top_y, content_h, app, &fonts, &th);
                    if app.osk.active {
                        paint_osk_overlay(dc, w, h, app, &fonts, &th);
                    }
                }
                Tab::WebQr => paint_web_qr(dc, w, top_y, content_h, app, &fonts, &th),
                Tab::Settings => paint_settings(dc, w, top_y, content_h, app, &fonts, &th),
            },
            Screen::SetupWizard => paint_setup_wizard(dc, w, top_y, content_h, app, &fonts, &th),
            Screen::GameDetails => paint_game_details(dc, w, top_y, content_h, app, &fonts, &th),
            Screen::FileBrowser => paint_file_browser(dc, w, top_y, content_h, app, &fonts, &th),
            Screen::ScanFolders => paint_scan_folders(dc, w, top_y, content_h, app, &fonts, &th),
            Screen::LaunchResult => paint_launch_result(dc, w, top_y, content_h, app, &fonts, &th),
            Screen::Launching => {}
        }

        // Bottom status + visual DualSense controller legend bar
        let fy = h - 94;
        fill_rect_rgb(dc, 0, fy, w, 94, rgb(17, 29, 37));
        fill_rect_rgb(dc, 0, fy, w, 2, th.border);
        if !app.status_msg.is_empty() {
            draw_text(
                dc,
                fonts.bold,
                &app.status_msg,
                44,
                fy + 8,
                w - 88,
                30,
                th.warn,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        let legend: Vec<(LegendKey, &str)> = match app.screen {
            Screen::Main if app.tab == Tab::Discover && app.osk.active => vec![
                (LegendKey::Btn(PsBtn::Cross), tr(lang, "Select")),
                (LegendKey::Btn(PsBtn::Square), tr(lang, "DEL")),
                (LegendKey::Pill("R2"), tr(lang, "SPACE")),
                (LegendKey::Pill("L2"), tr(lang, "CLEAR")),
                (LegendKey::Btn(PsBtn::Circle), tr(lang, "DONE")),
            ],
            Screen::Main => match app.tab {
                Tab::Library => vec![
                    (LegendKey::Pill("L1/R1"), tr(lang, "Tabs")),
                    (LegendKey::Btn(PsBtn::Cross), tr(lang, "Play")),
                    (LegendKey::Btn(PsBtn::Triangle), tr(lang, "Game Options")),
                    (LegendKey::Btn(PsBtn::Square), tr(lang, "Favorite")),
                    (LegendKey::Btn(PsBtn::Circle), tr(lang, "Exit")),
                ],
                Tab::MyFiles => vec![
                    (LegendKey::Pill("L1/R1"), tr(lang, "Tabs")),
                    (LegendKey::Btn(PsBtn::Cross), tr(lang, "Install")),
                    (LegendKey::Btn(PsBtn::Triangle), tr(lang, "Rescan Drives")),
                    (LegendKey::Btn(PsBtn::Square), tr(lang, app.my_files_filter.label_key())),
                    (LegendKey::Btn(PsBtn::Circle), tr(lang, "Exit")),
                ],
                Tab::Discover => vec![
                    (LegendKey::Pill("L1/R1"), tr(lang, "Tabs")),
                    (LegendKey::Pill("L2/R2"), tr(lang, "System")),
                    (LegendKey::Btn(PsBtn::Cross), tr(lang, "Install")),
                    (LegendKey::Btn(PsBtn::Triangle), tr(lang, "Search")),
                    (LegendKey::Btn(PsBtn::Square), tr(lang, app.compat_filter.label_key())),
                    (LegendKey::Pill("OPT"), tr(lang, if app.sort_alpha { "Sort: A-Z" } else { "Sort: Popular" })),
                ],
                Tab::WebQr => vec![
                    (LegendKey::Pill("L1/R1"), tr(lang, "Tabs")),
                    (LegendKey::Btn(PsBtn::Triangle), tr(lang, "Refresh")),
                    (LegendKey::Btn(PsBtn::Circle), tr(lang, "Exit")),
                ],
                Tab::Settings => vec![
                    (LegendKey::Pill("L1/R1"), tr(lang, "Tabs")),
                    (LegendKey::Pill("< >"), tr(lang, "Change Value")),
                    (LegendKey::Btn(PsBtn::Cross), tr(lang, "Select")),
                    (LegendKey::Btn(PsBtn::Circle), tr(lang, "Exit")),
                ],
            },
            Screen::SetupWizard => vec![
                (LegendKey::Btn(PsBtn::Cross), tr(lang, "Select")),
                (LegendKey::Btn(PsBtn::Circle), tr(lang, "Back")),
            ],
            Screen::GameDetails => vec![
                (LegendKey::Pill("L2/R2"), tr(lang, "Switch Tab")),
                (LegendKey::Pill("< >"), tr(lang, "Change Value")),
                (LegendKey::Btn(PsBtn::Cross), tr(lang, "Select")),
                (LegendKey::Btn(PsBtn::Circle), tr(lang, "Back")),
            ],
            Screen::FileBrowser => vec![
                (LegendKey::Btn(PsBtn::Cross), tr(lang, "Select")),
                (LegendKey::Btn(PsBtn::Circle), tr(lang, "Back")),
            ],
            Screen::ScanFolders => vec![
                (LegendKey::Btn(PsBtn::Cross), tr(lang, "Add Folder")),
                (LegendKey::Btn(PsBtn::Square), tr(lang, "Remove")),
                (LegendKey::Btn(PsBtn::Circle), tr(lang, "Back")),
            ],
            Screen::LaunchResult => vec![
                (LegendKey::Btn(PsBtn::Cross), tr(lang, "Open Game Options / Files")),
                (LegendKey::Btn(PsBtn::Square), tr(lang, "Uninstall This Title")),
                (LegendKey::Btn(PsBtn::Circle), tr(lang, "Return to Library")),
            ],
            Screen::Launching => vec![],
        };
        draw_legend_row(dc, &fonts, 44, fy + 50, &legend);
    }

    unsafe fn paint_launching(dc: HDC, w: i32, h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let cw = 960;
        let ch = 460;
        let cx = (w - cw) / 2;
        let cy = (h - ch) / 2;
        round_card(dc, cx, cy, cw, ch, 18, th.card, th.border);
        fill_rect_rgb(dc, cx, cy, cw, 6, th.mint);
        if let Some(b) = &app.launch_banner {
            if let Some(img) = app.art.get_or_fetch(&b.art_key) {
                draw_dib(dc, &img, cx + 48, cy + 56, 260, 340);
                draw_text(dc, fonts.title, &b.title, cx + 340, cy + 120, cw - 380, 56, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
                draw_text(dc, fonts.heading, tr(app.lang(), "Launching..."), cx + 340, cy + 190, cw - 380, 42, th.mint, DT_LEFT | DT_SINGLELINE);
                draw_text(dc, fonts.body, &b.subtitle, cx + 340, cy + 250, cw - 380, 36, th.muted, DT_LEFT | DT_SINGLELINE);
            } else {
                draw_text(dc, fonts.title, &b.title, cx + 40, cy + 130, cw - 80, 56, th.snow, DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                draw_text(dc, fonts.heading, tr(app.lang(), "Launching..."), cx + 40, cy + 205, cw - 80, 42, th.mint, DT_CENTER | DT_SINGLELINE);
                draw_text(dc, fonts.body, &b.subtitle, cx + 40, cy + 265, cw - 80, 36, th.muted, DT_CENTER | DT_SINGLELINE);
            }
            draw_text(
                dc,
                fonts.small,
                "Press Touchpad (Right) or L3+R3 in-game for Quick Menu · Return to RecompLauncher anytime",
                cx + 40,
                cy + ch - 60,
                cw - 80,
                32,
                th.muted,
                DT_CENTER | DT_SINGLELINE,
            );
        }
    }

    unsafe fn paint_library(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let lang = app.lang();
        if app.games.is_empty() {
            round_card(dc, 120, top_y + 80, w - 240, 300, 16, th.card, th.border);
            draw_text(dc, fonts.heading, tr(lang, "No recompilations installed yet."), 160, top_y + 135, w - 320, 44, th.snow, DT_CENTER | DT_SINGLELINE);
            draw_text(
                dc,
                fonts.body,
                tr(lang, "Open Discover (R1) to browse and install directly on PS5, or copy PC recomps to D:\\recomps."),
                160,
                top_y + 196,
                w - 320,
                70,
                th.muted,
                DT_CENTER | DT_WORDBREAK,
            );
            draw_cta_button(
                dc,
                fonts,
                (w - 340) / 2,
                top_y + 286,
                340,
                54,
                Some(PsBtn::Cross),
                tr(lang, "Discover"),
                th.mint,
                th.mint,
                th.bg,
            );
            return;
        }

        let left_w = (w - 112) * 56 / 100;
        let right_x = 44 + left_w + 24;
        let right_w = w - right_x - 44;

        let start = (app.lib_idx / LIST_ROWS) * LIST_ROWS;
        let row_h = ((content_h - 16) / LIST_ROWS as i32).clamp(72, 100);

        for slot in 0..LIST_ROWS {
            let idx = start + slot;
            if idx >= app.games.len() {
                break;
            }
            let g = &app.games[idx];
            let ry = top_y + slot as i32 * (row_h + 8);
            let sel = idx == app.lib_idx;
            round_card(dc, 44, ry, left_w, row_h, 12, if sel { th.card_sel } else { th.card }, if sel { th.mint } else { th.border });
            if sel {
                fill_rect_rgb(dc, 44, ry + 8, 6, row_h - 16, th.mint);
            }
            let star = if g.favorite { "★ " } else { "" };
            draw_text(dc, fonts.bold, &format!("{star}{}", g.name), 68, ry + 10, left_w - 250, 32, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            draw_text(
                dc,
                fonts.small,
                &format!("{}  ·  {}  ·  {}", g.origin, g.pe_info.arch_badge(), g.pe_info.api_badge()),
                68,
                ry + 44,
                left_w - 250,
                26,
                th.muted,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            let (st_lbl, st_bg, st_fg) = if g.needs_pc_build() {
                (tr(lang, "PC ONLY"), rgb(88, 32, 42), th.danger)
            } else if g.needs_setup() {
                (tr(lang, "STEP 1: ROM"), rgb(76, 52, 20), th.warn)
            } else if g.needs_prepare() {
                (tr(lang, "STEP 2: SETUP"), rgb(24, 58, 78), th.cyan)
            } else {
                (tr(lang, "READY"), rgb(20, 68, 52), th.mint)
            };
            let _ = draw_badge(dc, fonts.small, st_lbl, 44 + left_w - 170, ry + (row_h - 28) / 2, st_bg, st_fg);
        }

        // Right-hand cover + unmistakable primary & secondary action buttons
        let g = &app.games[app.lib_idx];
        round_card(dc, right_x, top_y, right_w, content_h, 14, th.card, th.border);
        let art_h = (content_h * 42 / 100).clamp(210, 310);
        if let Some(img) = app.art.get_or_fetch(&g.art_key()) {
            draw_dib(dc, &img, right_x + 24, top_y + 20, right_w - 48, art_h);
        } else {
            round_card(dc, right_x + 24, top_y + 20, right_w - 48, art_h, 12, rgb(17, 27, 34), th.border);
            draw_text(dc, fonts.heading, &g.name, right_x + 44, top_y + art_h / 2 - 20, right_w - 88, 70, th.muted, DT_CENTER | DT_WORDBREAK);
        }

        let mut iy = top_y + art_h + 32;
        draw_text(dc, fonts.heading, &g.name, right_x + 24, iy, right_w - 48, 38, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
        iy += 44;

        let mut bx = right_x + 24;
        bx += draw_badge(dc, fonts.small, g.pe_info.arch_badge(), bx, iy, rgb(24, 48, 58), th.mint);
        bx += draw_badge(dc, fonts.small, g.pe_info.api_badge(), bx, iy, rgb(24, 48, 58), th.snow);
        if let Some(upd) = app.has_update(g) {
            let _ = draw_badge(dc, fonts.small, &format!("Update {}", upd.version), bx, iy, rgb(32, 62, 92), th.snow);
        }
        iy += 42;

        let ctrl = g.input_mode.resolve(g.pe_info.has_gamepad_api).label_key();
        draw_text(
            dc,
            fonts.small,
            &format!("{}: {}   ·   {}", tr(lang, "Controls"), tr(lang, ctrl), g.executable_rel),
            right_x + 24,
            iy,
            right_w - 48,
            26,
            th.muted,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Two large unmistakable buttons anchored cleanly at the bottom of the preview card
        let btn2_y = top_y + content_h - 68;
        let btn1_y = btn2_y - 66;
        let btn_w = right_w - 48;
        if g.needs_pc_build() {
            draw_cta_button(dc, fonts, right_x + 24, btn1_y, btn_w, 56, None, tr(lang, "REQUIRES PC COMPILATION"), rgb(82, 30, 40), th.danger, th.warn);
        } else if g.needs_setup() {
            draw_cta_button(dc, fonts, right_x + 24, btn1_y, btn_w, 56, Some(PsBtn::Cross), tr(lang, "SETUP WIZARD: STEP 1/2 (GAME COPY)"), rgb(86, 58, 22), th.warn, th.snow);
        } else if g.needs_prepare() {
            draw_cta_button(dc, fonts, right_x + 24, btn1_y, btn_w, 56, Some(PsBtn::Cross), tr(lang, "SETUP WIZARD: STEP 2/2 (PREPARE)"), rgb(22, 66, 92), th.cyan, th.snow);
        } else {
            draw_cta_button(dc, fonts, right_x + 24, btn1_y, btn_w, 56, Some(PsBtn::Cross), tr(lang, "PLAY GAME"), th.mint, th.mint, th.bg);
        }

        let sc = g.game_settings_count();
        let sec_label = if sc > 0 {
            format!("{} ({sc})", tr(lang, "GAME OPTIONS & FILES"))
        } else {
            tr(lang, "CONTROLS, GRAPHICS & FILES").to_owned()
        };
        draw_cta_button(dc, fonts, right_x + 24, btn2_y, btn_w, 52, Some(PsBtn::Triangle), &sec_label, rgb(28, 46, 58), th.border, th.snow);
    }

    unsafe fn paint_my_files(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let lang = app.lang();
        let scanning = app.local_scanning.load(std::sync::atomic::Ordering::Acquire);

        // Top action & summary bar
        let rw = 240;
        round_card(dc, 44, top_y, rw, 42, 10, th.card, th.cyan);
        draw_ps_icon(dc, 66, top_y + 21, 13, PsBtn::Triangle);
        draw_text(dc, fonts.bold, tr(lang, "Rescan Drives"), 88, top_y, rw - 98, 42, th.cyan, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        let fx = 44 + rw + 14;
        let fw = 320;
        let (fbg, ffg) = match app.my_files_filter {
            CompatFilter::VerifiedOnly => (rgb(20, 62, 48), th.mint),
            CompatFilter::NoPcCompilers => (rgb(24, 52, 64), th.cyan),
            CompatFilter::All => (rgb(66, 48, 22), th.warn),
        };
        round_card(dc, fx, top_y, fw, 42, 10, fbg, ffg);
        draw_ps_icon(dc, fx + 22, top_y + 21, 13, PsBtn::Square);
        draw_text(
            dc,
            fonts.bold,
            tr(lang, app.my_files_filter.label_key()),
            fx + 44,
            top_y,
            fw - 54,
            42,
            ffg,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        let keys_note = if app.local_index.prod_keys.is_some() {
            " · prod.keys OK"
        } else {
            ""
        };
        let summary = if scanning {
            tr(lang, "Scanning USB & PS5 drives...").to_owned()
        } else {
            format!(
                "{} local files{keys_note} · {} matches",
                app.local_index.copies.len(),
                app.my_files_filtered.len()
            )
        };
        draw_text(dc, fonts.small, &summary, fx + fw + 16, top_y, w - (fx + fw + 60), 42, th.muted, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

        let list_y = top_y + 54;
        let list_h = content_h - 54;

        if app.my_files_filtered.is_empty() {
            round_card(dc, 100, list_y + 60, w - 200, 230, 14, th.card, th.border);
            let (title, body) = if scanning {
                (tr(lang, "Scanning USB & PS5 drives..."), "")
            } else if !app.detected_matches.is_empty() && app.my_files_filter != CompatFilter::All {
                (
                    tr(lang, "Local files found, but matching titles require PC build (press Square to show all)."),
                    "",
                )
            } else {
                (
                    tr(lang, "No game copies detected on USB / PS5 yet."),
                    tr(lang, "Copy ROMs, ISOs, .nup, .xci or Xbox folders to D:\\recompgames or E:\\roms, then press Triangle to rescan."),
                )
            };
            draw_text(dc, fonts.heading, title, 140, list_y + 110, w - 280, 68, th.snow, DT_CENTER | DT_WORDBREAK);
            if !body.is_empty() {
                draw_text(dc, fonts.body, body, 140, list_y + 188, w - 280, 74, th.muted, DT_CENTER | DT_WORDBREAK);
            }
            return;
        }

        let left_w = (w - 112) * 56 / 100;
        let right_x = 44 + left_w + 24;
        let right_w = w - right_x - 44;
        let start = (app.my_files_idx / LIST_ROWS) * LIST_ROWS;
        let row_h = ((list_h - 14) / LIST_ROWS as i32).clamp(68, 92);

        for slot in 0..LIST_ROWS {
            let fidx = start + slot;
            if fidx >= app.my_files_filtered.len() {
                break;
            }
            let m = &app.detected_matches[app.my_files_filtered[fidx]];
            let item = &app.catalog_items[m.app_idx];
            let ry = list_y + slot as i32 * (row_h + 7);
            let sel = fidx == app.my_files_idx;
            round_card(dc, 44, ry, left_w, row_h, 12, if sel { th.card_sel } else { th.card }, if sel { th.mint } else { th.border });
            if sel {
                fill_rect_rgb(dc, 44, ry + 8, 6, row_h - 16, th.mint);
            }
            draw_text(dc, fonts.bold, item.display_name(), 68, ry + 9, left_w - 220, 30, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            draw_text(
                dc,
                fonts.small,
                &format!("{}  ·  {}", m.reason, m.matched_copy_name),
                68,
                ry + 42,
                left_w - 220,
                26,
                th.cyan,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            let (blbl, bbg, bfg) = if app.is_installed_app(&item.id).is_some() {
                (tr(lang, "Installed"), rgb(20, 68, 52), th.mint)
            } else {
                match m.compat {
                    Ps5Compat::VerifiedPs5 => (tr(lang, "PS5 VERIFIED"), rgb(20, 68, 52), th.mint),
                    Ps5Compat::Unverified => (tr(lang, "UNVERIFIED"), rgb(66, 52, 24), th.warn),
                    Ps5Compat::NeedsPcSetup => (tr(lang, "PC COMPILER"), rgb(86, 32, 42), th.danger),
                }
            };
            let _ = draw_badge(dc, fonts.small, blbl, 44 + left_w - 178, ry + (row_h - 28) / 2, bbg, bfg);
        }

        // Right preview card showing matched local file + keys + 1-click Install & Auto-Link CTA
        let m = &app.detected_matches[app.my_files_filtered[app.my_files_idx]];
        let item = &app.catalog_items[m.app_idx];
        round_card(dc, right_x, list_y, right_w, list_h, 14, th.card, th.border);

        let art_h = (list_h * 34 / 100).clamp(160, 240);
        let url = item.cover_url();
        if let Some(img) = app.art.get_or_fetch(&url) {
            draw_dib(dc, &img, right_x + 24, list_y + 18, right_w - 48, art_h);
        } else {
            round_card(dc, right_x + 24, list_y + 18, right_w - 48, art_h, 12, rgb(17, 27, 34), th.border);
            draw_text(dc, fonts.heading, item.display_name(), right_x + 44, list_y + art_h / 2 - 20, right_w - 88, 70, th.muted, DT_CENTER | DT_WORDBREAK);
        }

        let mut iy = list_y + art_h + 26;
        draw_text(dc, fonts.heading, item.display_name(), right_x + 24, iy, right_w - 48, 36, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
        iy += 42;

        let mut bx = right_x + 24;
        match m.compat {
            Ps5Compat::VerifiedPs5 => {
                bx += draw_badge(dc, fonts.small, tr(lang, "PS5 VERIFIED"), bx, iy, rgb(20, 68, 52), th.mint);
            }
            Ps5Compat::Unverified => {
                bx += draw_badge(dc, fonts.small, tr(lang, "UNVERIFIED"), bx, iy, rgb(66, 52, 24), th.warn);
            }
            Ps5Compat::NeedsPcSetup => {
                bx += draw_badge(dc, fonts.small, tr(lang, "PC COMPILER"), bx, iy, rgb(86, 32, 42), th.danger);
            }
        }
        bx += draw_badge(dc, fonts.small, &m.reason, bx, iy, rgb(24, 52, 64), th.cyan);
        let _ = bx;
        iy += 40;

        // Highlighted "Matched on your PS5" card
        let box_h = if m.matched_keys.is_some() { 114 } else { 86 };
        round_card(dc, right_x + 24, iy, right_w - 48, box_h, 10, th.bg, th.cyan);
        draw_text(dc, fonts.small, tr(lang, "Matched on your PS5"), right_x + 38, iy + 8, right_w - 76, 22, th.mint, DT_LEFT | DT_SINGLELINE);
        draw_text(
            dc,
            fonts.mono,
            &m.matched_copy.to_string_lossy(),
            right_x + 38,
            iy + 34,
            right_w - 76,
            42,
            th.snow,
            DT_LEFT | DT_WORDBREAK,
        );
        if let Some(kp) = &m.matched_keys {
            draw_text(
                dc,
                fonts.small,
                &format!("✓ Keys: {}", kp.display()),
                right_x + 38,
                iy + 82,
                right_w - 76,
                24,
                th.mint,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }

        let cta_y = list_y + list_h - 68;
        if app.is_installed_app(&item.id).is_some() {
            draw_cta_button(dc, fonts, right_x + 24, cta_y, right_w - 48, 54, Some(PsBtn::Cross), tr(lang, "AUTO-LINK & OPEN"), rgb(24, 62, 74), th.cyan, th.snow);
        } else if !m.compat.is_known_pc_only() {
            draw_cta_button(dc, fonts, right_x + 24, cta_y, right_w - 48, 54, Some(PsBtn::Cross), tr(lang, "INSTALL & AUTO-LINK MY FILE"), th.mint, th.mint, th.bg);
        } else {
            draw_cta_button(dc, fonts, right_x + 24, cta_y, right_w - 48, 54, Some(PsBtn::Cross), tr(lang, "INSTALL (NEEDS PC BUILD)"), rgb(76, 50, 22), th.warn, th.snow);
        }
    }

    unsafe fn paint_discover(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let lang = app.lang();

        // Row 1: [L2] Origin Pills [R2]
        let mut px = 44;
        px += draw_key_pill(dc, fonts.small, px, top_y + 3, 28, "L2") + 8;
        for (i, origin) in ORIGIN_FILTERS.iter().enumerate() {
            let sel = i == app.origin_idx;
            let pw = (origin.len() as i32 * 10 + 26).max(64);
            round_card(dc, px, top_y, pw, 34, 8, if sel { th.mint } else { th.card }, if sel { th.mint } else { th.border });
            draw_text(dc, fonts.small, origin, px, top_y, pw, 34, if sel { th.bg } else { th.snow }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            px += pw + 6;
        }
        let _ = draw_key_pill(dc, fonts.small, px + 2, top_y + 3, 28, "R2");

        // Row 2: Unmistakable Search Box (Triangle), PS5 Ready Filter (Square), Sort (OPT), and live count
        let bar2_y = top_y + 44;
        let search_w = 480;
        let search_active = !app.search_query.is_empty();
        round_card(
            dc,
            44,
            bar2_y,
            search_w,
            42,
            10,
            if search_active { rgb(26, 52, 60) } else { th.card },
            if search_active { th.mint } else { th.border },
        );
        draw_ps_icon(dc, 68, bar2_y + 21, 13, PsBtn::Triangle);
        let search_txt = if app.search_query.is_empty() {
            tr(lang, "Search by title...").to_owned()
        } else {
            format!("{}: \"{}\"", tr(lang, "Search"), app.search_query)
        };
        draw_text(
            dc,
            fonts.bold,
            &search_txt,
            90,
            bar2_y,
            search_w - 102,
            42,
            if search_active { th.mint } else { th.muted },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // 3-state compatibility filter toggle pill (Square)
        let fx = 44 + search_w + 14;
        let fw = 310;
        let (fbg, ffg) = match app.compat_filter {
            CompatFilter::VerifiedOnly => (rgb(20, 62, 48), th.mint),
            CompatFilter::NoPcCompilers => (rgb(24, 52, 64), th.cyan),
            CompatFilter::All => (rgb(66, 48, 22), th.warn),
        };
        round_card(dc, fx, bar2_y, fw, 42, 10, fbg, ffg);
        draw_ps_icon(dc, fx + 22, bar2_y + 21, 13, PsBtn::Square);
        draw_text(
            dc,
            fonts.bold,
            tr(lang, app.compat_filter.label_key()),
            fx + 44,
            bar2_y,
            fw - 54,
            42,
            ffg,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        // Sort pill (OPT)
        let sx = fx + fw + 14;
        let sw = 210;
        round_card(dc, sx, bar2_y, sw, 42, 10, th.card, th.border);
        let opt_w = draw_key_pill(dc, fonts.small, sx + 10, bar2_y + 8, 26, "OPT");
        draw_text(
            dc,
            fonts.small,
            tr(lang, if app.sort_alpha { "Sort: A-Z" } else { "Sort: Popular" }),
            sx + opt_w + 18,
            bar2_y,
            sw - opt_w - 26,
            42,
            th.snow,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        let cat_note = app.catalog_status.lock().map(|s| s.clone()).unwrap_or_default();
        draw_text(
            dc,
            fonts.small,
            &format!("{} · {cat_note}", app.filtered_indices.len()),
            sx + sw + 12,
            bar2_y,
            w - (sx + sw + 56),
            42,
            th.muted,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        let list_y = bar2_y + 52;
        let list_h = content_h - 96;
        if app.filtered_indices.is_empty() {
            round_card(dc, 120, list_y + 60, w - 240, 210, 14, th.card, th.border);
            let title = if app.catalog_items.is_empty() {
                tr(lang, "Catalog loading...")
            } else {
                tr(lang, "No matching titles found.")
            };
            draw_text(dc, fonts.heading, title, 160, list_y + 115, w - 320, 44, th.snow, DT_CENTER | DT_SINGLELINE);
            if !app.catalog_items.is_empty() {
                draw_text(dc, fonts.body, tr(lang, "Try clearing search or toggling PS5 Ready filter."), 160, list_y + 172, w - 320, 40, th.muted, DT_CENTER | DT_SINGLELINE);
            }
            return;
        }

        let left_w = (w - 112) * 56 / 100;
        let right_x = 44 + left_w + 24;
        let right_w = w - right_x - 44;
        let start = (app.disc_idx / LIST_ROWS) * LIST_ROWS;
        let row_h = ((list_h - 14) / LIST_ROWS as i32).clamp(64, 88);

        for slot in 0..LIST_ROWS {
            let fidx = start + slot;
            if fidx >= app.filtered_indices.len() {
                break;
            }
            let item = &app.catalog_items[app.filtered_indices[fidx]];
            let ry = list_y + slot as i32 * (row_h + 7);
            let sel = fidx == app.disc_idx;
            round_card(dc, 44, ry, left_w, row_h, 12, if sel { th.card_sel } else { th.card }, if sel { th.mint } else { th.border });
            if sel {
                fill_rect_rgb(dc, 44, ry + 8, 6, row_h - 16, th.mint);
            }
            draw_text(dc, fonts.bold, item.display_name(), 68, ry + 9, left_w - 220, 30, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            draw_text(
                dc,
                fonts.small,
                &format!("{}  ·  {}  ·  {}", item.origin, item.version, item.size),
                68,
                ry + 41,
                left_w - 220,
                24,
                th.muted,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            let (blbl, bbg, bfg) = if app.is_installed_app(&item.id).is_some() {
                (tr(lang, "Installed"), rgb(20, 68, 52), th.mint)
            } else {
                match item.ps5_compat() {
                    Ps5Compat::VerifiedPs5 => (tr(lang, "PS5 VERIFIED"), rgb(20, 68, 52), th.mint),
                    Ps5Compat::Unverified => (tr(lang, "UNVERIFIED"), rgb(66, 52, 24), th.warn),
                    Ps5Compat::NeedsPcSetup => (tr(lang, "PC COMPILER"), rgb(86, 32, 42), th.danger),
                }
            };
            let _ = draw_badge(dc, fonts.small, blbl, 44 + left_w - 178, ry + (row_h - 28) / 2, bbg, bfg);
        }

        // Right-hand preview card
        let item = &app.catalog_items[app.filtered_indices[app.disc_idx]];
        round_card(dc, right_x, list_y, right_w, list_h, 14, th.card, th.border);
        let art_h = (list_h * 40 / 100).clamp(190, 280);
        let url = item.cover_url();
        if let Some(img) = app.art.get_or_fetch(&url) {
            draw_dib(dc, &img, right_x + 24, list_y + 18, right_w - 48, art_h);
        } else {
            round_card(dc, right_x + 24, list_y + 18, right_w - 48, art_h, 12, rgb(17, 27, 34), th.border);
            draw_text(dc, fonts.heading, item.display_name(), right_x + 44, list_y + art_h / 2 - 20, right_w - 88, 70, th.muted, DT_CENTER | DT_WORDBREAK);
        }

        let mut iy = list_y + art_h + 28;
        draw_text(dc, fonts.heading, item.display_name(), right_x + 24, iy, right_w - 48, 36, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
        iy += 42;
        let mut bx = right_x + 24;
        match item.ps5_compat() {
            Ps5Compat::VerifiedPs5 => {
                bx += draw_badge(dc, fonts.small, tr(lang, "PS5 VERIFIED"), bx, iy, rgb(20, 68, 52), th.mint);
            }
            Ps5Compat::Unverified => {
                bx += draw_badge(dc, fonts.small, tr(lang, "UNVERIFIED"), bx, iy, rgb(66, 52, 24), th.warn);
            }
            Ps5Compat::NeedsPcSetup => {
                bx += draw_badge(dc, fonts.small, tr(lang, "PC COMPILER"), bx, iy, rgb(86, 32, 42), th.danger);
            }
        }
        if item.requires_original_copy() {
            bx += draw_badge(dc, fonts.small, tr(lang, "NEEDS COPY"), bx, iy, rgb(76, 52, 20), th.warn);
        } else if item.ps5_compat().is_verified_ps5() {
            bx += draw_badge(dc, fonts.small, tr(lang, "STANDALONE"), bx, iy, rgb(24, 52, 64), th.cyan);
        }
        if !item.origin.is_empty() && bx + 110 < right_x + right_w - 24 {
            let _ = draw_badge(dc, fonts.small, &item.origin, bx, iy, rgb(24, 48, 58), th.snow);
        }
        iy += 40;
        if !item.blurb.is_empty() {
            draw_text(dc, fonts.small, &item.blurb, right_x + 24, iy, right_w - 48, 84, th.snow, DT_LEFT | DT_WORDBREAK);
        }

        // Big primary CTA button anchored at bottom of card
        let cta_y = list_y + list_h - 68;
        if app.is_installed_app(&item.id).is_some() {
            draw_cta_button(dc, fonts, right_x + 24, cta_y, right_w - 48, 54, Some(PsBtn::Cross), tr(lang, "OPEN IN LIBRARY"), rgb(24, 62, 74), th.cyan, th.snow);
        } else if item.ps5_compat() == Ps5Compat::NeedsPcSetup {
            draw_cta_button(dc, fonts, right_x + 24, cta_y, right_w - 48, 54, Some(PsBtn::Cross), tr(lang, "INSTALL (NEEDS PC BUILD)"), rgb(76, 50, 22), th.warn, th.snow);
        } else {
            draw_cta_button(dc, fonts, right_x + 24, cta_y, right_w - 48, 54, Some(PsBtn::Cross), tr(lang, "DOWNLOAD & INSTALL"), th.mint, th.mint, th.bg);
        }
    }

    fn build_exit_modal(
        lang: Lang,
        game: &str,
        duration_s: &str,
        log_error: &str,
        game_idx: Option<usize>,
    ) -> DiagnosticModal {
        let low = log_error.to_ascii_lowercase();
        let is_pc_only = low.contains("needs building")
            || low.contains("tar.exe is required")
            || low.contains("exefs/main is missing")
            || low.contains(".net / wpf")
            || low.contains("child process spawn blocked")
            || low.contains("error 50");
        let advice = if is_pc_only {
            match lang {
                Lang::Pl => "Ten program wymaga instalatora Windows (.NET/WPF) albo uruchamiania procesow potomnych / kompilacji, czego jednowatkowy PS5 Wine nie obsluguje.\n\nCo mozesz zrobic:\n• Jesli chcesz zagrac w ten tytul, zainstaluj/skompiluj go raz na PC i skopiuj gotowy folder gry na PS5.\n• Mozesz tez usunac ten wpis (Kwadrat) i wybrac tytul z zielona etykieta PEWNE NA PS5.".into(),
                _ => "This title relies on a Windows GUI installer (.NET/WPF) or multi-process PC compiler that single-process PS5 Wine cannot run.\n\nWhat you can do:\n• Run its setup/compiler once on PC and copy the built game folder to PS5.\n• Or press Square to uninstall it and pick a PS5 VERIFIED title instead.".into(),
            }
        } else if low.contains("missing dll") || low.contains("module not found") {
            match lang {
                Lang::Pl => "Grze brakuje biblioteki Windows DLL w srodowisku PS5 Wine.\nSprobuj zmienic Silnik graficzny w Opcjach gry (X) albo wyslij log z Panelu WWW.".into(),
                _ => "A required Windows DLL was not found in the PS5 Wine runtime.\nTry switching Graphics API in Game Options (X) or download logs via Web Companion.".into(),
            }
        } else {
            match lang {
                Lang::Pl => "Gra zamknela sie zbyt szybko po uruchomieniu.\n\nCo warto sprawdzic:\n• Otworz Opcje gry (X) i zmien Silnik graficzny (DXVK / Zink OpenGL / GDI).\n• Sprawdz w Kreatorze plikow czy wybrany ROM / ISO ma wlasciwy region i format.\n• W Ustawieniach mozesz wlaczyc Log diagnostyczny (nastepna gra), zeby zobaczyc szczegoly.".into(),
                _ => "The game exited right after launching.\n\nWhat to try:\n• Open Game Options (X) and switch Graphics API (DXVK / OpenGL Zink / GDI).\n• Check Setup Wizard to confirm your ROM/ISO format and region.\n• Enable Diagnostic Trace in Settings for detailed logs.".into(),
            }
        };
        DiagnosticModal {
            title: match lang {
                Lang::Pl => format!("{game} — Zamknieto po {duration_s}s"),
                _ => format!("{game} — Exited after {duration_s}s"),
            },
            log_line: if log_error.is_empty() {
                match lang {
                    Lang::Pl => "Brak komunikatu bledu w logu sesji (ciche wyjscie programu).".into(),
                    _ => "No explicit error line printed in session log (silent process exit).".into(),
                }
            } else {
                log_error.to_owned()
            },
            advice,
            game_idx,
            is_pc_only,
        }
    }

    unsafe fn paint_launch_result(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let Some(modal) = &app.diag_modal else {
            return;
        };
        let lang = app.lang();
        let cw = (w - 220).min(1260);
        let ch = (content_h - 40).min(660);
        let cx = (w - cw) / 2;
        let cy = top_y + (content_h - ch) / 2;
        let accent = if modal.is_pc_only { th.danger } else { th.warn };

        round_card(dc, cx, cy, cw, ch, 18, th.card, accent);
        fill_rect_rgb(dc, cx, cy, cw, 6, accent);

        draw_text(dc, fonts.small, tr(lang, "Why did this game close?"), cx + 36, cy + 24, cw - 72, 26, accent, DT_LEFT | DT_SINGLELINE);
        draw_text(dc, fonts.title, &modal.title, cx + 36, cy + 54, cw - 72, 48, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);

        draw_text(dc, fonts.small, tr(lang, "Detected reason from log:"), cx + 36, cy + 120, cw - 72, 26, th.muted, DT_LEFT | DT_SINGLELINE);
        round_card(dc, cx + 36, cy + 152, cw - 72, 86, 12, th.bg, accent);
        draw_text(dc, fonts.mono, &modal.log_line, cx + 54, cy + 164, cw - 108, 64, th.warn, DT_LEFT | DT_WORDBREAK);

        draw_text(dc, fonts.small, tr(lang, "What this means & next steps:"), cx + 36, cy + 256, cw - 72, 26, th.mint, DT_LEFT | DT_SINGLELINE);
        draw_text(dc, fonts.body, &modal.advice, cx + 36, cy + 290, cw - 72, ch - 390, th.snow, DT_LEFT | DT_WORDBREAK);

        // Big unmistakable action buttons along the bottom of the diagnostic modal
        let by = cy + ch - 82;
        let mut bx = cx + 36;
        if !modal.is_pc_only && modal.game_idx.is_some() {
            draw_cta_button(dc, fonts, bx, by, 370, 56, Some(PsBtn::Cross), tr(lang, "Open Game Options / Files"), th.mint, th.mint, th.bg);
            bx += 390;
        }
        if modal.game_idx.is_some() {
            draw_cta_button(dc, fonts, bx, by, 320, 56, Some(PsBtn::Square), tr(lang, "Uninstall This Title"), rgb(86, 32, 42), th.danger, th.snow);
            bx += 340;
        }
        let rem_w = (cx + cw - 36 - bx).max(260).min(360);
        draw_cta_button(dc, fonts, bx, by, rem_w, 56, Some(PsBtn::Circle), tr(lang, "Return to Library"), rgb(28, 46, 58), th.border, th.snow);
    }

    unsafe fn paint_osk_overlay(dc: HDC, w: i32, h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let lang = app.lang();
        let ow = 1040;
        let oh = 500;
        let ox = (w - ow) / 2;
        let oy = (h - oh) / 2 - 12;

        round_card(dc, ox - 8, oy - 8, ow + 16, oh + 16, 20, rgb(9, 15, 20), th.mint);
        round_card(dc, ox, oy, ow, oh, 16, rgb(18, 30, 39), th.mint);

        draw_text(dc, fonts.heading, tr(lang, "On-Screen Keyboard"), ox + 32, oy + 20, 420, 38, th.mint, DT_LEFT | DT_SINGLELINE);
        draw_text(
            dc,
            fonts.small,
            &format!("{} {}", app.filtered_indices.len(), tr(lang, "Discover")),
            ox + ow - 280,
            oy + 26,
            248,
            28,
            th.muted,
            DT_RIGHT | DT_SINGLELINE,
        );

        // Live query box
        round_card(dc, ox + 32, oy + 70, ow - 64, 58, 12, th.bg, th.cyan);
        let display_q = if app.search_query.is_empty() {
            format!("{}|", tr(lang, "Type game name with DualSense"))
        } else {
            format!("{}|", app.search_query)
        };
        draw_text(
            dc,
            fonts.heading,
            &display_q,
            ox + 52,
            oy + 70,
            ow - 104,
            58,
            if app.search_query.is_empty() { th.muted } else { th.snow },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        // 4 x 10 key grid
        let gx = ox + 32;
        let gy = oy + 148;
        let gap = 10;
        let kw = (ow - 64 - gap * 9) / 10;
        let kh = 68;
        for r in 0..4 {
            for c in 0..10 {
                let raw = OSK_ROWS[r][c];
                let lbl = match raw {
                    "SPACE" => tr(lang, "SPACE"),
                    "DEL" => tr(lang, "DEL"),
                    "DONE" => tr(lang, "DONE"),
                    other => other,
                };
                let kx = gx + c as i32 * (kw + gap);
                let ky = gy + r as i32 * (kh + gap);
                let sel = app.osk.row == r && app.osk.col == c;
                let (kbg, kbd, kfg) = if sel {
                    (th.mint, th.mint, th.bg)
                } else if raw == "DONE" {
                    (rgb(20, 68, 52), th.mint, th.mint)
                } else if raw == "DEL" {
                    (rgb(76, 36, 44), th.danger, th.snow)
                } else {
                    (th.card, th.border, th.snow)
                };
                round_card(dc, kx, ky, kw, kh, 10, kbg, kbd);
                draw_text(
                    dc,
                    if lbl.len() > 2 { fonts.small } else { fonts.heading },
                    lbl,
                    kx,
                    ky,
                    kw,
                    kh,
                    kfg,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
        }
    }

    unsafe fn paint_setup_wizard(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let Some(g) = app.games.get(app.wizard_game_idx) else {
            return;
        };
        let lang = app.lang();
        let needs_copy = g.needs_setup();
        let needs_prep = g.needs_prepare();

        // Title + 3-step visual progress stepper
        draw_text(
            dc,
            fonts.heading,
            &format!("{}  —  {}", g.name, tr(lang, "Setup Wizard")),
            48,
            top_y,
            w - 96,
            38,
            th.mint,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        let step_y = top_y + 48;
        let step_w = (w - 160) / 3;
        let steps = [
            (tr(lang, "1. Installed"), true, false),
            (tr(lang, "2. Game Copy"), !needs_copy, needs_copy),
            (tr(lang, "3. Prepare & Play"), !needs_copy && !needs_prep, !needs_copy && needs_prep),
        ];
        for (i, (lbl, done, active)) in steps.iter().enumerate() {
            let sx = 48 + i as i32 * (step_w + 32);
            let (sbg, sbd, sfg) = if *done {
                (rgb(20, 66, 52), th.mint, th.mint)
            } else if *active {
                (rgb(66, 48, 22), th.warn, th.snow)
            } else {
                (th.card, th.border, th.muted)
            };
            round_card(dc, sx, step_y, step_w, 46, 12, sbg, sbd);
            let prefix = if *done { "✓  " } else if *active { "●  " } else { "○  " };
            draw_text(dc, fonts.bold, &format!("{prefix}{lbl}"), sx + 16, step_y, step_w - 32, 46, sfg, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }

        // Main card split: Left 62% actionable wizard steps, Right 38% live explanation & input checklist
        let body_y = step_y + 64;
        let body_h = content_h - 114;
        let left_w = (w - 120) * 62 / 100;
        let right_x = 48 + left_w + 24;
        let right_w = w - right_x - 48;

        let mut actions: Vec<(String, String, u32)> = Vec::new();
        let prompt_title = if needs_copy {
            let shown = app.wizard_candidates.len().min(4);
            for cand in app.wizard_candidates.iter().take(shown) {
                let fname = cand
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| cand.path.to_string_lossy().into_owned());
                let sub = if cand.size > 0 {
                    format!("{}  ·  {}  ·  {}", cand.reason, config::format_bytes_human(cand.size), cand.path.display())
                } else {
                    format!("{}  ·  {}", cand.reason, cand.path.display())
                };
                actions.push((format!("★  {fname}"), sub, th.mint));
            }
            actions.push((
                tr(lang, "Auto-Scan USB & PS5 Storage").to_owned(),
                tr(lang, "Finds your ROM or ISO automatically on USB (E:), External Drive (D:), and PS5 storage.").to_owned(),
                th.cyan,
            ));
            actions.push((
                tr(lang, "Browse Drives Manually").to_owned(),
                tr(lang, "Pick any ROM, ISO, or folder directly from USB pendrive, external NVMe, or PS5 storage.").to_owned(),
                th.snow,
            ));
            actions.push((
                tr(lang, "Upload From Phone (QR Code)").to_owned(),
                tr(lang, "Opens the QR code page so you can send a ROM or ISO over Wi-Fi without a USB drive.").to_owned(),
                th.warn,
            ));
            tr(lang, "Step 2: Provide your own copy of the game")
        } else if needs_prep {
            actions.push((
                tr(lang, "Run Automatic File Setup").to_owned(),
                tr(lang, "Runs the game's built-in extractor directly on PS5, then returns here so you can play.").to_owned(),
                th.cyan,
            ));
            actions.push((
                tr(lang, "Browse Drives Manually").to_owned(),
                tr(lang, "Pick any ROM, ISO, or folder directly from USB pendrive, external NVMe, or PS5 storage.").to_owned(),
                th.snow,
            ));
            actions.push((
                tr(lang, "Return to Library").to_owned(),
                String::new(),
                th.muted,
            ));
            tr(lang, "Step 3: One-time file preparation on PS5")
        } else {
            actions.push((tr(lang, "PLAY GAME").to_owned(), g.executable_rel.clone(), th.mint));
            actions.push((
                tr(lang, "Configure Game Options").to_owned(),
                tr(lang, "Adjust resolution, 60 FPS, widescreen, VSync and other per-game settings with DualSense.").to_owned(),
                th.cyan,
            ));
            if !g.setup_inputs().is_empty() {
                actions.push((
                    tr(lang, "Browse Drives Manually").to_owned(),
                    tr(lang, "Pick any ROM, ISO, or folder directly from USB pendrive, external NVMe, or PS5 storage.").to_owned(),
                    th.snow,
                ));
            }
            actions.push((tr(lang, "Return to Library").to_owned(), String::new(), th.muted));
            tr(lang, "Ready to Play! All required files are configured.")
        };

        draw_text(dc, fonts.heading, prompt_title, 48, body_y, left_w, 36, th.snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);

        let mut ay = body_y + 46;
        if needs_copy && app.wizard_scanned && !app.wizard_candidates.is_empty() {
            draw_text(dc, fonts.small, tr(lang, "Found on USB / PS5 — Press X to use:"), 48, ay, left_w, 24, th.mint, DT_LEFT | DT_SINGLELINE);
            ay += 28;
        }
        let rh = ((body_h - 90) / actions.len().max(1) as i32).clamp(64, 88);
        for (i, (title, sub, accent)) in actions.iter().enumerate() {
            let sel = i == app.wizard_row;
            round_card(dc, 48, ay, left_w, rh, 12, if sel { th.card_sel } else { th.card }, if sel { *accent } else { th.border });
            if sel {
                fill_rect_rgb(dc, 48, ay + 8, 6, rh - 16, *accent);
                draw_ps_icon(dc, 80, ay + rh / 2, 14, PsBtn::Cross);
            }
            let tx = if sel { 108 } else { 74 };
            draw_text(dc, fonts.bold, title, tx, ay + 10, left_w - (tx - 48) - 20, 30, if sel { *accent } else { th.snow }, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            if !sub.is_empty() {
                draw_text(dc, fonts.small, sub, tx, ay + 42, left_w - (tx - 48) - 20, 26, th.muted, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            }
            ay += rh + 8;
        }

        // Right card: Required files checklist & hints
        round_card(dc, right_x, body_y, right_w, body_h, 14, th.card, th.border);
        let mut ry = body_y + 24;
        draw_text(dc, fonts.heading, tr(lang, "Easy Setup"), right_x + 24, ry, right_w - 48, 34, th.mint, DT_LEFT | DT_SINGLELINE);
        ry += 44;

        for inp in g.setup_inputs() {
            let (tag, col) = match g.input_status(&inp) {
                InputState::Ready(_) => ("✓ READY", th.mint),
                InputState::Missing => ("! REQUIRED", th.warn),
                InputState::OptionalMissing => ("○ OPTIONAL", th.muted),
            };
            draw_text(dc, fonts.bold, &format!("{tag}  ·  {}", inp.label), right_x + 24, ry, right_w - 48, 28, col, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            ry += 30;
            if !inp.extensions.is_empty() {
                let exts = inp.extensions.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ");
                draw_text(dc, fonts.small, &format!("Formats: {exts}"), right_x + 24, ry, right_w - 48, 24, th.muted, DT_LEFT | DT_SINGLELINE);
                ry += 26;
            }
            if !inp.extract.is_empty() {
                draw_text(dc, fonts.small, &format!("Auto-unpack on PS5: {}", inp.extract), right_x + 24, ry, right_w - 48, 24, th.cyan, DT_LEFT | DT_SINGLELINE);
                ry += 26;
            }
            if !inp.help.is_empty() {
                draw_text(dc, fonts.small, &inp.help, right_x + 24, ry, right_w - 48, 72, th.snow, DT_LEFT | DT_WORDBREAK);
                ry += 78;
            }
            ry += 8;
        }

        if needs_copy && app.wizard_scanned && app.wizard_candidates.is_empty() {
            round_card(dc, right_x + 20, body_y + body_h - 140, right_w - 40, 116, 10, rgb(28, 42, 52), th.warn);
            draw_text(dc, fonts.bold, tr(lang, "No matching ROM/ISO found on USB or PS5 storage yet."), right_x + 36, body_y + body_h - 128, right_w - 72, 34, th.warn, DT_LEFT | DT_WORDBREAK);
            draw_text(dc, fonts.small, tr(lang, "Plug in a USB pendrive with your game copy, browse manually, or upload via Phone QR."), right_x + 36, body_y + body_h - 86, right_w - 72, 52, th.snow, DT_LEFT | DT_WORDBREAK);
        }
    }

    unsafe fn paint_game_details(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let Some(g) = app.games.get(app.detail_game_idx) else {
            return;
        };
        let lang = app.lang();

        // Header + two unmistakable sub-tabs ([L2] Game Options | PS5 & Files [R2])
        draw_text(dc, fonts.heading, &g.name, 48, top_y, 580, 42, th.mint, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

        let mut tx = 650;
        tx += draw_key_pill(dc, fonts.small, tx, top_y + 7, 28, "L2") + 10;
        let opts_lbl = format!("{} ({})", tr(lang, "Game Options"), app.detail_setting_rows.len());
        let ps5_lbl = tr(lang, "PS5 & Files");
        for (tab_id, lbl) in [(DetailTab::GameOptions, opts_lbl.as_str()), (DetailTab::Ps5AndFiles, ps5_lbl)] {
            let active = app.detail_tab == tab_id;
            let tw = (lbl.len() as i32 * 12 + 40).max(170);
            round_card(dc, tx, top_y, tw, 42, 10, if active { th.mint } else { th.card }, if active { th.mint } else { th.border });
            draw_text(dc, fonts.bold, lbl, tx, top_y, tw, 42, if active { th.bg } else { th.snow }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            tx += tw + 10;
        }
        let _ = draw_key_pill(dc, fonts.small, tx, top_y + 7, 28, "R2");

        let body_y = top_y + 56;
        let body_h = content_h - 56;
        let left_w = (w - 120) * 60 / 100;
        let right_x = 48 + left_w + 24;
        let right_w = w - right_x - 48;

        match app.detail_tab {
            DetailTab::GameOptions => {
                if app.detail_setting_rows.is_empty() {
                    round_card(dc, 48, body_y + 40, w - 96, 220, 14, th.card, th.border);
                    draw_text(dc, fonts.heading, tr(lang, "This title has no extra manifest options yet."), 88, body_y + 95, w - 176, 40, th.snow, DT_CENTER | DT_SINGLELINE);
                    draw_text(dc, fonts.body, tr(lang, "Press R2 to configure DualSense controls, Graphics API, files and saves."), 88, body_y + 150, w - 176, 40, th.muted, DT_CENTER | DT_SINGLELINE);
                    return;
                }
                let visible = 8usize;
                let start = (app.detail_row / visible) * visible;
                let rh = ((body_h - 16) / visible as i32).clamp(58, 76);
                for slot in 0..visible {
                    let idx = start + slot;
                    if idx >= app.detail_setting_rows.len() {
                        break;
                    }
                    let row = &app.detail_setting_rows[idx];
                    let ry = body_y + slot as i32 * (rh + 6);
                    let sel = idx == app.detail_row;
                    round_card(dc, 48, ry, left_w, rh, 10, if sel { th.card_sel } else { th.card }, if sel { th.mint } else { th.border });
                    if sel {
                        fill_rect_rgb(dc, 48, ry + 6, 6, rh - 12, th.mint);
                    }
                    draw_text(dc, fonts.bold, &row.setting.label, 72, ry, left_w * 56 / 100, rh, th.snow, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                    let val_str = format!("◀  {}  ▶", row.current_label);
                    draw_text(dc, fonts.mono, &val_str, 48 + left_w * 56 / 100, ry, left_w * 44 / 100 - 24, rh, if sel { th.mint } else { th.muted }, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                }

                // Right Live Help Card for focused game option
                let cur = &app.detail_setting_rows[app.detail_row.min(app.detail_setting_rows.len() - 1)];
                paint_help_card(
                    dc,
                    right_x,
                    body_y,
                    right_w,
                    body_h,
                    fonts,
                    th,
                    lang,
                    &cur.setting.label,
                    &cur.current_label,
                    if cur.setting.help.is_empty() {
                        tr(lang, "Use Left / Right (or X) to cycle this setting.")
                    } else {
                        &cur.setting.help
                    },
                    true,
                );
            }
            DetailTab::Ps5AndFiles => {
                let wiz_badge = if g.needs_setup() {
                    tr(lang, "Needs Game Files")
                } else if g.needs_prepare() {
                    tr(lang, "Needs Prepare")
                } else {
                    tr(lang, "Setup Ready")
                };
                let rows: [(&str, String, bool, u32, &str); 9] = [
                    (tr(lang, "Play"), format!("[X] {} ▸", tr(lang, "Run")), false, th.mint, tr(lang, "Launches the game immediately with your current DualSense, graphics, and manifest settings.")),
                    (tr(lang, "Open Setup Wizard"), format!("{wiz_badge}  ▸"), false, th.cyan, tr(lang, "Guided 3-step wizard to auto-find your ROM/ISO on USB, browse PS5 drives, or unpack disc images.")),
                    (tr(lang, "Executable"), if g.available_exes.len() > 1 { format!("◀  {}  ▶", g.executable_rel) } else { g.executable_rel.clone() }, g.available_exes.len() > 1, th.snow, tr(lang, "Pick which Windows .exe file inside the game folder is launched when you press Play.")),
                    (tr(lang, "Controls"), format!("◀  {}  ▶", tr(lang, g.input_mode.label_key())), true, th.snow, tr(lang, "Auto uses native DualSense XInput if supported; switch to Mouse+WASD or FPS if a port expects keyboard/mouse.")),
                    (tr(lang, "Graphics API"), format!("◀  {}  ▶", g.graphics_override.label()), true, th.snow, tr(lang, "Auto chooses the best renderer. Try DXVK (D3D9/11), Zink (OpenGL), or Software GDI if a game shows a black screen.")),
                    (tr(lang, "Backup Saves"), format!("{} ZIP  ▸", library::list_backups_for_game(&g.id).len()), false, th.snow, tr(lang, "Saves a timestamped ZIP backup of this game's save files to C:\\RecompLauncher\\saves-backups.")),
                    (tr(lang, "Restore Saves"), format!("[X] {} ▸", tr(lang, "Run")), false, th.snow, tr(lang, "Restores the most recent ZIP save backup back into this game's folder.")),
                    (tr(lang, "Update"), format!("{}  ▸", g.version), false, th.snow, tr(lang, "Downloads the latest Windows release from recomplauncher.com while keeping your saves and settings.")),
                    (tr(lang, "Uninstall"), format!("[X] {} ▸", tr(lang, "Remove")), false, th.danger, tr(lang, "Deletes the game folder from storage (backs up saves first if Auto Backup is enabled).")),
                ];

                let rh = ((body_h - 16) / rows.len() as i32).clamp(52, 68);
                for (i, (label, val, _is_toggle, accent, _help)) in rows.iter().enumerate() {
                    let ry = body_y + i as i32 * (rh + 6);
                    let sel = i == app.detail_row;
                    round_card(dc, 48, ry, left_w, rh, 10, if sel { th.card_sel } else { th.card }, if sel { *accent } else { th.border });
                    if sel {
                        fill_rect_rgb(dc, 48, ry + 6, 6, rh - 12, *accent);
                    }
                    draw_text(dc, fonts.bold, label, 72, ry, left_w * 52 / 100, rh, if sel { *accent } else { th.snow }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                    draw_text(dc, fonts.mono, val, 48 + left_w * 52 / 100, ry, left_w * 48 / 100 - 24, rh, if sel { th.snow } else { th.muted }, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                }

                let cur = &rows[app.detail_row.min(rows.len() - 1)];
                paint_help_card(dc, right_x, body_y, right_w, body_h, fonts, th, lang, cur.0, &cur.1, cur.4, cur.2);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_help_card(
        dc: HDC,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        fonts: &Fonts,
        th: &Theme,
        lang: Lang,
        title: &str,
        value: &str,
        help: &str,
        is_selector: bool,
    ) {
        round_card(dc, x, y, w, h, 14, th.card, th.border);
        fill_rect_rgb(dc, x, y, w, 5, th.mint);
        draw_text(dc, fonts.small, tr(lang, "Option Help"), x + 26, y + 22, w - 52, 24, th.mint, DT_LEFT | DT_SINGLELINE);
        draw_text(dc, fonts.heading, title, x + 26, y + 52, w - 52, 68, th.snow, DT_LEFT | DT_WORDBREAK);
        round_card(dc, x + 26, y + 128, w - 52, 48, 10, th.bg, th.border);
        draw_text(dc, fonts.mono, value, x + 40, y + 128, w - 80, 48, th.mint, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        draw_text(dc, fonts.body, help, x + 26, y + 196, w - 52, h - 290, th.snow, DT_LEFT | DT_WORDBREAK);

        // Explicit "How to change" box at bottom so nothing is ever ambiguous!
        let by = y + h - 84;
        round_card(dc, x + 22, by, w - 44, 62, 10, rgb(18, 30, 38), th.border);
        if is_selector {
            let pw = draw_key_pill(dc, fonts.small, x + 36, by + 18, 26, "< >");
            draw_text(dc, fonts.small, tr(lang, "Use Left / Right (or X) to cycle this setting."), x + 46 + pw, by + 10, w - 90 - pw, 42, th.muted, DT_LEFT | DT_VCENTER | DT_WORDBREAK);
        } else {
            draw_ps_icon(dc, x + 50, by + 31, 13, PsBtn::Cross);
            draw_text(dc, fonts.small, tr(lang, "Press X to activate this action."), x + 74, by + 10, w - 110, 42, th.muted, DT_LEFT | DT_VCENTER | DT_WORDBREAK);
        }
    }

    unsafe fn paint_web_qr(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let lang = app.lang();
        round_card(dc, 80, top_y + 18, w - 160, content_h - 36, 16, th.card, th.border);
        let qr_px = 400;
        let qx = 140;
        let qy = top_y + (content_h - qr_px) / 2;
        if let Some(qr) = &app.qr {
            draw_qr(dc, qr, qx, qy, qr_px);
        }
        let tx = qx + qr_px + 60;
        let tw = w - tx - 120;
        draw_text(dc, fonts.title, tr(lang, "Web Companion"), tx, qy + 18, tw, 46, th.mint, DT_LEFT | DT_SINGLELINE);
        draw_text(dc, fonts.body, tr(lang, "Scan this QR code on your phone or PC (same Wi-Fi)"), tx, qy + 78, tw, 54, th.snow, DT_LEFT | DT_WORDBREAK);
        if let Some(web) = &app.web {
            round_card(dc, tx, qy + 146, tw, 110, 12, th.bg, th.mint);
            draw_text(dc, fonts.heading, &web.url, tx + 24, qy + 160, tw - 48, 38, th.mint, DT_LEFT | DT_SINGLELINE);
            draw_text(dc, fonts.heading, &format!("PIN:  {}", web.pin), tx + 24, qy + 206, tw - 48, 38, th.snow, DT_LEFT | DT_SINGLELINE);
        }
        draw_text(
            dc,
            fonts.body,
            tr(lang, "Upload ROMs / ISOs, browse & install catalog, edit folders, backup saves, and download logs."),
            tx,
            qy + 282,
            tw,
            100,
            th.muted,
            DT_LEFT | DT_WORDBREAK,
        );
    }

    unsafe fn paint_settings(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let lang = app.lang();
        let fg_label = match app.framegen {
            2 => "2x".to_owned(),
            3 => "3x".to_owned(),
            4 => "4x".to_owned(),
            _ => tr(lang, "Off").to_owned(),
        };
        let remote_label = match app.remote {
            RemoteInput::Off => tr(lang, "Off").to_owned(),
            RemoteInput::Browser => {
                if !app.remote_status.pin.is_empty() {
                    format!("{} (PIN {})", tr(lang, "Browser"), app.remote_status.pin)
                } else {
                    tr(lang, "Browser").to_owned()
                }
            }
            RemoteInput::Sender => "txin-sender".to_owned(),
            RemoteInput::Both => tr(lang, "Both").to_owned(),
        };

        let rows: [(&str, String, bool, &str); 11] = [
            (tr(lang, "Language"), format!("◀  {}  ▶", app.ui.language.display_name()), true, tr(lang, "Switches all menus, Setup Wizard hints, and DualSense legends immediately.")),
            (tr(lang, "Install Folder"), format!("◀  {}  ▶", app.ui.install_root), true, tr(lang, "Choose whether new games from Discover install to internal storage (C:/F:), external drive (D:), or USB (E:).")),
            (tr(lang, "Auto Backup Saves Before Update"), format!("◀  {}  ▶", tr(lang, if app.ui.auto_backup_saves { "On" } else { "Off" })), true, tr(lang, "Automatically creates a ZIP backup of your save files before updating or uninstalling a game.")),
            (tr(lang, "Frame Generation"), format!("◀  {fg_label}  ▶"), true, tr(lang, "Interpolates extra frames (2x/3x/4x) for smoother motion on 60/120 Hz TVs. Applies on next launch.")),
            (tr(lang, "Show FPS HUD"), format!("◀  {}  ▶", tr(lang, if app.show_fps { "On" } else { "Off" })), true, tr(lang, "Displays a compact real-time FPS counter in the corner while playing.")),
            (tr(lang, "In-Game Toasts"), format!("◀  {}  ▶", tr(lang, if app.toasts { "On" } else { "Off" })), true, tr(lang, "Shows brief on-screen notifications when a game boots or saves settings.")),
            (tr(lang, "Remote PC Input"), format!("◀  {remote_label}  ▶"), true, tr(lang, "Allows sending keyboard/mouse input from a browser or PC on the same Wi-Fi (useful for desktop setup screens).")),
            (tr(lang, "Diagnostic Trace (Next Launch)"), format!("◀  {}  ▶", app.diag_mode.label()), true, tr(lang, "Captures extra Vulkan/Wine logs on the next launch only (downloadable from Web Companion).")),
            (tr(lang, "Manage Scan Folders"), format!("{}  ▸", app.paths.len()), false, tr(lang, "Add or remove folders scanned for manually copied PC recompilations (e.g. D:\\recomps or E:\\recomps).")),
            (tr(lang, "Clear Shader Cache"), format!("[X] {} ▸", tr(lang, "Run")), false, tr(lang, "Deletes cached compiled shaders if a game has graphical glitches after an update.")),
            (tr(lang, "Restart RecompLauncher"), format!("[X] {} ▸", tr(lang, "Run")), false, tr(lang, "Cleanly restarts RecompLauncher to apply display or profile changes immediately.")),
        ];

        let left_w = (w - 112) * 62 / 100;
        let right_x = 44 + left_w + 24;
        let right_w = w - right_x - 44;

        let rh = ((content_h - 30) / rows.len() as i32).clamp(50, 66);
        for (i, (label, val, _, _)) in rows.iter().enumerate() {
            let ry = top_y + i as i32 * (rh + 6);
            let sel = i == app.settings_idx;
            round_card(dc, 44, ry, left_w, rh, 10, if sel { th.card_sel } else { th.card }, if sel { th.mint } else { th.border });
            if sel {
                fill_rect_rgb(dc, 44, ry + 6, 6, rh - 12, th.mint);
            }
            draw_text(dc, fonts.bold, label, 68, ry, left_w * 56 / 100, rh, th.snow, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            draw_text(dc, fonts.mono, val, 44 + left_w * 56 / 100, ry, left_w * 44 / 100 - 20, rh, if sel { th.mint } else { th.muted }, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }

        let cur = &rows[app.settings_idx.min(rows.len() - 1)];
        paint_help_card(dc, right_x, top_y, right_w, content_h - 6, fonts, th, lang, cur.0, &cur.1, cur.3, cur.2);
    }

    unsafe fn paint_file_browser(dc: HDC, w: i32, top_y: i32, content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let heading = match &app.browser_dir {
            Some(d) => format!("Browse: {}", d.display()),
            None => tr(app.lang(), "Select PS5 Storage Drive").to_owned(),
        };
        draw_text(dc, fonts.heading, &heading, 56, top_y, w - 112, 40, th.mint, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);

        let start = (app.browser_idx / BROWSER_ROWS) * BROWSER_ROWS;
        let rh = ((content_h - 56) / BROWSER_ROWS as i32).clamp(50, 64);
        for slot in 0..BROWSER_ROWS {
            let idx = start + slot;
            if idx >= app.browser_items.len() {
                break;
            }
            let item = &app.browser_items[idx];
            let ry = top_y + 48 + slot as i32 * (rh + 5);
            let sel = idx == app.browser_idx;
            let border = if sel { th.mint } else if item.ext_match { rgb(48, 122, 96) } else { th.border };
            round_card(dc, 56, ry, w - 112, rh, 10, if sel { th.card_sel } else { th.card }, border);
            let prefix = if item.is_dir { "[DIR]  " } else if item.ext_match { "★  " } else { "" };
            let txt_col = if sel || item.ext_match { th.mint } else { th.snow };
            draw_text(dc, fonts.bold, &format!("{prefix}{}", item.label), 84, ry, w - 360, rh, txt_col, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            if item.size > 0 {
                draw_text(dc, fonts.mono, &config::format_bytes_human(item.size), w - 260, ry, 180, rh, th.muted, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
            }
        }
    }

    unsafe fn paint_scan_folders(dc: HDC, w: i32, top_y: i32, _content_h: i32, app: &AppState, fonts: &Fonts, th: &Theme) {
        let lang = app.lang();
        draw_text(dc, fonts.heading, tr(lang, "Scan Folders"), 56, top_y, w - 112, 40, th.mint, DT_LEFT | DT_SINGLELINE);
        for (i, path) in app.paths.iter().enumerate() {
            let ry = top_y + 54 + i as i32 * 64;
            let sel = i == app.folder_idx;
            round_card(dc, 56, ry, w - 112, 56, 10, if sel { th.card_sel } else { th.card }, if sel { th.mint } else { th.border });
            draw_text(dc, fonts.mono, path, 84, ry, w - 340, 56, th.snow, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            draw_ps_icon(dc, w - 196, ry + 28, 12, PsBtn::Square);
            draw_text(dc, fonts.small, tr(lang, "Remove"), w - 176, ry, 104, 56, th.muted, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        }
        let add_y = top_y + 54 + app.paths.len() as i32 * 64;
        let sel = app.folder_idx == app.paths.len();
        round_card(dc, 56, add_y, w - 112, 56, 10, if sel { th.card_sel } else { th.card }, if sel { th.mint } else { th.border });
        draw_ps_icon(dc, 84, add_y + 28, 13, PsBtn::Cross);
        draw_text(dc, fonts.bold, &format!("+ {}", tr(lang, "Add Folder")), 110, add_y, w - 200, 56, th.mint, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    }

    unsafe fn load_proc(dll: &str, name: &str) -> Option<usize> {
        let wdll = wide(dll);
        let h = LoadLibraryW(wdll.as_ptr());
        if h.is_null() {
            return None;
        }
        let cname = CString::new(name).ok()?;
        let proc = GetProcAddress(h, cname.as_ptr() as *const u8)?;
        Some(proc as usize)
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let app = &mut *ptr;

        match msg {
            WM_ERASEBKGND => 1,
            WM_TIMER => {
                if app.poll_pad_and_services(hwnd) {
                    InvalidateRect(hwnd, null(), 0);
                }
                if app.should_quit {
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_KEYDOWN => {
                let vk = wparam as u16;
                let mapped = match vk {
                    VK_UP => UP,
                    VK_DOWN => DOWN,
                    VK_LEFT => LEFT,
                    VK_RIGHT => RIGHT,
                    VK_RETURN => CROSS,
                    VK_SPACE if !(app.screen == Screen::Main && app.tab == Tab::Discover && !app.osk.active) => CROSS,
                    VK_ESCAPE => CIRCLE,
                    VK_TAB => R1,
                    VK_PRIOR => L2,
                    VK_NEXT => R2,
                    VK_F2 => TRIANGLE,
                    VK_F3 => SQUARE,
                    VK_F4 => START,
                    VK_BACK => {
                        if app.screen == Screen::Main && app.tab == Tab::Discover && !app.search_query.is_empty() {
                            app.search_query.pop();
                            app.rebuild_catalog_filter();
                            InvalidateRect(hwnd, null(), 0);
                            return 0;
                        }
                        CIRCLE
                    }
                    _ => 0,
                };
                if mapped != 0 {
                    app.handle_button(mapped, hwnd);
                    InvalidateRect(hwnd, null(), 0);
                    if app.should_quit {
                        DestroyWindow(hwnd);
                    }
                }
                0
            }
            WM_CHAR => {
                if app.screen == Screen::Main && app.tab == Tab::Discover && !app.osk.active {
                    if let Some(ch) = char::from_u32(wparam as u32) {
                        if ch.is_ascii_graphic() || ch == ' ' {
                            if app.search_query.len() < 36 {
                                app.search_query.push(ch);
                                app.disc_idx = 0;
                                app.rebuild_catalog_filter();
                                InvalidateRect(hwnd, null(), 0);
                            }
                        }
                    }
                }
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1);
                let h = (rc.bottom - rc.top).max(1);

                let mem_dc = CreateCompatibleDC(dc);
                let bmp = CreateCompatibleBitmap(dc, w, h);
                let old_bmp = SelectObject(mem_dc, bmp as HGDIOBJ);
                paint_frame(mem_dc, w, h, app);
                BitBlt(dc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                DeleteObject(bmp as HGDIOBJ);
                DeleteDC(mem_dc);
                EndPaint(hwnd, &ps);
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                KillTimer(hwnd, 1);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub fn run() -> i32 {
        let mut app = AppState::new();
        unsafe {
            let class = wide("RecompLauncherPS5Window");
            let instance = GetModuleHandleW(null());
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            if RegisterClassW(&wc) == 0 {
                eprintln!("RecompLauncher-PS5: RegisterClassW failed");
                return 1;
            }
            let title = wide("RecompLauncher");
            let w = GetSystemMetrics(SM_CXSCREEN).max(1280);
            let h = GetSystemMetrics(SM_CYSCREEN).max(720);
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                w,
                h,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                eprintln!("RecompLauncher-PS5: CreateWindowExW failed");
                return 1;
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut app as *mut AppState as isize);
            ShowWindow(hwnd, SW_SHOW);
            SetTimer(hwnd, 1, 25, None);

            // Marker string checked by stage.py and flag read by pw_runner.bin!
            config::write_library_window_flag();
            println!(
                "RecompLauncher-PS5: library window opened (XInput={})",
                app.read_pad.is_some()
            );
            if config::clear_startup_problem() {
                println!(
                    "RecompLauncher-PS5: removed previous {}",
                    config::STARTUP_PROBLEM_FILE
                );
            }

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(mut web) = app.web.take() {
            web.shutdown();
        }
        0
    }
}

#[cfg(windows)]
pub fn run() -> i32 {
    win_ui::run()
}
