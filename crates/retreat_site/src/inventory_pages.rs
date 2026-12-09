//! The inventory page (build step 5): the signed-in account's items grouped by game, each with its state
//! (owned or listed), whether its game lets it be traded, and its attributes. A pure function from data to
//! HTML, token-styled classes only. Consumed items are not shown (they are history, not possessions).
//!
//! Left out on purpose (build step 6, no placeholder): "List for sale".

use crate::commands::{CATALOG_COMMAND_ID, CATALOG_PATH, GAME_OPEN_COMMAND_ID, game_page_path};
use crate::config::SiteConfig;
use crate::html::{PageViewer, escape_html, render_page};
use crate::items::{InventoryGame, InventoryItem, InventoryView};

/// An attribute value as text: a string as is, anything else as compact JSON.
pub fn attribute_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn render_attributes(attributes: &serde_json::Value) -> String {
    let Some(object) = attributes.as_object().filter(|object| !object.is_empty()) else {
        return String::new();
    };
    let rows: String = object
        .iter()
        .map(|(name, value)| {
            format!(
                "<div class=\"item-attributes__row\"><dt class=\"item-attributes__name\">{}</dt>\
                 <dd class=\"item-attributes__value\">{}</dd></div>",
                escape_html(name),
                escape_html(&attribute_text(value))
            )
        })
        .collect();
    format!("<dl class=\"item-attributes\">{rows}</dl>")
}

fn render_item_card(item: &InventoryItem) -> String {
    let state = item.state;
    let tradable = if item.tradable {
        "<li class=\"item-chip\" data-item-tradable=\"true\">Tradable</li>"
    } else {
        "<li class=\"item-chip\" data-item-tradable=\"false\">Not tradable</li>"
    };
    format!(
        "<li class=\"item-card\" data-item-id=\"{id}\" data-item-state=\"{state_key}\">\
         <p class=\"item-card__name\">{name}</p>\
         <ul class=\"item-chips\" aria-label=\"State\">\
         <li class=\"item-chip item-chip--{state_key}\">{state_label}</li>{tradable}</ul>{attributes}</li>",
        id = item.item_id,
        state_key = state.as_str(),
        state_label = state.label(),
        name = escape_html(&item.type_name),
        attributes = render_attributes(&item.attributes),
    )
}

fn render_game_group(game: &InventoryGame) -> String {
    let title = escape_html(&game.title);
    let heading = if game.published {
        format!(
            "<a class=\"inventory-game__link\" href=\"{path}\" data-command=\"{GAME_OPEN_COMMAND_ID}\" data-command-args=\"{slug}\">{title}</a>",
            path = escape_html(&game_page_path(&game.slug)),
            slug = escape_html(&game.slug),
        )
    } else {
        title
    };
    let count = game.items.len();
    let cards: String = game.items.iter().map(render_item_card).collect();
    format!(
        "<section class=\"inventory-game\" data-inventory-game=\"{slug}\">\
         <h2 class=\"section-title inventory-game__title\">{heading}\
         <span class=\"inventory-game__count\">{count} {items}</span></h2>\
         <ul class=\"item-grid\">{cards}</ul></section>",
        slug = escape_html(&game.slug),
        items = if count == 1 { "item" } else { "items" },
    )
}

/// The inventory page of the signed-in account.
pub fn render_inventory_page(
    config: &SiteConfig,
    viewer: &PageViewer,
    view: &InventoryView,
) -> String {
    let content = if view.games.is_empty() {
        format!(
            "<p class=\"page-lead\" data-inventory-empty>No items yet. Items you get while playing appear here. \
             <a href=\"{CATALOG_PATH}\" data-command=\"{CATALOG_COMMAND_ID}\">Find a game</a>.</p>"
        )
    } else {
        view.games.iter().map(render_game_group).collect()
    };
    let body = format!(
        "<h1 class=\"page-title\">Inventory</h1>\n\
         <p class=\"page-lead\">Items you got in games, grouped by game. The platform keeps the record of who owns \
         each item; an item works in its own game.</p>\n{content}"
    );
    render_page(config, viewer, "Inventory", &body)
}
