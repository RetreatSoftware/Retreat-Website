//! The design-token file (`assets/tokens.css`, THE one place for colors, spacing, sizes and the logo)
//! and the layout stylesheet (`assets/site.css`), plus pure checks that keep the identity rules
//! (WEBSITE_SPEC.md section 4a): no raw values outside the tokens, readable text contrast.

/// The tokens: CSS custom properties on `:root`.
pub const TOKENS_CSS: &str = include_str!("../assets/tokens.css");
/// Layout and component styles; uses only `var(--...)`.
pub const SITE_CSS: &str = include_str!("../assets/site.css");

/// The text tokens and the surfaces each must be readable on (WCAG AA, contrast >= 4.5).
pub const TEXT_TOKENS: &[&str] = &["--color-text", "--color-text-secondary"];
pub const SURFACE_TOKENS: &[&str] = &[
    "--color-background",
    "--color-surface",
    "--color-raised",
    "--color-accent",
];
/// WCAG AA contrast for normal text.
pub const MINIMUM_TEXT_CONTRAST: f64 = 4.5;

/// The value of a custom property in `css`, trimmed, or `None`. Tokens are written one per line as
/// `--name: value;` (the format of tokens.css).
pub fn token_value(css: &str, name: &str) -> Option<String> {
    let prefix = format!("{name}:");
    strip_comments(css).lines().find_map(|line| {
        let rest = line.trim().strip_prefix(&prefix)?;
        Some(rest.trim().trim_end_matches(';').trim().to_string())
    })
}

/// Removes `/* ... */` comments.
pub fn strip_comments(css: &str) -> String {
    let mut result = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        result.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => return result,
        }
    }
    result.push_str(rest);
    result
}

/// Parses `#rrggbb` into 0-255 channels.
pub fn parse_hex_color(value: &str) -> Result<[u8; 3], String> {
    let hex = value
        .strip_prefix('#')
        .ok_or_else(|| format!("color `{value}` must be written as #rrggbb"))?;
    if hex.len() != 6 {
        return Err(format!(
            "color `{value}` must be written as #rrggbb (6 hex digits)"
        ));
    }
    let channel = |index: usize| {
        u8::from_str_radix(&hex[index..index + 2], 16)
            .map_err(|_| format!("color `{value}` has a non-hex digit"))
    };
    Ok([channel(0)?, channel(2)?, channel(4)?])
}

/// WCAG relative luminance of an sRGB color.
pub fn relative_luminance(color: [u8; 3]) -> f64 {
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
}

/// WCAG contrast ratio between two colors (1.0 to 21.0).
pub fn contrast_ratio(first: [u8; 3], second: [u8; 3]) -> f64 {
    let (a, b) = (relative_luminance(first), relative_luminance(second));
    let (lighter, darker) = if a > b { (a, b) } else { (b, a) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Every text-on-surface pair of the tokens whose contrast is below WCAG AA, as readable lines.
/// Empty means every pair is readable.
pub fn low_contrast_pairs(tokens_css: &str) -> Result<Vec<String>, String> {
    let color = |name: &str| {
        let value =
            token_value(tokens_css, name).ok_or_else(|| format!("tokens.css has no `{name}`"))?;
        parse_hex_color(&value).map_err(|error| format!("{name}: {error}"))
    };
    let mut problems = Vec::new();
    for text in TEXT_TOKENS {
        for surface in SURFACE_TOKENS {
            // Secondary text is never placed on the accent (labels use the main text color).
            if *text == "--color-text-secondary" && *surface == "--color-accent" {
                continue;
            }
            let ratio = contrast_ratio(color(text)?, color(surface)?);
            if ratio < MINIMUM_TEXT_CONTRAST {
                problems.push(format!(
                    "{text} on {surface}: contrast {ratio:.2} < {MINIMUM_TEXT_CONTRAST}"
                ));
            }
        }
    }
    Ok(problems)
}

/// Raw design values in a stylesheet that must use tokens instead: hex colors, `rgb(`/`hsl(`, and any
/// number other than `0` or a percentage (e.g. `12px`, `700`, `1.5`). Text inside `var(...)` and
/// comments is ignored. Returns one readable line per finding; empty means the sheet is clean.
pub fn raw_values_in_stylesheet(css: &str) -> Vec<String> {
    let mut findings = Vec::new();
    for declaration in strip_comments(css).split(';') {
        // The text after the last brace is the declaration; selectors (which may hold `:`) come before it.
        let declaration = declaration.rsplit(['{', '}']).next().unwrap_or("");
        let Some((property, value)) = declaration.split_once(':') else {
            continue;
        };
        let property = property.trim();
        if property.starts_with("--") || property.is_empty() {
            continue;
        }
        let value = strip_var_calls(value);
        if value.contains('#') || value.contains("rgb(") || value.contains("hsl(") {
            findings.push(format!(
                "`{property}: {}` has a raw color; use a --color-* token",
                value.trim()
            ));
            continue;
        }
        for word in value.split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')') {
            let starts_numeric = word
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit() || c == '.');
            if starts_numeric && word != "0" && !word.ends_with('%') {
                findings.push(format!(
                    "`{property}: {}` has the raw value `{word}`; use a token",
                    value.trim()
                ));
            }
        }
    }
    findings
}

/// Replaces every `var(...)` (with nesting) by a single space.
fn strip_var_calls(value: &str) -> String {
    let mut result = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("var(") {
        result.push_str(&rest[..start]);
        result.push(' ');
        let mut depth = 0usize;
        let mut end = rest.len();
        for (offset, character) in rest[start..].char_indices() {
            match character {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + offset + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = &rest[end..];
    }
    result.push_str(rest);
    result
}
