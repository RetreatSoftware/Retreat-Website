//! Pure rules for item types and items (build step 5, WEBSITE_SPEC.md sections 3, 5.2, 6; decision D4):
//! the shapes a game server may send, the schema-version rule of type declarations, the item states and
//! which writes each state allows, and every refusal code of the item API. `items.rs` applies them against
//! PostgreSQL; `app::status_of_error` maps the codes to HTTP statuses.
//!
//! Grant needs the type to be **declared by this game**; `tradable` is stored on the type and governs only
//! listing (build step 6). Non-tradable items exist (a quest key, a consumable): spec section 6 refuses to
//! list them, so they must be grantable (orchestrator decision 2026-12-09, Retreat-Website/CLAUDE.md).

use std::collections::BTreeSet;

use crate::commands::CommandError;
use crate::player_ids::{PLAYER_ID_BYTES, PLAYER_ID_PREFIX};

pub const ERROR_INVALID_ITEM_REQUEST: &str = "invalid_item_request";
pub const ERROR_SCHEMA_VERSION_NOT_INCREASED: &str = "schema_version_not_increased";
pub const ERROR_ITEM_TYPE_NOT_DECLARED: &str = "item_type_not_declared";
pub const ERROR_PLAYER_UNKNOWN: &str = "player_unknown";
pub const ERROR_ITEM_NOT_FOUND: &str = "item_not_found";
pub const ERROR_ITEM_NOT_OWNED: &str = "item_not_owned";
pub const ERROR_ITEM_LISTED: &str = "item_listed";
pub const ERROR_ITEM_CONSUMED: &str = "item_consumed";
pub const ERROR_IDEMPOTENCY_KEY_REUSED: &str = "idempotency_key_reused";

pub const TYPE_KEY_MAX_CHARS: usize = 40;
pub const TYPE_NAME_MAX_CHARS: usize = 60;
/// At most this many types in one declaration call.
pub const TYPES_PER_DECLARATION_MAX: usize = 200;
pub const IDEMPOTENCY_KEY_MAX_CHARS: usize = 128;
/// `attributes` serialized as compact JSON: at most this many bytes (the database checks it too).
pub const ATTRIBUTES_MAX_BYTES: usize = 4096;

/// The `item_event.kind` of a grant and of a consume (the idempotency scope of each write).
pub const EVENT_GRANTED: &str = "granted";
pub const EVENT_CONSUMED: &str = "consumed";

fn item_error(code: &'static str, message: impl Into<String>) -> CommandError {
    CommandError {
        code,
        message: message.into(),
    }
}

fn invalid_request(message: impl Into<String>) -> CommandError {
    item_error(ERROR_INVALID_ITEM_REQUEST, message)
}

/// An item's state (`item.state`). `Listed` is set only by the marketplace (build step 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemState {
    Owned,
    Listed,
    Consumed,
}

impl ItemState {
    pub const ALL: [ItemState; 3] = [ItemState::Owned, ItemState::Listed, ItemState::Consumed];

    pub fn as_str(self) -> &'static str {
        match self {
            ItemState::Owned => "owned",
            ItemState::Listed => "listed",
            ItemState::Consumed => "consumed",
        }
    }

    pub fn parse(text: &str) -> Option<ItemState> {
        ItemState::ALL
            .into_iter()
            .find(|state| state.as_str() == text)
    }

    /// The label the inventory shows.
    pub fn label(self) -> &'static str {
        match self {
            ItemState::Owned => "Owned",
            ItemState::Listed => "Listed",
            ItemState::Consumed => "Consumed",
        }
    }

    /// True when the game may use the item now: owned only. A listed item is in escrow (spec section 6) and
    /// the game sees it as unavailable; a consumed one is gone.
    pub fn is_usable_in_game(self) -> bool {
        self == ItemState::Owned
    }

    /// True for the states `GET /game/items` and the inventory show: what the player has (owned or
    /// listed). Consumed items are history, not possessions.
    pub fn is_held(self) -> bool {
        self != ItemState::Consumed
    }
}

/// A type key: a lowercase letter, then lowercase letters, digits or `_`; at most 40 characters.
pub fn validate_type_key(type_key: &str) -> Result<(), CommandError> {
    let mut chars = type_key.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if first_ok && rest_ok && type_key.len() <= TYPE_KEY_MAX_CHARS {
        Ok(())
    } else {
        Err(invalid_request(format!(
            "type_key `{type_key}` must start with a lowercase letter and use only lowercase letters, digits and _ \
             (at most {TYPE_KEY_MAX_CHARS} characters), e.g. `iron_sword`"
        )))
    }
}

