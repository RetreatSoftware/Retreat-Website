//! Page bodies. Each page is a pure function from data to HTML and uses only token-styled classes
//! (no inline styles, no raw colors or sizes).

use crate::config::SiteConfig;
use crate::html::{escape_html, render_page};

/// The home page (build step 1): a welcome and a note that the catalog arrives in a later build step.
/// The catalog itself (`site.catalog.open`) is build step 3.
pub fn render_home_page(config: &SiteConfig) -> String {
    let platform = escape_html(&config.platform_name);
    let body = format!(
        "<h1 class=\"page-title\">Welcome to {platform}</h1>\n\
         <p class=\"page-lead\">Play games in your browser, with one account for every game.</p>\n\
         <section class=\"panel\">\n<span class=\"panel__label\">Coming soon</span>\n\
         <p class=\"panel__text\">The game catalog, accounts and player inventories are being built.</p>\n</section>"
    );
    render_page(config, "Home", &body)
}

/// The page for a path no route serves.
pub fn render_not_found_page(config: &SiteConfig, path: &str) -> String {
    let body = format!(
        "<h1 class=\"page-title\">Page not found</h1>\n<p class=\"page-lead\">Nothing is served at {}.</p>",
        escape_html(path)
    );
    render_page(config, "Not found", &body)
}
