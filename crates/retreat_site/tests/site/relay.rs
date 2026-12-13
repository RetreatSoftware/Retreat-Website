//! The connection-setup relay over real sockets and a real PostgreSQL: a game server's WebSocket, a signed-in
//! page's offer and its answer, the server offer file, refusals, and a revoked key.

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use retreat_site::accounts::{SignUpInput, sign_up};
use retreat_site::app::{AppState, router};
use retreat_site::config::SiteConfig;
use retreat_site::database::{connect, run_migrations};
use retreat_site::owner_commands::execute_owner_command;
use retreat_site::session_tokens::SESSION_COOKIE;
use retreat_site::throwaway_postgres::ThrowawayPostgres;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Site {
    _postgres: ThrowawayPostgres,
    state: AppState,
    address: SocketAddr,
    session: String,
}

async fn start_site() -> Site {
    let postgres = tokio::task::spawn_blocking(ThrowawayPostgres::start)
        .await
        .unwrap()
        .expect("throwaway PostgreSQL");
    let pool = connect(&postgres.database_url()).await.expect("connect");
    run_migrations(&pool).await.expect("migrations");
    let state = AppState::new(SiteConfig::compiled().unwrap(), pool);
    execute_owner_command(&state, "site.owner.games_seed")
        .await
        .expect("seed games");
    let session = sign_up(
        &state.pool,
        &state.limits,
        "test",
        SignUpInput {
            email: "player@example.com",
            display_name: "Player",
            password: "a long test password",
        },
    )
    .await
    .expect("sign up")
    .token;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let service = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await });
    Site {
        _postgres: postgres,
        state,
        address,
        session,
    }
}

async fn server_key(site: &Site) -> String {
    let outcome = execute_owner_command(&site.state, "site.owner.server_key_create arena")
        .await
        .expect("key");
    serde_json::to_value(outcome).unwrap()["created"]["server_key"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn connect_server(site: &Site, key: &str, nonce: &str) -> Result<Socket, String> {
    let mut request = format!("ws://{}/api/v1/game/relay?nonce={nonce}", site.address)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {key}").parse().unwrap());
    connect_async(request)
        .await
        .map(|(socket, _)| socket)
        .map_err(|error| error.to_string())
}

async fn next_json(socket: &mut Socket) -> Value {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("a message in time")
            .expect("an open socket")
            .expect("a readable message");
        if let Message::Text(text) = message {
            return serde_json::from_str(&text).expect("JSON");
        }
    }
}

/// One HTTP/1.1 request; returns the whole response text.
async fn http(site_address: SocketAddr, request_head: String, body: String) -> String {
    let mut stream = TcpStream::connect(site_address).await.unwrap();
    let request = format!(
        "{request_head}Host: {site_address}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

fn offer_head(server_id: &str, session: &str) -> String {
    format!(
        "POST /api/v1/relay/{server_id}/rtc HTTP/1.1\r\nContent-Type: application/sdp\r\nCookie: \
         {SESSION_COOKIE}={session}\r\n"
    )
}

#[tokio::test]
async fn an_offer_goes_through_the_server_socket_and_the_offer_file_names_it() {
    let site = start_site().await;
    let key = server_key(&site).await;
    let mut socket = connect_server(&site, &key, &"a".repeat(32)).await.unwrap();
    let registered = next_json(&mut socket).await;
    assert_eq!(registered["type"], "registered");
    let server_id = registered["server_id"].as_str().unwrap().to_string();

    let file = http(
        site.address,
        "GET /builds/arena/retreat-server.json HTTP/1.1\r\n".to_string(),
        String::new(),
    )
    .await;
    assert!(
        file.contains(&format!("{{\"server_id\":\"{server_id}\"}}")),
        "{file}"
    );
    assert!(file.contains("no-store"), "{file}");

    let page = tokio::spawn(http(
        site.address,
        offer_head(&server_id, &site.session),
        "v=0 offer".to_string(),
    ));
    let offer = next_json(&mut socket).await;
    assert_eq!(offer["sdp"], "v=0 offer");
    let answer = json!({"type": "answer", "request_id": offer["request_id"], "sdp": "v=0 answer"});
    socket
        .send(Message::Text(answer.to_string().into()))
        .await
        .unwrap();
    let response = page.await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("v=0 answer"), "{response}");

    // The same server reconnecting keeps its id.
    let mut again = connect_server(&site, &key, &"a".repeat(32)).await.unwrap();
    assert_eq!(next_json(&mut again).await["server_id"], server_id.as_str());
}

#[tokio::test]
async fn offers_need_a_session_and_a_connected_server_and_servers_need_a_key() {
    let site = start_site().await;
    let server_id = "b".repeat(32);
    let signed_out = http(
        site.address,
        offer_head(&server_id, "nobody"),
        "v=0".to_string(),
    )
    .await;
    assert!(signed_out.starts_with("HTTP/1.1 401"), "{signed_out}");
    let gone = http(
        site.address,
        offer_head(&server_id, &site.session),
        "v=0".to_string(),
    )
    .await;
    assert!(gone.starts_with("HTTP/1.1 503"), "{gone}");
    assert!(
        gone.to_ascii_lowercase().contains("retry-after: 1"),
        "{gone}"
    );
    let wrong_type = http(
        site.address,
        format!("POST /api/v1/relay/{server_id}/rtc HTTP/1.1\r\nContent-Type: text/plain\r\n"),
        "v=0".to_string(),
    )
    .await;
    assert!(wrong_type.starts_with("HTTP/1.1 415"), "{wrong_type}");

    let refused = connect_server(&site, &format!("rsk_{}", "0".repeat(64)), &"a".repeat(32)).await;
    assert!(refused.unwrap_err().contains("401"));
    let key = server_key(&site).await;
    assert!(
        connect_server(&site, &key, "short")
            .await
            .unwrap_err()
            .contains("400")
    );
}

#[tokio::test]
async fn a_revoked_key_closes_the_server_at_its_next_offer() {
    let site = start_site().await;
    let key = server_key(&site).await;
    let mut socket = connect_server(&site, &key, &"c".repeat(32)).await.unwrap();
    let server_id = next_json(&mut socket).await["server_id"]
        .as_str()
        .unwrap()
        .to_string();
    execute_owner_command(&site.state, "site.owner.server_key_revoke arena")
        .await
        .expect("revoke");
    let response = http(
        site.address,
        offer_head(&server_id, &site.session),
        "v=0".to_string(),
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 503"), "{response}");
}
