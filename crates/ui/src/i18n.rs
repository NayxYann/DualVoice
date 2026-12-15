//! The four interface languages. English is the default.

use serde::{Deserialize, Serialize};

/// A supported language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    En,
    Fr,
    Es,
    De,
}

impl Lang {
    /// Every language, in display order.
    pub const ALL: [Lang; 4] = [Lang::En, Lang::Fr, Lang::Es, Lang::De];

    /// The language written in itself.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Fr => "Français",
            Lang::Es => "Español",
            Lang::De => "Deutsch",
        }
    }

    /// Picks the language from a locale tag such as `fr-FR` or `de_DE.UTF-8`.
    pub fn from_locale(tag: &str) -> Lang {
        let code: String = tag.chars().take(2).collect::<String>().to_lowercase();
        match code.as_str() {
            "fr" => Lang::Fr,
            "es" => Lang::Es,
            "de" => Lang::De,
            _ => Lang::En,
        }
    }

    /// The system language.
    pub fn detect() -> Lang {
        sys_locale::get_locale().map_or(Lang::En, |tag| Lang::from_locale(&tag))
    }
}

macro_rules! strings {
    ($($key:ident => [$en:expr, $fr:expr, $es:expr, $de:expr]),* $(,)?) => {
        /// A piece of text of the interface.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum K { $($key),* }

        impl K {
            /// Every key.
            #[cfg(test)]
            pub const ALL: &'static [K] = &[$(K::$key),*];
        }

        /// The text for `key` in `lang`.
        pub fn tr(lang: Lang, key: K) -> &'static str {
            match (lang, key) {
                $(
                    (Lang::En, K::$key) => $en,
                    (Lang::Fr, K::$key) => $fr,
                    (Lang::Es, K::$key) => $es,
                    (Lang::De, K::$key) => $de,
                )*
            }
        }
    };
}

