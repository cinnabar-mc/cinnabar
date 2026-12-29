use super::*;
use serde_json::json;

fn entry(id: &str, host: &str) -> Value {
    json!({
        "id": id, "name": id, "summary": "Fixture", "join_host": host, "join_port": 19132,
        "match_hosts": [], "match_suffixes": [], "experience_ids": []
    })
}

fn directory(servers: Value, placements: Value, popular: Value) -> ServerDirectory {
    let body = json!({
        "revision": 4, "servers": servers, "placements": placements, "popular": popular
    });
    ServerDirectory::parse(body.to_string().as_bytes()).unwrap()
}

fn islands() -> ServerDirectory {
    let mut islands = entry("islands", "join.example.org");
    islands["match_hosts"] = json!(["play.example.org", "203.0.113.7"]);
    islands["match_suffixes"] = json!(["islands.example"]);
    islands["experience_ids"] = json!(["Islands-1"]);
    directory(json!([islands]), json!([]), json!([]))
}

/// The privacy boundary: nothing that is not listed resolves to an ID that could be sent.
#[test]
fn private_and_lookalike_destinations_never_match() {
    let listed = islands();
    for address in [
        "",
        "192.168.1.20",
        "192.168.1.20:19132",
        "10.0.0.5:25565",
        "[::1]:19132",
        "fe80::1",
        "localhost",
        "my-smp.home.arpa",
        "notplay.example.org",
        "example.org",
        "evilislands.example",
        "islands.example.attacker.test",
        "join.example.org:25565",
        "realm_id/7",
        "friend_xuid/2535400000000000",
        "lan/12345",
        "nethernet/http/lobby.islands.example:19132",
        "gathering/other",
    ] {
        assert_eq!(listed.find(address), None, "{address}");
    }
}

#[test]
fn listed_destinations_match_however_they_are_written() {
    let listed = islands();
    for address in [
        "join.example.org",
        "JOIN.example.org:19132",
        "join.example.org:019132",
        " play.example.org:25565 ",
        "play.example.org.",
        "203.0.113.7:19133",
        "islands.example",
        "eu.lobby.islands.example:19140",
        "gathering/islands-1",
    ] {
        assert_eq!(
            listed.find(address).map(|server| server.id.as_str()),
            Some("islands"),
            "{address}"
        );
    }
}

/// An IPv4 address has no parent domain, and the more specific listing owns a shared one.
#[test]
fn suffixes_ignore_addresses_and_prefer_the_longest() {
    let mut network = entry("network", "a.example");
    network["match_suffixes"] = json!(["example.net", "0.113.9"]);
    let mut games = entry("games", "b.example");
    games["match_suffixes"] = json!(["games.example.net"]);
    let listed = directory(json!([network, games]), json!([]), json!([]));
    let id = |address| listed.find(address).map(|server| server.id.as_str());
    assert_eq!(id("203.0.113.9"), None);
    assert_eq!(id("eu.games.example.net"), Some("games"));
    assert_eq!(id("eu.example.net"), Some("network"));
}

/// Listings can share a host, so the one at the very endpoint wins over one that only names it.
#[test]
fn an_exact_endpoint_beats_a_host_alias_listed_before_it() {
    let mut network = entry("network", "a.example");
    network["match_hosts"] = json!(["shared.example"]);
    let mut games = entry("games", "shared.example");
    games["join_port"] = json!(19140);
    let listed = directory(json!([network, games]), json!([]), json!([]));
    let id = |address| listed.find(address).map(|server| server.id.as_str());
    assert_eq!(id("shared.example:19140"), Some("games"));
    assert_eq!(id("shared.example:19132"), Some("network"));
}

/// One bad entry must not cost the rest, and an unknown relationship can't be disclosed.
#[test]
fn unusable_entries_are_skipped_and_counted() {
    let listed = directory(
        json!([
            entry("good", "good.example"),
            entry("good", "duplicate.example"),
            entry("play.example.org", "id.example"),
            entry("route", "realm_id/7"),
            {"id": "partial"},
            {"future": true}
        ]),
        json!([
            {"server_id": "good", "relationship": "sibling"},
            {"server_id": "missing", "relationship": "paid"},
            {"server_id": "good", "relationship": "paid", "future": 1}
        ]),
        json!(["missing", 7, "good"]),
    );
    assert_eq!(listed.revision, 4);
    assert_eq!(listed.servers.len(), 1);
    assert_eq!(listed.servers[0].card.address, "good.example:19132");
    assert_eq!(listed.skipped, 9);
    let (server, relationship) = listed.partner(0).unwrap();
    assert_eq!(
        (server.id.as_str(), relationship),
        ("good", Relationship::Paid)
    );
    assert_eq!(listed.partner(1), None);
    assert_eq!(listed.popular(0).unwrap().id, "good");
    assert!(ServerDirectory::parse(b"{\"revision\":1}").is_err());
}

#[test]
fn rows_keep_the_published_order_and_stop_at_the_caps() {
    let ids: Vec<_> = (0..12).map(|index| format!("s{index}")).collect();
    let servers: Vec<_> = ids.iter().map(|id| entry(id, "a.example")).collect();
    let placements: Vec<_> = ids
        .iter()
        .rev()
        .map(|id| json!({"server_id": id, "relationship": "partner"}))
        .collect();
    let popular: Vec<_> = ids.iter().rev().collect();
    let listed = directory(json!(servers), json!(placements), json!(popular));
    let partners: Vec<_> = (0..)
        .map_while(|index| listed.partner(index))
        .map(|(server, _)| server.id.as_str())
        .collect();
    let popular: Vec<_> = (0..)
        .map_while(|index| listed.popular(index))
        .map(|server| server.id.as_str())
        .collect();
    assert_eq!(partners, ["s11", "s10", "s9"]);
    assert_eq!(popular, ["s11", "s10", "s9", "s8", "s7", "s6", "s5", "s4"]);
}

/// The caps, ID rule and relationships are the API's, so a contract change must fail here.
#[test]
fn bounds_match_the_pinned_schema() {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../../core/cinnabarapi/schema/v1.json"
    ))
    .unwrap();
    let defs = &schema["$defs"];
    let response = &defs["ServersResponse"]["properties"];
    assert_eq!(response["placements"]["maxItems"], MAX_PARTNERS);
    assert_eq!(response["popular"]["maxItems"], MAX_POPULAR);
    assert_eq!(defs["EditorialId"]["maxLength"], MAX_ID_BYTES);
    assert_eq!(defs["EditorialId"]["pattern"], "^[a-z0-9][a-z0-9-]*$");
    assert_eq!(defs["ServerHost"]["maxLength"], MAX_HOST_BYTES);
    for relationship in defs["ServerRelationship"]["enum"].as_array().unwrap() {
        serde_json::from_value::<Relationship>(relationship.clone()).unwrap();
    }
    let labels = [
        Relationship::Paid,
        Relationship::Partner,
        Relationship::Pick,
    ]
    .map(Relationship::label);
    assert_eq!(labels, ["Sponsored", "Partner", "Cinnabar pick"]);
}
