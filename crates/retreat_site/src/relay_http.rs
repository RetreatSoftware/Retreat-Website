//! The HTTP side of the connection-setup relay (`relay.rs`): the game server's WebSocket and the page's offer.

use std::time::Duration;

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use sqlx::Row;
use tokio::time::Instant;

use crate::account_rules::ERROR_DATABASE;
use crate::accounts::signed_in_account;
use crate::app::{AppState, RequestContext, status_of_error};
use crate::commands::CommandError;
use crate::game_access::authenticate_server_key;
use crate::rate_limit::lock;
use crate::relay::{
    ANSWER_TIMEOUT, FromServer, MAX_OFFER_BYTES, MAX_SERVER_MESSAGE_BYTES, OfferRefusal,
    Registration, ToServer, is_relay_id, server_id_of,
};

pub const RELAY_SERVER_PATH: &str = "/api/v1/game/relay";
pub const RELAY_OFFER_ROUTE: &str = "/api/v1/relay/{server_id}/rtc";

/// The site pings a server this often (and checks its key again).
const PING_INTERVAL: Duration = Duration::from_secs(20);
/// A server silent this long is gone.
const SILENCE_LIMIT: Duration = Duration::from_secs(60);

#[derive(Debug, Deserialize)]
pub struct RelayQuery {
    #[serde(default)]
    nonce: String,
}

fn refusal(status: StatusCode, code: &'static str, message: &str) -> Response {
    let mut response = (
        status,
        Json(serde_json::json!({ "error": { "code": code, "message": message } })),
    )
        .into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn refused_by(error: CommandError) -> Response {
    refusal(status_of_error(error.code), error.code, &error.message)
}

/// A refusal the page should try again in `seconds`.
fn later(status: StatusCode, code: &'static str, message: &str, seconds: u64) -> Response {
    let mut response = refusal(status, code, message);
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from(seconds));
    response
}

/// `GET /api/v1/game/relay?nonce=`: the game server's connection. The key is checked before the upgrade.
pub async fn server_socket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<RelayQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let key = headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(crate::server_keys::bearer_key)
        .map(str::to_string);
    let game_id = match authenticate_server_key(&state.pool, key.as_deref()).await {
        Ok(game_id) => game_id,
        Err(error) => return refused_by(error),
    };
    if !is_relay_id(&query.nonce) {
        return refusal(
            StatusCode::BAD_REQUEST,
            "invalid_nonce",
            "nonce must be 32 lowercase hex digits",
        );
    }
    let server_id = server_id_of(game_id, &query.nonce);
    let key = key.unwrap_or_default();
    upgrade
        .max_message_size(MAX_SERVER_MESSAGE_BYTES)
        .on_upgrade(move |socket| async move {
            let Some(registration) = state.relay.register(game_id, &server_id) else {
                eprintln!("relay: game {game_id} has too many connected servers");
                return;
            };
            let generation = registration.generation;
            println!("relay: server {server_id} of game {game_id} connected");
            serve_socket(&state, socket, registration, &key).await;
            state.relay.unregister(&server_id, generation);
            println!("relay: server {server_id} of game {game_id} disconnected");
        })
}

/// False when the key was revoked or is no longer a key. A database that cannot answer keeps the server.
async fn key_still_valid(state: &AppState, key: &str) -> bool {
    match authenticate_server_key(&state.pool, Some(key)).await {
        Ok(_) => true,
        Err(error) => error.code == ERROR_DATABASE,
    }
}

async fn send_message(socket: &mut WebSocket, message: &ToServer) -> bool {
    let Ok(text) = serde_json::to_string(message) else {
        return false;
    };
    socket.send(Message::Text(text.into())).await.is_ok()
}