strings! {
    TabMachines => ["Machines", "Machines", "Equipos", "Geräte"],
    TabSettings => ["Settings", "Réglages", "Ajustes", "Einstellungen"],
    StatusIdle => ["Not connected", "Non connecté", "Sin conexión", "Nicht verbunden"],
    StatusConnecting => ["Connecting…", "Connexion…", "Conectando…", "Verbinde …"],
    StatusWaiting => ["Waiting for confirmation", "En attente de confirmation", "Esperando confirmación", "Warte auf Bestätigung"],
    Latency => ["Latency", "Latence", "Latencia", "Latenz"],
    NoMachines => [
        "No machine found yet. DualVoice must be running on the other computer, on the same network.",
        "Aucune machine trouvée. DualVoice doit être lancé sur l'autre ordinateur, sur le même réseau.",
        "Aún no se encontró ningún equipo. DualVoice debe estar abierto en el otro ordenador, en la misma red.",
        "Noch kein Gerät gefunden. DualVoice muss auf dem anderen Computer im selben Netzwerk laufen."
    ],
    Connect => ["Connect", "Connecter", "Conectar", "Verbinden"],
    Disconnect => ["Disconnect", "Déconnecter", "Desconectar", "Trennen"],
    Mute => ["Mute microphone", "Couper le micro", "Silenciar micrófono", "Mikrofon stummschalten"],
    Unmute => ["Unmute microphone", "Réactiver le micro", "Activar micrófono", "Mikrofon aktivieren"],
    Volume => ["Volume of the other person", "Volume de l'interlocuteur", "Volumen del interlocutor", "Lautstärke des Gegenübers"],
    ManualTitle => ["Connect by IP address", "Connexion par adresse IP", "Conectar por dirección IP", "Per IP-Adresse verbinden"],
    ManualHint => ["192.168.1.20", "192.168.1.20", "192.168.1.20", "192.168.1.20"],
    ManualInvalid => ["Not a valid IPv4 address.", "Adresse IPv4 invalide.", "Dirección IPv4 no válida.", "Ungültige IPv4-Adresse."],
    FavoriteAdd => ["Add to favorites", "Ajouter aux favoris", "Añadir a favoritos", "Zu Favoriten hinzufügen"],
    FavoriteRemove => ["Remove from favorites", "Retirer des favoris", "Quitar de favoritos", "Aus Favoriten entfernen"],
    Offline => ["not on the network", "absente du réseau", "no está en la red", "nicht im Netzwerk"],
    Paired => ["paired", "appairée", "emparejado", "gekoppelt"],
    SectionYou => ["This computer", "Cet ordinateur", "Este ordenador", "Dieser Computer"],
    MachineName => ["Name shown to others", "Nom affiché aux autres", "Nombre visible para otros", "Für andere sichtbarer Name"],
    Language => ["Language", "Langue", "Idioma", "Sprache"],
    LanguageAuto => ["System language", "Langue du système", "Idioma del sistema", "Systemsprache"],
    ThemeDark => ["Dark", "Sombre", "Oscuro", "Dunkel"],
    ThemeLight => ["Light", "Clair", "Claro", "Hell"],
    ThemeSystem => ["System", "Système", "Sistema", "System"],
    GroupMode => ["Mode", "Mode", "Modo", "Modus"],
    GroupColor => ["Color", "Couleur", "Color", "Farbe"],
    ModeHint => [
        "\"System\" follows the light / dark setting of Windows or your Linux desktop.",
        "« Système » suit le réglage clair / sombre de Windows ou de votre bureau Linux.",
        "\"Sistema\" sigue el ajuste claro / oscuro de Windows o de su escritorio Linux.",
        "\"System\" folgt der Hell-/Dunkel-Einstellung von Windows oder Ihrem Linux-Desktop."
    ],
    ColorHint => [
        "The color changes the whole mood: backgrounds, panels, cards and accents.",
        "La couleur change toute l'ambiance : fonds, panneaux, cartes et accents.",
        "El color cambia todo el ambiente: fondos, paneles, tarjetas y acentos.",
        "Die Farbe prägt die ganze Stimmung: Hintergründe, Leisten, Karten und Akzente."
    ],
    ColorBlue => ["Blue", "Bleu", "Azul", "Blau"],
    ColorGreen => ["Green", "Vert", "Verde", "Grün"],
    ColorPink => ["Pink", "Rose", "Rosa", "Rosa"],
    ColorGray => ["Gray", "Gris", "Gris", "Grau"],
    ColorCustom => ["Custom", "Personnalisé", "Personalizado", "Eigene"],
    CustomColor => ["Custom color", "Couleur personnalisée", "Color personalizado", "Eigene Farbe"],
    OtherColor => ["Other:", "Autre :", "Otro:", "Andere:"],
    GroupNoise => ["Noise suppression", "Réduction de bruit", "Reducción de ruido", "Rauschunterdrückung"],
    NoiseHint => [
        "Removes background noise from your microphone. Strong is the most effective, Low keeps more of the natural sound.",
        "Supprime le bruit de fond de votre micro. Fort est le plus efficace, Faible garde davantage le son naturel.",
        "Elimina el ruido de fondo de su micrófono. Fuerte es el más eficaz, Baja conserva más el sonido natural.",
        "Entfernt Hintergrundgeräusche Ihres Mikrofons. Stark ist am wirksamsten, Niedrig erhält mehr vom natürlichen Klang."
    ],
    FineTune => ["Fine tuning", "Réglage fin", "Ajuste fino", "Feineinstellung"],
    PageGeneral => ["General", "Général", "General", "Allgemein"],
    PageAudio => ["Audio", "Audio", "Audio", "Audio"],
    PageAppearance => ["Appearance", "Apparence", "Apariencia", "Darstellung"],
    PageSecurity => ["Security", "Sécurité", "Seguridad", "Sicherheit"],
    PageAbout => ["About", "À propos", "Acerca de", "Über"],
    GroupLevels => ["Levels", "Niveaux", "Niveles", "Pegel"],
    Decline => ["Decline", "Refuser", "Rechazar", "Ablehnen"],
    Leave => ["Leave the call", "Quitter l'appel", "Salir de la llamada", "Gespräch verlassen"],
    WaitingFor => [
        "Waiting for {} to join…",
        "En attente de {}…",
        "Esperando a {}…",
        "Warte auf {} …"
    ],
    WaitingHint => [
        "You are in the call. Nobody hears anybody until {} joins too. You can leave at any time.",
        "Vous êtes dans l'appel. Personne n'entend personne tant que {} ne l'a pas rejoint. Vous pouvez quitter à tout moment.",
        "Está en la llamada. Nadie oye a nadie hasta que {} también se una. Puede salir cuando quiera.",
        "Sie sind im Gespräch. Niemand hört jemanden, bis {} ebenfalls beitritt. Sie können jederzeit gehen."
    ],
    IsCalling => [
        "{} wants to talk",
        "{} veut vous parler",
        "{} quiere hablar con usted",
        "{} möchte mit Ihnen sprechen"
    ],
    IsCallingHint => [
        "Press Connect to join. Your microphone stays off until you do.",
        "Appuyez sur Connecter pour rejoindre. Votre micro reste coupé tant que vous ne le faites pas.",
        "Pulse Conectar para unirse. Su micrófono sigue apagado hasta entonces.",
        "Drücken Sie Verbinden, um beizutreten. Ihr Mikrofon bleibt bis dahin aus."
    ],
    InCall => ["In call", "En appel", "En llamada", "Im Gespräch"],
    SectionAudio => ["Audio", "Audio", "Audio", "Audio"],
    Microphone => ["Microphone", "Microphone", "Micrófono", "Mikrofon"],
    Speakers => ["Speakers", "Haut-parleurs", "Altavoces", "Lautsprecher"],
    DefaultDevice => ["System default", "Par défaut du système", "Predeterminado del sistema", "Systemstandard"],
    RefreshDevices => ["Refresh the list", "Actualiser la liste", "Actualizar la lista", "Liste aktualisieren"],
    NoiseSuppression => ["Noise suppression", "Réduction de bruit", "Reducción de ruido", "Rauschunterdrückung"],
    NoiseLow => ["Low", "Faible", "Baja", "Niedrig"],
    NoiseBalanced => ["Balanced", "Équilibré", "Equilibrada", "Ausgewogen"],
    NoiseStrong => ["Strong", "Fort", "Fuerte", "Stark"],
    SectionStartup => ["Startup", "Démarrage", "Inicio", "Start"],
    LaunchAtLogin => ["Start DualVoice when I log in", "Lancer DualVoice à l'ouverture de session", "Iniciar DualVoice al iniciar sesión", "DualVoice bei der Anmeldung starten"],
    ConnectFavorites => ["Connect to my favorites at startup", "Se connecter à mes favoris au démarrage", "Conectar con mis favoritos al iniciar", "Beim Start mit Favoriten verbinden"],
    StartMinimized => ["Start hidden in the tray", "Démarrer masqué dans la zone de notification", "Iniciar oculto en la bandeja", "Versteckt im Infobereich starten"],
    CloseToTray => ["Closing the window keeps DualVoice in the tray", "Fermer la fenêtre garde DualVoice dans la zone de notification", "Cerrar la ventana mantiene DualVoice en la bandeja", "Beim Schließen im Infobereich weiterlaufen"],
    NoTray => ["No notification area on this desktop: closing the window quits.", "Pas de zone de notification sur ce bureau : fermer la fenêtre quitte l'application.", "No hay bandeja en este escritorio: cerrar la ventana sale de la aplicación.", "Kein Infobereich auf diesem Desktop: Schließen beendet das Programm."],
    MyFingerprint => ["Fingerprint of this computer", "Empreinte de cet ordinateur", "Huella de este ordenador", "Fingerabdruck dieses Computers"],
    FingerprintHelp => [
        "When two computers meet for the first time, each shows the other's fingerprint. Check that they match what this page shows on the other computer.",
        "Quand deux ordinateurs se rencontrent pour la première fois, chacun affiche l'empreinte de l'autre. Vérifiez qu'elle correspond à celle affichée ici, sur l'autre ordinateur.",
        "Cuando dos ordenadores se conocen por primera vez, cada uno muestra la huella del otro. Compruebe que coincide con la que se muestra aquí en el otro ordenador.",
        "Beim ersten Kontakt zeigt jeder Computer den Fingerabdruck des anderen. Prüfen Sie, ob er mit dem übereinstimmt, den diese Seite auf dem anderen Computer zeigt."
    ],
    Copy => ["Copy", "Copier", "Copiar", "Kopieren"],
    TrustedMachines => ["Paired computers", "Ordinateurs appairés", "Ordenadores emparejados", "Gekoppelte Computer"],
    NoneTrusted => ["None yet.", "Aucun pour l'instant.", "Ninguno todavía.", "Noch keine."],
    Forget => ["Forget", "Oublier", "Olvidar", "Entfernen"],
    AboutText => [
        "Free voice intercom for the local network. MIT license.",
        "Interphone vocal libre pour réseau local. Licence MIT.",
        "Intercomunicador de voz libre para red local. Licencia MIT.",
        "Freie Sprechanlage für das lokale Netzwerk. MIT-Lizenz."
    ],
    ConfirmTitle => ["Check this computer", "Vérifiez cet ordinateur", "Compruebe este ordenador", "Computer überprüfen"],
    ConfirmBody => [
        "{} is not paired yet. Make sure the fingerprint below is the one shown on that computer (Settings, Fingerprint of this computer).",
        "{} n'est pas encore appairé. Vérifiez que l'empreinte ci-dessous est celle affichée sur cet ordinateur (Réglages, Empreinte de cet ordinateur).",
        "{} aún no está emparejado. Compruebe que la huella de abajo es la que muestra ese ordenador (Ajustes, Huella de este ordenador).",
        "{} ist noch nicht gekoppelt. Prüfen Sie, ob der Fingerabdruck unten dem auf jenem Computer entspricht (Einstellungen, Fingerabdruck dieses Computers)."
    ],
    ConfirmChanged => [
        "Warning: {} was paired with a different key. Someone may be impersonating it, or it was reinstalled. Accept only if you know why.",
        "Attention : {} était appairé avec une autre clé. Quelqu'un se fait peut-être passer pour lui, ou il a été réinstallé. N'acceptez que si vous savez pourquoi.",
        "Atención: {} estaba emparejado con otra clave. Alguien podría estar suplantándolo, o se reinstaló. Acepte solo si sabe por qué.",
        "Achtung: {} war mit einem anderen Schlüssel gekoppelt. Jemand gibt sich vielleicht als dieses Gerät aus, oder es wurde neu installiert. Nur akzeptieren, wenn Sie den Grund kennen."
    ],
    UnknownMachine => ["this computer", "cet ordinateur", "este ordenador", "dieser Computer"],
    Accept => ["They match, connect", "Elles correspondent, connecter", "Coinciden, conectar", "Stimmt überein, verbinden"],
    Refuse => ["Refuse", "Refuser", "Rechazar", "Ablehnen"],
    TrayOpen => ["Open DualVoice", "Ouvrir DualVoice", "Abrir DualVoice", "DualVoice öffnen"],
    TrayMute => ["Mute microphone", "Couper le micro", "Silenciar micrófono", "Mikrofon stummschalten"],
    TrayDisconnect => ["Disconnect", "Déconnecter", "Desconectar", "Trennen"],
    TrayQuit => ["Quit", "Quitter", "Salir", "Beenden"],
    ErrTimeout => ["The other computer did not answer.", "L'autre ordinateur n'a pas répondu.", "El otro ordenador no respondió.", "Der andere Computer hat nicht geantwortet."],
    ErrPeerTimeout => ["The connection was lost.", "La connexion a été perdue.", "Se perdió la conexión.", "Die Verbindung ging verloren."],
    ErrRemoteHangup => ["The other computer ended the call.", "L'autre ordinateur a mis fin à l'appel.", "El otro ordenador finalizó la llamada.", "Der andere Computer hat das Gespräch beendet."],
    ErrRejected => ["Connection refused.", "Connexion refusée.", "Conexión rechazada.", "Verbindung abgelehnt."],
    ErrUntrusted => [
        "This computer is not paired. Connect to it by hand once to pair.",
        "Cet ordinateur n'est pas appairé. Connectez-vous-y une première fois à la main.",
        "Este ordenador no está emparejado. Conéctese una vez manualmente para emparejar.",
        "Dieser Computer ist nicht gekoppelt. Verbinden Sie sich einmal manuell, um zu koppeln."
    ],
    ErrHandshake => ["Secure connection failed.", "Échec de la connexion sécurisée.", "Falló la conexión segura.", "Sichere Verbindung fehlgeschlagen."],
    ErrAudio => ["Audio problem: {}", "Problème audio : {}", "Problema de audio: {}", "Audioproblem: {}"],
    ErrPorts => [
        "Cannot start: another program uses the DualVoice network ports (is DuoVoice 1.x still running?). {}",
        "Démarrage impossible : un autre programme utilise les ports réseau de DualVoice (DuoVoice 1.x tourne-t-il encore ?). {}",
        "No se puede iniciar: otro programa usa los puertos de red de DualVoice (¿sigue abierto DuoVoice 1.x?). {}",
        "Start nicht möglich: Ein anderes Programm belegt die DualVoice-Ports (läuft DuoVoice 1.x noch?). {}"
    ],
    Dismiss => ["OK", "OK", "OK", "OK"],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_exists_in_every_language() {
        for key in K::ALL {
            for lang in Lang::ALL {
                assert!(!tr(lang, *key).is_empty(), "{key:?} in {lang:?}");
            }
        }
    }

    #[test]
    fn placeholders_are_kept_by_translations() {
        for key in K::ALL {
            let expected = tr(Lang::En, *key).matches("{}").count();
            for lang in Lang::ALL {
                assert_eq!(
                    tr(lang, *key).matches("{}").count(),
                    expected,
                    "{key:?} in {lang:?}"
                );
            }
        }
    }

    #[test]
    fn the_system_language_is_recognised() {
        assert_eq!(Lang::from_locale("fr-FR"), Lang::Fr);
        assert_eq!(Lang::from_locale("de_DE.UTF-8"), Lang::De);
        assert_eq!(Lang::from_locale("es"), Lang::Es);
        assert_eq!(Lang::from_locale("ja-JP"), Lang::En);
        assert_eq!(Lang::from_locale(""), Lang::En);
    }

    #[test]
    fn languages_serialize_as_short_codes() {
        assert_eq!(serde_json::to_string(&Lang::Fr).unwrap(), "\"fr\"");
    }
}
