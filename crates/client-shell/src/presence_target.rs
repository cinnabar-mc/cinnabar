//! Joinable destinations used by desktop presence.
/// The friendly name and icon of a well-known public server. Any other address is `None`, so
/// neither its host nor an icon URL containing it reaches Discord.
fn resolve_server_badge(address: &str) -> Option<rich_presence::Badge> {
    let lower = address.trim().to_lowercase();
    let known: &[(&[&str], &str, &str)] = &[
        (
            &["geo.hivebedrock.network", "hivebedrock", "thehive"],
            "The Hive",
            "https://api.mcsrvstat.us/icon/geo.hivebedrock.network",
        ),
        (
            &["cubecraft"],
            "CubeCraft Games",
            "https://api.mcsrvstat.us/icon/cubecraft.net",
        ),
        (
            &["galaxite"],
            "Galaxite",
            "https://api.mcsrvstat.us/icon/galaxite.net",
        ),
        (
            &["nethergames"],
            "NetherGames",
            "https://api.mcsrvstat.us/icon/nethergames.org",
        ),
        (
            &["lbsg", "lifeboat"],
            "Lifeboat Network",
            "https://api.mcsrvstat.us/icon/lbsg.net",
        ),
        (
            &["inpvp", "mineville"],
            "Mineville",
            "https://api.mcsrvstat.us/icon/inpvp.net",
        ),
        (
            &["zeqa"],
            "Zeqa Network",
            "https://api.mcsrvstat.us/icon/zeqa.net",
        ),
        (
            &["motaz"],
            "MotazMC",
            "https://api.mcsrvstat.us/icon/motazmc.fr",
        ),
        (
            &["veltrix"],
            "Veltrix",
            "https://api.mcsrvstat.us/icon/veltrixmc.fr",
        ),
    ];

    for &(patterns, name, icon) in known {
        if patterns.iter().any(|pattern| lower.contains(pattern)) {
            return Some(rich_presence::Badge {
                image_url: icon.to_owned(),
                name: name.to_owned(),
            });
        }
    }

    None
}

/// Where a join to `address` plays and, for experiences, the address a Discord invite joins. A
/// server's endpoint can be private, so only `crate::menu::MenuRuntime::session_presence` adds an
/// invite, and only to a public one. A friend may be on a Realm, so only [`confirm_friend`] adds one
/// to theirs. Realms and worlds joined by a private invite carry none, and no identifier is ever
/// shown on the card.
pub fn presence_target(address: &str, local_world: bool) -> rich_presence::Target {
    use bridge::ConnectTarget;
    use rich_presence::{Destination, Target};
    if local_world {
        return Target {
            destination: Destination::LocalWorld(address.to_owned()),
            join: None,
            badge: Some(rich_presence::Badge {
                image_url: rich_presence::GRASS_BLOCK_ICON_URL.to_owned(),
                name: "Singleplayer".to_owned(),
            }),
            max_players: None,
        };
    }
    let address = address.trim();
    let (destination, join) = match launcher_host::launcher_core::target_for(address) {
        ConnectTarget::Server(endpoint) => (Destination::Server(endpoint), None),
        ConnectTarget::Gathering(_) => (Destination::Experience, Some(address.to_owned())),
        ConnectTarget::Friend(_) => (Destination::FriendWorld, None),
        ConnectTarget::Realm(_) => (Destination::Realm, None),
        // A LAN world is only reachable on its own network, so it is never offered to follow.
        ConnectTarget::Lan(_) => (Destination::FriendWorld, None),
        // The invite was for this player alone.
        ConnectTarget::WorldInvite(_) => (Destination::FriendWorld, None),
    };
    let badge = match &destination {
        Destination::Server(_) => resolve_server_badge(address),
        _ => None,
    };
    Target {
        destination,
        join,
        badge,
        max_players: None,
    }
}

/// Completes a join to a friend at `address` with what the core found them playing. Discord friends
/// may follow to a world or an experience, through the same friend, but never to a Realm.
pub fn confirm_friend(
    target: &mut rich_presence::Target,
    address: &str,
    found: bridge::FriendDestination,
) {
    use bridge::FriendDestination;
    use rich_presence::Destination;
    if !matches!(
        launcher_host::launcher_core::target_for(address),
        bridge::ConnectTarget::Friend(_)
    ) {
        return;
    }
    let join = Some(address.to_owned());
    (target.destination, target.join) = match found {
        FriendDestination::World => (Destination::FriendWorld, join),
        FriendDestination::Experience => (Destination::Experience, join),
        FriendDestination::Realm => (Destination::Realm, None),
    };
}

/// Accepts only destinations Cinnabar can make joinable, spelled as it publishes them.
pub(crate) fn invite_destination(address: &str) -> Option<rich_presence::Destination> {
    use bridge::ConnectTarget;
    let published = match launcher_host::launcher_core::target_for(address) {
        ConnectTarget::Server(endpoint) => endpoint == address,
        ConnectTarget::Gathering(_) | ConnectTarget::Friend(_) => address.trim() == address,
        ConnectTarget::Realm(_) | ConnectTarget::Lan(_) | ConnectTarget::WorldInvite(_) => false,
    };
    published.then(|| presence_target(address, false).destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joinable_destinations_and_ids_stay_off_the_card() {
        use rich_presence::{Destination, Target};
        let joinable = |destination, join: &str, badge| Target {
            destination,
            join: Some(join.to_owned()),
            badge,
            max_players: None,
        };
        let private = |destination, badge| Target {
            destination,
            join: None,
            badge,
            max_players: None,
        };
        let server = |endpoint: &str| {
            private(
                Destination::Server(endpoint.to_owned()),
                resolve_server_badge(endpoint),
            )
        };
        assert_eq!(
            presence_target(" play.example.net ", false),
            server(&format!(
                "play.example.net:{}",
                launcher::menu::DEFAULT_PORT
            ))
        );
        assert_eq!(presence_target("[::1]:19134", false), server("[::1]:19134"));
        assert_eq!(
            presence_target("::1", false),
            server(&format!("[::1]:{}", launcher::menu::DEFAULT_PORT))
        );
        assert_eq!(
            presence_target(" realm_id/123", false),
            private(Destination::Realm, None)
        );
        assert_eq!(
            presence_target("friend_xuid/2535400000000000", false),
            private(Destination::FriendWorld, None)
        );
        let invite = launcher::menu::social::WorldInvite::address(7);
        assert_eq!(
            presence_target(&invite, false),
            private(Destination::FriendWorld, None)
        );
        assert!(invite_destination(&invite).is_none());
        let experience = format!("{}fixture", launcher::menu::EXPERIENCE_ADDRESS_PREFIX);
        assert_eq!(
            presence_target(&experience, false),
            joinable(Destination::Experience, &experience, None)
        );
        assert_eq!(
            presence_target("My World", true),
            private(
                Destination::LocalWorld("My World".into()),
                Some(rich_presence::Badge {
                    image_url: rich_presence::GRASS_BLOCK_ICON_URL.to_owned(),
                    name: "Singleplayer".to_owned(),
                })
            )
        );
        for private in [
            "play.example.net",
            "smp.example.net:25565",
            "192.168.1.20",
            "[::1]:19134",
        ] {
            assert_eq!(presence_target(private, false).badge, None, "{private}");
        }
        assert!(invite_destination("play.example.net:19132").is_some());
        assert!(invite_destination(&experience).is_some());
        assert!(invite_destination("friend_xuid/2535400000000000").is_some());
        assert!(invite_destination("realm_id/123").is_none());
    }
}
