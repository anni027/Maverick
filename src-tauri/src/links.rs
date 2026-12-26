//! Link context: fetch a URL and return its title + readable text.
//!
//! Backs the composer's "Add link" action so a pasted URL becomes context
//! (the way Kilo Code pulls in a link). HTTP and boilerplate stripping stay
//! here; the frontend only ever sees the extracted text.

use serde::Serialize;

/// Max characters of extracted text returned to the composer.
pub const MAX_LINK_TEXT_CHARS: usize = 20_000;

const FETCH_TIMEOUT_SECS: u64 = 20;

/// What a fetched link contributes to the conversation.
#[derive(Debug, Clone, Serialize)]
pub struct LinkContext {
    pub url: String,
    pub title: String,
    pub text: String,
    pub truncated: bool,
}

fn validate_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("empty URL".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("only http:// and https:// links can be fetched".to_string());
    }
    Ok(trimmed.to_string())
}

/// Fetch `url` and return its title + readable text, truncated to
/// [`MAX_LINK_TEXT_CHARS`].
pub async fn fetch_link(url: &str) -> Result<LinkContext, String> {
    let url = validate_url(url)?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .user_agent("Maverick/0.1 (link context)")
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("fetch failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("fetch failed: HTTP {}", response.status()));
    }
    let html = response
        .text()
        .await
        .map_err(|e| format!("read body failed: {e}"))?;
    let title = extract_title(&html);
    let text = extract_text(&html);
    if text.trim().is_empty() && title.trim().is_empty() {
        return Err("no readable text found on that page".to_string());
    }
    let truncated = text.chars().count() > MAX_LINK_TEXT_CHARS;
    let text: String = text.chars().take(MAX_LINK_TEXT_CHARS).collect();
    Ok(LinkContext {
        url,
        title,
        text,
        truncated,
    })
}

fn extract_title(html: &str) -> String {
    use scraper::{Html, Selector};
    let doc = Html::parse_document(html);
    let Ok(sel) = Selector::parse("title") else {
        return String::new();
    };
    doc.select(&sel)
        .next()
        .map(|el| el.text().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Pull readable blocks out of the page. Only block-level content elements are
/// selected, so `<script>`/`<style>` bodies never reach the text.
fn extract_text(html: &str) -> String {
    use scraper::{Html, Selector};
    let doc = Html::parse_document(html);
    let Ok(sel) = Selector::parse("h1, h2, h3, h4, h5, h6, p, li, blockquote, pre, td, th") else {
        return html.split_whitespace().collect::<Vec<_>>().join(" ");
    };
    let mut out = String::new();
    for el in doc.select(&sel) {
        let text = el.text().collect::<Vec<_>>().join(" ");
        let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !compact.is_empty() {
            out.push_str(&compact);
            out.push('\n');
        }
    }
    if out.trim().is_empty() {
        // Pages with no block markup at all: fall back to the document text.
        return doc
            .root_element()
            .text()
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_non_http_schemes() {
        assert!(validate_url("ftp://example.com").is_err());
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("").is_err());
        assert!(validate_url("https://example.com").is_ok());
    }

    #[test]
    fn extract_returns_title_and_block_text_without_scripts() {
        let html = r#"<html><head><title>Hello  World</title><script>var secret=1;</script></head>
        <body><h1>Heading</h1><p>First paragraph.</p><p>Second paragraph.</p></body></html>"#;
        assert_eq!(extract_title(html), "Hello World");
        let text = extract_text(html);
        assert!(text.contains("Heading"));
        assert!(text.contains("First paragraph."));
        assert!(!text.contains("secret"));
    }
}
