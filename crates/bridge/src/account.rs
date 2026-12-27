use crate::contract::ConnectTarget;
use std::path::Path;

use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::contract::{
    CONTROL_MAX_FRAME_LEN, MAX_PING_TARGETS, METHOD_PING, PING_RESPONSE_MAX_FRAME_LEN,
};
use crate::endpoint::EndpointKind;
use crate::status::{RpcError, TransferPending, invalid};
use crate::{
    Account, Artwork, BridgeError, ConnectProgress, FramedStream, MessageEvent, Person,
    ProfileAchievements, ProfileStatistics,
};

const REQUEST_ID: u64 = 1;

/// One Realm the account can join; `target` is its stable join id.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Realm {
    pub name: String,
    pub state: String,
    pub target: String,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub motd: String,
    #[serde(default)]
    pub world_type: String,
    #[serde(default)]
    pub online_players: u32,
    #[serde(default)]
    pub max_players: u32,
    #[serde(default)]
    pub days_left: i32,
    #[serde(default)]
    pub expired: bool,
    /// Joined as a member rather than owned.
    #[serde(default)]
    pub member: bool,
}

/// One activity a featured server or gathering advertises.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct FeaturedGame {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub image: Artwork,
}

/// A featured server with the details the play screen's info panel shows.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct FeaturedServer {
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub caption: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub news_title: String,
    #[serde(default)]
    pub news: String,
    #[serde(default)]
    pub logo: Artwork,
    #[serde(default)]
    pub background: Artwork,
    #[serde(default)]
    pub screenshots: Vec<Artwork>,
    #[serde(default)]
    pub games: Vec<FeaturedGame>,
    /// The experience's service count, absent until it is available.
    #[serde(default)]
    pub player_count: Option<i64>,
}

/// The signed-in account as the start and profile screens show it.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct Profile {
    #[serde(default)]
    pub gamertag: String,
    #[serde(default)]
    pub xuid: String,
    #[serde(default)]
    pub gamerpic: Artwork,
    #[serde(default)]
    pub avatar: Artwork,
    #[serde(default)]
    pub avatar_error: bool,
    #[serde(default)]
    pub featured_screenshot: Artwork,
    #[serde(default)]
    pub featured_screenshot_error: bool,
    #[serde(default)]
    pub real_name: String,
    #[serde(default)]
    pub presence_text: String,
    /// Absent when the lookup failed, so the UI never shows a fabricated zero.
    #[serde(default)]
    pub gamerscore: Option<i64>,
    #[serde(default)]
    pub friends: Option<u32>,
    #[serde(default)]
    pub followers: Option<u32>,
    #[serde(default)]
    pub statistics: Option<ProfileStatistics>,
    #[serde(default)]
    pub achievements: Option<ProfileAchievements>,
}

/// The start screen's service data: messaging surfaces, inbox counts,
/// treatments, the pending Realms invite count and the persona head.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Home {
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub inbox: Inbox,
    #[serde(default)]
    pub treatments: Vec<String>,
    #[serde(default)]
    pub realm_invites: u32,
    #[serde(default)]
    pub persona_head: Artwork,
}

/// One player-messaging message; `surface` places it (`PlayButton`, `InboxMessage`, ...).
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct Message {
    #[serde(default)]
    pub colors: std::collections::BTreeMap<String, [u8; 3]>,
    #[serde(default)]
    pub received: String,
    #[serde(default)]
    pub sender: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub instance_id: String,
    #[serde(default)]
    pub report_id: String,
    #[serde(default)]
    pub surface: String,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub sub_title: String,
    #[serde(default)]
    pub banner: String,
    #[serde(default)]
    pub images: Vec<MessageImage>,
    #[serde(default)]
    pub buttons: Vec<MessageButton>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct MessageImage {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct MessageButton {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub link: String,
    #[serde(default)]
    pub action: String,
}

/// Per-category service totals can include messages outside the loaded page.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct InboxCategory {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub unread: u32,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct Inbox {
    #[serde(default)]
    pub categories: Vec<InboxCategory>,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub unread: u32,
}

#[derive(Deserialize)]
struct HomeBody {
    #[serde(default)]
    home: Home,
}

/// One server's status; `online` is false when it did not answer.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
pub struct ServerPing {
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub players: u32,
    #[serde(default)]
    pub max_players: u32,
    #[serde(default)]
    pub ping_ms: u32,
    #[serde(default)]
    pub motd: String,
    pub avatar_url: Option<String>,
}

#[derive(Serialize)]
struct PingParams<'a> {
    addresses: &'a [String],
}

