//! What the menu knows about a destination that Discord's card shows: art and player limits.

use bridge::{ConnectTarget, FriendDestination};

use super::{MenuRuntime, target_for};
use crate::presence_target::presence_target;

impl MenuRuntime {
    /// Everything Discord may learn about a session at `address`.
    pub fn session_presence(&self, address: &str, local_world: bool) -> rich_presence::Target {
        let mut target = presence_target(address, local_world);
        if local_world {
            target.join = self.hosted_world_address();
            target.max_players = self.hosted_world_max_players();
            return target;
        }
        target.badge = self.featured_badge(address).or(target.badge);
        target.max_players = self.destination_max_players(address);
        // A friend's card joins their Realm or experience by the same address as their own world.
        match self.friend_destination(address) {
            Some(FriendDestination::Realm) => {
                target.destination = rich_presence::Destination::Realm;
                target.join = None;
            }
            Some(FriendDestination::Experience) => {
                target.destination = rich_presence::Destination::Experience;
            }
            Some(FriendDestination::World) | None => {}
        }
        if let rich_presence::Destination::Server(endpoint) = &target.destination {
            target.join = self.public_endpoint(endpoint);
        }
        target
    }

    /// What joining the listed friend at `address` leads to; `None` for any other address.
    fn friend_destination(&self, address: &str) -> Option<FriendDestination> {
        let ConnectTarget::Friend(xuid) = target_for(address) else {
            return None;
        };
        let mut friends = self.catalog.friends.iter();
        let friend = friends.find(|friend| friend.xuid == xuid)?;
        Some(friend.destination)
    }

    /// The published address of the featured or listed server at `endpoint`. Within a listed
    /// network it is the listing's own address, never the internal one the player is on.
    fn public_endpoint(&self, endpoint: &str) -> Option<String> {
        let target = target_for(endpoint);
        let mut featured = self.catalog.featured.iter();
        if featured.any(|server| target_for(&server.address) == target) {
            return Some(endpoint.to_owned());
        }
        let listed = self.catalog.feeds.directory.find(endpoint)?;
        Some(listed.card.address.clone())
    }

    /// The featured or listed server `address` joins, as Discord's corner art, when it has a
    /// logo URL. Any other server stays unnamed.
    pub fn featured_badge(&self, address: &str) -> Option<rich_presence::Badge> {
        let target = target_for(address);
        let server = self
            .catalog
            .featured
            .iter()
            .find(|server| target_for(&server.address) == target)
            .and_then(|server| {
                let details = self.catalog.feeds.details.get(&server.address)?;
                Some((&server.name, &details.logo_url))
            });
        let listed = || {
            let server = self.catalog.feeds.directory.find(address)?;
            Some((&server.card.name, &server.details.logo_url))
        };
        let named = |(name, image_url): (&String, &String)| {
            (!image_url.is_empty()).then(|| rich_presence::Badge {
                image_url: image_url.clone(),
                name: name.clone(),
            })
        };
        server.and_then(named).or_else(|| listed().and_then(named))
    }

