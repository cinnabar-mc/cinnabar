//! Checks ping replies larger than an ordinary control frame.
use super::*;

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