#[derive(Deserialize)]
struct PingBody {
    #[serde(default)]
    servers: Vec<ServerPing>,
}

/// One friend's joinable world; `xuid` identifies it for [`ConnectTarget::Friend`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Friend {
    pub gamertag: String,
    pub xuid: String,
    pub world_name: String,
    pub members: u32,
    pub max_members: u32,
    #[serde(default)]
    pub handle_id: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
}

/// The server's own reason for ending a session; `sequence` grows with every disconnect.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ServerDisconnect {
    pub reason: i32,
    pub message: String,
    pub sequence: u64,
}

/// Pollable core events: auth state plus the newest disconnect and pending transfer.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct Events {
    pub auth: Account,
    #[serde(default)]
    pub disconnect: Option<ServerDisconnect>,
    #[serde(default)]
    pub transfer: Option<TransferPending>,
    /// Live while the core prepares a join; gone once it hands the session to the client.
    #[serde(default)]
    pub connect: Option<ConnectProgress>,
    /// The join's pending question whether to trust a NetherNet server.
    #[serde(default)]
    pub server_trust: Option<ServerTrustPrompt>,
    /// The newest release the Cinnabar API announced on the client's channel.
    #[serde(default)]
    pub cinnabar_release: Option<crate::CinnabarRelease>,
}

/// Asks whether to trust the NetherNet server at `url`, answered with [`answer_server_trust`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct ServerTrustPrompt {
    pub id: u64,
    pub url: String,
}

#[derive(Serialize)]
struct Request<'a, P: Serialize> {
    jsonrpc: &'static str,
    id: u64,
    method: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<P>,
}

#[derive(Deserialize)]
struct Envelope<R> {
    jsonrpc: String,
    id: u64,
    #[serde(default = "none")]
    result: Option<Versioned<R>>,
    #[serde(default)]
    error: Option<RpcError>,
}

fn none<T>() -> Option<T> {
    None
}

#[derive(Deserialize)]
struct Versioned<R> {
    schema_version: u32,
    #[serde(flatten)]
    body: R,
}

#[derive(Deserialize)]
struct Empty {}

#[derive(Deserialize)]
struct RealmsBody {
    realms: Vec<Realm>,
}

#[derive(Deserialize)]
struct FriendsBody {
    friends: Vec<Friend>,
}

#[derive(Deserialize)]
struct LanWorldsBody {
    snapshot: u64,
    worlds: Vec<crate::contract::LanWorld>,
    /// The offset of the following page, absent on the last one.
    #[serde(default)]
    next: Option<usize>,
}

/// Asks for a later page of one `lan_worlds.v1` listing.
#[derive(Serialize)]
struct LanWorldsPage {
    snapshot: u64,
    offset: usize,
}

#[derive(Deserialize)]
struct PeopleBody {
    friends: Vec<Person>,
}

#[derive(Deserialize)]
struct AccountBody {
    account: Account,
}

#[derive(Deserialize)]
struct FeaturedBody {
    #[serde(default)]
    servers: Vec<FeaturedServer>,
}

#[derive(Deserialize)]
struct ProfileBody {
    #[serde(default)]
    profile: Profile,
}

pub(crate) async fn call<R: DeserializeOwned, P: Serialize>(
    socket_dir: &Path,
    method: &str,
    params: Option<P>,
) -> Result<R, BridgeError> {
    let stream = crate::endpoint::connect(socket_dir, EndpointKind::Control).await?;
    let request = serde_json::to_vec(&Request {
        jsonrpc: crate::contract::JSON_RPC_VERSION,
        id: REQUEST_ID,
        method,
        params,
    })?;
    if request.len() > CONTROL_MAX_FRAME_LEN {
        return Err(BridgeError::FrameTooLarge {
            length: request.len(),
            maximum: CONTROL_MAX_FRAME_LEN,
        });
    }
    let maximum = if method == METHOD_PING {
        PING_RESPONSE_MAX_FRAME_LEN
    } else {
        CONTROL_MAX_FRAME_LEN
    };
    let mut framed = FramedStream::with_max(stream, maximum);
    framed.send(Bytes::from(request)).await?;
    let response = framed.next().await.ok_or(BridgeError::ControlClosed)??;
    parse_response(&response)
}