/// A type name: trimmed, 1-60 characters. Returns the trimmed name.
pub fn validate_type_name(name: &str) -> Result<String, CommandError> {
    let trimmed = name.trim();
    let count = trimmed.chars().count();
    if (1..=TYPE_NAME_MAX_CHARS).contains(&count) && !trimmed.chars().any(char::is_control) {
        Ok(trimmed.to_string())
    } else {
        Err(invalid_request(format!(
            "item type name `{name}` must have 1-{TYPE_NAME_MAX_CHARS} characters and no control characters"
        )))
    }
}

/// The shape `player_ids::derive_player_id` makes: `p_` + 32 lowercase hex characters.
pub fn validate_player_id(player_id: &str) -> Result<(), CommandError> {
    let ok = player_id.strip_prefix(PLAYER_ID_PREFIX).is_some_and(|hex| {
        hex.len() == 2 * PLAYER_ID_BYTES
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    });
    if ok {
        Ok(())
    } else {
        Err(invalid_request(format!(
            "player_id `{player_id}` is not a player id; send the `player_id` that `POST /api/v1/game/verify-token` \
             answered for this player (`p_` + 32 hex characters)"
        )))
    }
}

/// An idempotency key: 1-128 characters, no control characters. One key names one write; a retry of the
/// same write sends the same key.
pub fn validate_idempotency_key(key: &str) -> Result<(), CommandError> {
    let count = key.chars().count();
    if (1..=IDEMPOTENCY_KEY_MAX_CHARS).contains(&count) && !key.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(invalid_request(format!(
            "idempotency_key must have 1-{IDEMPOTENCY_KEY_MAX_CHARS} characters and no control characters; send a \
             key that names this one write (e.g. `drop-<match id>-<n>`) and resend the same key on a retry"
        )))
    }
}

/// The attributes of a grant (decision D4): a JSON object of at most 4096 bytes. Absent means `{}`.
/// Returns the compact JSON text that is stored.
pub fn validate_attributes(attributes: Option<&serde_json::Value>) -> Result<String, CommandError> {
    let value = match attributes {
        None | Some(serde_json::Value::Null) => return Ok("{}".to_string()),
        Some(value) => value,
    };
    if !value.is_object() {
        return Err(invalid_request(
            "attributes must be a JSON object such as {\"damage\": 12}; leave it out for none",
        ));
    }
    let text = value.to_string();
    if text.len() > ATTRIBUTES_MAX_BYTES {
        return Err(invalid_request(format!(
            "attributes are {} bytes as JSON; at most {ATTRIBUTES_MAX_BYTES} are allowed. Keep only what the item \
             needs to be shown and used",
            text.len()
        )));
    }
    Ok(text)
}

/// One type of a declaration call, as the game sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredType {
    pub type_key: String,
    pub name: String,
    pub tradable: bool,
}

/// What the platform has stored for a type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredType {
    pub name: String,
    pub tradable: bool,
    pub schema_version: i64,
}

/// What a declaration does to one type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeChange {
    /// New type.
    Insert,
    /// Known type, higher schema version: name and tradable are replaced.
    Update,
    /// The same version with the same content: a retried declaration (idempotent, nothing changes).
    Unchanged,
}

/// Checks the whole declaration (version, count, keys, names, no duplicate keys) and returns the types with
/// trimmed names.
pub fn validate_declaration(
    schema_version: i64,
    types: &[DeclaredType],
) -> Result<Vec<DeclaredType>, CommandError> {
    if schema_version < 1 {
        return Err(invalid_request(format!(
            "schema_version must be 1 or more, got {schema_version}"
        )));
    }
    if types.is_empty() || types.len() > TYPES_PER_DECLARATION_MAX {
        return Err(invalid_request(format!(
            "types must list 1-{TYPES_PER_DECLARATION_MAX} item types, got {}",
            types.len()
        )));
    }
    let mut seen = BTreeSet::new();
    let mut checked = Vec::with_capacity(types.len());
    for declared in types {
        validate_type_key(&declared.type_key)?;
        if !seen.insert(declared.type_key.as_str()) {
            return Err(invalid_request(format!(
                "type_key `{}` appears twice in one declaration; list each type once",
                declared.type_key
            )));
        }
        checked.push(DeclaredType {
            type_key: declared.type_key.clone(),
            name: validate_type_name(&declared.name)?,
            tradable: declared.tradable,
        });
    }
    Ok(checked)
}

/// The schema-version rule for one type: a new type is inserted; a known type changes only with a higher
/// version; the same version with the same content is a retry (unchanged); anything else is refused.
pub fn plan_type_declaration(
    stored: Option<&StoredType>,
    schema_version: i64,
    declared: &DeclaredType,
) -> Result<TypeChange, CommandError> {
    let Some(stored) = stored else {
        return Ok(TypeChange::Insert);
    };
    if schema_version > stored.schema_version {
        return Ok(TypeChange::Update);
    }
    if schema_version == stored.schema_version
        && stored.name == declared.name
        && stored.tradable == declared.tradable
    {
        return Ok(TypeChange::Unchanged);
    }
    Err(item_error(
        ERROR_SCHEMA_VERSION_NOT_INCREASED,
        format!(
            "item type `{}` is at schema_version {}; a change needs a higher schema_version (got {schema_version}). \
             Resend the declaration with schema_version {} or more",
            declared.type_key,
            stored.schema_version,
            stored.schema_version + 1
        ),
    ))
}

