//! The connection-setup relay between a browser and a game server (engine migration task N6). Game data never
//! passes here: it flows directly between browser and server over WebRTC. The site only carries the one-time setup.
//!
//! - A game server keeps one outbound WebSocket: `GET /api/v1/game/relay?nonce=<32 hex>` with
//!   `Authorization: Bearer <server key>`. The site answers `{"type":"registered","server_id"}`; the id is derived
//!   from the game and the nonce, so a server that reconnects keeps it.
//! - The game page posts its WebRTC offer to `POST /api/v1/relay/{server_id}/rtc` (`Content-Type:
//!   application/sdp`, signed in). The site sends the server `{"type":"offer","request_id","sdp","timeout_ms"}`,
//!   which answers `{"type":"answer","request_id","sdp"}` or `{"type":"refuse","request_id","status","message"}`.
//! - `GET /builds/<folder>/retreat-server.json` answers `{"server_id"}` while a server of that build's game is
//!   connected (`app::build_file`), else the file on disk.
//!
//! The registry is in this process's memory (one service process, decision D2): with several, the server's socket
//! and the page's request must reach the same one.
//!
//! This module is the registry and the messages; the HTTP handlers are in `relay_http`.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};

use crate::session_tokens::to_hex;

/// How long the page's request waits for the server's answer.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// Offers of one server waiting for an answer at once.
pub const MAX_PENDING_OFFERS: usize = 16;
/// Offers of one account waiting on one server at once: one account cannot take every join slot.
pub const MAX_PENDING_PER_ACCOUNT: usize = 2;
/// Connected servers of one game (a key holder cannot fill the memory with nonces).
pub const MAX_SERVERS_PER_GAME: usize = 64;
/// A larger offer is refused (the engine's `max_offer_bytes`).
pub const MAX_OFFER_BYTES: usize = 16 * 1024;
/// A larger message from a server closes its connection.
pub const MAX_SERVER_MESSAGE_BYTES: usize = 64 * 1024;

/// What the site sends a game server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToServer {
    Registered {
        server_id: String,
    },
    Offer {
        request_id: u64,
        sdp: String,
        timeout_ms: u64,
    },
}

/// What a game server sends the site.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromServer {
    Answer {
        request_id: u64,
        sdp: String,
    },
    Refuse {
        request_id: u64,
        status: u16,
        message: String,
    },
}

/// The server's answer to one offer: the SDP, or why there is none.
pub type OfferReply = Result<String, String>;

/// The id of the server of `game_id` that sent `nonce`: 32 hex digits.
pub fn server_id_of(game_id: i64, nonce: &str) -> String {
    let digest = Sha256::digest(format!("retreat-relay-v1|{game_id}|{nonce}").as_bytes());
    to_hex(&digest[..16])
}

/// A nonce or server id: 32 lowercase hex digits.
pub fn is_relay_id(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug)]
struct Server {
    game_id: i64,
    /// Which registration this is: a replaced connection must not remove its successor.
    generation: u64,
    to_socket: mpsc::Sender<ToServer>,
    /// request id -> (account, who waits for the answer)
    pending: HashMap<u64, (i64, oneshot::Sender<OfferReply>)>,
}

#[derive(Debug, Default)]
struct Servers {
    by_id: HashMap<String, Server>,
    next: u64,
}

/// One connection's registration.
#[derive(Debug)]
pub struct Registration {
    pub server_id: String,
    pub generation: u64,
    /// Messages for this connection; closed when another connection takes the server id.
    pub messages: mpsc::Receiver<ToServer>,
}

/// Why an offer could not be handed to a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferRefusal {
    NotConnected,
    Busy,
}

/// The connected game servers (`AppState::relay`).
#[derive(Debug, Default)]
pub struct RelayRegistry {
    servers: Mutex<Servers>,
}

impl RelayRegistry {
    fn lock(&self) -> MutexGuard<'_, Servers> {
        // A panic while holding it leaves whole entries.
        self.servers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Adds a connection, replacing an earlier one with the same id (its waiting requests fail). `None` when the
    /// game already has `MAX_SERVERS_PER_GAME`.
    pub fn register(&self, game_id: i64, server_id: &str) -> Option<Registration> {
        let mut servers = self.lock();
        if !servers.by_id.contains_key(server_id)
            && servers
                .by_id
                .values()
                .filter(|server| server.game_id == game_id)
                .count()
                >= MAX_SERVERS_PER_GAME
        {
            return None;
        }
        servers.next += 1;
        let generation = servers.next;
        // Room for the registration message and every waiting offer.
        let (to_socket, messages) = mpsc::channel(MAX_PENDING_OFFERS + 1);
        servers.by_id.insert(
            server_id.to_string(),
            Server {
                game_id,
                generation,
                to_socket,
                pending: HashMap::new(),
            },
        );
        Some(Registration {
            server_id: server_id.to_string(),
            generation,
            messages,
        })
    }

    /// Removes a connection unless a newer one holds the id.
    pub fn unregister(&self, server_id: &str, generation: u64) {
        let mut servers = self.lock();
        if servers
            .by_id
            .get(server_id)
            .is_some_and(|server| server.generation == generation)
        {
            servers.by_id.remove(server_id);
        }
    }