pub(crate) fn parse_response<R: DeserializeOwned>(payload: &[u8]) -> Result<R, BridgeError> {
    let response: Envelope<R> = serde_json::from_slice(payload)?;
    if response.jsonrpc != crate::contract::JSON_RPC_VERSION {
        return invalid("jsonrpc must be exactly 2.0");
    }
    if response.id != REQUEST_ID {
        return invalid("response id does not match the request");
    }
    match (response.result, response.error) {
        (Some(result), None)
            if result.schema_version == crate::contract::CONTROL_SCHEMA_VERSION =>
        {
            Ok(result.body)
        }
        (Some(_), None) => invalid("unsupported launcher schema version"),
        (None, Some(error)) => Err(BridgeError::ControlRpc {
            code: error.code,
            message: error.message,
        }),
        (Some(_), Some(_)) => invalid("response contains both result and error"),
        (None, None) => invalid("response contains neither result nor error"),
    }
}

/// Lists the account's Realms.
pub async fn list_realms(socket_dir: &Path) -> Result<Vec<Realm>, BridgeError> {
    let body: RealmsBody =
        call::<_, ()>(socket_dir, crate::contract::METHOD_REALMS_LIST, None).await?;
    Ok(body.realms)
}

/// Lists friends' joinable worlds.
pub async fn list_friends(socket_dir: &Path) -> Result<Vec<Friend>, BridgeError> {
    let body: FriendsBody =
        call::<_, ()>(socket_dir, crate::contract::METHOD_FRIENDS_LIST, None).await?;
    Ok(body.friends)
}

/// Lists the worlds found on the local network, reading every page of one listing; it needs no
/// account.
pub async fn list_lan_worlds(
    socket_dir: &Path,
) -> Result<Vec<crate::contract::LanWorld>, BridgeError> {
    let mut page: LanWorldsBody =
        call::<_, ()>(socket_dir, crate::contract::METHOD_LAN_WORLDS, None).await?;
    let mut worlds = std::mem::take(&mut page.worlds);
    while let Some(offset) = page.next.filter(|offset| *offset == worlds.len()) {
        let request = LanWorldsPage {
            snapshot: page.snapshot,
            offset,
        };
        page = call(
            socket_dir,
            crate::contract::METHOD_LAN_WORLDS,
            Some(&request),
        )
        .await?;
        if page.worlds.is_empty() {
            break;
        }
        worlds.append(&mut page.worlds);
    }
    Ok(worlds)
}

/// Lists the account's Xbox friends, online first.
pub async fn list_people(socket_dir: &Path) -> Result<Vec<Person>, BridgeError> {
    let body: PeopleBody =
        call::<_, ()>(socket_dir, crate::contract::METHOD_FRIENDS_PEOPLE, None).await?;
    Ok(body.friends)
}

/// Selects the upstream for the next session connection.
pub async fn connect_target(socket_dir: &Path, target: &ConnectTarget) -> Result<(), BridgeError> {
    call::<Empty, _>(socket_dir, crate::contract::METHOD_CONNECT, Some(target)).await?;
    Ok(())
}

/// Reads the sign-in state.
pub async fn account_status(socket_dir: &Path) -> Result<Account, BridgeError> {
    let body: AccountBody =
        call::<_, ()>(socket_dir, crate::contract::METHOD_ACCOUNT_STATUS, None).await?;
    Ok(body.account)
}

/// Deletes the cached Microsoft tokens and returns the resulting state.
pub async fn sign_out(socket_dir: &Path) -> Result<Account, BridgeError> {
    let body: AccountBody =
        call::<_, ()>(socket_dir, crate::contract::METHOD_SIGN_OUT, None).await?;
    Ok(body.account)
}