/// What a consume needs to know about the item, read under a row lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemFacts {
    pub game_id: i64,
    pub owner_account: i64,
    pub state: ItemState,
}

/// The consume rule: the item belongs to the calling game and to the player's account, and is owned (not
/// listed, not consumed). An item of another game answers `item_not_found`, so a game learns nothing about
/// other games' items.
pub fn check_consume(
    item_id: i64,
    item: Option<ItemFacts>,
    calling_game_id: i64,
    player_account_id: i64,
) -> Result<(), CommandError> {
    let item = match item {
        Some(item) if item.game_id == calling_game_id => item,
        _ => return Err(item_not_found_error(item_id)),
    };
    if item.owner_account != player_account_id {
        return Err(item_error(
            ERROR_ITEM_NOT_OWNED,
            format!(
                "item {item_id} is not owned by this player; a game can only consume an item the player holds \
                 (`GET /api/v1/game/items?player=<player_id>` lists them)"
            ),
        ));
    }
    match item.state {
        ItemState::Owned => Ok(()),
        ItemState::Listed => Err(item_error(
            ERROR_ITEM_LISTED,
            format!(
                "item {item_id} is listed on the marketplace and cannot be used until the player cancels the \
                 listing; treat it as unavailable"
            ),
        )),
        ItemState::Consumed => Err(item_error(
            ERROR_ITEM_CONSUMED,
            format!(
                "item {item_id} was already consumed; to retry a consume after a lost answer, resend the same \
                 idempotency_key"
            ),
        )),
    }
}

pub fn item_not_found_error(item_id: i64) -> CommandError {
    item_error(
        ERROR_ITEM_NOT_FOUND,
        format!("no item {item_id} of this game; use an item_id that this game granted"),
    )
}

pub fn item_type_not_declared_error(type_key: &str) -> CommandError {
    item_error(
        ERROR_ITEM_TYPE_NOT_DECLARED,
        format!(
            "item type `{type_key}` is not declared by this game; declare it first with \
             `POST /api/v1/game/item-types`"
        ),
    )
}

pub fn player_unknown_error(player_id: &str) -> CommandError {
    item_error(
        ERROR_PLAYER_UNKNOWN,
        format!(
            "player `{player_id}` has not played this game; a game addresses only players whose play token it \
             verified (`POST /api/v1/game/verify-token`)"
        ),
    )
}

