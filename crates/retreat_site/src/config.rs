//! Site-wide names. THE one source is `config/site.toml` at the repository root, compiled in here;
//! nothing else in the code repeats the platform or currency name.

use serde::Deserialize;

/// The text of `config/site.toml`, compiled into the binary.
pub const SITE_CONFIG_TOML: &str = include_str!("../../../config/site.toml");

/// The site-wide names (WEBSITE_SPEC.md section 3, decision D3).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteConfig {
    /// The platform's name, e.g. in page titles ("Retreat").
    pub platform_name: String,
    /// The currency's name, shown next to every amount ("RET"). Unused before build step 4 (wallet).
    pub currency_name: String,
}

impl SiteConfig {
    /// Reads a config from TOML text. The error names the file and what to fix.
    pub fn from_toml(text: &str) -> Result<SiteConfig, String> {
        let config: SiteConfig = toml::from_str(text)
            .map_err(|error| format!("config/site.toml is not valid: {error}. Fix the file; every key is described in it."))?;
        if config.platform_name.trim().is_empty() {
            return Err(
                "config/site.toml: platform_name is empty; set the platform's name".to_string(),
            );
        }
        if config.currency_name.trim().is_empty() {
            return Err(
                "config/site.toml: currency_name is empty; set the currency's name".to_string(),
            );
        }
        Ok(config)
    }

    /// The compiled-in config of this build.
    pub fn compiled() -> Result<SiteConfig, String> {
        SiteConfig::from_toml(SITE_CONFIG_TOML)
    }
}