/// Reads the auth state and the newest disconnect and transfer.
pub async fn poll_events(socket_dir: &Path) -> Result<Events, BridgeError> {
    call::<Events, ()>(socket_dir, crate::contract::METHOD_EVENTS, None).await
}

/// Lists the featured servers.
pub async fn list_featured_servers(socket_dir: &Path) -> Result<Vec<FeaturedServer>, BridgeError> {
    featured_servers(socket_dir, None).await
}

#[derive(Serialize)]
struct FeaturedParams {
    include_player_counts: bool,
}

/// Reads featured details with live counts while an experience's details are visible.
pub async fn list_featured_servers_with_counts(
    socket_dir: &Path,
) -> Result<Vec<FeaturedServer>, BridgeError> {
    featured_servers(
        socket_dir,
        Some(FeaturedParams {
            include_player_counts: true,
        }),
    )
    .await
}

/// Uses the existing featured feed with an optional request for experience counts.
async fn featured_servers(
    socket_dir: &Path,
    params: Option<FeaturedParams>,
) -> Result<Vec<FeaturedServer>, BridgeError> {
    let body: FeaturedBody =
        call(socket_dir, crate::contract::METHOD_FEATURED_SERVERS, params).await?;
    Ok(body.servers)
}

/// Pings servers for their player counts and round trip, in batches the core accepts.
pub async fn ping_servers(
    socket_dir: &Path,
    addresses: &[String],
) -> Result<Vec<ServerPing>, BridgeError> {
    let mut servers = Vec::with_capacity(addresses.len());
    for batch in addresses.chunks(MAX_PING_TARGETS) {
        let params = PingParams { addresses: batch };
        let body: PingBody = call(socket_dir, METHOD_PING, Some(params)).await?;
        servers.extend(body.servers);
    }
    Ok(servers)
}

/// Reads the start screen's service data.
pub async fn home(socket_dir: &Path) -> Result<Home, BridgeError> {
    let body: HomeBody = call::<_, ()>(socket_dir, crate::contract::METHOD_HOME, None).await?;
    Ok(body.home)
}

#[derive(Serialize)]
struct ServerTrustAnswer {
    id: u64,
    trusted: bool,
}

#[derive(Deserialize)]
struct ServerTrustBody {
    answered: bool,
}

/// Answers trust prompt `id`; `false` when it was no longer pending.
pub async fn answer_server_trust(
    socket_dir: &Path,
    id: u64,
    trusted: bool,
) -> Result<bool, BridgeError> {
    let params = ServerTrustAnswer { id, trusted };
    let body: ServerTrustBody = call(
        socket_dir,
        crate::contract::METHOD_SERVER_TRUST_ANSWER,
        Some(params),
    )
    .await?;
    Ok(body.answered)
}

/// Reports one messaging event (impression, click, dismiss, ...).
pub async fn report_message_event(
    socket_dir: &Path,
    event: &MessageEvent,
) -> Result<(), BridgeError> {
    call::<Empty, _>(
        socket_dir,
        crate::contract::METHOD_MESSAGE_EVENT,
        Some(event),
    )
    .await?;
    Ok(())
}