pub fn idempotency_key_reused_error(key: &str, write: &str) -> CommandError {
    item_error(
        ERROR_IDEMPOTENCY_KEY_REUSED,
        format!(
            "idempotency_key `{key}` was already used for a different {write}; a key names one write. Send a new \
             key for a new {write}"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(type_key: &str, name: &str, tradable: bool) -> DeclaredType {
        DeclaredType {
            type_key: type_key.to_string(),
            name: name.to_string(),
            tradable,
        }
    }

    fn stored(name: &str, tradable: bool, version: i64) -> StoredType {
        StoredType {
            name: name.to_string(),
            tradable,
            schema_version: version,
        }
    }

    #[test]
    fn schema_version_must_increase_for_a_change() {
        let sword = declared("iron_sword", "Iron Sword", true);
        assert_eq!(
            plan_type_declaration(None, 1, &sword),
            Ok(TypeChange::Insert)
        );
        let at_one = stored("Iron Sword", true, 1);
        assert_eq!(
            plan_type_declaration(Some(&at_one), 2, &sword),
            Ok(TypeChange::Update)
        );
        assert_eq!(
            plan_type_declaration(Some(&at_one), 1, &sword),
            Ok(TypeChange::Unchanged),
            "the same declaration retried changes nothing"
        );
        let renamed = declared("iron_sword", "Rusty Sword", true);
        assert_eq!(
            plan_type_declaration(Some(&at_one), 1, &renamed)
                .unwrap_err()
                .code,
            ERROR_SCHEMA_VERSION_NOT_INCREASED
        );
        let untradable = declared("iron_sword", "Iron Sword", false);
        assert_eq!(
            plan_type_declaration(Some(&at_one), 1, &untradable)
                .unwrap_err()
                .code,
            ERROR_SCHEMA_VERSION_NOT_INCREASED
        );
        let at_three = stored("Iron Sword", true, 3);
        let error = plan_type_declaration(Some(&at_three), 2, &sword).unwrap_err();
        assert_eq!(error.code, ERROR_SCHEMA_VERSION_NOT_INCREASED);
        assert!(
            error.message.contains("schema_version 4"),
            "{}",
            error.message
        );
    }

    #[test]
    fn declarations_check_version_count_keys_names_and_duplicates() {
        let ok = validate_declaration(1, &[declared("gem", "  Red Gem ", false)]).unwrap();
        assert_eq!(ok[0].name, "Red Gem");
        assert!(validate_declaration(0, &[declared("gem", "Gem", true)]).is_err());
        assert!(validate_declaration(1, &[]).is_err());
        let too_many: Vec<DeclaredType> = (0..=TYPES_PER_DECLARATION_MAX)
            .map(|n| declared(&format!("t{n}"), "T", true))
            .collect();
        assert!(validate_declaration(1, &too_many).is_err());
        let twice = [declared("gem", "Gem", true), declared("gem", "Gem 2", true)];
        assert!(
            validate_declaration(1, &twice)
                .unwrap_err()
                .message
                .contains("twice")
        );
        for bad_key in ["", "Gem", "1gem", "gem-red", "gem red", &"g".repeat(41)] {
            assert_eq!(
                validate_type_key(bad_key).unwrap_err().code,
                ERROR_INVALID_ITEM_REQUEST,
                "{bad_key}"
            );
        }
        assert!(validate_type_key("iron_sword_2").is_ok());
        assert!(validate_type_name("   ").is_err());
        assert!(validate_type_name(&"n".repeat(61)).is_err());
        assert!(validate_type_name("bad\nname").is_err());
    }

    #[test]
    fn player_ids_idempotency_keys_and_attributes_are_checked() {
        assert!(validate_player_id(&format!("p_{}", "0a".repeat(16))).is_ok());
        for bad in ["", "p_", "p_xyz", &format!("p_{}", "A".repeat(32)), "42"] {
            assert!(validate_player_id(bad).is_err(), "{bad}");
        }
        assert!(validate_idempotency_key("drop-1").is_ok());
        assert!(validate_idempotency_key("").is_err());
        assert!(validate_idempotency_key(&"k".repeat(129)).is_err());
        assert!(validate_idempotency_key("a\tb").is_err());

        assert_eq!(validate_attributes(None).unwrap(), "{}");
        assert_eq!(
            validate_attributes(Some(&serde_json::Value::Null)).unwrap(),
            "{}"
        );
        let attributes = serde_json::json!({"damage": 12, "color": "red"});
        assert_eq!(
            validate_attributes(Some(&attributes)).unwrap(),
            attributes.to_string()
        );
        for bad in [
            serde_json::json!([1]),
            serde_json::json!("x"),
            serde_json::json!(3),
        ] {
            assert!(validate_attributes(Some(&bad)).is_err(), "{bad}");
        }
        let big = serde_json::json!({ "text": "x".repeat(ATTRIBUTES_MAX_BYTES) });
        assert!(validate_attributes(Some(&big)).is_err());
    }

    #[test]
    fn item_states_round_trip_and_say_what_the_game_may_use() {
        for state in ItemState::ALL {
            assert_eq!(ItemState::parse(state.as_str()), Some(state));
        }
        assert_eq!(ItemState::parse("sold"), None);
        assert!(ItemState::Owned.is_usable_in_game());
        assert!(!ItemState::Listed.is_usable_in_game());
        assert!(!ItemState::Consumed.is_usable_in_game());
        assert!(ItemState::Owned.is_held() && ItemState::Listed.is_held());
        assert!(!ItemState::Consumed.is_held());
    }

    #[test]
    fn consume_needs_this_game_this_player_and_an_owned_item() {
        let owned = ItemFacts {
            game_id: 1,
            owner_account: 10,
            state: ItemState::Owned,
        };
        assert_eq!(check_consume(5, Some(owned), 1, 10), Ok(()));
        assert_eq!(
            check_consume(5, None, 1, 10).unwrap_err().code,
            ERROR_ITEM_NOT_FOUND
        );
        assert_eq!(
            check_consume(5, Some(owned), 2, 10).unwrap_err().code,
            ERROR_ITEM_NOT_FOUND,
            "another game's item is not found, never revealed"
        );
        assert_eq!(
            check_consume(5, Some(owned), 1, 11).unwrap_err().code,
            ERROR_ITEM_NOT_OWNED
        );
        let listed = ItemFacts {
            state: ItemState::Listed,
            ..owned
        };
        assert_eq!(
            check_consume(5, Some(listed), 1, 10).unwrap_err().code,
            ERROR_ITEM_LISTED
        );
        let consumed = ItemFacts {
            state: ItemState::Consumed,
            ..owned
        };
        assert_eq!(
            check_consume(5, Some(consumed), 1, 10).unwrap_err().code,
            ERROR_ITEM_CONSUMED
        );
    }
}
