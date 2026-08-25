//! Markdown → HTML rendering for Ask panel answers. AI replies are markdown
//! (headings, lists, code fences, tables…), so the assistant bubbles are
//! rendered through pulldown-cmark instead of plain text interpolation.
//!
//! The output is injected with `dangerous_inner_html`, so raw HTML from the
//! model is neutralized here: `Html`/`InlineHtml` events are dropped and link
//!/image URLs are scheme-whitelisted (no `javascript:` and friends).

use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag};

pub fn md_html(src: &str) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    let events = Parser::new_ext(src, opts).map(|ev| match ev {
        Event::Html(_) | Event::InlineHtml(_) => Event::Text(CowStr::from("")),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Link {
            link_type,
            dest_url: CowStr::from(safe_url(&dest_url)),
            title,
            id,
        }),
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Image {
            link_type,
            dest_url: CowStr::from(safe_url(&dest_url)),
            title,
            id,
        }),
        other => other,
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

/// Scheme-whitelist a link/image target: http(s)/mailto and scheme-less
/// (relative) URLs pass through, everything else (`javascript:`, `data:`,
/// `vbscript:`, …) is replaced with a dead anchor.
fn safe_url(url: &str) -> String {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
        return url.trim().to_string();
    }
    if url.trim().contains(':') {
        return "#".to_string();
    }
    url.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_core_markdown() {
        let html = md_html("# Title\n\nsome **bold** and `code`\n\n- a\n- b\n");
        assert!(html.contains("<h1>Title</h1>"));
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("<code>code</code>"));
        assert!(html.contains("<li>a</li>"));
    }

    #[test]
    fn renders_code_fence() {
        let html = md_html("```rust\nfn main() {}\n```");
        assert!(html.contains("<pre><code"));
        assert!(html.contains("fn main() {}"));
    }

    #[test]
    fn drops_raw_html() {
        let html = md_html("hi <script>alert(1)</script> <img src=x onerror=alert(1)>");
        assert!(!html.contains("<script"));
        assert!(!html.contains("<img"));
        assert!(!html.contains("onerror"));
        // The surrounding text survives.
        assert!(html.contains("hi"));
    }

    #[test]
    fn neutralizes_dangerous_link_schemes() {
        let html = md_html("[click](javascript:alert(1)) and [ok](https://x.io) and [rel](/a/b)");
        assert!(!html.contains("javascript:"));
        assert!(html.contains("https://x.io"));
        assert!(html.contains("href=\"/a/b\""));
    }

    #[test]
    fn unterminated_fence_is_tolerated() {
        // Happens mid-stream while a code block is still being written.
        let html = md_html("explanation\n```\nlet x = 1;");
        assert!(html.contains("explanation"));
        assert!(html.contains("let x = 1;"));
    }
}