/// Reads the signed-in profile.
pub async fn profile(socket_dir: &Path) -> Result<Profile, BridgeError> {
    let body: ProfileBody =
        call::<_, ()>(socket_dir, crate::contract::METHOD_PROFILE, None).await?;
    Ok(body.profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuthState, ConnectStage};

    #[test]
    fn realm_leave_params_match_the_wire_contract() {
        let encoded = serde_json::to_value(&Request {
            jsonrpc: "2.0",
            id: 1,
            method: crate::contract::METHOD_REALM_LEAVE,
            params: Some(RealmLeaveParams { realm_id: 7 }),
        })
        .expect("encode");
        assert_eq!(
            encoded,
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"realm_leave.v1","params":{"realm_id":7}})
        );
    }

    #[test]
    fn connect_params_match_the_wire_contract() {
        let encoded = serde_json::to_value(&Request {
            jsonrpc: "2.0",
            id: 1,
            method: "connect.v1",
            params: Some(ConnectTarget::Realm("42".into())),
        })
        .expect("encode");
        assert_eq!(
            encoded,
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"connect.v1","params":{"kind":"realm","value":"42"}})
        );
        let server = serde_json::to_value(ConnectTarget::Server("a:1".into()));
        assert_eq!(
            server.expect("encode"),
            serde_json::json!({"kind":"server","value":"a:1"})
        );
        let friend = serde_json::to_value(ConnectTarget::Friend("9".into()));
        assert_eq!(
            friend.expect("encode"),
            serde_json::json!({"kind":"friend","value":"9"})
        );
        let gathering = serde_json::to_value(ConnectTarget::Gathering("e".into()));
        assert_eq!(
            gathering.expect("encode"),
            serde_json::json!({"kind":"gathering","value":"e"})
        );
        let lan = serde_json::to_value(ConnectTarget::Lan("12345".into()));
        assert_eq!(
            lan.expect("encode"),
            serde_json::json!({"kind":"lan","value":"12345"})
        );
    }

    /// Every page of one listing is read, the later ones by snapshot and offset.
    #[cfg(unix)]
    #[tokio::test]
    async fn lan_worlds_read_every_page_of_one_listing() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let directory = tempfile::tempdir().unwrap();
        let endpoint = crate::control_endpoint_path(directory.path());
        std::fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
        let listener = tokio::net::UnixListener::bind(&endpoint).unwrap();
        let world = |address: &str| {
            serde_json::to_value(crate::contract::LanWorld {
                address: address.into(),
                ..Default::default()
            })
            .unwrap()
        };
        let pages = [
            serde_json::json!({"schema_version": 1, "snapshot": 7, "worlds": [world("lan/1")], "next": 1}),
            serde_json::json!({"schema_version": 1, "snapshot": 7, "worlds": [world("lan/2")]}),
        ];
        let core = tokio::spawn(async move {
            let mut params = Vec::new();
            for page in pages {
                let (mut stream, _) = listener.accept().await.unwrap();
                let length = stream.read_u32().await.unwrap();
                let mut request = vec![0; length as usize];
                stream.read_exact(&mut request).await.unwrap();
                let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
                params.push(request["params"].clone());
                let reply = serde_json::to_vec(&serde_json::json!({
                    "jsonrpc": crate::contract::JSON_RPC_VERSION, "id": request["id"], "result": page,
                }))
                .unwrap();
                stream.write_u32(reply.len() as u32).await.unwrap();
                stream.write_all(&reply).await.unwrap();
            }
            params
        });
        let worlds = list_lan_worlds(directory.path()).await.unwrap();
        let addresses: Vec<_> = worlds.iter().map(|world| world.address.as_str()).collect();
        assert_eq!(addresses, ["lan/1", "lan/2"]);
        let params = core.await.unwrap();
        assert!(params[0].is_null());
        assert_eq!(params[1], serde_json::json!({"snapshot": 7, "offset": 1}));
    }

    /// The core's `lan_worlds.v1` rows decode from the fixture its Go test encodes.
    #[test]
    fn lan_worlds_decode_the_shared_fixture() {
        let body: LanWorldsBody =
            serde_json::from_str(include_str!("../data/lan-worlds.json")).expect("decode fixture");
        assert_eq!((body.snapshot, body.next), (1, None));
        assert_eq!(body.worlds.len(), 2);
        let (first, second) = (&body.worlds[0], &body.worlds[1]);
        assert_eq!(first.address, "lan/12345");
        assert_eq!(first.level_name, "LAN World");
        assert_eq!(first.server_name, "Host");
        assert_eq!(first.game_mode, "Creative");
        assert_eq!((first.players, first.max_players), (1, 8));
        assert!(!first.hardcore);
        assert_eq!(second.address, "lan/67890");
        assert!(second.hardcore);
        assert_eq!(second.version, "1.26.60");
    }

    #[test]
    fn parses_realm_and_friend_lists() {
        let realms = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"realms":[
            {"name":"R","state":"OPEN","target":"realm_id/7","address":"1.2.3.4:19132"}]}}"#;
        let body: RealmsBody = parse_response(realms).expect("realms");
        assert_eq!(body.realms[0].target, "realm_id/7");
        let friends = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"friends":[
            {"gamertag":"F","xuid":"123","world_name":"W","members":1,"max_members":8}]}}"#;
        let body: FriendsBody = parse_response(friends).expect("friends");
        assert_eq!(body.friends[0].xuid, "123");
        assert_eq!(body.friends[0].handle_id, None);
        let empty = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"realms":[]}}"#;
        assert!(
            parse_response::<RealmsBody>(empty)
                .expect("empty")
                .realms
                .is_empty()
        );
    }

    #[test]
    fn parses_people_with_presence_and_cached_gamerpics() {
        let people = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"friends":[
            {"xuid":"2535400000000001","gamertag":"Alex","online":true,
             "gamerpic":{"url":"https://images.example.test/a","path":"/art/people/a.img"}},
            {"xuid":"2535400000000002","gamertag":"Bea","gamerpic":{}}]}}"#;
        let body: PeopleBody = parse_response(people).expect("people");
        assert_eq!(body.friends.len(), 2);
        assert!(body.friends[0].online && !body.friends[1].online);
        assert_eq!(body.friends[0].gamerpic.path, "/art/people/a.img");
        assert_eq!(body.friends[1].gamerpic, Artwork::default());
    }

    #[test]
    fn parses_account_and_events() {
        let account = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,
            "account":{"state":"awaiting_code","verification_uri":"https://x.test/l","user_code":"AB12"}}}"#;
        let body: AccountBody = parse_response(account).expect("account");
        assert_eq!(body.account.state, AuthState::AwaitingCode);
        assert_eq!(body.account.user_code.as_deref(), Some("AB12"));
        let events = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,
            "auth":{"state":"signed_in","gamertag":"Steve"},
            "disconnect":{"reason":7,"message":"banned","sequence":2},
            "transfer":{"host":"n.example","port":19133,"sequence":1}}}"#;
        let events: Events = parse_response(events).expect("events");
        assert_eq!(events.auth.gamertag.as_deref(), Some("Steve"));
        assert_eq!(events.disconnect.expect("disconnect").sequence, 2);
        assert_eq!(events.transfer.expect("transfer").port, 19133);
        let quiet =
            br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"auth":{"state":"offline"}}}"#;
        let quiet: Events = parse_response(quiet).expect("quiet");
        assert_eq!(quiet.auth.state, AuthState::Offline);
        assert!(quiet.disconnect.is_none() && quiet.transfer.is_none());
        assert!(quiet.connect.is_none() && quiet.server_trust.is_none());
    }

    #[test]
    fn parses_a_pending_server_trust_prompt() {
        let events = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,
            "auth":{"state":"signed_in"},"server_trust":{"id":3,"url":"http://127.0.0.1:19132"}}}"#;
        let events: Events = parse_response(events).expect("events");
        assert_eq!(
            events.server_trust,
            Some(ServerTrustPrompt {
                id: 3,
                url: "http://127.0.0.1:19132".into()
            })
        );
        let answer = serde_json::to_value(ServerTrustAnswer {
            id: 3,
            trusted: true,
        })
        .expect("answer");
        assert_eq!(answer, serde_json::json!({"id": 3, "trusted": true}));
    }

    // Omitted counts read as zero and an unknown stage reads as connecting.
    #[test]
    fn parses_connect_progress() {
        let events = |connect: &str| {
            let reply = format!(
                r#"{{"jsonrpc":"2.0","id":1,"result":{{"schema_version":1,
                "auth":{{"state":"signed_in"}},"connect":{connect}}}}}"#
            );
            parse_response::<Events>(reply.as_bytes())
                .expect("events")
                .connect
                .expect("connect")
        };
        let stage = |connect: &str| events(connect).stage;
        assert_eq!(stage(r#"{"stage":"realm"}"#), ConnectStage::Realm);
        assert_eq!(stage(r#"{"stage":"connecting"}"#), ConnectStage::Connecting);
        assert_eq!(
            stage(r#"{"stage":"handshaking"}"#),
            ConnectStage::Connecting
        );
        assert_eq!(
            events(r#"{"stage":"packs"}"#),
            ConnectProgress {
                stage: ConnectStage::Packs,
                packs_done: 0,
                packs_total: 0,
                received_bytes: 0,
                total_bytes: 0,
            }
        );
        let downloading = events(
            r#"{"stage":"packs","packs_done":1,"packs_total":3,
            "received_bytes":5242880,"total_bytes":20971520}"#,
        );
        assert_eq!(downloading.packs_done, 1);
        assert_eq!(downloading.packs_total, 3);
        assert_eq!(downloading.received_bytes, 5_242_880);
        assert_eq!(downloading.total_bytes, 20_971_520);
    }

    #[test]
    fn featured_player_counts_preserve_missing_zero_and_signed_values() {
        for (payload, expected) in [
            (r#"{}"#, None),
            (r#"{"player_count":null}"#, None),
            (r#"{"player_count":0}"#, Some(0)),
            (r#"{"player_count":-1}"#, Some(-1)),
            (r#"{"player_count":12345}"#, Some(12_345)),
        ] {
            let server: FeaturedServer = serde_json::from_str(payload).expect("featured server");
            assert_eq!(server.player_count, expected);
        }
    }

    #[test]
    fn screen_feeds_parse_leniently() {
        let featured = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"servers":[
            {"name":"S","address":"a.test:19132","logo":{"url":"https://a.test/l.png"},
             "background":{"path":"/art/bg.img"},
             "games":[{"title":"Skywars"}],"future":true},{}]}}"#;
        let body: FeaturedBody = parse_response(featured).expect("featured");
        assert_eq!(body.servers.len(), 2);
        assert_eq!(body.servers[0].logo.url, "https://a.test/l.png");
        assert_eq!(body.servers[0].background.path, "/art/bg.img");
        assert_eq!(body.servers[0].games[0].title, "Skywars");
        let profile = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,
            "profile":{"gamertag":"Steve","xuid":"1","gamerpic":{"path":"/art/p.img"}}}}"#;
        let body: ProfileBody = parse_response(profile).expect("profile");
        assert_eq!(body.profile.gamerpic.path, "/art/p.img");
        assert!(body.profile.statistics.is_none());
        let profile = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,
            "profile":{"statistics":{"minutes_played":"120.5","blocks_broken":"0"}}}}"#;
        let body: ProfileBody = parse_response(profile).expect("profile statistics");
        let statistics = body.profile.statistics.expect("loaded statistics");
        assert_eq!(statistics.minutes_played.as_deref(), Some("120.5"));
        assert_eq!(statistics.blocks_broken.as_deref(), Some("0"));
        assert!(statistics.mobs_defeated.is_none());
        assert!(statistics.distance_travelled.is_none());
        let realm = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"realms":[
            {"name":"R","state":"OPEN","target":"realm_id/7","online_players":2,"max_players":10}]}}"#;
        let body: RealmsBody = parse_response(realm).expect("realm");
        assert_eq!(body.realms[0].online_players, 2);
    }

    #[test]
    fn ping_params_and_results_match_the_wire_contract() {
        let addresses = vec!["a.test:19132".to_owned()];
        let encoded = serde_json::to_value(&PingParams {
            addresses: &addresses,
        })
        .expect("encode");
        assert_eq!(encoded, serde_json::json!({"addresses":["a.test:19132"]}));
        let reply = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"servers":[
            {"address":"a.test:19132","online":true,"players":3,"max_players":20,"ping_ms":41}]}}"#;
        let body: PingBody = parse_response(reply).expect("ping");
        assert_eq!(body.servers[0].ping_ms, 41);
        assert_eq!(body.servers[0].avatar_url, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ping_reads_avatar_replies_larger_than_the_ordinary_control_frame() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let directory = tempfile::tempdir().unwrap();
        let endpoint = crate::control_endpoint_path(directory.path());
        std::fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
        let listener = tokio::net::UnixListener::bind(endpoint).unwrap();
        let addresses: Vec<_> = (0..MAX_PING_TARGETS)
            .map(|i| format!("s{i}.test:19132"))
            .collect();
        let base = "https://example.test/image?";
        let avatar = format!(
            "{base}{}",
            "a".repeat(crate::contract::MAX_SERVER_AVATAR_URL_BYTES - base.len())
        );
        let servers: Vec<_> = addresses.iter().map(|address| serde_json::json!({
            "address": address, "online": true, "players": 3, "max_players": 20, "ping_ms": 41, "avatar_url": avatar,
        })).collect();
        let reply = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0", "id": REQUEST_ID, "result": {"schema_version": 1, "servers": servers},
        }))
        .unwrap();
        assert!(reply.len() > CONTROL_MAX_FRAME_LEN);
        let core = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let length = stream.read_u32().await.unwrap();
            stream
                .read_exact(&mut vec![0; length as usize])
                .await
                .unwrap();
            stream.write_u32(reply.len() as u32).await.unwrap();
            stream.write_all(&reply).await.unwrap();
        });
        let pings = ping_servers(directory.path(), &addresses).await.unwrap();
        core.await.unwrap();
        assert_eq!(pings.len(), addresses.len());
        assert!(
            pings
                .iter()
                .zip(addresses)
                .all(|(ping, address)| ping.address == address
                    && ping.online
                    && ping.avatar_url.as_deref() == Some(avatar.as_str()))
        );
    }

    #[test]
    fn home_parses_leniently_and_events_skip_empty_fields() {
        let reply = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":1,"home":{
            "messages":[{"id":"m","surface":"PlayButton","template":"t",
              "images":[{"id":"tile","url":"https://a.test/t.png","path":"/art/t.img"}]}],
            "inbox":{"total":3,"unread":2,"categories":[]},"realm_invites":1,
            "extra":1}}}"#;
        let body: HomeBody = parse_response(reply).expect("home");
        assert_eq!(body.home.messages[0].images[0].path, "/art/t.img");
        assert_eq!(body.home.inbox.unread, 2);
        let event = MessageEvent {
            event_type: "Impression".into(),
            instance_id: "i".into(),
            ..MessageEvent::default()
        };
        assert_eq!(
            serde_json::to_value(&event).expect("encode"),
            serde_json::json!({"event_type":"Impression","instance_id":"i"})
        );
    }

    #[test]
    fn surfaces_rpc_errors_and_rejects_bad_envelopes() {
        let error =
            br#"{"jsonrpc":"2.0","id":1,"error":{"code":-32020,"message":"Not signed in"}}"#;
        assert!(matches!(
            parse_response::<Empty>(error),
            Err(BridgeError::ControlRpc { code: -32020, .. })
        ));
        let wrong_schema = br#"{"jsonrpc":"2.0","id":1,"result":{"schema_version":2}}"#;
        assert!(parse_response::<Empty>(wrong_schema).is_err());
        let wrong_id = br#"{"jsonrpc":"2.0","id":9,"result":{"schema_version":1}}"#;
        assert!(parse_response::<Empty>(wrong_id).is_err());
        let neither = br#"{"jsonrpc":"2.0","id":1}"#;
        assert!(parse_response::<Empty>(neither).is_err());
    }
}

/// A verified or explicitly accepted Realm invitation returned by the core.
#[derive(Clone, Debug, Deserialize)]
pub struct RealmMembership {
    pub code: String,
    pub realm: Realm,
}

/// Previews an invitation, or accepts membership when the player explicitly confirms.
pub async fn realm_membership(
    socket_dir: &Path,
    code: &str,
    accept: bool,
) -> Result<RealmMembership, BridgeError> {
    #[derive(Serialize)]
    struct Params<'a> {
        code: &'a str,
        accept: bool,
    }
    call(
        socket_dir,
        crate::contract::METHOD_REALM_MEMBERSHIP,
        Some(Params { code, accept }),
    )
    .await
}

/// The `realm_leave.v1` request: the service id of the joined Realm.
#[derive(Serialize)]
struct RealmLeaveParams {
    realm_id: u32,
}

/// Removes the signed-in account from a Realm it joined; owners cannot leave their own Realm.
pub async fn leave_realm(socket_dir: &Path, realm_id: u32) -> Result<(), BridgeError> {
    call::<Empty, _>(
        socket_dir,
        crate::contract::METHOD_REALM_LEAVE,
        Some(RealmLeaveParams { realm_id }),
    )
    .await?;
    Ok(())
}