    /// Queues an offer for a server; the receiver gets its answer, or closes if the server goes away.
    pub fn offer(
        &self,
        server_id: &str,
        account_id: i64,
        sdp: String,
    ) -> Result<(u64, oneshot::Receiver<OfferReply>), OfferRefusal> {
        let mut servers = self.lock();
        servers.next += 1;
        let request_id = servers.next;
        let server = servers
            .by_id
            .get_mut(server_id)
            .ok_or(OfferRefusal::NotConnected)?;
        // Requests that stopped waiting no longer count.
        server.pending.retain(|_, (_, reply)| !reply.is_closed());
        let own = server
            .pending
            .values()
            .filter(|(account, _)| *account == account_id)
            .count();
        if server.pending.len() >= MAX_PENDING_OFFERS || own >= MAX_PENDING_PER_ACCOUNT {
            return Err(OfferRefusal::Busy);
        }
        let (reply, answer) = oneshot::channel();
        server
            .to_socket
            .try_send(ToServer::Offer {
                request_id,
                sdp,
                timeout_ms: ANSWER_TIMEOUT.as_millis() as u64,
            })
            .map_err(|_| OfferRefusal::Busy)?;
        server.pending.insert(request_id, (account_id, reply));
        Ok((request_id, answer))
    }

    /// Hands a server's message to the request waiting for it (nothing happens when it gave up).
    pub fn answer(&self, server_id: &str, generation: u64, message: FromServer) {
        let (request_id, reply) = match message {
            FromServer::Answer { request_id, sdp } => (request_id, Ok(sdp)),
            FromServer::Refuse {
                request_id,
                message,
                ..
            } => (request_id, Err(message)),
        };
        let mut servers = self.lock();
        let waiting = servers
            .by_id
            .get_mut(server_id)
            .filter(|server| server.generation == generation)
            .and_then(|server| server.pending.remove(&request_id));
        if let Some((_, waiting)) = waiting {
            let _ = waiting.send(reply);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lock().by_id.is_empty()
    }

    /// The server of one of these games that registered last.
    pub fn newest_server_of(&self, game_ids: &[i64]) -> Option<String> {
        self.lock()
            .by_id
            .iter()
            .filter(|(_, server)| game_ids.contains(&server.game_id))
            .max_by_key(|(_, server)| server.generation)
            .map(|(id, _)| id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_keeps_its_id_and_games_cannot_share_one() {
        let nonce = "0".repeat(32);
        assert_eq!(server_id_of(1, &nonce), server_id_of(1, &nonce));
        assert_ne!(server_id_of(1, &nonce), server_id_of(2, &nonce));
        assert!(is_relay_id(&server_id_of(1, &nonce)));
        assert!(!is_relay_id("../x"));
        assert!(!is_relay_id(&"A".repeat(32)));
    }

    #[tokio::test]
    async fn an_offer_reaches_the_server_and_its_answer_comes_back() {
        let relay = RelayRegistry::default();
        let mut server = relay.register(1, "a").unwrap();
        let (request_id, answer) = relay.offer("a", 1, "offer".to_string()).unwrap();
        assert!(matches!(
            server.messages.recv().await,
            Some(ToServer::Offer { .. })
        ));
        relay.answer(
            "a",
            server.generation,
            FromServer::Answer {
                request_id,
                sdp: "answer".to_string(),
            },
        );
        assert_eq!(answer.await.unwrap(), Ok("answer".to_string()));
    }

    #[tokio::test]
    async fn a_replacement_fails_waiting_offers_and_survives_the_old_unregister() {
        let relay = RelayRegistry::default();
        let old = relay.register(1, "a").unwrap();
        let (_, answer) = relay.offer("a", 1, "offer".to_string()).unwrap();
        let new = relay.register(1, "a").unwrap();
        assert!(answer.await.is_err());
        relay.unregister("a", old.generation);
        assert_eq!(relay.newest_server_of(&[1]), Some("a".to_string()));
        relay.unregister("a", new.generation);
        assert!(relay.is_empty());
        assert_eq!(
            relay.offer("a", 1, String::new()).unwrap_err(),
            OfferRefusal::NotConnected
        );
    }

    #[test]
    fn waiting_offers_are_capped() {
        let relay = RelayRegistry::default();
        let _server = relay.register(1, "a").unwrap();
        let waiting: Vec<_> = (0..MAX_PENDING_OFFERS)
            .map(|index| relay.offer("a", index as i64, String::new()).unwrap())
            .collect();
        assert_eq!(
            relay.offer("a", 99, String::new()).unwrap_err(),
            OfferRefusal::Busy
        );
        drop(waiting);
        let _fresh = relay.register(1, "a").unwrap();
        let own: Vec<_> = (0..MAX_PENDING_PER_ACCOUNT)
            .map(|_| relay.offer("a", 7, String::new()).unwrap())
            .collect();
        assert!(relay.offer("a", 7, String::new()).is_err());
        assert!(relay.offer("a", 8, String::new()).is_ok());
        drop(own);
    }

    #[test]
    fn the_newest_server_of_a_game_is_offered() {
        let relay = RelayRegistry::default();
        let _first = relay.register(1, "a").unwrap();
        let _second = relay.register(1, "b").unwrap();
        let _other = relay.register(2, "c").unwrap();
        assert_eq!(relay.newest_server_of(&[1]), Some("b".to_string()));
        assert_eq!(relay.newest_server_of(&[3]), None);
    }
}