async fn serve_socket(
    state: &AppState,
    mut socket: WebSocket,
    mut registration: Registration,
    key: &str,
) {
    let registered = ToServer::Registered {
        server_id: registration.server_id.clone(),
    };
    if !send_message(&mut socket, &registered).await {
        return;
    }
    let mut heard = Instant::now();
    let mut ping = tokio::time::interval(PING_INTERVAL);
    loop {
        tokio::select! {
            message = registration.messages.recv() => {
                // Closed: another connection took the server id.
                let Some(message) = message else { break };
                if !key_still_valid(state, key).await || !send_message(&mut socket, &message).await {
                    break;
                }
            }
            received = socket.recv() => {
                let Some(Ok(received)) = received else { break };
                heard = Instant::now();
                match received {
                    Message::Text(text) => {
                        let Ok(message) = serde_json::from_str::<FromServer>(&text) else { break };
                        state.relay.answer(&registration.server_id, registration.generation, message);
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENCE_LIMIT
                    || !key_still_valid(state, key).await
                    || socket.send(Message::Ping(Default::default())).await.is_err()
                {
                    break;
                }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

/// `POST /api/v1/relay/{server_id}/rtc`: a signed-in page's WebRTC offer. Its content type is not a "simple" one,
/// so another site's page cannot post it (no preflight is granted).
pub async fn offer(
    State(state): State<AppState>,
    context: RequestContext,
    Path(server_id): Path<String>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    if content_type != Some("application/sdp") {
        return refusal(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "invalid_offer",
            "send the offer as Content-Type: application/sdp",
        );
    }
    if body.is_empty() || body.len() > MAX_OFFER_BYTES {
        return refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_offer",
            "the offer must have 1 to 16384 bytes",
        );
    }
    let account = match signed_in_account(&state.pool, context.session_token.as_deref()).await {
        Ok(Some(account)) => account,
        Ok(None) => return refused_by(crate::account_rules::not_signed_in_error()),
        Err(error) => return refused_by(error),
    };
    let limited = lock(&state.game_limits.relay_per_account)
        .check_and_record(&account.id.to_string(), state.game_limits.now_secs());
    if let Err(seconds) = limited {
        return later(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_attempts",
            "too many connection attempts",
            seconds,
        );
    }
    let waiting = match state.relay.offer(&server_id, account.id, body) {
        Ok((_, waiting)) => waiting,
        Err(why) => {
            let message = match why {
                OfferRefusal::NotConnected => "the game server is not connected to the site",
                OfferRefusal::Busy => "the game server is busy with other joins",
            };
            return later(
                StatusCode::SERVICE_UNAVAILABLE,
                "relay_unavailable",
                message,
                1,
            );
        }
    };
    match tokio::time::timeout(ANSWER_TIMEOUT, waiting).await {
        Ok(Ok(Ok(answer))) => (
            [
                (CONTENT_TYPE, "application/sdp"),
                (CACHE_CONTROL, "no-store"),
            ],
            answer,
        )
            .into_response(),
        Ok(Ok(Err(message))) => later(
            StatusCode::SERVICE_UNAVAILABLE,
            "relay_unavailable",
            &message,
            1,
        ),
        Ok(Err(_)) => later(
            StatusCode::SERVICE_UNAVAILABLE,
            "relay_unavailable",
            "the game server's connection to the site was lost",
            1,
        ),
        Err(_) => refusal(
            StatusCode::GATEWAY_TIMEOUT,
            "relay_timeout",
            "the game server did not answer in time",
        ),
    }
}

/// The offer for the build in `folder` (`/builds/<folder>/retreat-server.json`) while a server of its game is
/// connected to the relay.
pub async fn connected_server_offer(state: &AppState, folder: &str) -> Option<String> {
    if state.relay.is_empty() {
        return None;
    }
    let rows = sqlx::query("SELECT id FROM game WHERE starts_with(build_url, $1)")
        .bind(format!("/builds/{folder}/"))
        .fetch_all(&state.pool)
        .await
        .ok()?;
    let games: Vec<i64> = rows.iter().map(|row| row.get(0)).collect();
    let server_id = state.relay.newest_server_of(&games)?;
    Some(format!("{{\"server_id\":\"{server_id}\"}}"))
}
