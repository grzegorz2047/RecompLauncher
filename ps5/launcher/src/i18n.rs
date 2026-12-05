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
            "Library" => "Biblioteka",
            "Discover" => "Katalog",
            "Web Companion" => "Panel WWW",
            "Settings" => "Ustawienia",
            "Play" => "Uruchom",
            "Install" => "Zainstaluj",
            "Installed" => "Zainstalowano",
            "Update" => "Aktualizuj",
            "Easy Setup & Details" => "Konfiguracja i szczegoly",
            "Easy Setup" => "Konfiguracja plikow",
            "Setup Ready" => "Gotowe do gry",
            "Needs Game Files" => "Wymaga plikow gry",
            "Pick File / ROM" => "Wybierz plik / ROM",
            "Run Setup Tool" => "Uruchom kreator",
            "Executable" => "Plik wykonywalny",
            "Controls" => "Sterowanie",
            "Graphics API" => "Silnik graficzny",
            "Backup Saves" => "Kopia zapisow",
            "Restore Saves" => "Przywroc zapisy",
            "Uninstall" => "Odinstaluj",
            "Confirm Uninstall? Press X again" => "Potwierdz usuniecie? Nacisnij X ponownie",
            "Confirm Exit? Press X again" => "Wyjsc do menu PS5? Nacisnij X ponownie",
            "No recompilations installed yet." => "Brak zainstalowanych rekompilacji.",
            "Open Discover (R1) to browse and install directly on PS5, or copy PC recomps to D:\\recomps." =>
                "Przejdz do Katalogu (R1), aby zainstalowac gry na PS5, lub skopiuj rekompilacje do D:\\recomps.",
            "Catalog loading..." => "Wczytywanie katalogu...",
            "Refresh Catalog" => "Odswiez katalog",
            "All Origins" => "Wszystkie",
            "Downloading..." => "Pobieranie...",
            "Extracting..." => "Rozpakowywanie...",
            "Verifying SHA-256..." => "Weryfikacja SHA-256...",
            "Language" => "Jezyk",
            "Install Folder" => "Folder instalacji",
            "Auto Backup Saves Before Update" => "Kopia zapisow przed aktualizacja",
            "Frame Generation" => "Generowanie klatek",
            "Show FPS HUD" => "Pokaz FPS HUD",
            "In-Game Toasts" => "Powiadomienia w grze",
            "Remote PC Input" => "Zdalna klawiatura/mysz PC",
            "Diagnostic Trace (Next Launch)" => "Log diagnostyczny (nastepna gra)",
            "Manage Scan Folders" => "Zarzadzaj folderami skanowania",
            "Clear Shader Cache" => "Wyczysc pamiec shaderow",
            "Restart RecompLauncher" => "Uruchom ponownie RecompLauncher",
            "Scan this QR code on your phone or PC (same Wi-Fi)" =>
                "Zeskanuj kod QR telefonem lub komputerem (ta sama siec Wi-Fi)",
            "Upload ROMs / ISOs, browse & install catalog, edit folders, backup saves, and download logs." =>
                "Wysylaj ROM-y / ISO, instaluj gry z katalogu, edytuj foldery i pobieraj logi diagnostyczne.",
            "Launching..." => "Uruchamianie...",
            "Back" => "Wstecz",
            "Select" => "Wybierz",
            "Favorite" => "Ulubione",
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
            _ => key,
        },
        Lang::Pt => match key {
            "Library" => "Biblioteca",
            "Discover" => "Catalogo",
            "Web Companion" => "Painel Web",
            "Settings" => "Configuracoes",
            "Play" => "Jogar",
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
            "Select" => "Selecionar",
            "Off" => "Desligado",
            "On" => "Ligado",
            _ => key,
        },
        Lang::Es => match key {
            "Library" => "Biblioteca",
            "Discover" => "Catalogo",
            "Web Companion" => "Panel Web",
            "Settings" => "Ajustes",
            "Play" => "Jugar",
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
            "Select" => "Seleccionar",
            "Off" => "No",
            "On" => "Si",
            _ => key,
        },
    }
}
