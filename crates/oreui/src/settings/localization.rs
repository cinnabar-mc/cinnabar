//! Built-in settings text shared by rows, sidebar categories and choice pickers.

use super::presets;
use launcher::menu::settings_options::{
    custom_key_label, language::is_french, notes, reset, restart, sliders,
};
use ui_engine::engine::screen::Translate;

/// Resolves settings text with the French additions, active catalog and English fallback.
pub(super) fn word(key: &str, language: Option<&str>, translate: Translate<'_>) -> String {
    if key.is_empty() {
        return String::new();
    }
    if let Some(text) = locale_text(key, language) {
        return text.to_owned();
    }
    translate(key).map_or_else(|| fallback(key).to_owned(), |text| text.to_string())
}

/// Returns built-in text only when the selected locale belongs to its language.
pub(super) fn locale_text(key: &str, language: Option<&str>) -> Option<&'static str> {
    if is_french(language) {
        french_text(key)
    } else {
        None
    }
}

/// Returns built-in French settings text for supported localization keys.
pub(super) fn french_text(key: &str) -> Option<&'static str> {
    Some(match key {
        "Gameplay" => "Jeu",
        "Controls" => "Commandes",
        "Audio & Video" => "Audio et vidéo",
        "Personalization" => "Personnalisation",
        "System" => "Système",
        "Appearance" => "Apparence",
        "Favorites" => "Favoris",
        "Add to favorites" => "Ajouter aux favoris",
        "Remove from favorites" => "Retirer des favoris",
        "Reset to default" => "Rétablir la valeur par défaut",
        "Modified only" => "Modifiés",
        "Overview" => "Aperçu",
        "Display" => "Affichage",
        "Performance" => "Performances",
        "Graphics" => "Graphismes",
        "Camera" => "Caméra",
        "HUD" => "ATH",
        "Quick settings" => "Réglages rapides",
        "Sky & terrain" => "Ciel et terrain",
        "Crosshair & names" => "Viseur et noms",
        "Motion" => "Mouvement",
        "Quality" => "Qualité",
        "Window mode" => "Mode d’affichage",
        "Frame rate & rendering" => "Fréquence d’images et rendu",
        "Perspective" => "Perspective",
        "Interface" => "Interface",
        "Go to setting" => "Accéder au réglage",
        "No favorites yet" => "Aucun favori",
        "Select the star beside a setting to find it here." => {
            "Sélectionnez l’étoile à côté d’un réglage pour le retrouver ici."
        }
        "No modified settings" => "Aucun réglage modifié",
        "Search results" => "Résultats de recherche",
        "Controlled by the launch options. Remove the VSync override to change it here." => {
            "Désactivez le réglage VSync dans les options de lancement pour le modifier ici."
        }
        notes::REFRESH_CAP => {
            "Votre écran ou votre pilote graphique semble limiter les IPS à la fréquence de rafraîchissement même sans VSync."
        }
        notes::REFRESH_CAP_ON_VULKAN => {
            "Votre écran ou votre pilote graphique semble limiter les IPS à la fréquence de rafraîchissement même sans VSync. Essayez API graphique : Auto."
        }
        notes::RESTART => "Redémarrez pour passer à %1$s. %2$s est utilisé actuellement.",
        notes::LOCKED_BY_ENVIRONMENT => {
            "Défini par la variable d’environnement WGPU_BACKEND. %1$s est utilisé actuellement."
        }
        notes::OPENGL_ON_WINDOWS => {
            "Attention : OpenGL sous Windows est expérimental et peut réduire les IPS ou causer des instabilités. Utilisez Auto sauf en cas de dépannage."
        }
        notes::TURNIP_ON_ANDROID => {
            "Attention : Turnip est expérimental. S’il ne démarre pas, choisissez Système et redémarrez."
        }
        notes::DRIVER_NEEDS_VULKAN => "Sans effet tant que l’API graphique est %1$s.",
        notes::DRIVER_NOT_IN_USE => {
            "Sans effet : %1$s est utilisé pour ce lancement. Choisissez de nouveau un pilote et redémarrez pour réessayer Vulkan."
        }
        notes::GLES_ON_ANDROID => {
            "Attention : OpenGL ES est plus lent et n’a pas le cache de shaders de Vulkan. Utilisez Auto sauf en cas de dépannage."
        }
        notes::VULKAN_ON_WINDOWS => {
            "Attention : DirectX 12 (Auto) est recommandé sous Windows. Vulkan ne synchronise pas les images avec la carte graphique et peut réduire les IPS."
        }
        notes::DRIVER_RULE => {
            "Attention : %1$s Mettez à jour votre pilote graphique ou utilisez Auto sauf en cas de dépannage."
        }
        notes::FAR_RENDER_DISTANCE => {
            "Attention : garder autant de terrain en mémoire peut réduire les IPS ou causer des saccades."
        }
        notes::MSAA_8X => {
            "Attention : le MSAA 8x utilise beaucoup plus de mémoire graphique pour un gain visuel minime par rapport à 4x."
        }
        notes::HIGH_RESOLUTION => {
            "Attention : au-dessus des %1$s % recommandés pour votre matériel. Réduisez cette valeur pour plus d’IPS."
        }
        notes::CULLING_OFF => {
            "Attention : désactiver cette option affiche le terrain et les grottes cachés, ce qui réduit les IPS."
        }
        notes::LOW_FRAME_RATE => {
            "Attention : une limite inférieure à 30 IPS ralentit les menus et retarde les commandes."
        }
        notes::SHADER_PACK_DISABLES => "Désactivé tant qu’un pack de shaders est actif.",
        notes::SHADER_PACK_BLOCKS_FAR_TERRAIN => "Désactivé par le pack de shaders actif.",
        notes::NEEDS_FAR_TERRAIN => "Sans effet tant que le terrain lointain est désactivé.",
        notes::FAR_TERRAIN_BLOCKED => {
            "Sans effet : le pack de shaders actif désactive le terrain lointain."
        }
        notes::FAR_TERRAIN_NOT_REACHED => {
            "Sans effet jusqu’à %1$s tronçons de distance d’affichage, où Auto n’active pas le terrain lointain."
        }
        notes::SHADER_PACK_STOPS_UPSCALING => {
            "Sans effet à 100 % de résolution de rendu : le pack de shaders actif désactive la résolution dynamique."
        }
        notes::NEEDS_LOWER_RESOLUTION => {
            "Sans effet à 100 % de résolution de rendu tant que la résolution dynamique est désactivée."
        }
        notes::VSYNC_REPLACES_VRR => "Sans effet tant que la VSync est activée.",
        notes::VRR_CAP => {
            "Limite les IPS juste sous la fréquence de rafraîchissement. À utiliser uniquement avec un écran G-SYNC ou FreeSync."
        }
        notes::NEEDS_CLOUDS => "Sans effet tant que les nuages sont désactivés.",
        presets::ULTRA_ADVICE => "Ultra peut être lent sur cet appareil.",
        notes::RECORDING_SESSION => {
            "Les nouvelles sessions sont enregistrées. Les enregistrements grossissent pendant que vous jouez : désactivez cette option une fois terminé."
        }
        notes::HIGH_SIMULATION_DISTANCE => {
            "Les valeurs élevées utilisent plus de processeur et de mémoire quand le monde tourne."
        }
        notes::SHADER_PACKS => {
            "Les packs de shaders sont expérimentaux, réduisent les IPS et utilisent plus de mémoire graphique. Si un pack ne se charge pas, %1$s revient au rendu Vanilla."
        }
        "Renderer" => "Moteur de rendu",
        "Vulkan Driver" => "Pilote Vulkan",
        "options.renderDistanceFormat" => "%s tronçons",
        "options.cloudDistance" | "options.cloudDistance.name" => "Distance des nuages",
        "options.cloudDistance.description" => {
            "Ajustez la distance d'affichage des nuages jusqu'à 128 tronçons avec fondu dans le brouillard."
        }
        "options.chat.title" | "chat.settings.title" => "Chat",
        "options.chat.title.description" => "Apparence du chat, opacité, taille et couleurs",
        "chat.settings.reset" => "Réinitialiser les paramètres du chat",
        "chat.settings.reset.description" => {
            "Restaurer toutes les options du chat aux valeurs par défaut"
        }
        "chat.settings.reset.buttonLabel" => "Réinitialiser",
        "chat.settings.muteAll" => "Masquer le chat",
        "chat.settings.muteAll.description" => "Masquer tous les messages de chat entrants",
        "chat.settings.muteEmotes" => "Masquer les émotes",
        "chat.settings.muteEmotes.description" => {
            "Préférence enregistrée ; le filtrage des émotes n'est pas encore disponible"
        }
        "chat.settings.tts" => "Synthèse vocale pour le chat",
        "chat.settings.tts.description" => {
            "Préférence enregistrée ; la lecture vocale du chat n'est pas encore disponible"
        }
        "chat.settings.fontSize" => "Taille de la police",
        "chat.settings.fontSize.description" => "Ajuster l'échelle et la taille du texte du chat",
        "options.chat.width" => "Largeur",
        "options.chat.width.description" => "Ajuster la largeur maximale des messages du chat",
        "chat.settings.lineSpacing" => "Espacement des lignes",
        "chat.settings.lineSpacing.description" => "Définir l'espacement entre les lignes du chat",
        "chat.settings.chatColor" => "Couleur du chat",
        "chat.settings.chatColor.description" => "Couleur par défaut pour le texte du chat",
        "chat.settings.mentionsColor" => "Couleur des mentions",
        "chat.settings.mentionsColor.description" => {
            "Couleur de surbrillance pour les mentions (@pseudo) dans le chat"
        }
        "chat.settings.mentionsTarget" => "Cible des mentions colorées",
        "chat.settings.mentionsTarget.description" => {
            "Choisissez si la couleur des mentions s'applique à tout le monde ou uniquement à votre pseudo"
        }
        "chat.settings.mentionsTarget.everyone" => "Tout le monde",
        "chat.settings.mentionsTarget.self" => "Moi uniquement",
        "options.chatBackgroundOpacity" => "Opacité de l'arrière-plan du chat",
        "options.chatBackgroundOpacity.description" => {
            "Ajuster la transparence du fond de la boîte de chat"
        }
        "options.notificationDuration.Chat" => "Durée des notifications du chat",
        "options.notificationDuration.Chat.description" => {
            "Durée pendant laquelle les messages restent visibles sur le HUD"
        }
        "Dynamic Resolution" => "Résolution dynamique",
        "Dynamic Resolution.description" => {
            "Réduit la résolution du monde quand votre carte graphique n'atteint pas votre fréquence d'images, puis la rétablit. La résolution de rendu est le maximum. Non utilisé avec les packs de shaders."
        }
        "Upscaling" => "Mise à l’échelle",
        "Upscaling.description" => {
            "Agrandit le monde lorsque son rendu est inférieur à 100 % de la résolution. Rapide préserve le mieux la fréquence d’images. FSR1 donne des contours plus nets et FSR1 + netteté accentue l’image, mais les deux réduisent la fréquence d’images, surtout sur les écrans haute résolution."
        }
        "Fast" => "Rapide",
        "FSR1 + Sharpness" => "FSR1 + netteté",
        "Chat Position" => "Position du chat",
        "Chat Position.description" => "Positionner le chat en bas ou en haut de l'écran",
        "Chat Input.description" => {
            "Écrivez dans la ligne de saisie de Java par-dessus le jeu, ou dans l’écran de chat complet de Bedrock"
        }
        "options.nametagBackgroundOpacity" => "Opacité de l’arrière-plan des noms",
        "options.nametagBackgroundOpacity.description" => {
            "Ajuste l’opacité de l’arrière-plan des noms. À 0 %, il est masqué."
        }
        "Bottom" => "Bas",
        "Top" => "Haut",
        "hbui.Settings.category.controls" | "options.controls" | "options.group.input" => {
            "Commandes"
        }
        "hbui.Settings.category.social" | "options.social" => "Social",
        "hbui.Settings.category.general" => "Général",
        "Updates" => "Mises à jour",
        "Shaders" => "Shaders",
        "Mods" => "Mods",
        "Server" => "Serveur",
        "Discord" | "discord.settings.title" => "Discord",
        "discord.settings.description" => {
            "Contrôler ce que Cinnabar partage avec l'application Discord"
        }
        "discord.settings.enabled" => "Présence riche Discord",
        "discord.settings.enabled.description" => {
            "Publier votre activité Cinnabar actuelle sur Discord"
        }
        "discord.settings.details.title" => "Détails de l'activité",
        "discord.settings.details.description" => {
            "Choisir les informations facultatives affichées sur votre profil Discord"
        }
        "discord.settings.serverDetails" => "Afficher les détails du serveur et du monde",
        "discord.settings.serverDetails.description" => {
            "Afficher le nom d'un serveur public ou de votre monde local. Les adresses et les serveurs privés ne sont jamais affichés"
        }
        "discord.settings.partySize" => "Afficher la taille du groupe",
        "discord.settings.partySize.description" => {
            "Afficher le nombre de joueurs actuels et maximum lorsque disponible"
        }
        "discord.settings.allowJoins" => "Autoriser à rejoindre via Discord",
        "discord.settings.allowJoins.description" => {
            "Permettre à vos amis Discord de rejoindre vos mondes et les serveurs publics. Les serveurs privés ne sont jamais partagés"
        }
        "discord.settings.timestamp" => "Afficher le temps écoulé",
        "discord.settings.timestamp.description" => {
            "Afficher depuis combien de temps vous êtes dans l'activité actuelle"
        }
        "discord.settings.reset" => "Réinitialiser les paramètres Discord",
        "discord.settings.reset.description" => {
            "Restaurer toutes les options Discord aux valeurs par défaut"
        }
        "discord.settings.reset.buttonLabel" => "Réinitialiser",
        "color.white" => "Blanc",
        "color.green" => "Vert",
        "color.aqua" => "Cyan",
        "color.red" => "Rouge",
        "color.light_purple" => "Violet clair",
        "color.yellow" => "Jaune",
        "color.gold" => "Or",
        "color.gray" => "Gris",
        "color.dark_gray" => "Gris foncé",
        "color.blue" => "Bleu",
        "color.dark_green" => "Vert foncé",
        "color.dark_aqua" => "Cyan foncé",
        "color.dark_purple" => "Violet foncé",
        "color.dark_red" => "Rouge foncé",
        "color.dark_blue" => "Bleu foncé",
        "color.black" => "Noir",
        "options.on" | "On" | "gui.yes" | "True" | "true" => "Oui",
        "options.off" | "Off" | "gui.no" | "False" | "false" => "Non",
        "Automatic" => "Automatique",
        "On + Boost" => "Oui + Boost",
        "Latest Bedrock" => "Dernière version de Bedrock",
        "Low" => "Faible",
        "Medium" => "Moyen",
        "High" => "Élevé",
        "Reset" => "Réinitialiser",
        "Open" => "Ouvrir",
        "View" => "Afficher",
        "Clear data" => "Effacer les données",
        "Sign In" => "Se connecter",
        "Sign Out" => "Se déconnecter",
        "Unassigned" => "Non attribué",

        "options.cinnabar.advanced" => "Avancé",
        "options.renderClouds" => "Afficher les nuages",
        "options.renderClouds.description" => "Affiche les nuages dans le ciel.",
        "options.renderFog" => "Brouillard",
        "options.renderFog.description" => {
            "Estompe les objets éloignés. La cécité et l’obscurité limitent toujours la visibilité."
        }
        "options.showExactServerPing" => "Afficher le ping exact du serveur",
        "options.showExactServerPing.description" => {
            "Affiche la latence du serveur en millisecondes au lieu de Faible, Moyen ou Élevé."
        }
        "options.oreuiDarkMode" => "Mode sombre",
        "options.oreuiDarkMode.description" => {
            "Utiliser des surfaces sombres pour les menus, paramètres et boîtes de dialogue."
        }
        "options.framerateLimit" => "IPS max.",
        "options.framerateLimit.description" => {
            "Même en mode Illimité, la VSync limite les IPS à la fréquence de l’écran. Cette limite s’applique aussi aux menus. Le VRR peut la réduire."
        }
        "options.vsync" => "VSync",
        "options.vsync.description" => {
            "Oui aligne les IPS sur votre écran et évite les déchirures. Non supprime cette limite pour une latence plus faible, mais peut causer des déchirures."
        }
        "Variable Refresh Rate" => "Fréquence de rafraîchissement variable",
        "Variable Refresh Rate.description" => {
            "Automatique détecte le VRR. Choisissez Oui si le VRR est activé sur votre écran et dans le système, ou Non pour désactiver la limite liée au VRR."
        }
        "options.framerateLimit.max" => "Illimité",
        "options.fullscreen" => "Plein écran",
        "options.fullscreen.description" => "Activer ou désactiver l'affichage plein écran",
        "options.borderlessFullscreen" => "Plein écran sans bordure",
        "options.borderlessFullscreen.description" => {
            "Restez sur le bureau actuel la prochaine fois que vous passez en plein écran."
        }
        "options.borderlessFullscreen.displayDescription" => {
            "Remplit l’écran actuel sans changer sa résolution."
        }
        "options.guiScale.optionName.name" => "Taille de l'interface",
        "options.guiScale.optionName.description" => {
            "Ajustez la taille du HUD et des éléments de l'interface pour faciliter leur utilisation."
        }
        "options.guiAccessibilityScaling.name" => "Nouvelle interface très grande",
        "options.guiAccessibilityScaling.description" => {
            "Augmenter la taille de l'interface pour plus de clarté et une lecture facile"
        }

        "options.cinnabar.worldsFolder" => "Dossier des mondes",
        "options.cinnabar.worldsFolder.description" => "Emplacement où vos mondes sont enregistrés",
        "options.cinnabar.resourcePacksFolder" => "Dossier des packs de ressources",
        "options.cinnabar.resourcePacksFolder.description" => {
            "Emplacement où vos packs de ressources importés sont stockés"
        }
        "options.cinnabar.shaderPacksFolder" => "Dossier des shaders",
        "options.cinnabar.shaderPacksFolder.description" => {
            "Ajoutez des shaders Java ici ou glissez-déposez-les sur cette fenêtre"
        }
        "options.cinnabar.openFolder.buttonLabel" => "Ouvrir le dossier",
        "options.cinnabar.shaderOptions" => "Paramètres du shader",
        "options.cinnabar.shaderOptions.description" => {
            "Options propres au pack sélectionné. Les appliquer recharge le pack."
        }
        "options.cinnabar.shaderOptions.buttonLabel" => "Options du shader…",

        "options.f5SelfVisuals" | "options.f5SelfVisuals.name" => "Visuel F5 immersif",
        "options.showOtherPlayerCosmetics" => "Afficher les cosmétiques des autres joueurs",
        "options.showOtherPlayerCosmetics.description" => {
            "Affiche les cosmétiques équipés, compagnons et effets des autres joueurs. Vos propres cosmétiques restent visibles."
        }
        "options.f5SelfVisuals.description" => {
            "Affiche le joueur complet en vue F5 (armure, cosmétiques, cape et pseudo tels que les autres joueurs vous voient)."
        }
        "options.estheticTab" | "options.estheticTab.name" => "Tab esthétique (Style Lunar)",
        "options.estheticTab.description" => {
            "Affiche le menu Tab avec l'en-tête du serveur, fond moderne translucide et indicateurs de ping esthétiques."
        }

        "menu.settings" | "hbui.Settings.title" => "Paramètres",
        "menu.video.tab.title" | "options.video" => "Vidéo",
        "menu.video.tab.description" => "Ajuster les graphismes et la qualité visuelle",
        "menu.video.group.general" => "Général",
        "menu.video.group.general.description" => "Paramètres vidéo courants",
        "menu.video.group.performance" => "Graphismes, performances et disposition",
        "menu.video.group.performance.description" => {
            "Contrôlez l'apparence et la fluidité de Minecraft"
        }
        "menu.video.group.customization" => "Personnalisation de l'affichage",
        "menu.video.group.customization.description" => {
            "Construisez, streamez ou prenez des captures sans distractions"
        }
        "menu.video.group.accessibility" => "Accessibilité : Vidéo",
        "menu.video.group.accessibility.description" => {
            "Commandes pour rendre Minecraft plus agréable à jouer"
        }
        "menu.video.mode" => "Mode graphique",
        "options.graphicsModeOptions.fancy" => "Graphismes détaillés",
        "options.graphicsModeOptions.simple" => "Graphismes simples",

        "menu.accessibility.tab.title" | "options.accessibility" => "Accessibilité",
        "menu.accessibility.tab.description" => "Minecraft est pour tout le monde, y compris vous",
        "menu.accessibility.tab.tts.title" => "Synthèse vocale",
        "menu.accessibility.tab.tts.description" => {
            "Ajustez la lecture vocale des textes à l'écran"
        }
        "menu.accessibility.tab.gameplay.title" => "Jouabilité",
        "menu.accessibility.tab.gameplay.description" => {
            "Modifier les options d'accessibilité pour les mouvements de caméra et le visuel"
        }
        "menu.accessibility.tab.ui.title" => "Interface utilisateur",
        "menu.accessibility.tab.ui.description" => {
            "Adapter l'interface du jeu à votre style de jeu"
        }

        "menu.keyboardAndMouse.tab.title" | "options.keyboardAndMouse" => "Clavier et souris",
        "menu.keyboardAndMouse.tab.description" => {
            "Ajuster les options d'entrée et l'attribution des touches"
        }
        "menu.keyboardAndMouse.tab.mappings.title" => "Attribution des touches",
        "menu.keyboardAndMouse.tab.mappings.description" => {
            "Réattribuez toutes les touches clavier & souris pour jouer à votre façon"
        }
        "menu.keyboardAndMouse.tab.macros.title" => "Macros",
        "menu.keyboardAndMouse.tab.macros.description" => {
            "Exécutez une commande avec la touche assignée et le modificateur de macro sélectionné."
        }
        "options.commandMacro.placeholder" => "Commande à exécuter",
        "mouse_wheel_hotbar_scrolling" => "Défilement de la barre d'outils avec la molette",
        "mouse_wheel_hotbar_scrolling.description" => {
            "Alterne les emplacements de la barre d'outils avec la molette. Désactivez cette option pour ignorer la molette pendant le jeu."
        }

        "menu.controller.tab.title" | "options.controller" => "Manette",
        "menu.controller.tab.description" => {
            "Options d'entrée, sensibilité et configuration des boutons de la manette"
        }
        "menu.controller.tab.mappings.title" => "Configuration des touches",
        "menu.controller.tab.mappings.description" => {
            "Réattribuez les touches de la manette pour jouer à votre façon"
        }

        "menu.general.tab.title" | "options.general" => "Général",
        "menu.general.tab.description" => "Divers paramètres, du réseau aux crédits du jeu",
        "menu.general.tab.pause.title" => "Pause",
        "menu.general.tab.pause.description" => "Faire une pause lors d'une partie en solo",
        "menu.general.tab.network.title" => "Paramètres réseau",
        "menu.general.tab.network.description" => {
            "Ajuster l'expérience en ligne au niveau technique et social"
        }
        "menu.general.tab.miscellaneous.title" => "Divers",
        "menu.general.tab.miscellaneous.description" => "Réglages supplémentaires",
        "menu.general.tab.tutorial.title" => "Tutoriel",
        "menu.general.tab.tutorial.description" => "Aide pour apprendre à jouer",

        "menu.audio.tab.title" | "options.audio" => "Audio",
        "menu.audio.tab.description" => "Régler le volume pour la musique et les effets sonores",

        "menu.account.tab.title" | "options.account" => "Compte",
        "menu.account.tab.description" => "Accéder aux informations de votre compte",
        "menu.account.gamertag.title" => "Gamertag",
        "menu.account.changeGamertag.title" => "Changer de Gamertag",
        "menu.account.manageAccount.title" => "Gérer le compte",
        "menu.account.privacyAndSafety.title" => "Confidentialité et sécurité en ligne",
        "menu.account.realmMembershipInvites.title" => "Gérer les invitations Realms",
        "menu.account.signOutOfMicrosoft.title" => "Se déconnecter de votre compte Microsoft",
        "menu.account.signIn.title" => "Se connecter gratuitement",
        "menu.account.changeGamertag.buttonLabel"
        | "menu.account.manageAccount.buttonLabel"
        | "menu.account.privacyAndSafety.buttonLabel" => "Ouvrir",
        "menu.account.realmMembershipInvites.buttonLabel" => "Gérer",
        "menu.account.signOutOfMicrosoft.buttonLabel" => "Déconnexion",
        "menu.account.signIn.buttonLabel" => "Connexion",
        "menu.account.clearSignInData.buttonLabel" => "Effacer",

        "menu.language.tab.title" | "options.language" => "Langue",
        "menu.language.tab.description" => "Sélectionnez votre langue préférée pour Minecraft",

        "menu.storage.tab.title" | "options.storage" => "Stockage",
        "menu.storage.tab.description" => {
            "Gérer les mondes, packs de ressources, packs de comportement et données en cache"
        }
        "hbui.Settings.storage.worlds.title" => "Mondes",
        "hbui.Settings.storage.worldTemplates.title" => "Modèles de monde",
        "hbui.Settings.storage.resourcePacks.title" => "Packs de ressources",
        "hbui.Settings.storage.behaviorPacks.title" => "Packs de comportement",
        "storageManager.contentType.skinPacks" => "Packs de skins",
        "hbui.Settings.storage.cachedData.title" => "Données en cache",
        "hbui.Settings.storage.emptyList.title" => "Aucun %1$s trouvé",
        "hbui.Settings.storage.listHeader.delete" => "Supprimer",

        "options.globalResources" | "menu.globalpacks" | "options.resourcepacks" => {
            "Ressources globales"
        }
        "resourcePack.selected.title.packs" => "Actifs",
        "resourcePack.available.title.packs" => "Mes packs",
        "resourcePack.message.noneFound.packs" => "Aucun pack disponible sur cet appareil.",
        "resourcePack.selected.remove" => "Désactiver",
        "resourcePack.available.add" => "Activer",

        "options.helpCenter" => "Centre d'aide",
        "options.helpCenter.description" => {
            "Obtenez des réponses à toutes vos questions d'assistance"
        }
        "options.attribution" => "Attribution",
        "options.attribution.description" => "Partenaires technologiques et systèmes",
        "options.licensed_content" => "Contenu sous licence",
        "options.licensed_content.description" => {
            "Tout le contenu sous licence disponible dans Minecraft"
        }
        "options.font_license" => "Licence de police",
        "options.font_license.description" => "Licence pour les polices tierces",
        "options.helpCenter.buttonLabel"
        | "options.attribution.buttonLabel"
        | "options.licensed_content.buttonLabel" => "Ouvrir",
        "options.font_license.buttonLabel" => "Afficher",

        "options.keyboardAndMouse.resetMappings" => "Réinitialiser les touches par défaut",
        "options.keyboardAndMouse.resetMappings.description" => {
            "Restaurer toutes les touches clavier & souris à leurs valeurs d'origine"
        }
        "options.controller.resetMappings" => "Réinitialiser les touches de la manette",
        "options.controller.resetMappings.description" => {
            "Restaurer toutes les touches de la manette à leurs valeurs d'origine"
        }
        "options.accessibility.resetSettings"
        | "options.video.resetSettings"
        | "options.sound.resetSettings" => "Rétablir par défaut",
        "options.accessibility.resetSettings.description" => {
            "Rétablir tous les paramètres d'accessibilité à leurs valeurs d'origine"
        }
        "options.video.resetSettings.description" => {
            "Rétablir tous les paramètres vidéo à leurs valeurs d'origine"
        }
        "options.sound.resetSettings.description" => {
            "Rétablir toutes les options sonores à leurs valeurs d'origine"
        }
        "options.keyboardAndMouse.resetMappings.buttonLabel"
        | "options.controller.resetMappings.buttonLabel"
        | "options.accessibility.resetSettings.buttonLabel"
        | "options.video.resetSettings.buttonLabel"
        | "options.sound.resetSettings.buttonLabel"
        | "options.key.reset.buttonLabel" => "Réinitialiser",

        "options.dev_clearAllCache" => "Effacer tout le cache",
        "options.dev_clearDownloadeCache.name" => "Effacer le cache de téléchargement",
        "options.dev_deleteLocalScreenshots" => "Supprimer les captures d'écran locales",

        "menu.touch.tab.title" | "options.touch" => "Tactile",
        "menu.touch.tab.description" => {
            "Options d'entrée, sensibilité et configuration des boutons tactiles"
        }
        "menu.party.tab.title" | "options.party" => "Groupe",
        "options.partyInviteReceivedFilter" => "Recevoir des invitations de",
        "options.partyPrivacy" => "Confidentialité par défaut",
        "options.partyInviteSendPrivileges" => "Qui peut inviter dans votre groupe",

        _ => {
            return restart::french(key)
                .or_else(|| reset::french(key))
                .or_else(|| sliders::french(key));
        }
    })
}

