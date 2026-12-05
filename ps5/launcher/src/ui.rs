//! 1920x1080 DualSense + Keyboard Win32/GDI TV interface for RecompLauncher PS5.
//!
//! Tabs (L1 / R1 or Tab):
//!   0: Library       — Installed & locally discovered PC recomps, cover preview, Play / Setup / Fav
//!   1: Discover      — Live `recomplauncher.com` catalog, origin filters, search, 1-click Install
//!   2: Web Companion — QR code, LAN URL, 6-digit PIN for phone/PC catalog search & ROM uploads
//!   3: Settings      — Language, Install Folder, FrameGen, FPS HUD, Toasts, Remote PC Input,
//!                      Diagnostic Trace, Scan Folders, Shader Cache, Restart
//!
//! Sub-screens:
//!   - GameDetails    — Easy Setup file slots, Run Setup Tool, Executable picker, Controls preset,
//!                      Graphics API override, Save Backup/Restore, Update, Uninstall
//!   - FileBrowser    — Browse PS5 drives (D:, E:, F:, C:) to pick ROMs/ISOs/folders
//!   - ScanFolders    — Add/remove folders in `game_paths.txt`
//!   - Launching      — Smooth branded splash card before handing off to `pw_runner.bin`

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

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        VK_BACK, VK_DOWN, VK_ESCAPE, VK_F2, VK_F3, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN,
        VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use crate::art::{self, ArtCache, DibImage, QrMatrix};
    use crate::catalog::{self, CatalogApp};
    use crate::config::{self, RemoteInput, RemoteInputStatus, UiSettings};
    use crate::handoff::{self, DiagnosticTraceMode, HandoffRequest};
    use crate::i18n::{tr, Lang};
    use crate::install::InstallManager;
    use crate::library::{self, InputState, InstalledGame};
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
    const LIST_ROWS: usize = 8;
    const BROWSER_ROWS: usize = 10;
    const CONFIRM_TIMEOUT: Duration = Duration::from_secs(3);
    const LAUNCH_SPLASH_TICKS: u8 = 8;

    const ORIGIN_FILTERS: &[&str] = &[
        "All", "N64", "GC / Wii", "Xbox", "PS2", "PS1 / PSP", "Nintendo", "PC", "Other",
    ];

    const BG_RGB: (u8, u8, u8) = (14, 23, 29);
    const CARD_RGB: (u8, u8, u8) = (24, 37, 44);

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
        Discover,
        WebQr,
        Settings,
    }

    impl Tab {
        const ALL: [Tab; 4] = [Tab::Library, Tab::Discover, Tab::WebQr, Tab::Settings];

        fn next(self) -> Self {
            match self {
                Tab::Library => Tab::Discover,
                Tab::Discover => Tab::WebQr,
                Tab::WebQr => Tab::Settings,
                Tab::Settings => Tab::Library,
            }
        }

        fn prev(self) -> Self {
            match self {
                Tab::Library => Tab::Settings,
                Tab::Discover => Tab::Library,
                Tab::WebQr => Tab::Discover,
                Tab::Settings => Tab::WebQr,
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Screen {
        Main,
        GameDetails,
        FileBrowser,
        ScanFolders,
        Launching,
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

    #[derive(Clone)]
    struct BrowserItem {
        label: String,
        path: PathBuf,
        is_dir: bool,
        size: u64,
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

    struct AppState {
        tab: Tab,
        screen: Screen,
        ui: UiSettings,
        paths: Vec<String>,
        games: Vec<InstalledGame>,
        lib_idx: usize,

        // Discover catalog
        catalog_shared: Arc<Mutex<Vec<CatalogApp>>>,
        catalog_status: Arc<Mutex<String>>,
        catalog_dirty: Arc<std::sync::atomic::AtomicBool>,
        catalog_items: Vec<CatalogApp>,
        filtered_indices: Vec<usize>,
        origin_idx: usize,
        search_query: String,
        sort_alpha: bool,
        disc_idx: usize,

        // Game details / Easy Setup
        detail_game_idx: usize,
        detail_row: usize,
        detail_input_target: Option<String>,

        // File browser
        browser_purpose: BrowserPurpose,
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

            let status_msg = config::take_last_exit_banner().unwrap_or_default();

            let mut state = Self {
                tab: if games.is_empty() { Tab::Discover } else { Tab::Library },
                screen: Screen::Main,
                ui,
                paths,
                games,
                lib_idx: 0,
                catalog_shared,
                catalog_status,
                catalog_dirty,
                catalog_items: initial_apps,
                filtered_indices: Vec::new(),
                origin_idx: 0,
                search_query: String::new(),
                sort_alpha: false,
                disc_idx: 0,
                detail_game_idx: 0,
                detail_row: 0,
                detail_input_target: None,
                browser_purpose: BrowserPurpose::PickSetupInput,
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
            state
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
                            *st = format!("{} ({count} titles)", snap.status_note);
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
            self.storage_line = config::storage_summary_line();
        }

        fn rebuild_catalog_filter(&mut self) {
            let origin = ORIGIN_FILTERS[self.origin_idx];
            let q = self.search_query.trim().to_ascii_lowercase();
            let mut indices: Vec<usize> = self
                .catalog_items
                .iter()
                .enumerate()
                .filter(|(_, a)| {
                    let origin_ok = origin == "All" || a.origin_bucket() == origin;
                    let q_ok = q.is_empty()
                        || a.display_name().to_ascii_lowercase().contains(&q)
                        || a.origin.to_ascii_lowercase().contains(&q)
                        || a.blurb.to_ascii_lowercase().contains(&q)
                        || a.id.to_ascii_lowercase().contains(&q);
                    origin_ok && q_ok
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

        fn is_installed_app(&self, app_id: &str) -> Option<&InstalledGame> {
            self.games.iter().find(|g| g.id.eq_ignore_ascii_case(app_id))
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

        fn detail_rows_count(&self) -> usize {
            let Some(g) = self.games.get(self.detail_game_idx) else {
                return 0;
            };
            let input_rows = g.setup_inputs().len();
            let prep_row = usize::from(g.prepare_step().is_some());
            // Play + Inputs + optional Prepare + Exe + Controls + Graphics + Backup + Restore + Update/Reinstall + Uninstall
            1 + input_rows + prep_row + 7
        }

        fn open_browser(&mut self, purpose: BrowserPurpose, start_dir: Option<PathBuf>) {
            self.browser_purpose = purpose;
            self.browser_dir = start_dir;
            self.refresh_browser();
            self.screen = Screen::FileBrowser;
        }

        fn refresh_browser(&mut self) {
            self.browser_items.clear();
            if let Some(dir) = &self.browser_dir {
                // Parent entry
                let parent = dir.parent().map(Path::to_path_buf);
                self.browser_items.push(BrowserItem {
                    label: ".. (Up)".into(),
                    path: parent.unwrap_or_default(),
                    is_dir: true,
                    size: 0,
                });
                if self.browser_purpose == BrowserPurpose::AddScanFolder {
                    self.browser_items.push(BrowserItem {
                        label: format!("[+] Select THIS folder: {}", dir.display()),
                        path: dir.clone(),
                        is_dir: false,
                        size: 0,
                    });
                } else if self.browser_purpose == BrowserPurpose::PickSetupInput {
                    self.browser_items.push(BrowserItem {
                        label: format!("[+] Use THIS folder: {}", dir.display()),
                        path: dir.clone(),
                        is_dir: false,
                        size: 0,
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
                            Some(BrowserItem {
                                label: name,
                                path: p,
                                is_dir: meta.is_dir(),
                                size: if meta.is_file() { meta.len() } else { 0 },
                            })
                        })
                        .collect();
                    entries.sort_by(|a, b| {
                        b.is_dir
                            .cmp(&a.is_dir)
                            .then_with(|| a.label.to_ascii_lowercase().cmp(&b.label.to_ascii_lowercase()))
                    });
                    self.browser_items.extend(entries);
                }
            } else {
                // Top-level PS5 drives view
                for (label, path) in [
                    ("D:\\  (External USB/NVMe /mnt/ext1)", r"D:\"),
                    ("E:\\  (USB Drive /mnt/usb0)", r"E:\"),
                    ("F:\\  (Internal /data)", r"F:\"),
                    ("C:\\RecompLauncher  (App Storage)", r"C:\RecompLauncher"),
                    ("C:\\  (Wine Drive C)", r"C:\"),
                ] {
                    let p = PathBuf::from(path);
                    if p.is_dir() {
                        self.browser_items.push(BrowserItem {
                            label: label.into(),
                            path: p,
                            is_dir: true,
                            size: 0,
                        });
                    }
                }
            }
            self.browser_idx = 0;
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
                        format!("{} — Setup", g.name),
                        "Desktop Mode  ·  Mouse + Keyboard".into(),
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
                            handoff::write_game_handoff(&req).map(|_| ())
                        }
                    } else {
                        Err("Selected game not found".into())
                    }
                }
                PendingHandoff::PrepareTool(idx) => {
                    if let Some(g) = self.games.get(idx) {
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
            // Clear expired confirm banners
            if let Some((_, at)) = self.confirm {
                if Instant::now().duration_since(at) > CONFIRM_TIMEOUT {
                    self.confirm = None;
                }
            }

            match self.screen {
                Screen::Main => self.handle_main_button(btn, hwnd),
                Screen::GameDetails => self.handle_detail_button(btn),
                Screen::FileBrowser => self.handle_browser_button(btn),
                Screen::ScanFolders => self.handle_folders_button(btn),
                Screen::Launching => {}
            }
        }

        fn handle_main_button(&mut self, btn: u16, hwnd: HWND) {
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
                Tab::Library => self.handle_library_tab(btn, hwnd),
                Tab::Discover => self.handle_discover_tab(btn),
                Tab::WebQr => {
                    if btn & TRIANGLE != 0 {
                        self.reload_library();
                        self.status_msg = "Refreshed library & storage.".into();
                    }
                }
                Tab::Settings => self.handle_settings_tab(btn, hwnd),
            }
        }

        fn handle_library_tab(&mut self, btn: u16, _hwnd: HWND) {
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
                    self.status_msg = match self.lang() {
                        Lang::Pl => "Ta gra wymaga kompilacji z kodu na PC (ps2x_build uzywa CMake/Clang). Zbuduj na PC i skopiuj wynikowy folder z ps2EntryRunner.exe do D:\\recomps.".into(),
                        _ => "This recomp compiles C++ on PC (ps2x_build needs CreateProcess, unavailable on PS5). Build once on PC and copy the built folder (ps2EntryRunner.exe) to D:\\recomps.".into(),
                    };
                } else if self.games[self.lib_idx].needs_setup() {
                    self.detail_game_idx = self.lib_idx;
                    self.detail_row = 1; // focus first needed input
                    self.screen = Screen::GameDetails;
                    self.status_msg = "Pick the required original game file/ROM before launching.".into();
                } else {
                    self.begin_launch(PendingHandoff::Game(self.lib_idx));
                }
            } else if btn & TRIANGLE != 0 || btn & START != 0 {
                self.detail_game_idx = self.lib_idx;
                self.detail_row = 0;
                self.screen = Screen::GameDetails;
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
            if btn & SQUARE != 0 {
                self.sort_alpha = !self.sort_alpha;
                self.rebuild_catalog_filter();
                self.status_msg = if self.sort_alpha {
                    "Sorted A-Z".into()
                } else {
                    "Sorted by popularity".into()
                };
                return;
            }
            if btn & TRIANGLE != 0 {
                self.spawn_catalog_fetch(true);
                self.status_msg = "Refreshing catalog from recomplauncher.com...".into();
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
                if self.installer.is_busy() {
                    self.status_msg = "An installation is already in progress.".into();
                    return;
                }
                match self.installer.start_install(
                    app.clone(),
                    PathBuf::from(&self.ui.install_root),
                    self.ui.auto_backup_saves,
                ) {
                    Ok(()) => {
                        self.status_msg = format!("Installing {}...", app.display_name());
                    }
                    Err(e) => self.status_msg = e,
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
                    self.status_msg = "Frame Generation saved (takes effect on next game launch or restart).".into();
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
            let total = self.detail_rows_count();
            if total == 0 {
                self.screen = Screen::Main;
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

            let g = self.games[self.detail_game_idx].clone();
            let inputs = g.setup_inputs();
            let has_prep = g.prepare_step().is_some();
            let inp_end = 1 + inputs.len();
            let prep_idx = if has_prep { Some(inp_end) } else { None };
            let base = inp_end + usize::from(has_prep);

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

            if self.detail_row == 0 && (btn & CROSS != 0) {
                self.begin_launch(PendingHandoff::Game(self.detail_game_idx));
                return;
            }
            if self.detail_row >= 1 && self.detail_row < inp_end && (btn & CROSS != 0) {
                let inp = &inputs[self.detail_row - 1];
                self.detail_input_target = Some(inp.id.clone());
                self.open_browser(BrowserPurpose::PickSetupInput, None);
                return;
            }
            if prep_idx == Some(self.detail_row) && (btn & CROSS != 0) {
                self.begin_launch(PendingHandoff::PrepareTool(self.detail_game_idx));
                return;
            }

            let rel = self.detail_row.saturating_sub(base);
            match rel {
                0 => {
                    // Executable picker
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
                1 => {
                    // Controls preset
                    let gmut = &mut self.games[self.detail_game_idx];
                    gmut.input_mode = if delta > 0 {
                        gmut.input_mode.next()
                    } else {
                        gmut.input_mode.prev()
                    };
                    gmut.discovered_local = false;
                    let _ = library::upsert_installed_game(gmut.clone());
                }
                2 => {
                    // Graphics override
                    let gmut = &mut self.games[self.detail_game_idx];
                    gmut.graphics_override = if delta > 0 {
                        gmut.graphics_override.next()
                    } else {
                        gmut.graphics_override.prev()
                    };
                    gmut.discovered_local = false;
                    let _ = library::upsert_installed_game(gmut.clone());
                }
                3 if btn & CROSS != 0 => {
                    // Backup saves
                    match library::backup_game_saves(&self.games[self.detail_game_idx]) {
                        Ok(Some(p)) => self.status_msg = format!("Saves backed up: {}", p.display()),
                        Ok(None) => self.status_msg = "No save files found yet for this game.".into(),
                        Err(e) => self.status_msg = e,
                    }
                }
                4 if btn & CROSS != 0 => {
                    // Restore latest save backup
                    match library::restore_latest_backup(&self.games[self.detail_game_idx]) {
                        Ok(n) => self.status_msg = format!("Restored {n} save file(s) from latest backup."),
                        Err(e) => self.status_msg = e,
                    }
                }
                5 if btn & CROSS != 0 => {
                    // Update / Reinstall from catalog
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
                6 if btn & CROSS != 0 => {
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
                    self.screen = match self.browser_purpose {
                        BrowserPurpose::PickSetupInput => Screen::GameDetails,
                        BrowserPurpose::AddScanFolder => Screen::ScanFolders,
                    };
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
                                self.status_msg = format!("Added scan folder: {s}");
                            }
                            self.screen = Screen::ScanFolders;
                        }
                        BrowserPurpose::PickSetupInput => {
                            let Some(inp_id) = self.detail_input_target.clone() else {
                                self.screen = Screen::GameDetails;
                                return;
                            };
                            if let Some(g) = self.games.get_mut(self.detail_game_idx) {
                                if let Some(inp) = g.setup_inputs().into_iter().find(|i| i.id == inp_id) {
                                    match library::place_setup_input(g, &inp, &item.path) {
                                        Ok(outcome) => {
                                            g.discovered_local = false;
                                            let _ = library::upsert_installed_game(g.clone());
                                            self.status_msg = match (outcome.crc32_hex, outcome.crc_verified) {
                                                (Some(crc), Some(true)) => {
                                                    format!("Placed & verified CRC32 {crc}!")
                                                }
                                                (Some(crc), Some(false)) => {
                                                    format!("Placed (CRC32 {crc} differs from known dumps).")
                                                }
                                                _ => format!("Placed at {}", outcome.destination.display()),
                                            };
                                        }
                                        Err(e) => self.status_msg = e,
                                    }
                                }
                            }
                            self.screen = Screen::GameDetails;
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
                self.open_browser(BrowserPurpose::AddScanFolder, None);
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

            // Handle Launching splash countdown
            if self.screen == Screen::Launching {
                if self.launch_ticks > 0 {
                    self.launch_ticks -= 1;
                } else {
                    self.execute_pending_handoff(hwnd);
                }
                return true;
            }

            // Poll background catalog / installer / cover art / web companion
            if self.catalog_dirty.swap(false, std::sync::atomic::Ordering::AcqRel) {
                if let Ok(guard) = self.catalog_shared.lock() {
                    self.catalog_items = guard.clone();
                }
                self.rebuild_catalog_filter();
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
                    self.status_msg = format!("Install failed ({}): {err}", snap.app_name);
                } else {
                    self.status_msg = format!(
                        "Installed {} {}!",
                        snap.app_name,
                        snap.installed_version.unwrap_or_default()
                    );
                    self.reload_library();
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

            // Poll XInput DualSense state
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

    // ---- Win32 GDI Painting ------------------------------------------------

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

    unsafe fn draw_badge(
        dc: HDC,
        font: HFONT,
        text: &str,
        x: i32,
        y: i32,
        bg: u32,
        fg: u32,
    ) -> i32 {
        let w = ((text.len() as i32) * 11 + 24).max(54);
        round_card(dc, x, y, w, 30, 8, bg, bg);
        draw_text(dc, font, text, x, y, w, 30, fg, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        w + 10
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
                title: make_font(38, FW_BOLD),
                heading: make_font(28, FW_BOLD),
                body: make_font(23, FW_NORMAL),
                bold: make_font(23, FW_SEMIBOLD),
                small: make_font(18, FW_NORMAL),
                mono: make_font(20, FW_SEMIBOLD),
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

    unsafe fn paint_frame(dc: HDC, w: i32, h: i32, app: &AppState) {
        let fonts = Fonts::new();
        SetBkMode(dc, TRANSPARENT as i32);

        let bg = rgb(BG_RGB.0, BG_RGB.1, BG_RGB.2);
        let card = rgb(CARD_RGB.0, CARD_RGB.1, CARD_RGB.2);
        let card_sel = rgb(34, 56, 68);
        let border = rgb(40, 62, 74);
        let mint = rgb(133, 230, 189);
        let snow = rgb(238, 247, 248);
        let muted = rgb(156, 183, 193);
        let warn = rgb(246, 193, 119);
        let danger = rgb(235, 111, 146);

        fill_rect_rgb(dc, 0, 0, w, h, bg);

        if app.screen == Screen::Launching {
            paint_launching(dc, w, h, app, &fonts, card, border, mint, snow, muted);
            return;
        }

        // Top header bar
        fill_rect_rgb(dc, 0, 0, w, 92, rgb(18, 30, 38));
        fill_rect_rgb(dc, 0, 90, w, 2, border);
        draw_text(dc, fonts.title, "RecompLauncher", 48, 20, 420, 52, mint, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        draw_text(
            dc,
            fonts.small,
            &format!("PS5 {} · v{} · {}", config::TITLE_ID, config::APP_VERSION, app.storage_line),
            w - 640,
            26,
            592,
            40,
            muted,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );

        // Tabs bar
        let mut tx = 440;
        let lang = app.lang();
        for tab in Tab::ALL {
            let label = match tab {
                Tab::Library => tr(lang, "Library"),
                Tab::Discover => tr(lang, "Discover"),
                Tab::WebQr => tr(lang, "Web Companion"),
                Tab::Settings => tr(lang, "Settings"),
            };
            let active = app.screen == Screen::Main && app.tab == tab;
            let tw = (label.len() as i32 * 13 + 42).max(130);
            round_card(
                dc,
                tx,
                22,
                tw,
                48,
                10,
                if active { mint } else { card },
                if active { mint } else { border },
            );
            draw_text(
                dc,
                fonts.bold,
                label,
                tx,
                22,
                tw,
                48,
                if active { bg } else { snow },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            tx += tw + 12;
        }

        // Active download progress banner (visible across all screens)
        let mut top_y = 112;
        let prog = app.installer.snapshot();
        if prog.active {
            round_card(dc, 48, top_y, w - 96, 62, 10, rgb(22, 42, 48), mint);
            let pct = if prog.total_bytes > 0 {
                ((prog.done_bytes as f64 / prog.total_bytes as f64) * 100.0).clamp(0.0, 100.0) as i32
            } else {
                0
            };
            let spd = if prog.speed_bps > 1024.0 {
                format!(" · {:.1} MiB/s", prog.speed_bps / (1024.0 * 1024.0))
            } else {
                String::new()
            };
            let line = format!("{} — {} ({pct}%{spd})", prog.app_name, prog.stage);
            draw_text(dc, fonts.bold, &line, 70, top_y + 8, w - 140, 26, snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            fill_rect_rgb(dc, 70, top_y + 42, w - 140, 10, rgb(14, 23, 29));
            let fill_w = ((w - 140) * pct / 100).max(8);
            fill_rect_rgb(dc, 70, top_y + 42, fill_w, 10, mint);
            top_y += 76;
        }

        // Main content area
        let content_h = h - top_y - 108;
        match app.screen {
            Screen::Main => match app.tab {
                Tab::Library => paint_library(dc, w, top_y, content_h, app, &fonts, card, card_sel, border, mint, snow, muted, warn),
                Tab::Discover => paint_discover(dc, w, top_y, content_h, app, &fonts, card, card_sel, border, mint, snow, muted, warn),
                Tab::WebQr => paint_web_qr(dc, w, top_y, content_h, app, &fonts, card, border, mint, snow, muted),
                Tab::Settings => paint_settings(dc, w, top_y, content_h, app, &fonts, card, card_sel, border, mint, snow, muted),
            },
            Screen::GameDetails => paint_game_details(dc, w, top_y, content_h, app, &fonts, card, card_sel, border, mint, snow, muted, warn, danger),
            Screen::FileBrowser => paint_file_browser(dc, w, top_y, content_h, app, &fonts, card, card_sel, border, mint, snow, muted),
            Screen::ScanFolders => paint_scan_folders(dc, w, top_y, content_h, app, &fonts, card, card_sel, border, mint, snow, muted),
            Screen::Launching => {}
        }

        // Bottom status & controls footer
        let fy = h - 92;
        fill_rect_rgb(dc, 0, fy, w, 92, rgb(18, 30, 38));
        fill_rect_rgb(dc, 0, fy, w, 2, border);
        if !app.status_msg.is_empty() {
            draw_text(
                dc,
                fonts.bold,
                &app.status_msg,
                48,
                fy + 10,
                w - 96,
                30,
                warn,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
        let footer_hints = match app.screen {
            Screen::Main => match app.tab {
                Tab::Library => "L1/R1 Tabs   ·   X Play   ·   Triangle Setup & Details   ·   Square Favorite   ·   O Exit",
                Tab::Discover => "L1/R1 Tabs   ·   L2/R2 Origin   ·   X Install   ·   Square Sort   ·   Triangle Refresh   ·   Type to Search",
                Tab::WebQr => "L1/R1 Tabs   ·   Triangle Refresh Library   ·   O Exit",
                Tab::Settings => "L1/R1 Tabs   ·   Left/Right/X Change Setting   ·   O Exit",
            },
            Screen::GameDetails => "Up/Down Navigate   ·   X Activate / Change   ·   O Back to Library",
            Screen::FileBrowser => "Up/Down Navigate   ·   X Open / Select   ·   O Up / Back",
            Screen::ScanFolders => "Up/Down Navigate   ·   X Add Folder   ·   Square Remove   ·   O Back",
            Screen::Launching => "",
        };
        draw_text(
            dc,
            fonts.small,
            footer_hints,
            48,
            fy + 48,
            w - 96,
            30,
            muted,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_launching(
        dc: HDC,
        w: i32,
        h: i32,
        app: &AppState,
        fonts: &Fonts,
        card: u32,
        border: u32,
        mint: u32,
        snow: u32,
        muted: u32,
    ) {
        let cw = 960;
        let ch = 460;
        let cx = (w - cw) / 2;
        let cy = (h - ch) / 2;
        round_card(dc, cx, cy, cw, ch, 18, card, border);
        fill_rect_rgb(dc, cx, cy, cw, 6, mint);
        if let Some(b) = &app.launch_banner {
            if let Some(img) = app.art.get_or_fetch(&b.art_key) {
                draw_dib(dc, &img, cx + 48, cy + 56, 260, 340);
                draw_text(dc, fonts.title, &b.title, cx + 340, cy + 120, cw - 380, 56, snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
                draw_text(dc, fonts.heading, tr(app.lang(), "Launching..."), cx + 340, cy + 190, cw - 380, 42, mint, DT_LEFT | DT_SINGLELINE);
                draw_text(dc, fonts.body, &b.subtitle, cx + 340, cy + 250, cw - 380, 36, muted, DT_LEFT | DT_SINGLELINE);
            } else {
                draw_text(dc, fonts.title, &b.title, cx + 40, cy + 130, cw - 80, 56, snow, DT_CENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                draw_text(dc, fonts.heading, tr(app.lang(), "Launching..."), cx + 40, cy + 205, cw - 80, 42, mint, DT_CENTER | DT_SINGLELINE);
                draw_text(dc, fonts.body, &b.subtitle, cx + 40, cy + 265, cw - 80, 36, muted, DT_CENTER | DT_SINGLELINE);
            }
            draw_text(
                dc,
                fonts.small,
                "Press Touchpad (Right) or L3+R3 in-game for Quick Menu · Return to RecompLauncher anytime",
                cx + 40,
                cy + ch - 60,
                cw - 80,
                32,
                muted,
                DT_CENTER | DT_SINGLELINE,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_library(
        dc: HDC,
        w: i32,
        top_y: i32,
        content_h: i32,
        app: &AppState,
        fonts: &Fonts,
        card: u32,
        card_sel: u32,
        border: u32,
        mint: u32,
        snow: u32,
        muted: u32,
        warn: u32,
    ) {
        let lang = app.lang();
        if app.games.is_empty() {
            round_card(dc, 120, top_y + 80, w - 240, 280, 16, card, border);
            draw_text(
                dc,
                fonts.heading,
                tr(lang, "No recompilations installed yet."),
                160,
                top_y + 145,
                w - 320,
                44,
                snow,
                DT_CENTER | DT_SINGLELINE,
            );
            draw_text(
                dc,
                fonts.body,
                tr(lang, "Open Discover (R1) to browse and install directly on PS5, or copy PC recomps to D:\\recomps."),
                160,
                top_y + 210,
                w - 320,
                70,
                muted,
                DT_CENTER | DT_WORDBREAK,
            );
            return;
        }

        let left_w = (w - 120) * 58 / 100;
        let right_x = 48 + left_w + 24;
        let right_w = w - right_x - 48;

        let start = (app.lib_idx / LIST_ROWS) * LIST_ROWS;
        let row_h = ((content_h - 16) / LIST_ROWS as i32).clamp(66, 92);

        for slot in 0..LIST_ROWS {
            let idx = start + slot;
            if idx >= app.games.len() {
                break;
            }
            let g = &app.games[idx];
            let ry = top_y + slot as i32 * (row_h + 8);
            let sel = idx == app.lib_idx;
            round_card(dc, 48, ry, left_w, row_h, 12, if sel { card_sel } else { card }, if sel { mint } else { border });
            if sel {
                fill_rect_rgb(dc, 48, ry + 8, 6, row_h - 16, mint);
            }
            let star = if g.favorite { "★ " } else { "" };
            draw_text(
                dc,
                fonts.bold,
                &format!("{star}{}", g.name),
                74,
                ry + 10,
                left_w - 280,
                32,
                snow,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            draw_text(
                dc,
                fonts.small,
                &format!("{}  ·  {}", g.origin, g.version),
                74,
                ry + 44,
                left_w - 280,
                26,
                muted,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            let mut bx = 48 + left_w - 220;
            bx += draw_badge(dc, fonts.small, g.pe_info.arch_badge(), bx, ry + (row_h - 30) / 2, rgb(24, 48, 58), mint);
            let _ = draw_badge(dc, fonts.small, g.pe_info.api_badge(), bx, ry + (row_h - 30) / 2, rgb(24, 48, 58), snow);
        }

        // Right-hand cover & metadata preview panel
        let g = &app.games[app.lib_idx];
        round_card(dc, right_x, top_y, right_w, content_h, 14, card, border);
        let art_box_h = 330;
        if let Some(img) = app.art.get_or_fetch(&g.art_key()) {
            draw_dib(dc, &img, right_x + 28, top_y + 24, right_w - 56, art_box_h);
        } else {
            round_card(dc, right_x + 28, top_y + 24, right_w - 56, art_box_h, 12, rgb(18, 29, 36), border);
            draw_text(dc, fonts.heading, &g.name, right_x + 48, top_y + 150, right_w - 96, 80, muted, DT_CENTER | DT_WORDBREAK);
        }

        let mut iy = top_y + art_box_h + 44;
        draw_text(dc, fonts.heading, &g.name, right_x + 28, iy, right_w - 56, 40, snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
        iy += 48;

        let mut bx = right_x + 28;
        if g.needs_pc_build() {
            bx += draw_badge(dc, fonts.small, "BUILD ON PC", bx, iy, rgb(88, 36, 42), warn);
        } else if g.needs_setup() {
            bx += draw_badge(dc, fonts.small, tr(lang, "Needs Game Files"), bx, iy, rgb(70, 48, 22), warn);
        } else {
            bx += draw_badge(dc, fonts.small, tr(lang, "Setup Ready"), bx, iy, rgb(22, 66, 52), mint);
        }
        if let Some(upd) = app.has_update(g) {
            let _ = draw_badge(dc, fonts.small, &format!("Update {}", upd.version), bx, iy, rgb(32, 62, 92), snow);
        }
        iy += 46;

        let ctrl = g.input_mode.resolve(g.pe_info.has_gamepad_api).label_key();
        let meta = format!(
            "Executable: {}\nControls: {}\nFolder: {}",
            g.executable_rel,
            tr(lang, ctrl),
            g.install_dir
        );
        draw_text(dc, fonts.small, &meta, right_x + 28, iy, right_w - 56, 120, muted, DT_LEFT | DT_WORDBREAK);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_discover(
        dc: HDC,
        w: i32,
        top_y: i32,
        content_h: i32,
        app: &AppState,
        fonts: &Fonts,
        card: u32,
        card_sel: u32,
        border: u32,
        mint: u32,
        snow: u32,
        muted: u32,
        warn: u32,
    ) {
        // Origin filter pills + search status bar
        let mut px = 48;
        for (i, origin) in ORIGIN_FILTERS.iter().enumerate() {
            let sel = i == app.origin_idx;
            let pw = (origin.len() as i32 * 11 + 30).max(74);
            round_card(dc, px, top_y, pw, 36, 8, if sel { mint } else { card }, if sel { mint } else { border });
            draw_text(
                dc,
                fonts.small,
                origin,
                px,
                top_y,
                pw,
                36,
                if sel { rgb(BG_RGB.0, BG_RGB.1, BG_RGB.2) } else { snow },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            px += pw + 8;
        }
        let cat_note = app.catalog_status.lock().map(|s| s.clone()).unwrap_or_default();
        let right_info = if app.search_query.is_empty() {
            format!("{} shown · {cat_note}", app.filtered_indices.len())
        } else {
            format!("Search: \"{}\" ({} matches)", app.search_query, app.filtered_indices.len())
        };
        draw_text(dc, fonts.small, &right_info, px + 10, top_y, w - px - 58, 36, warn, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

        let list_y = top_y + 48;
        let list_h = content_h - 48;
        if app.filtered_indices.is_empty() {
            round_card(dc, 120, list_y + 80, w - 240, 200, 14, card, border);
            draw_text(dc, fonts.heading, tr(app.lang(), "Catalog loading..."), 160, list_y + 150, w - 320, 44, muted, DT_CENTER | DT_SINGLELINE);
            return;
        }

        let left_w = (w - 120) * 58 / 100;
        let right_x = 48 + left_w + 24;
        let right_w = w - right_x - 48;
        let start = (app.disc_idx / LIST_ROWS) * LIST_ROWS;
        let row_h = ((list_h - 16) / LIST_ROWS as i32).clamp(62, 86);

        for slot in 0..LIST_ROWS {
            let fidx = start + slot;
            if fidx >= app.filtered_indices.len() {
                break;
            }
            let item = &app.catalog_items[app.filtered_indices[fidx]];
            let ry = list_y + slot as i32 * (row_h + 7);
            let sel = fidx == app.disc_idx;
            round_card(dc, 48, ry, left_w, row_h, 12, if sel { card_sel } else { card }, if sel { mint } else { border });
            if sel {
                fill_rect_rgb(dc, 48, ry + 8, 6, row_h - 16, mint);
            }
            draw_text(dc, fonts.bold, item.display_name(), 74, ry + 8, left_w - 230, 30, snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            draw_text(
                dc,
                fonts.small,
                &format!("{}  ·  {}  ·  {}", item.origin, item.version, item.size),
                74,
                ry + 40,
                left_w - 230,
                24,
                muted,
                DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            if app.is_installed_app(&item.id).is_some() {
                let _ = draw_badge(dc, fonts.small, tr(app.lang(), "Installed"), 48 + left_w - 145, ry + (row_h - 30) / 2, rgb(22, 66, 52), mint);
            }
        }

        // Right-hand preview
        let item = &app.catalog_items[app.filtered_indices[app.disc_idx]];
        round_card(dc, right_x, list_y, right_w, list_h, 14, card, border);
        let art_h = 300;
        let url = item.cover_url();
        if let Some(img) = app.art.get_or_fetch(&url) {
            draw_dib(dc, &img, right_x + 28, list_y + 20, right_w - 56, art_h);
        } else {
            round_card(dc, right_x + 28, list_y + 20, right_w - 56, art_h, 12, rgb(18, 29, 36), border);
            draw_text(dc, fonts.heading, item.display_name(), right_x + 48, list_y + 130, right_w - 96, 80, muted, DT_CENTER | DT_WORDBREAK);
        }

        let mut iy = list_y + art_h + 34;
        draw_text(dc, fonts.heading, item.display_name(), right_x + 28, iy, right_w - 56, 38, snow, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
        iy += 44;
        let mut bx = right_x + 28;
        if !item.origin.is_empty() {
            bx += draw_badge(dc, fonts.small, &item.origin, bx, iy, rgb(24, 48, 58), mint);
        }
        if !item.version.is_empty() {
            bx += draw_badge(dc, fonts.small, &item.version, bx, iy, rgb(24, 48, 58), snow);
        }
        if !item.license.is_empty() {
            let _ = draw_badge(dc, fonts.small, &item.license, bx, iy, rgb(24, 48, 58), muted);
        }
        iy += 44;
        if !item.blurb.is_empty() {
            draw_text(dc, fonts.small, &item.blurb, right_x + 28, iy, right_w - 56, 92, snow, DT_LEFT | DT_WORDBREAK);
            iy += 98;
        }
        if !item.needs.is_empty() {
            draw_text(dc, fonts.small, &format!("Requires: {}", item.needs), right_x + 28, iy, right_w - 56, 48, warn, DT_LEFT | DT_WORDBREAK);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_web_qr(
        dc: HDC,
        w: i32,
        top_y: i32,
        content_h: i32,
        app: &AppState,
        fonts: &Fonts,
        card: u32,
        border: u32,
        mint: u32,
        snow: u32,
        muted: u32,
    ) {
        let lang = app.lang();
        round_card(dc, 80, top_y + 20, w - 160, content_h - 40, 16, card, border);
        let qr_px = 420;
        let qx = 140;
        let qy = top_y + (content_h - qr_px) / 2;
        if let Some(qr) = &app.qr {
            draw_qr(dc, qr, qx, qy, qr_px);
        }
        let tx = qx + qr_px + 64;
        let tw = w - tx - 120;
        draw_text(dc, fonts.title, tr(lang, "Web Companion"), tx, qy + 20, tw, 48, mint, DT_LEFT | DT_SINGLELINE);
        draw_text(
            dc,
            fonts.body,
            tr(lang, "Scan this QR code on your phone or PC (same Wi-Fi)"),
            tx,
            qy + 82,
            tw,
            56,
            snow,
            DT_LEFT | DT_WORDBREAK,
        );
        if let Some(web) = &app.web {
            round_card(dc, tx, qy + 152, tw, 112, 12, rgb(14, 23, 29), mint);
            draw_text(dc, fonts.heading, &web.url, tx + 24, qy + 168, tw - 48, 40, mint, DT_LEFT | DT_SINGLELINE);
            draw_text(dc, fonts.heading, &format!("PIN:  {}", web.pin), tx + 24, qy + 214, tw - 48, 38, snow, DT_LEFT | DT_SINGLELINE);
        }
        draw_text(
            dc,
            fonts.body,
            tr(lang, "Upload ROMs / ISOs, browse & install catalog, edit folders, backup saves, and download logs."),
            tx,
            qy + 292,
            tw,
            96,
            muted,
            DT_LEFT | DT_WORDBREAK,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_settings(
        dc: HDC,
        w: i32,
        top_y: i32,
        content_h: i32,
        app: &AppState,
        fonts: &Fonts,
        card: u32,
        card_sel: u32,
        border: u32,
        mint: u32,
        snow: u32,
        muted: u32,
    ) {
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
                    format!("{} (PIN {} · {})", tr(lang, "Browser"), app.remote_status.pin, app.remote_status.url)
                } else {
                    tr(lang, "Browser").to_owned()
                }
            }
            RemoteInput::Sender => "txin-sender (UDP)".to_owned(),
            RemoteInput::Both => format!("{} (PIN {})", tr(lang, "Both"), app.remote_status.pin),
        };

        let rows: Vec<(&str, String)> = vec![
            (tr(lang, "Language"), app.ui.language.display_name().to_owned()),
            (tr(lang, "Install Folder"), app.ui.install_root.clone()),
            (
                tr(lang, "Auto Backup Saves Before Update"),
                tr(lang, if app.ui.auto_backup_saves { "On" } else { "Off" }).to_owned(),
            ),
            (tr(lang, "Frame Generation"), fg_label),
            (tr(lang, "Show FPS HUD"), tr(lang, if app.show_fps { "On" } else { "Off" }).to_owned()),
            (tr(lang, "In-Game Toasts"), tr(lang, if app.toasts { "On" } else { "Off" }).to_owned()),
            (tr(lang, "Remote PC Input"), remote_label),
            (tr(lang, "Diagnostic Trace (Next Launch)"), app.diag_mode.label().to_owned()),
            (tr(lang, "Manage Scan Folders"), format!("{} folder(s)  >", app.paths.len())),
            (tr(lang, "Clear Shader Cache"), "Press X".to_owned()),
            (tr(lang, "Restart RecompLauncher"), "Press X".to_owned()),
        ];

        let rh = ((content_h - 32) / rows.len() as i32).clamp(54, 68);
        for (i, (label, val)) in rows.iter().enumerate() {
            let ry = top_y + i as i32 * (rh + 6);
            let sel = i == app.settings_idx;
            round_card(dc, 80, ry, w - 160, rh, 10, if sel { card_sel } else { card }, if sel { mint } else { border });
            if sel {
                fill_rect_rgb(dc, 80, ry + 6, 6, rh - 12, mint);
            }
            draw_text(dc, fonts.bold, label, 108, ry, 620, rh, snow, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            draw_text(dc, fonts.mono, val, 740, ry, w - 852, rh, if sel { mint } else { muted }, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_game_details(
        dc: HDC,
        w: i32,
        top_y: i32,
        content_h: i32,
        app: &AppState,
        fonts: &Fonts,
        card: u32,
        card_sel: u32,
        border: u32,
        mint: u32,
        snow: u32,
        muted: u32,
        warn: u32,
        danger: u32,
    ) {
        let Some(g) = app.games.get(app.detail_game_idx) else {
            return;
        };
        let lang = app.lang();
        draw_text(
            dc,
            fonts.heading,
            &format!("{}  —  {}", g.name, tr(lang, "Easy Setup & Details")),
            48,
            top_y,
            w - 96,
            40,
            mint,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        let mut rows: Vec<(String, String, u32)> = Vec::new();
        rows.push((tr(lang, "Play").to_owned(), g.executable_rel.clone(), mint));
        for inp in g.setup_inputs() {
            let (val, col) = match g.input_status(&inp) {
                InputState::Ready(p) => (format!("READY · {p}"), mint),
                InputState::Missing => (format!("{} (Press X)", tr(lang, "Pick File / ROM")), warn),
                InputState::OptionalMissing => ("Optional (Press X)".into(), muted),
            };
            rows.push((format!("{}: {}", tr(lang, "Easy Setup"), inp.label), val, col));
        }
        if let Some(prep) = g.prepare_step() {
            let lbl = if prep.label.is_empty() {
                tr(lang, "Run Setup Tool").to_owned()
            } else {
                format!("{}: {}", tr(lang, "Run Setup Tool"), prep.label)
            };
            rows.push((lbl, "Handoff (Desktop Mode)".into(), snow));
        }
        rows.push((tr(lang, "Executable").to_owned(), g.executable_rel.clone(), snow));
        rows.push((tr(lang, "Controls").to_owned(), tr(lang, g.input_mode.label_key()).to_owned(), snow));
        rows.push((tr(lang, "Graphics API").to_owned(), g.graphics_override.label().to_owned(), snow));
        rows.push((
            tr(lang, "Backup Saves").to_owned(),
            format!("{} existing backup(s)", library::list_backups_for_game(&g.id).len()),
            snow,
        ));
        rows.push((tr(lang, "Restore Saves").to_owned(), "Restore latest ZIP".into(), snow));
        rows.push((tr(lang, "Update").to_owned(), format!("Current: {}", g.version), snow));
        rows.push((tr(lang, "Uninstall").to_owned(), g.install_dir.clone(), danger));

        let visible = 10usize;
        let start = (app.detail_row / visible) * visible;
        let rh = ((content_h - 60) / visible as i32).clamp(52, 68);
        for slot in 0..visible {
            let idx = start + slot;
            if idx >= rows.len() {
                break;
            }
            let (label, val, accent) = &rows[idx];
            let ry = top_y + 50 + slot as i32 * (rh + 6);
            let sel = idx == app.detail_row;
            round_card(dc, 60, ry, w - 120, rh, 10, if sel { card_sel } else { card }, if sel { mint } else { border });
            if sel {
                fill_rect_rgb(dc, 60, ry + 6, 6, rh - 12, *accent);
            }
            draw_text(dc, fonts.bold, label, 88, ry, 620, rh, if sel { *accent } else { snow }, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            draw_text(dc, fonts.mono, val, 720, ry, w - 810, rh, if sel { snow } else { muted }, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_file_browser(
        dc: HDC,
        w: i32,
        top_y: i32,
        content_h: i32,
        app: &AppState,
        fonts: &Fonts,
        card: u32,
        card_sel: u32,
        border: u32,
        mint: u32,
        snow: u32,
        muted: u32,
    ) {
        let heading = match &app.browser_dir {
            Some(d) => format!("Browse: {}", d.display()),
            None => "Select PS5 Storage Drive".into(),
        };
        draw_text(dc, fonts.heading, &heading, 60, top_y, w - 120, 40, mint, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);

        let start = (app.browser_idx / BROWSER_ROWS) * BROWSER_ROWS;
        let rh = ((content_h - 60) / BROWSER_ROWS as i32).clamp(50, 64);
        for slot in 0..BROWSER_ROWS {
            let idx = start + slot;
            if idx >= app.browser_items.len() {
                break;
            }
            let item = &app.browser_items[idx];
            let ry = top_y + 50 + slot as i32 * (rh + 5);
            let sel = idx == app.browser_idx;
            round_card(dc, 60, ry, w - 120, rh, 10, if sel { card_sel } else { card }, if sel { mint } else { border });
            let prefix = if item.is_dir { "[DIR]  " } else { "" };
            draw_text(
                dc,
                fonts.bold,
                &format!("{prefix}{}", item.label),
                88,
                ry,
                w - 360,
                rh,
                if sel { mint } else { snow },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            if item.size > 0 {
                draw_text(
                    dc,
                    fonts.mono,
                    &config::format_bytes_human(item.size),
                    w - 260,
                    ry,
                    180,
                    rh,
                    muted,
                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_scan_folders(
        dc: HDC,
        w: i32,
        top_y: i32,
        _content_h: i32,
        app: &AppState,
        fonts: &Fonts,
        card: u32,
        card_sel: u32,
        border: u32,
        mint: u32,
        snow: u32,
        muted: u32,
    ) {
        let lang = app.lang();
        draw_text(dc, fonts.heading, tr(lang, "Scan Folders"), 60, top_y, w - 120, 40, mint, DT_LEFT | DT_SINGLELINE);
        for (i, path) in app.paths.iter().enumerate() {
            let ry = top_y + 56 + i as i32 * 66;
            let sel = i == app.folder_idx;
            round_card(dc, 60, ry, w - 120, 58, 10, if sel { card_sel } else { card }, if sel { mint } else { border });
            draw_text(dc, fonts.mono, path, 88, ry, w - 340, 58, snow, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            draw_text(dc, fonts.small, "Square: Remove", w - 260, ry, 180, 58, muted, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        }
        let add_y = top_y + 56 + app.paths.len() as i32 * 66;
        let sel = app.folder_idx == app.paths.len();
        round_card(dc, 60, add_y, w - 120, 58, 10, if sel { card_sel } else { card }, if sel { mint } else { border });
        draw_text(dc, fonts.bold, &format!("+ {}", tr(lang, "Add Folder")), 88, add_y, w - 180, 58, mint, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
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
                    VK_SPACE if !(app.screen == Screen::Main && app.tab == Tab::Discover) => CROSS,
                    VK_ESCAPE => CIRCLE,
                    VK_TAB => R1,
                    VK_PRIOR => L2,
                    VK_NEXT => R2,
                    VK_F2 => TRIANGLE,
                    VK_F3 => SQUARE,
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
                if app.screen == Screen::Main && app.tab == Tab::Discover {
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
