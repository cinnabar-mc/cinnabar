//! Help text for the client's own settings, and for the few whose catalog text does not say what
//! this client does. English and French, the languages our own settings text has.

use launcher::menu::settings_options::{
    DYNAMIC_LIGHTS_DESCRIPTION, SettingId, language::is_french, render_resolution,
};

/// `id`'s own help in the player's language. `None` leaves it to the catalogs.
pub(super) fn description(id: SettingId, language: Option<&str>) -> Option<&'static str> {
    let [english, french] = text(id)?;
    Some(if is_french(language) { french } else { english })
}

fn text(id: SettingId) -> Option<[&'static str; 2]> {
    Some(match id {
        SettingId::Reflex => [
            "Reduce the delay between input and display. Boost keeps GPU clocks higher and can use more power.",
            "Réduit le délai entre vos actions et l’affichage. Le mode Boost augmente la fréquence du GPU et peut consommer plus d’énergie.",
        ],
        SettingId::ChunkOcclusionCulling => [
            "Skip terrain hidden behind other blocks. Visible terrain stays available.",
            "Ignore le terrain caché derrière d’autres blocs. Le terrain visible reste affiché.",
        ],
        SettingId::EntityDistance => [
            "How far away mobs, dropped items and other entities are drawn. Players are never hidden.",
            "Distance d’affichage des créatures, des objets au sol et des autres entités. Les joueurs ne sont jamais masqués.",
        ],
        SettingId::DynamicLights => [
            DYNAMIC_LIGHTS_DESCRIPTION,
            "Ajoute une lumière douce autour des objets lumineux au sol ou tenus par les joueurs proches. L’éclairage des blocs et du ciel ne change pas.",
        ],
        SettingId::FarTerrain => [
            "Draw simplified terrain received from this world. Off by default. Auto enables it above this device's full-detail distance.",
            "Affiche en version simplifiée le terrain reçu de ce monde. Désactivé par défaut. Auto l’active au-delà de la distance de détail complet de cet appareil.",
        ],
        SettingId::FullDetailDistance => [
            "Chunks around you drawn with every block while Far Terrain is enabled. Auto chooses for this device.",
            "Tronçons autour de vous affichés avec tous leurs blocs quand le terrain lointain est activé. Auto choisit pour cet appareil.",
        ],
        SettingId::RenderResolution => [
            render_resolution::DESCRIPTION,
            "Une valeur plus basse augmente les IPS en affichant le monde à une résolution inférieure. Les menus et l’ATH gardent la résolution native. S’applique à une vue de jeu unique en pleine fenêtre. Réinitialiser choisit une valeur adaptée à votre carte graphique et à la taille de la fenêtre.",
        ],
        SettingId::GraphicsApi => [
            "Auto checks driver stability before choosing an API. Changes apply after a restart.",
            "Auto vérifie la stabilité du pilote avant de choisir une API. Le changement s’applique après un redémarrage.",
        ],
        SettingId::ViewBobbing => [
            "Minimal bobs only the hand; Full also bobs the camera.",
            "Minimal ne balance que la main ; Full balance aussi la caméra.",
        ],
        SettingId::CinnabarVisible => [
            "Let other Cinnabar players see a Cinnabar badge next to your name.",
            "Les autres joueurs de Cinnabar voient un badge Cinnabar à côté de votre nom.",
        ],
        SettingId::CountServerPlay => [
            "Count your play on servers in Cinnabar's public list toward Popular on Cinnabar. Only the listing's ID is sent, never an address. Servers that aren't on that list, including private ones, are never reported. Nothing is counted while you are hidden.",
            "Compte vos parties sur les serveurs de la liste publique de Cinnabar pour les serveurs populaires. Seul l’identifiant de la liste est envoyé, jamais une adresse. Les serveurs absents de cette liste, y compris les serveurs privés, ne sont jamais signalés. Rien n’est compté tant que vous êtes masqué.",
        ],
        SettingId::CinnabarBadges => [
            "Show Cinnabar badges beside player names and in the player list.",
            "Affiche les badges Cinnabar à côté des noms des joueurs et dans la liste des joueurs.",
        ],
        SettingId::AutoUpdateEnabled => [
            "Check and download updates in the background. Changing channels always checks immediately.",
            "Recherche et télécharge les mises à jour en arrière-plan. Changer de canal lance toujours une recherche.",
        ],
        SettingId::InstallUpdatesOnQuit => [
            "Install newer updates when you quit. Older channel switches require Restart and switch.",
            "Installe les mises à jour plus récentes quand vous quittez. Passer à un canal plus ancien demande un redémarrage.",
        ],
        SettingId::UpdateChannel => [
            "Changing this checks for the latest release, even with automatic checks off.",
            "Changer ce réglage recherche la dernière version, même sans recherche automatique.",
        ],
        SettingId::ModUpdateChecks => [
            "Look for new versions of your installed mods in the background.",
            "Recherche en arrière-plan de nouvelles versions de vos mods installés.",
        ],
        SettingId::ModAutoUpdate => [
            "Install new mod versions as soon as they are found. Turn off to update each mod yourself.",
            "Installe les nouvelles versions des mods dès qu’elles sont trouvées. Désactivez cette option pour mettre à jour chaque mod vous-même.",
        ],
        SettingId::ScreenAnimations => [
            "Smooth highlights, button presses and screen transitions. Turn off for an instant interface.",
            "Anime les survols, les boutons et les changements d’écran. Désactivez cette option pour une interface instantanée.",
        ],
        SettingId::VerboseLogging => [
            "Write detailed network, session, core and resource pack logs. Applies now and at launch. CINNABAR_LOG or RUST_LOG take priority when set.",
            "Écrit des journaux détaillés sur le réseau, la session, le noyau et les packs de ressources. S’applique maintenant et au lancement. CINNABAR_LOG ou RUST_LOG ont priorité.",
        ],
        SettingId::CustomPackHotbar => [
            "Use custom hotbar textures from active resource packs when available. Turn off to keep the vanilla hotbar.",
            "Utilise les textures de barre d’outils des packs de ressources actifs. Désactivez cette option pour garder la barre d’outils d’origine.",
        ],
        SettingId::ServerMods => [
            "Let servers run their mods in a sandbox while you play there. Turning this off stops a running mod now; turning it on applies to your next join.",
            "Autorise les serveurs à exécuter leurs mods dans un bac à sable pendant que vous y jouez. Désactiver cette option arrête tout de suite un mod en cours ; l’activer s’applique à la prochaine connexion.",
        ],
        SettingId::RecordNetworkSession => [
            "Save each new server session's packets to the logs folder. The recording contains chat messages and player names. It stays on this device and is never uploaded.",
            "Enregistre les paquets de chaque nouvelle session dans le dossier des journaux. L’enregistrement contient les messages du chat et les noms des joueurs. Il reste sur cet appareil et n’est jamais envoyé.",
        ],
        SettingId::RecordReplays => [
            "Keep your last 30 seconds of play in memory, so that you can save a moment after it happens.",
            "Garde en mémoire vos 30 dernières secondes de jeu pour enregistrer un moment après coup.",
        ],
        SettingId::MacroModifier => [
            "Hold this key and press a macro's own key to run it. None runs a macro from its key alone.",
            "Maintenez cette touche et appuyez sur celle d’une macro pour l’exécuter. None exécute une macro avec sa seule touche.",
        ],
        SettingId::AlwaysSprint => [
            "Sprint whenever you move forward, without pressing the sprint key.",
            "Courez dès que vous avancez, sans appuyer sur la touche de course.",
        ],
        SettingId::Smaa => [
            "Smooth jagged edges in the finished image. Works with or without MSAA.",
            "Lisse les contours crénelés de l’image finale. Fonctionne avec ou sans MSAA.",
        ],
        SettingId::MotionBlur => [
            "Blur the view while the camera moves. Higher levels blur more and take more graphics power.",
            "Floute la vue quand la caméra bouge. Les niveaux élevés floutent davantage et sollicitent plus la carte graphique.",
        ],
        SettingId::Animations => [
            "Which version's player movement, attack and hurt animations to show.",
            "Version dont vous voyez les animations de déplacement, d’attaque et de dégâts des joueurs.",
        ],
        SettingId::CinnabarBedrockHotbar => [
            "Raise the hotbar to Bedrock's height. Turn off to rest it on the bottom edge, as in Java.",
            "Place la barre d’outils à la hauteur de Bedrock. Désactivez cette option pour la poser au bas de l’écran, comme dans Java.",
        ],
        SettingId::ThirdPersonCrosshair => [
            "Keep the crosshair on screen in both third-person views.",
            "Garde le viseur à l’écran dans les deux vues à la troisième personne.",
        ],
        SettingId::InvertCrosshair => [
            "Invert the colors behind the crosshair so that it stands out on any background.",
            "Inverse les couleurs derrière le viseur pour qu’il ressorte sur tous les fonds.",
        ],
        SettingId::NativeSkyboxOffset => [
            "Place resource pack skies at Bedrock's height. Turn off to center them around you.",
            "Place les ciels des packs de ressources à la hauteur de Bedrock. Désactivez cette option pour les centrer autour de vous.",
        ],
        SettingId::ShowCustomItemModels => [
            "Show held items as the 3D models a resource pack gives them. Turn off to show their usual icons.",
            "Affiche les objets tenus avec les modèles 3D d’un pack de ressources. Désactivez cette option pour afficher leurs icônes habituelles.",
        ],
        SettingId::OpenPlainInventory => [
            "Open your inventory with the recipe book closed. You can still open it from there.",
            "Ouvre votre inventaire avec le livre de recettes fermé. Vous pouvez toujours l’ouvrir ensuite.",
        ],
        SettingId::TouchSensitivity => [
            "How fast the camera turns when you drag across the screen.",
            "Vitesse de la caméra quand vous faites glisser votre doigt sur l’écran.",
        ],
        SettingId::TouchControlsOpacity => [
            "How solid the on-screen joystick and buttons look.",
            "Opacité du joystick et des boutons à l’écran.",
        ],
        SettingId::TouchAutoJump => [
            "Jump onto blocks in your way while you walk with touch controls.",
            "Saute sur les blocs devant vous quand vous marchez avec les commandes tactiles.",
        ],
        SettingId::TouchToggleSprint => [
            "Tap the sprint button to start sprinting and again to stop, instead of holding it.",
            "Touchez le bouton de course pour courir et une nouvelle fois pour arrêter, au lieu de le maintenir.",
        ],
        SettingId::TouchToggleSneak => [
            "Tap the crouch button to crouch and again to stand up, instead of holding it.",
            "Touchez le bouton pour vous accroupir et une nouvelle fois pour vous relever, au lieu de le maintenir.",
        ],
        _ => return None,
    })
}
