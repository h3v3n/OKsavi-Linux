#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Repo(&'static str),
    Flatpak(&'static str),
    Aur(&'static str),
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Source::Repo(_) => "Oficjalne repozytorium",
            Source::Flatpak(_) => "Flathub (Flatpak)",
            Source::Aur(_) => "AUR (sprawdza Poligraf)",
        }
    }

    pub fn id(&self) -> &'static str {
        match self {
            Source::Repo(name) | Source::Flatpak(name) | Source::Aur(name) => *name,
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            Source::Repo(_) => "Najszybsza i najbardziej zintegrowana opcja. Aktualizuje się razem z całym systemem.",
            Source::Flatpak(_) => "Działa w odizolowanym środowisku (piaskownicy). Aktualizacje przez Discover lub flatpak update.",
            Source::Aur(_) => "Pakiet tworzony przez społeczność lub producenta. Poligraf pokaże raport i zapyta, zanim cokolwiek zbuduje i zainstaluje.",
        }
    }
}

pub struct Browser {
    pub name: &'static str,
    pub engine: &'static str,
    pub tag: &'static str,
    pub description: &'static str,
    pub sources: &'static [Source],
}

pub const BROWSERS: &[Browser] = &[
    Browser {
        name: "Brave Origin",
        engine: "Chromium",
        tag: "Polecana",
        description: "Odchudzona wersja Brave bez portfela kryptowalut, nagród BAT, VPN i asystenta AI. Zostaje sama szybka przeglądarka z wbudowanym blokowaniem reklam i śledzenia.",
        sources: &[Source::Aur("brave-origin-bin")],
    },
    Browser {
        name: "Brave",
        engine: "Chromium",
        tag: "Prywatność",
        description: "Szybka przeglądarka, która domyślnie blokuje reklamy i skrypty śledzące. Zawiera dodatki takie jak nagrody BAT, portfel i asystenta Leo.",
        sources: &[Source::Flatpak("com.brave.Browser"), Source::Aur("brave-bin")],
    },
    Browser {
        name: "Firefox",
        engine: "Gecko",
        tag: "Popularna",
        description: "Otwarta przeglądarka fundacji Mozilla. Dobry balans między wygodą, prywatnością i ogromną biblioteką rozszerzeń.",
        sources: &[Source::Repo("firefox"), Source::Flatpak("org.mozilla.firefox")],
    },
    Browser {
        name: "Firefox Developer Edition",
        engine: "Gecko",
        tag: "Dla programistów",
        description: "Wersja Firefoksa z rozbudowanymi narzędziami dla twórców stron i nowymi funkcjami dostępnymi wcześniej niż w zwykłym wydaniu.",
        sources: &[Source::Repo("firefox-developer-edition")],
    },
    Browser {
        name: "LibreWolf",
        engine: "Gecko",
        tag: "Prywatność",
        description: "Firefox bez telemetrii, z mocniejszymi ustawieniami prywatności i wbudowanym uBlock Origin. Gotowy do użycia od razu po instalacji.",
        sources: &[Source::Flatpak("io.gitlab.librewolf-community"), Source::Aur("librewolf-bin")],
    },
    Browser {
        name: "Zen Browser",
        engine: "Gecko",
        tag: "Nowoczesna",
        description: "Elegancka przeglądarka oparta na Firefoksie, z kartami w pionowym pasku bocznym, przestrzeniami roboczymi i podzielonym widokiem.",
        sources: &[Source::Flatpak("app.zen_browser.zen"), Source::Aur("zen-browser-bin")],
    },
    Browser {
        name: "Floorp",
        engine: "Gecko",
        tag: "Personalizacja",
        description: "Japońska przeglądarka na bazie Firefoksa z bardzo dużymi możliwościami dostosowania wyglądu, pionowymi kartami i paskiem bocznym.",
        sources: &[Source::Flatpak("one.ablaze.floorp"), Source::Aur("floorp-bin")],
    },
    Browser {
        name: "Waterfox",
        engine: "Gecko",
        tag: "Klasyczna",
        description: "Niezależna przeglądarka oparta na Firefoksie, skupiona na prywatności i wsparciu starszych rozszerzeń.",
        sources: &[Source::Flatpak("net.waterfox.waterfox"), Source::Aur("waterfox-bin")],
    },
    Browser {
        name: "Mullvad Browser",
        engine: "Gecko",
        tag: "Prywatność",
        description: "Stworzona razem z projektem Tor. Utrudnia rozpoznanie Twojego komputera przez strony internetowe, ale działa bez sieci Tor.",
        sources: &[Source::Flatpak("net.mullvad.MullvadBrowser"), Source::Aur("mullvad-browser-bin")],
    },
    Browser {
        name: "Tor Browser",
        engine: "Gecko",
        tag: "Anonimowość",
        description: "Łączy się przez sieć Tor, ukrywając Twój adres IP. Najlepszy wybór, gdy zależy Ci na pełnej anonimowości. Strony mogą ładować się wolniej.",
        sources: &[Source::Repo("torbrowser-launcher"), Source::Flatpak("org.torproject.torbrowser-launcher")],
    },
    Browser {
        name: "Chromium",
        engine: "Chromium",
        tag: "Otwarty kod",
        description: "Otwartoźródłowa podstawa Google Chrome. Ten sam wygląd i szybkość, ale bez usług i logowania Google wbudowanych na stałe.",
        sources: &[Source::Repo("chromium"), Source::Flatpak("org.chromium.Chromium")],
    },
    Browser {
        name: "Ungoogled Chromium",
        engine: "Chromium",
        tag: "Prywatność",
        description: "Chromium z usuniętymi wszystkimi połączeniami do serwerów Google. Dla osób, które lubią Chrome, ale nie chcą być śledzone.",
        sources: &[
            Source::Flatpak("io.github.ungoogled_software.ungoogled_chromium"),
            Source::Aur("ungoogled-chromium-bin"),
        ],
    },
    Browser {
        name: "Google Chrome",
        engine: "Chromium",
        tag: "Popularna",
        description: "Najpopularniejsza przeglądarka na świecie. Synchronizacja z kontem Google, zakładkami i hasłami z telefonu.",
        sources: &[Source::Flatpak("com.google.Chrome"), Source::Aur("google-chrome")],
    },
    Browser {
        name: "Microsoft Edge",
        engine: "Chromium",
        tag: "Integracja MS",
        description: "Przeglądarka Microsoftu znana z Windowsa. Przyda się, jeśli korzystasz z konta Microsoft i chcesz mieć te same zakładki.",
        sources: &[Source::Flatpak("com.microsoft.Edge"), Source::Aur("microsoft-edge-stable-bin")],
    },
    Browser {
        name: "Vivaldi",
        engine: "Chromium",
        tag: "Zaawansowana",
        description: "Przeglądarka dla osób, które lubią mieć wszystko pod kontrolą: grupowanie kart, notatki, poczta i kalendarz w jednym miejscu.",
        sources: &[Source::Repo("vivaldi"), Source::Flatpak("com.vivaldi.Vivaldi")],
    },
    Browser {
        name: "Opera",
        engine: "Chromium",
        tag: "Dodatki",
        description: "Przeglądarka z wbudowanym darmowym VPN-em przeglądarki, komunikatorami na pasku bocznym i blokowaniem reklam.",
        sources: &[Source::Flatpak("com.opera.Opera"), Source::Aur("opera")],
    },
    Browser {
        name: "Thorium",
        engine: "Chromium",
        tag: "Wydajność",
        description: "Chromium skompilowany z optymalizacjami pod nowoczesne procesory. Dla osób, które chcą wycisnąć maksimum szybkości.",
        sources: &[Source::Aur("thorium-browser-bin")],
    },
    Browser {
        name: "Cromite",
        engine: "Chromium",
        tag: "Prywatność",
        description: "Następca Bromite. Chromium z wbudowanym blokowaniem reklam i dodatkową ochroną przed śledzeniem.",
        sources: &[Source::Aur("cromite-bin")],
    },
    Browser {
        name: "Helium",
        engine: "Chromium",
        tag: "Lekka",
        description: "Lekka i czysta przeglądarka na bazie Ungoogled Chromium, z uBlock Origin od razu po instalacji i bez zbędnych dodatków.",
        sources: &[Source::Aur("helium-browser-bin")],
    },
    Browser {
        name: "Yandex Browser",
        engine: "Chromium",
        tag: "Tryb Turbo",
        description: "Przeglądarka firmy Yandex z trybem Turbo przyspieszającym ładowanie stron przy wolnym internecie.",
        sources: &[Source::Flatpak("ru.yandex.Browser"), Source::Aur("yandex-browser")],
    },
    Browser {
        name: "Falkon",
        engine: "QtWebEngine",
        tag: "KDE Native",
        description: "Lekka przeglądarka projektu KDE, która świetnie pasuje wyglądem do pulpitu Plasma. Ma wbudowane blokowanie reklam.",
        sources: &[Source::Repo("falkon"), Source::Flatpak("org.kde.falkon")],
    },
    Browser {
        name: "Konqueror",
        engine: "QtWebEngine",
        tag: "Klasyk KDE",
        description: "Klasyczna przeglądarka i menedżer plików KDE w jednym. Dla fanów tradycyjnych rozwiązań.",
        sources: &[Source::Repo("konqueror")],
    },
    Browser {
        name: "Angelfish",
        engine: "QtWebEngine",
        tag: "Dotykowa",
        description: "Prosta przeglądarka KDE zaprojektowana z myślą o ekranach dotykowych, laptopach 2w1 i tabletach.",
        sources: &[Source::Repo("angelfish"), Source::Flatpak("org.kde.angelfish")],
    },
    Browser {
        name: "GNOME Web (Epiphany)",
        engine: "WebKitGTK",
        tag: "GNOME Native",
        description: "Przeglądarka środowiska GNOME (dawniej Epiphany). Bardzo prosta, czysta i oszczędna dla baterii.",
        sources: &[Source::Repo("epiphany"), Source::Flatpak("org.gnome.Epiphany")],
    },
    Browser {
        name: "Qutebrowser",
        engine: "QtWebEngine",
        tag: "Klawiaturowa",
        description: "Przeglądarka obsługiwana głównie klawiaturą, w stylu edytora Vim. Dla zaawansowanych użytkowników lubiących minimalizm.",
        sources: &[Source::Repo("qutebrowser")],
    },
    Browser {
        name: "Nyxt",
        engine: "WebKitGTK",
        tag: "Dla programistów",
        description: "Programowalna przeglądarka dla ludzi technicznych. Można ją dowolnie rozbudowywać własnymi skryptami.",
        sources: &[Source::Flatpak("engineer.atlas.Nyxt")],
    },
    Browser {
        name: "Pale Moon",
        engine: "Goanna",
        tag: "Tradycyjna",
        description: "Przeglądarka o klasycznym wyglądzie starego Firefoksa, z własnym silnikiem i niskim zużyciem pamięci.",
        sources: &[Source::Aur("palemoon-bin")],
    },
    Browser {
        name: "Dillo",
        engine: "Własny",
        tag: "Bardzo lekka",
        description: "Ultralekka przeglądarka dla bardzo starych komputerów. Nie obsługuje JavaScriptu, więc wiele nowoczesnych stron będzie wyglądać prosto.",
        sources: &[Source::Repo("dillo")],
    },
];