/// Returns built-in English text when the active catalog has no settings entry.
pub(super) fn fallback(key: &str) -> &str {
    match key {
        "options.borderlessFullscreen" => "Borderless Fullscreen",
        "options.borderlessFullscreen.description" => {
            "Stay on the current desktop the next time you enter fullscreen."
        }
        "options.borderlessFullscreen.displayDescription" => {
            "Fill the current display without changing its resolution."
        }
        "options.cloudDistance" | "options.cloudDistance.name" => "Cloud Distance",
        "options.cloudDistance.description" => {
            "Adjust how far clouds render in chunks (up to 128 chunks) with smooth distance fog fade."
        }
        "options.estheticTab" | "options.estheticTab.name" => "Esthetic Tab",
        "options.estheticTab.description" => {
            "Display an aesthetic Lunar-style player list overlay with server MOTD and latency indicators."
        }
        "options.renderClouds" => "Render Clouds",
        "mouse_wheel_hotbar_scrolling" => "Mouse wheel hotbar scrolling",
        "mouse_wheel_hotbar_scrolling.description" => {
            "Cycle hotbar slots with the mouse wheel. Turn off to ignore wheel input in gameplay."
        }
        "options.cinnabar.advanced" => "Advanced",
        "options.framerateLimit" => "Max FPS",
        "options.framerateLimit.description" => {
            "VSync caps FPS at your display’s refresh rate, even on Unlimited. Menus also use this cap. VRR can lower it further."
        }
        "options.vsync" => "VSync",
        "options.vsync.description" => {
            "On matches FPS to your display and prevents tearing. Off removes that limit for lower latency, but may cause tearing."
        }
        "Variable Refresh Rate.description" => {
            "Automatic uses display detection. Choose On if variable refresh is enabled in your display and system settings, or Off to disable the VRR frame cap."
        }
        "options.showExactServerPing" => "Show exact server ping",
        "options.oreuiDarkMode" => "Dark Mode",
        "options.oreuiDarkMode.description" => "Use dark surfaces for menus, settings and dialogs.",
        "options.showExactServerPing.description" => {
            "Show server latency in milliseconds instead of Low, Medium or High ping."
        }
        "options.renderClouds.description" => "Show clouds in the sky.",
        "options.renderFog" => "Fog",
        "options.renderFog.description" => {
            "Fade distant objects into fog. Blindness and darkness still limit visibility."
        }
        "hbui.Settings.title" => "Settings",
        "hbui.Settings.category.controls" | "options.controls" | "options.group.input" => {
            "Controls"
        }
        "hbui.Settings.category.social" | "options.social" => "Social",
        "options.chat.title" | "chat.settings.title" => "Chat",
        "options.chat.title.description" => "Chat appearance, opacity, size and colors",
        "chat.settings.reset" => "Reset Chat Settings",
        "chat.settings.reset.description" => "Restore all chat options to default values",
        "chat.settings.reset.buttonLabel" => "Reset",
        "chat.settings.muteAll" => "Mute All Chat",
        "chat.settings.muteAll.description" => "Hide all incoming chat messages",
        "chat.settings.muteEmotes" => "Mute Emotes",
        "chat.settings.muteEmotes.description" => {
            "Saved preference; emote chat filtering is not available yet"
        }
        "chat.settings.tts" => "Text to Speech for Chat",
        "chat.settings.tts.description" => "Saved preference; chat narration is not available yet",
        "chat.settings.fontSize" => "Scale",
        "chat.settings.fontSize.description" => "Adjust the scale of chat text",
        "options.chat.width" => "Width",
        "options.chat.width.description" => "Adjust the maximum width of chat messages",
        "chat.settings.lineSpacing" => "Line Spacing",
        "chat.settings.lineSpacing.description" => "Set the spacing between lines in chat",
        "chat.settings.chatColor" => "Chat Color",
        "chat.settings.chatColor.description" => "Default color for chat text",
        "chat.settings.mentionsColor" => "Mentions Color",
        "chat.settings.mentionsColor.description" => "Color used to highlight chat mentions",
        "chat.settings.mentionsTarget" => "Highlight Mentions",
        "chat.settings.mentionsTarget.description" => "Choose which player mentions to highlight",
        "chat.settings.mentionsTarget.everyone" => "Everyone",
        "chat.settings.mentionsTarget.self" => "Only Me",
        "options.nametagBackgroundOpacity" => "Nametag Background Opacity",
        "options.nametagBackgroundOpacity.description" => {
            "Adjust the opacity of nametag backgrounds. 0% hides the background."
        }
        "options.chatBackgroundOpacity" => "Background Opacity",
        "options.chatBackgroundOpacity.description" => {
            "Adjust the opacity of the chat background box"
        }
        "options.notificationDuration.Chat" => "Chat Notification Duration",
        "options.notificationDuration.Chat.description" => {
            "How long chat notifications remain visible on the HUD"
        }
        "Discord" | "discord.settings.title" => "Discord",
        "discord.settings.description" => {
            "Control what Cinnabar shares with the Discord desktop app"
        }
        "discord.settings.enabled" => "Discord Rich Presence",
        "discord.settings.enabled.description" => {
            "Publish your current Cinnabar activity to the Discord desktop app"
        }
        "discord.settings.details.title" => "Activity details",
        "discord.settings.details.description" => {
            "Choose which optional information the Discord activity card can show"
        }
        "discord.settings.serverDetails" => "Show server and world details",
        "discord.settings.serverDetails.description" => {
            "Display a public server's name or your local world's name. Addresses and private servers are never shown"
        }
        "discord.settings.partySize" => "Show party size",
        "discord.settings.partySize.description" => {
            "Display the current and maximum player count when available"
        }
        "discord.settings.allowJoins" => "Allow Discord joins",
        "discord.settings.allowJoins.description" => {
            "Let Discord friends join your worlds and public servers, or ask to. Private servers are never shared"
        }
        "discord.settings.timestamp" => "Show elapsed time",
        "discord.settings.timestamp.description" => {
            "Show how long you have been in the current activity"
        }
        "discord.settings.reset" => "Reset Discord Settings",
        "discord.settings.reset.description" => "Restore all Discord options to default values",
        "discord.settings.reset.buttonLabel" => "Reset",
        "color.white" => "White",
        "color.green" => "Green",
        "color.aqua" => "Aqua",
        "color.red" => "Red",
        "color.light_purple" => "Light Purple",
        "color.yellow" => "Yellow",
        "color.gold" => "Gold",
        "color.gray" => "Gray",
        "color.dark_gray" => "Dark Gray",
        "color.blue" => "Blue",
        "color.dark_green" => "Dark Green",
        "color.dark_aqua" => "Dark Aqua",
        "color.dark_purple" => "Dark Purple",
        "color.dark_red" => "Dark Red",
        "color.dark_blue" => "Dark Blue",
        "color.black" => "Black",
        "options.f5SelfVisuals" | "options.f5SelfVisuals.name" => "Third-Person Self Visuals",
        "options.showOtherPlayerCosmetics" => "Show Other Players' Cosmetics",
        "options.showOtherPlayerCosmetics.description" => {
            "Show other players' equipped cosmetics, companions, and effects. Your own cosmetics stay visible."
        }
        "options.f5SelfVisuals.description" => {
            "Display nametag, score, badges, and status overhead on your own player in third-person view."
        }
        "Dynamic Resolution.description" => {
            "Lowers world resolution when your graphics hardware can't reach your frame rate, then restores it. Render Resolution is the maximum. Not used with shader packs."
        }
        "Upscaling.description" => {
            "Enlarges the world when it renders below 100% resolution. Fast keeps the most frame rate. FSR1 gives cleaner edges and FSR1 + Sharpness also sharpens the image, but both lower the frame rate, most on high-resolution displays."
        }
        "Chat Position" => "Chat Position",
        "Chat Position.description" => "Position the chat HUD at the bottom or top of the screen",
        "Chat Input" => "Chat Input",
        "Chat Input.description" => {
            "Type in Java's input line over the game, or in Bedrock's full chat screen"
        }
        "hbui.Settings.category.general" => "General",
        "menu.accessibility.tab.title" | "options.accessibility" => "Accessibility",
        "menu.accessibility.tab.description" => "Minecraft is for everyone, including you",
        "menu.accessibility.tab.gameplay.title" => "Gameplay",
        "menu.accessibility.tab.gameplay.description" => {
            "Change accessibility options for in-game visuals and camera movements"
        }
        "menu.accessibility.tab.ui.title" => "User Interface",
        "menu.accessibility.tab.ui.description" => "Set the game’s UI to fit your playing style",
        "menu.keyboardAndMouse.tab.title" | "options.keyboardAndMouse" => "Keyboard & Mouse",
        "menu.keyboardAndMouse.tab.description" => "Adjust input and mapping options",
        "menu.keyboardAndMouse.tab.mappings.title" => "Keyboard & Mouse Mappings",
        "menu.keyboardAndMouse.tab.mappings.description" => {
            "Remap any and all keyboard & mouse buttons to play your way"
        }
        "menu.keyboardAndMouse.tab.macros.title" => "Macros",
        "menu.keyboardAndMouse.tab.macros.description" => {
            "Run a command with its bound control and the Macro Modifier selected above. Choose None to use the control alone."
        }
        "options.commandMacro.placeholder" => "Command to run",
        "menu.controller.tab.title" | "options.controller" => "Controller",
        "menu.controller.tab.description" => {
            "Input options, sensitivity settings and button mapping for controllers"
        }
        "menu.controller.tab.mappings.title" => "Button mapping",
        "menu.controller.tab.mappings.description" => {
            "Remap any and all controller buttons to play your way"
        }
        "menu.general.tab.title" | "options.general" => "General",
        "menu.general.tab.description" => "A bunch of stuff, from network settings to game credits",
        "menu.general.tab.pause.title" => "Pause",
        "menu.general.tab.pause.description" => "Take a break while playing on your own",
        "menu.general.tab.network.title" => "Network Settings",
        "menu.general.tab.network.description" => {
            "Adjust the online experience on a technical and social level"
        }
        "menu.general.tab.miscellaneous.title" => "Miscellaneous",
        "menu.general.tab.miscellaneous.description" => {
            "We didn’t know where else to put these settings"
        }
        "menu.general.tab.tutorial.title" => "Tutorial",
        "menu.general.tab.tutorial.description" => "Help learning the game",
        "menu.creator.tab.title" | "options.creator" => "Creator",
        "menu.video.tab.title" | "options.video" => "Video",
        "menu.video.tab.description" => "Adjust graphics and visual quality",
        "menu.video.group.general" => "General",
        "menu.video.group.general.description" => "Common video settings",
        "menu.video.group.performance" => "Graphics, performance and layout",
        "menu.video.group.performance.description" => "Control how Minecraft looks and runs",
        "menu.video.group.customization" => "View customization",
        "menu.video.group.customization.description" => {
            "Build, stream, or take screenshots without distractions"
        }
        "menu.video.group.accessibility" => "Accessibility: Video",
        "menu.video.group.accessibility.description" => {
            "Controls to make Minecraft more comfortable to play"
        }
        "menu.video.mode" => "Mode",
        "options.graphicsModeOptions.fancy" => "Fancy Graphics Options",
        "options.graphicsModeOptions.simple" => "Simple Graphics Options",
        "menu.audio.tab.title" | "options.audio" => "Audio",
        "menu.audio.tab.description" => "Adjust volume settings for music and sound effects",
        "menu.account.tab.title" | "options.account" => "Account",
        "menu.account.tab.description" => "Access your account information",
        "menu.account.gamertag.title" => "Gamertag",
        "menu.account.changeGamertag.title" => "Change Gamertag",
        "menu.account.manageAccount.title" => "Manage Account",
        "menu.account.signOutOfMicrosoft.title" => "Sign out of your Microsoft account",
        "menu.account.signIn.title" => "Sign in for free",
        "menu.account.changeGamertag.buttonLabel" | "menu.account.manageAccount.buttonLabel" => {
            "Open"
        }
        "menu.account.signOutOfMicrosoft.buttonLabel" => "Sign Out",
        "menu.account.signIn.buttonLabel" => "Sign In",
        "menu.account.clearSignInData.buttonLabel" => "Clear data",
        "menu.language.tab.title" | "options.language" => "Language",
        "menu.language.tab.description" => "Select your preferred language for Minecraft",
        "menu.storage.tab.title" | "options.storage" => "Storage",
        "menu.storage.tab.description" => {
            "Manage worlds, world templates, resource packs, behavior packs and cached data"
        }
        "hbui.Settings.storage.worlds.title" => "Worlds",
        "hbui.Settings.storage.worldTemplates.title" => "World templates",
        "hbui.Settings.storage.resourcePacks.title" => "Resource packs",
        "hbui.Settings.storage.behaviorPacks.title" => "Behavior packs",
        "storageManager.contentType.skinPacks" => "Skin Packs",
        "hbui.Settings.storage.cachedData.title" => "Cached data",
        "hbui.Settings.storage.emptyList.title" => "No %1$s found",
        "hbui.Settings.storage.listHeader.delete" => "Delete",
        "options.cinnabar.worldsFolder" => "Worlds folder",
        "options.cinnabar.worldsFolder.description" => "Where your worlds are saved",
        "options.cinnabar.resourcePacksFolder" => "Resource packs folder",
        "options.cinnabar.resourcePacksFolder.description" => {
            "Where your imported resource packs are stored"
        }
        "options.cinnabar.shaderPacksFolder" => "Shader packs folder",
        "options.cinnabar.shaderPacksFolder.description" => {
            "Add Java shader packs here, or drop them onto this window"
        }
        "options.cinnabar.openFolder.buttonLabel" => "Open folder",
        "options.cinnabar.shaderOptions" => "Shader pack settings",
        "options.cinnabar.shaderOptions.description" => {
            "The selected pack's own options. Applying them reloads the pack."
        }
        "options.cinnabar.shaderOptions.buttonLabel" => "Shader options…",
        "options.dev_clearAllCache" => "Clear All Cache",
        "options.dev_clearDownloadeCache.name" => "Clear download cache",
        "options.dev_deleteLocalScreenshots" => "Delete Local Screenshots",
        "playscreen.fileSize.GB" => "GB",
        "playscreen.fileSize.MB" => "MB",
        "menu.touch.tab.title" | "options.touch" => "Touch",
        "menu.touch.tab.description" => {
            "Input options, sensitivity settings and button mapping for touch screens"
        }
        "hudScreen.controlCustomization.tooltip.notouch" => {
            "Use a touch device to customize controls"
        }
        "options.controlMode.name" => "Control mode",
        "options.controlMode.touchLabel" => "Joystick & tap to interact",
        "options.controlMode.classicLabel" => "D-Pad & tap to interact",
        "options.controlMode.crosshairLabel" => "Joystick & aim crosshair",
        "options.controlMode.touch.description" => {
            "Drag joystick to move. Drag anywhere else to look around. Tap and hold blocks to interact with them."
        }
        "options.controlMode.classic.description" => {
            "Tap arrows to move. Drag anywhere else to look around. Tap and hold blocks to interact with them."
        }
        "options.controlMode.crosshair.description" => {
            "Drag joystick to move. Drag anywhere else to look around. Aim crosshair and use buttons to interact with blocks."
        }
        "options.globalResources" | "menu.globalpacks" | "options.resourcepacks" => {
            "Global Resources"
        }
        "resourcePack.selected.title.packs" => "Active",
        "resourcePack.available.title.packs" => "My Packs",
        "resourcePack.message.noneFound.packs" => "There are no available packs on this device.",
        "resourcePack.selected.remove" => "Deactivate",
        "resourcePack.available.add" => "Activate",
        "resourcePack.description.bottom.global" => {
            "Resource packs are applied bottom to top. This means any asset that is in two packs will be overridden by the higher pack. Packs in your worlds will apply on top of these global packs. These resources are just for you. No one else will see the resources you set here. Resource Packs in your worlds or worlds you join will apply on top of these global resources."
        }
        "menu.settings" => "Settings",
        "gui.select" => "Select",
        "gui.clear" => "Clear",
        "gui.back" => "Back",
        "options.helpCenter" => "Help Center",
        "options.helpCenter.description" => "Get answers to all of your burning support queries",
        "options.attribution" => "Attribution",
        "options.attribution.description" => "Technology partners and systems",
        "options.licensed_content" => "Licensed Content",
        "options.licensed_content.description" => "All licensed content available in Minecraft",
        "options.font_license" => "Font License",
        "options.font_license.description" => "A license for third-party fonts",
        "options.helpCenter.buttonLabel"
        | "options.attribution.buttonLabel"
        | "options.licensed_content.buttonLabel" => "Open",
        "options.font_license.buttonLabel" => "View",
        "options.guiScale.optionName.name" => "UI scale modifier",
        "options.renderDistanceFormat" => "%s chunks",
        "options.percent.format" => "%s%%",
        "options.framerateLimit.max" => "Unlimited",
        "options.guiScale.optionName.description" => {
            "Select the size of the HUD and other UI elements to make them easier to use on different devices"
        }
        "options.guiAccessibilityScaling.name" => "Extra large new UI",
        "options.guiAccessibilityScaling.description" => {
            "Increase the size of the UI for clarity and easy reading"
        }
        "options.keyboardAndMouse.resetMappings" => "Reset to default mapping",
        "options.keyboardAndMouse.resetMappings.description" => {
            "Restore all keyboard & mouse button mappings to their original values"
        }
        "options.controller.resetMappings" => "Reset mapping to default",
        "options.controller.resetMappings.description" => {
            "Restore all controller button mappings to their original values"
        }
        "options.accessibility.resetSettings"
        | "options.video.resetSettings"
        | "options.sound.resetSettings" => "Reset to default",
        "options.accessibility.resetSettings.description" => {
            "Return all accessibility settings and sliders to their original values"
        }
        "options.video.resetSettings.description" => {
            "Restore all video settings to their original values"
        }
        "options.sound.resetSettings.description" => "Set all options to their original values",
        "options.keyboardAndMouse.resetMappings.buttonLabel"
        | "options.controller.resetMappings.buttonLabel"
        | "options.accessibility.resetSettings.buttonLabel"
        | "options.video.resetSettings.buttonLabel"
        | "options.sound.resetSettings.buttonLabel"
        | "options.key.reset.buttonLabel" => "Reset",
        "controllerLayoutScreen.unassigned" => "Unassigned",
        _ => custom_key_label(key).unwrap_or(key),
    }
}