    /// The player limit the menu last saw for `address`: a server's ping, a Realm's slots or a
    /// friend world's published limit.
    pub fn destination_max_players(&self, address: &str) -> Option<u32> {
        let target = target_for(address);
        let max = match &target {
            ConnectTarget::Server(_) => self
                .catalog
                .feeds
                .pings
                .iter()
                .find(|(pinged, ping)| ping.online && target_for(pinged) == target)
                .map(|(_, ping)| ping.max_players),
            ConnectTarget::Realm(_) => self
                .catalog
                .realms
                .iter()
                .find(|realm| {
                    [&realm.target, &realm.address]
                        .iter()
                        .any(|candidate| !candidate.is_empty() && target_for(candidate) == target)
                })
                .map(|realm| realm.max_players),
            ConnectTarget::Friend(xuid) => self
                .catalog
                .friends
                .iter()
                .find(|friend| &friend.xuid == xuid)
                .map(|friend| friend.max_members),
            ConnectTarget::Gathering(_) | ConnectTarget::Lan(_) | ConnectTarget::WorldInvite(_) => {
                None
            }
        };
        max.filter(|max| *max > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::super::server_directory_tests::directory;
    use super::*;
    use launcher::menu::{MenuFriendCard, MenuRealmCard, PingInfo};

    #[test]
    fn limits_come_from_whatever_the_menu_saw_for_the_same_destination() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.catalog.feeds.pings.insert(
            "play.example.net".into(),
            PingInfo {
                online: true,
                players: 3,
                max_players: 100,
                ping_ms: 20,
                motd: String::new(),
            },
        );
        menu.catalog.feeds.pings.insert(
            "down.example.net".into(),
            PingInfo {
                online: false,
                players: 0,
                max_players: 50,
                ping_ms: 0,
                motd: String::new(),
            },
        );
        menu.catalog.realms.push(MenuRealmCard {
            name: "Realm".into(),
            state: "open".into(),
            target: "realm_id/7".into(),
            address: String::new(),
            owner: String::new(),
            online_players: 1,
            max_players: 10,
            days_left: 0,
            expired: false,
            member: true,
        });
        menu.catalog.friends.push(MenuFriendCard {
            gamertag: "Alex".into(),
            world_name: "Base".into(),
            members: String::new(),
            xuid: "2535".into(),
            max_members: 8,
            destination: Default::default(),
        });
        let friend = format!("{}2535", launcher::menu::FRIEND_ADDRESS_PREFIX);
        assert_eq!(
            menu.destination_max_players("play.example.net:19132"),
            Some(100)
        );
        assert_eq!(
            menu.destination_max_players("down.example.net"),
            None,
            "offline ping"
        );
        assert_eq!(menu.destination_max_players("realm_id/7"), Some(10));
        assert_eq!(menu.destination_max_players(&friend), Some(8));
        assert_eq!(menu.destination_max_players("unknown.example.net"), None);
    }

    /// Everything Discord receives while playing at `address`, in full.
    fn payload(menu: &MenuRuntime, address: &str) -> serde_json::Value {
        let target = menu.session_presence(address, false);
        let activity = rich_presence::State::Playing.activity(1, Some(&target), Some(3));
        serde_json::to_value(activity).unwrap()
    }

    /// The card, icon URL, join secret and party ID must all be free of a private server. The
    /// party ID counts because it is derived from the join address.
    #[test]
    fn a_private_server_leaves_no_trace_anywhere_in_the_discord_payload() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.catalog.feeds.directory = std::sync::Arc::new(directory());
        for (address, traces) in [
            ("192.168.1.20", ["192.168", "19132"]),
            ("203.0.113.40:25565", ["203.0", "25565"]),
            ("smp.example.net:19140", ["example.net", "19140"]),
            ("[fd00::20]:19141", ["fd00", "19141"]),
            ("notplay.example.org", ["example.org", "19132"]),
            (
                "nethernet/http/smp.example.net:19142",
                ["example.net", "19142"],
            ),
        ] {
            let info = PingInfo {
                online: true,
                max_players: 20,
                ..Default::default()
            };
            menu.catalog.feeds.pings.insert(address.into(), info);
            let payload = payload(&menu, address);
            let text = payload.to_string();
            for trace in traces {
                assert!(!text.contains(trace), "{address}: {text}");
            }
            assert!(payload.get("secrets").is_none(), "{address}: {text}");
            assert!(payload["party"].get("id").is_none(), "{address}: {text}");
        }
    }

    /// Realms are never joinable from Discord, however the player reached one.
    #[test]
    fn a_friends_realm_and_a_private_invite_publish_no_join_secret() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        let friend = format!("{}2535", launcher::menu::FRIEND_ADDRESS_PREFIX);
        for (destination, text, joinable) in [
            (FriendDestination::World, "friend", true),
            (FriendDestination::Experience, "experience", true),
            (FriendDestination::Realm, "Realm", false),
        ] {
            menu.catalog.friends.replace(vec![MenuFriendCard {
                gamertag: "Alex".into(),
                world_name: "Base".into(),
                members: String::new(),
                xuid: "2535".into(),
                max_members: 8,
                destination,
            }]);
            let payload = payload(&menu, &friend);
            let state = payload["state"].as_str().unwrap();
            assert!(state.contains(text), "{destination:?}: {state}");
            assert_eq!(payload.get("secrets").is_some(), joinable, "{payload}");
            assert_eq!(payload["party"].get("id").is_some(), joinable, "{payload}");
        }
        let payload = payload(&menu, &launcher::menu::social::WorldInvite::address(7));
        assert!(payload.get("secrets").is_none(), "{payload}");
        assert!(payload["party"].get("id").is_none(), "{payload}");
    }

    /// Friends can still follow to a public server, by the address its listing publishes.
    #[test]
    fn a_listed_network_is_joined_by_its_published_address_only() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        menu.catalog.feeds.directory = std::sync::Arc::new(directory());
        let payload = payload(&menu, "lobby-7.islands.example:19150");
        let secret = payload["secrets"]["join"].as_str().unwrap();
        assert_eq!(
            rich_presence::join_address(secret),
            Some("play.example.org:19132")
        );
        assert_eq!(payload["state"], "Playing on Islands");
        let text = payload.to_string();
        assert!(
            !text.contains("lobby-7") && !text.contains("19150"),
            "{text}"
        );
    }
}
