//! Lightweight EN / PL / PT / ES UI localization for RecompLauncher PS5.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Pl,
    Pt,
    Es,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Pl => "pl",
            Lang::Pt => "pt",
            Lang::Es => "es",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Pl => "Polski",
            Lang::Pt => "Portugues",
            Lang::Es => "Espanol",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pl" | "polski" | "polish" => Lang::Pl,
            "pt" | "pt-br" | "pt-pt" | "portugues" => Lang::Pt,
            "es" | "espanol" | "spanish" => Lang::Es,
            _ => Lang::En,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Lang::En => Lang::Pl,
            Lang::Pl => Lang::Pt,
            Lang::Pt => Lang::Es,
            Lang::Es => Lang::En,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Lang::En => Lang::Es,
            Lang::Pl => Lang::En,
            Lang::Pt => Lang::Pl,
            Lang::Es => Lang::Pt,
        }
    }
}

pub fn tr(lang: Lang, key: &'static str) -> &'static str {
    match lang {
        Lang::En => key,
        Lang::Pl => match key {
            // Tabs & core navigation
            "Library" => "Biblioteka",
            "My Files" => "Z moich plikow",
            "Discover" => "Katalog",
            "Web Companion" => "Panel WWW",
            "Settings" => "Ustawienia",
            "Rescan Drives" => "Skanuj dyski",
            "Scanning USB & PS5 drives..." => "Skanowanie dyskow PS5 i USB...",
            "Matched on your PS5" => "Wykryto na Twoim PS5",
            "INSTALL & AUTO-LINK MY FILE" => "ZAINSTALUJ I PODLACZ MOJ PLIK",
            "AUTO-LINK & OPEN" => "PODLACZ PLIK I OTWORZ",
            "No game copies detected on USB / PS5 yet." => "Nie wykryto jeszcze kopii gier na USB ani dysku PS5.",
            "Copy ROMs, ISOs, .nup, .xci or Xbox folders to D:\\recompgames or E:\\roms, then press Triangle to rescan." =>
                "Skopiuj pliki ROM, ISO, .nup, .xci lub foldery Xbox do D:\\recompgames lub E:\\roms i nacisnij Trojkat.",
            "Local files found, but matching titles require PC build (press Square to show all)." =>
                "Wykryto Twoje pliki, ale dopasowane rekompilacje wymagaja kompilacji na PC (nacisnij Kwadrat aby pokazac wszystkie).",
            "Tabs" => "Zakladki",
            "System" => "System",
            "Back" => "Wstecz",
            "Exit" => "Wyjdz",
            "Select" => "Wybierz",
            "Favorite" => "Ulubione",
            "Switch Tab" => "Przelacz zakladke",
            "Change Value" => "Zmien wartosc",
            "Open" => "Otworz",
            "Run" => "Uruchom",

            // Primary actions & badges
            "Play" => "Uruchom gre",
            "PLAY GAME" => "URUCHOM GRE",
            "OPEN IN LIBRARY" => "OTWORZ W BIBLIOTECE",
            "DOWNLOAD & INSTALL" => "POBIERZ I ZAINSTALUJ",
            "INSTALL (NEEDS PC BUILD)" => "ZAINSTALUJ (WYMAGA PC)",
            "SETUP WIZARD: STEP 1/2 (GAME COPY)" => "KREATOR: KROK 1/2 (PLIK GRY)",
            "SETUP WIZARD: STEP 2/2 (PREPARE)" => "KREATOR: KROK 2/2 (PRZYGOTUJ)",
            "REQUIRES PC COMPILATION" => "WYMAGA KOMPILACJI NA PC",
            "GAME OPTIONS & FILES" => "OPCJE GRY I PLIKI",
            "CONTROLS, GRAPHICS & FILES" => "STEROWANIE, GRAFIKA I PLIKI",
            "Install" => "Zainstaluj",
            "Installed" => "Zainstalowano",
            "Update" => "Aktualizuj",
            "READY" => "GOTOWE",
            "STEP 1: ROM" => "KROK 1: ROM",
            "STEP 2: SETUP" => "KROK 2: KREATOR",
            "PC ONLY" => "TYLKO PC",
            "PS5 VERIFIED" => "PEWNE NA PS5",
            "UNVERIFIED" => "NIESPRAWDZONE",
            "PC COMPILER" => "KOMPILATOR PC",
            "PS5 READY" => "GOTOWE NA PS5",
            "PC SETUP" => "WYMAGA PC",
            "NEEDS COPY" => "WYMAGA KOPII",
            "STANDALONE" => "BEZ ROM-U",
            "Filter: Verified PS5" => "Filtr: Pewne na PS5",
            "Filter: No PC Compilers" => "Filtr: Bez kompilatorow PC",
            "Filter: All Catalog" => "Filtr: Caly katalog",
            "Why did this game close?" => "Dlaczego ta gra sie zamknela?",
            "Detected reason from log:" => "Wykryty powod z logu gry:",
            "What this means & next steps:" => "Co to oznacza i co zrobic dalej:",
            "Open Game Options / Files" => "Otworz Opcje gry i pliki",
            "Uninstall This Title" => "Odinstaluj te gre",
            "Setup Ready" => "Gotowe do gry",
            "Needs Game Files" => "Wymaga plikow gry",
            "Needs Prepare" => "Wymaga przygotowania",

            // Discover & On-Screen Keyboard
            "Search" => "Szukaj",
            "Search by title..." => "Szukaj po tytule...",
            "PS5 Ready Only" => "Tylko gotowe na PS5",
            "All Catalog" => "Caly katalog",
            "Sort: Popular" => "Sortuj: Popularne",
            "Sort: A-Z" => "Sortuj: A-Z",
            "Refresh" => "Odswiez",
            "On-Screen Keyboard" => "Klawiatura ekranowa",
            "Type game name with DualSense" => "Wpisz nazwe gry padem DualSense",
            "SPACE" => "SPACJA",
            "DEL" => "USUN",
            "CLEAR" => "WYCZYSC",
            "DONE" => "GOTOWE",
            "No matching titles found." => "Brak pasujacych gier.",
            "Try clearing search or toggling PS5 Ready filter." => "Wyczysc wyszukiwanie lub zmien filtr gotowych gier.",
            "Catalog loading..." => "Wczytywanie katalogu...",
            "Refresh Catalog" => "Odswiez katalog",
            "All Origins" => "Wszystkie",

            // Setup Wizard (3 steps)
            "Setup Wizard" => "Kreator konfiguracji",
            "1. Installed" => "1. Zainstalowano",
            "2. Game Copy" => "2. Kopia gry",
            "3. Prepare & Play" => "3. Przygotuj i graj",
            "Auto-Scan USB & PS5 Storage" => "Skanuj automatycznie USB i dysk PS5",
            "Finds your ROM or ISO automatically on USB (E:), External Drive (D:), and PS5 storage." =>
                "Automatycznie znajdzie Twoj plik ROM lub ISO na pendrive USB (E:), dysku zewnetrznym (D:) i pamieci PS5.",
            "Browse Drives Manually" => "Przegladaj dyski recznie",
            "Pick any ROM, ISO, or folder directly from USB pendrive, external NVMe, or PS5 storage." =>
                "Wybierz plik ROM, ISO lub folder bezposrednio z pendrive'a USB, dysku zewnetrznego lub PS5.",
            "Upload From Phone (QR Code)" => "Wyslij z telefonu (Kod QR)",
            "Opens the QR code page so you can send a ROM or ISO over Wi-Fi without a USB drive." =>
                "Otwiera kod QR, abys mogl wyslac plik ROM/ISO z telefonu przez Wi-Fi bez pendrive'a.",
            "Run Automatic File Setup" => "Uruchom automatyczne przygotowanie plikow",
            "Runs the game's built-in extractor directly on PS5, then returns here so you can play." =>
                "Uruchamia wbudowany ekstraktor gry bezposrednio na PS5 i wraca tutaj po zakonczeniu.",
            "Configure Game Options" => "Skonfiguruj opcje gry",
            "Adjust resolution, 60 FPS, widescreen, VSync and other per-game settings with DualSense." =>
                "Zmien rozdzielczosc, 60 FPS, szeroki ekran, VSync i inne opcje gry padem DualSense.",
            "Return to Library" => "Wroc do Biblioteki",
            "Found on USB / PS5 — Press X to use:" => "Znaleziono na USB / PS5 — Nacisnij X aby uzyc:",
            "No matching ROM/ISO found on USB or PS5 storage yet." => "Nie znaleziono pasujacego pliku ROM/ISO na USB ani dysku PS5.",
            "Plug in a USB pendrive with your game copy, browse manually, or upload via Phone QR." =>
                "Podlacz pendrive USB z kopia gry, przeglądaj dyski recznie lub wyslij plik z telefonu (QR).",
            "Ready to Play! All required files are configured." => "Gotowe do gry! Wszystkie wymagane pliki sa skonfigurowane.",
            "Step 2: Provide your own copy of the game" => "Krok 2: Wskaz swoja kopie gry (ROM / ISO)",
            "Step 3: One-time file preparation on PS5" => "Krok 3: Jednorazowe przygotowanie plikow na PS5",

            // Game Details (2 tabs)
            "Game Options" => "Opcje gry",
            "PS5 & Files" => "PS5 i pliki",
            "Easy Setup & Details" => "Konfiguracja i szczegoly",
            "Easy Setup" => "Konfiguracja plikow",
            "Open Setup Wizard" => "Otworz kreator plikow (ROM / ISO)",
            "Pick File / ROM" => "Wybierz plik / ROM",
            "Run Setup Tool" => "Uruchom przygotowanie plikow",
            "Executable" => "Plik wykonywalny (.exe)",
            "Controls" => "Sterowanie DualSense",
            "Graphics API" => "Silnik graficzny",
            "Backup Saves" => "Utworz kopie zapisow",
            "Restore Saves" => "Przywroc ostatnie zapisy",
            "Uninstall" => "Odinstaluj gre",
            "This title has no extra manifest options yet." => "Ta gra nie deklaruje dodatkowych opcji w manifescie.",
            "Press R2 to configure DualSense controls, Graphics API, files and saves." =>
                "Nacisnij R2, aby ustawic sterowanie DualSense, silnik graficzny, pliki i zapisy.",

            // Settings & Live Help
            "Language" => "Jezyk interfejsu",
            "Install Folder" => "Folder instalacji gier",
            "Auto Backup Saves Before Update" => "Automatyczna kopia zapisow przed aktualizacja",
            "Frame Generation" => "Generowanie klatek (FrameGen)",
            "Show FPS HUD" => "Licznik FPS na ekranie",
            "In-Game Toasts" => "Powiadomienia w grze",
            "Remote PC Input" => "Zdalna klawiatura / mysz PC",
            "Diagnostic Trace (Next Launch)" => "Log diagnostyczny (nastepna gra)",
            "Manage Scan Folders" => "Foldery skanowania gier",
            "Clear Shader Cache" => "Wyczysc pamiec shaderow",
            "Restart RecompLauncher" => "Uruchom ponownie aplikacje",
            "Option Help" => "Opis opcji",
            "How to change" => "Jak zmienic",
            "Use Left / Right (or X) to cycle this setting." => "Uzyj Lewo / Prawo (lub X), aby przelaczyc wartosc.",
            "Press X to activate this action." => "Nacisnij X, aby wykonac te akcje.",

            // Settings help texts
            "Switches all menus, Setup Wizard hints, and DualSense legends immediately." =>
                "Natychmiast zmienia jezyk menu, kreatora konfiguracji oraz opisow przyciskow DualSense.",
            "Choose whether new games from Discover install to internal storage (C:/F:), external drive (D:), or USB (E:)." =>
                "Wybierz, gdzie maja sie instalowac nowe gry z Katalogu: pamiec wewnetrzna (C:/F:), dysk zewnetrzny (D:) lub USB (E:).",
            "Automatically creates a ZIP backup of your save files before updating or uninstalling a game." =>
                "Automatycznie tworzy kopie ZIP Twoich zapisow gry przed aktualizacja lub odinstalowaniem.",
            "Interpolates extra frames (2x/3x/4x) for smoother motion on 60/120 Hz TVs. Applies on next launch." =>
                "Generuje dodatkowe klatki (2x/3x/4x) dla plynniejszego obrazu na TV 60/120 Hz. Dziala od nastepnego uruchomienia.",
            "Displays a compact real-time FPS counter in the corner while playing." =>
                "Wyswietla kompaktowy licznik FPS w rogu ekranu podczas rozgrywki.",
            "Shows brief on-screen notifications when a game boots or saves settings." =>
                "Pokazuje krotkie powiadomienia na ekranie przy starcie gry lub zmianie opcji.",
            "Allows sending keyboard/mouse input from a browser or PC on the same Wi-Fi (useful for desktop setup screens)." =>
                "Pozwala sterowac klawiatura i mysza z telefonu lub PC w tej samej sieci Wi-Fi.",
            "Captures extra Vulkan/Wine logs on the next launch only (downloadable from Web Companion)." =>
                "Zapisuje szczegolowe logi Vulkan/Wine tylko dla nastepnego uruchomienia gry (do pobrania z Panelu WWW).",
            "Add or remove folders scanned for manually copied PC recompilations (e.g. D:\\recomps or E:\\recomps)." =>
                "Dodaj lub usun foldery skanowane w poszukiwaniu recznie skopiowanych gier PC (np. D:\\recomps).",
            "Deletes cached compiled shaders if a game has graphical glitches after an update." =>
                "Usuwa skompilowana pamiec podreczna shaderow, jesli gra ma artefakty po aktualizacji.",
            "Cleanly restarts RecompLauncher to apply display or profile changes immediately." =>
                "Ponownie uruchamia RecompLauncher, aby natychmiast zastosowac zmiany profilu.",

            // Game PS5 & Files help texts
            "Launches the game immediately with your current DualSense, graphics, and manifest settings." =>
                "Natychmiast uruchamia gre z wybranym sterowaniem DualSense, grafika i opcjami gry.",
            "Guided 3-step wizard to auto-find your ROM/ISO on USB, browse PS5 drives, or unpack disc images." =>
                "Kreator krok po kroku: automatyczne skanowanie USB/PS5, reczny wybor pliku oraz rozpakowanie ISO/XDVDFS.",
            "Runs this game's built-in content preparation executable directly on PS5." =>
                "Uruchamia wbudowane narzedzie przygotowania plikow gry bezposrednio na PS5.",
            "Pick which Windows .exe file inside the game folder is launched when you press Play." =>
                "Wybierz, ktory plik .exe w folderze gry ma byc uruchamiany po nacisnieciu Uruchom.",
            "Auto uses native DualSense XInput if supported; switch to Mouse+WASD or FPS if a port expects keyboard/mouse." =>
                "Automatycznie wybiera pada DualSense (XInput); przelacz na Mysz+WASD lub FPS dla starszych portow PC.",
            "Auto chooses the best renderer. Try DXVK (D3D9/11), Zink (OpenGL), or Software GDI if a game shows a black screen." =>
                "Automatycznie dobiera renderer. Wyprobuj DXVK (D3D9/11), Zink (OpenGL) lub GDI przy czarnym ekranie.",
            "Saves a timestamped ZIP backup of this game's save files to C:\\RecompLauncher\\saves-backups." =>
                "Tworzy kopie ZIP plikow zapisu tej gry w folderze C:\\RecompLauncher\\saves-backups.",
            "Restores the most recent ZIP save backup back into this game's folder." =>
                "Przywraca najnowsza kopie zapasowa zapisow gry z archiwum ZIP.",
            "Downloads the latest Windows release from recomplauncher.com while keeping your saves and settings." =>
                "Pobiera najnowsza wersje gry z katalogu, zachowujac Twoje zapisy i ustawienia.",
            "Deletes the game folder from storage (backs up saves first if Auto Backup is enabled)." =>
                "Usuwa folder gry z dysku (tworzy wczesniej kopie zapisow, jesli wlaczono auto-kopie).",

            // Misc & banners
            "Confirm Uninstall? Press X again" => "Potwierdz usuniecie? Nacisnij X ponownie",
            "Confirm Exit? Press X again" => "Wyjsc do menu PS5? Nacisnij X ponownie",
            "No recompilations installed yet." => "Brak zainstalowanych rekompilacji.",
            "Open Discover (R1) to browse and install directly on PS5, or copy PC recomps to D:\\recomps." =>
                "Przejdz do Katalogu (R1), aby zainstalowac gry bezposrednio na PS5, lub skopiuj gry do D:\\recomps.",
            "Downloading..." => "Pobieranie...",
            "Extracting..." => "Rozpakowywanie...",
            "Verifying SHA-256..." => "Weryfikacja SHA-256...",
            "Scan this QR code on your phone or PC (same Wi-Fi)" =>
                "Zeskanuj kod QR telefonem lub komputerem (ta sama siec Wi-Fi)",
            "Upload ROMs / ISOs, browse & install catalog, edit folders, backup saves, and download logs." =>
                "Opcjonalne: wysylaj ROM-y / ISO z telefonu, instaluj gry z katalogu i pobieraj logi diagnostyczne.",
            "Launching..." => "Uruchamianie...",
            "Scan Folders" => "Foldery skanowania",
            "Add Folder" => "Dodaj folder",
            "Remove" => "Usun",
            "Off" => "Wylaczone",
            "On" => "Wlaczone",
            "Auto" => "Automatycznie",
            "Gamepad (XInput)" => "Pad (XInput)",
            "Mouse + WASD" => "Mysz + WASD",
            "Arrows + Action" => "Strzalki + Akcja",
            "FPS (WASD + Look)" => "FPS (WASD + Kamera)",
            "Browser" => "Przegladarka",
            "Both" => "Oba",
            "Select PS5 Storage Drive" => "Wybierz dysk PS5 lub pendrive USB",
            _ => key,
        },
        Lang::Pt => match key {
            "Library" => "Biblioteca",
            "My Files" => "Meus Arquivos",
            "Discover" => "Catalogo",
            "Web Companion" => "Painel Web",
            "Settings" => "Configuracoes",
            "Tabs" => "Abas",
            "Play" => "Jogar",
            "PLAY GAME" => "JOGAR",
            "OPEN IN LIBRARY" => "ABRIR NA BIBLIOTECA",
            "DOWNLOAD & INSTALL" => "BAIXAR E INSTALAR",
            "GAME OPTIONS & FILES" => "OPCOES DO JOGO E ARQUIVOS",
            "Setup Wizard" => "Assistente de Configuracao",
            "Auto-Scan USB & PS5 Storage" => "Buscar Automaticamente no USB / PS5",
            "Browse Drives Manually" => "Procurar Pastas Manualmente",
            "Upload From Phone (QR Code)" => "Enviar pelo Celular (QR Code)",
            "Run Automatic File Setup" => "Executar Preparacao Automatica",
            "Game Options" => "Opcoes do Jogo",
            "PS5 & Files" => "PS5 e Arquivos",
            "Search" => "Buscar",
            "PS5 Ready Only" => "Somente Prontos PS5",
            "All Catalog" => "Todo Catalogo",
            "Install" => "Instalar",
            "Installed" => "Instalado",
            "Update" => "Atualizar",
            "Easy Setup & Details" => "Configuracao e Detalhes",
            "Easy Setup" => "Configuracao Facil",
            "Setup Ready" => "Pronto para Jogar",
            "Needs Game Files" => "Precisa de Arquivos",
            "Pick File / ROM" => "Escolher Arquivo / ROM",
            "Run Setup Tool" => "Executar Instalador",
            "Executable" => "Executavel",
            "Controls" => "Controles",
            "Graphics API" => "API Grafica",
            "Backup Saves" => "Backup de Saves",
            "Restore Saves" => "Restaurar Saves",
            "Uninstall" => "Desinstalar",
            "Language" => "Idioma",
            "Install Folder" => "Pasta de Instalacao",
            "Frame Generation" => "Geracao de Quadros",
            "Show FPS HUD" => "Mostrar FPS",
            "In-Game Toasts" => "Notificacoes no Jogo",
            "Remote PC Input" => "Teclado/Mouse PC Remoto",
            "Manage Scan Folders" => "Gerenciar Pastas",
            "Clear Shader Cache" => "Limpar Cache de Shaders",
            "Restart RecompLauncher" => "Reiniciar RecompLauncher",
            "Launching..." => "Iniciando...",
            "Back" => "Voltar",
            "Exit" => "Sair",
            "Select" => "Selecionar",
            "Off" => "Desligado",
            "On" => "Ligado",
            _ => key,
        },
        Lang::Es => match key {
            "Library" => "Biblioteca",
            "My Files" => "Mis Archivos",
            "Discover" => "Catalogo",
            "Web Companion" => "Panel Web",
            "Settings" => "Ajustes",
            "Tabs" => "Pestanas",
            "Play" => "Jugar",
            "PLAY GAME" => "JUGAR",
            "OPEN IN LIBRARY" => "ABRIR EN BIBLIOTECA",
            "DOWNLOAD & INSTALL" => "DESCARGAR E INSTALAR",
            "GAME OPTIONS & FILES" => "OPCIONES DEL JUEGO Y ARCHIVOS",
            "Setup Wizard" => "Asistente de Configuracion",
            "Auto-Scan USB & PS5 Storage" => "Buscar Automaticamente en USB / PS5",
            "Browse Drives Manually" => "Explorar Discos Manualmente",
            "Upload From Phone (QR Code)" => "Subir desde Telefono (Codigo QR)",
            "Run Automatic File Setup" => "Ejecutar Preparacion Automatica",
            "Game Options" => "Opciones del Juego",
            "PS5 & Files" => "PS5 y Archivos",
            "Search" => "Buscar",
            "PS5 Ready Only" => "Solo Listos PS5",
            "All Catalog" => "Todo el Catalogo",
            "Install" => "Instalar",
            "Installed" => "Instalado",
            "Update" => "Actualizar",
            "Easy Setup & Details" => "Configuracion y Detalles",
            "Easy Setup" => "Configuracion Facil",
            "Setup Ready" => "Listo para Jugar",
            "Needs Game Files" => "Requiere Archivos",
            "Pick File / ROM" => "Elegir Archivo / ROM",
            "Run Setup Tool" => "Ejecutar Asistente",
            "Executable" => "Ejecutable",
            "Controls" => "Controles",
            "Graphics API" => "API Grafica",
            "Backup Saves" => "Respaldar Partidas",
            "Restore Saves" => "Restaurar Partidas",
            "Uninstall" => "Desinstalar",
            "Language" => "Idioma",
            "Install Folder" => "Carpeta de Instalacion",
            "Frame Generation" => "Generacion de Cuadros",
            "Show FPS HUD" => "Mostrar FPS",
            "In-Game Toasts" => "Avisos en Juego",
            "Remote PC Input" => "Teclado/Raton PC Remoto",
            "Manage Scan Folders" => "Carpetas de Escaneo",
            "Clear Shader Cache" => "Limpiar Cache Shaders",
            "Restart RecompLauncher" => "Reiniciar RecompLauncher",
            "Launching..." => "Iniciando...",
            "Back" => "Volver",
            "Exit" => "Salir",
            "Select" => "Seleccionar",
            "Off" => "No",
            "On" => "Si",
            _ => key,
        },
    }
}
