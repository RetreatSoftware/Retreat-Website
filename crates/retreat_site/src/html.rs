//! The page shell every server-rendered page uses: document head, the stylesheets (tokens first) and the
//! site header with the one logo slot. Pages add only their body; they never embed the logo or styles.

use crate::commands::{HOME_COMMAND_ID, page_path_of};
use crate::config::SiteConfig;

/// Where the token and layout stylesheets are served (`app::router`).
pub const TOKENS_CSS_PATH: &str = "/assets/tokens.css";
pub const SITE_CSS_PATH: &str = "/assets/site.css";

/// Escapes text for HTML element content and double-quoted attribute values.
pub fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// A whole HTML document: `page_title` (plain text, escaped here) and `body_html` (already-safe HTML).
pub fn render_page(config: &SiteConfig, page_title: &str, body_html: &str) -> String {
    let platform = escape_html(&config.platform_name);
    let title = escape_html(page_title);
    let header = render_site_header(config);
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title} - {platform}</title>\n\
         <link rel=\"stylesheet\" href=\"{TOKENS_CSS_PATH}\">\n\
         <link rel=\"stylesheet\" href=\"{SITE_CSS_PATH}\">\n</head>\n<body>\n{header}\n\
         <main class=\"site-main\">\n{body_html}\n</main>\n</body>\n</html>\n"
    )
}

/// The site header. Its `.site-logo` link is THE logo slot: the wordmark comes from the
/// `--logo-wordmark` token, and the link dispatches `site.home.open` (its href is that command's page).
pub fn render_site_header(config: &SiteConfig) -> String {
    let platform = escape_html(&config.platform_name);
    let home_path = page_path_of(HOME_COMMAND_ID);
    format!(
        "<header class=\"site-header\"><div class=\"site-header__inner\">\
         <a class=\"site-logo\" href=\"{home_path}\" data-command=\"{HOME_COMMAND_ID}\" aria-label=\"{platform} home\"></a>\
         </div></header>"
    )
}
