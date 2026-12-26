//! What every mail of one application looks like: a [`Letter`] holds what
//! one mail says, and a [`Layout`] puts the application's frame around it.
//!
//! A page writes the words of its mail once, as plain text. The layout
//! makes both parts from it: the text part with the application's name
//! above and the footer below, and an HTML part with the same words in a
//! simple frame. So a reset link reads the same in a terminal client and
//! in a webmail, and no page writes HTML by hand.
//!
//! # Decisions
//!
//! * **The HTML part comes from the text.** The text is escaped, a blank
//!   line starts a paragraph, and an `http://` or `https://` URL becomes a
//!   link. A page that wants its own markup gives it with
//!   [`Letter::html`]; the layout still wraps it.
//! * **Inline styles only, in tables.** Many mail clients drop a
//!   `<style>` block or a linked stylesheet, and some drop every layout
//!   rule but a table. So [`Standard`] writes a `style` attribute on each
//!   element and nothing else: no class, no external CSS, no image, no
//!   script. It is plain on purpose; a project that wants more writes its
//!   own [`Layout`].
//! * **The unsubscribe link is a slot, not a default.** A password reset
//!   or a sign-in code must reach the person whatever they chose, so a
//!   [`Letter`] has no unsubscribe link until the sender gives one with
//!   [`Letter::unsubscribe`]. The layout then shows it in both parts.

use std::fmt::Write as _;

/// What one mail says: the subject, the text, and what the layout needs
/// to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    subject: String,
    text: String,
    html: Option<String>,
    unsubscribe: Option<String>,
}

impl Letter {
    /// A mail with this subject and this plain-text body.
    pub fn new(subject: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            text: text.into(),
            html: None,
            unsubscribe: None,
        }
    }

    /// An HTML body of its own, in place of the one the layout makes from
    /// the text. The layout still wraps it, so it is a fragment: no
    /// `<html>` and no `<body>`.
    #[must_use]
    pub fn html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }

    /// A link that stops this kind of mail. Give one only for mail the
    /// person can refuse: a newsletter, a digest. Never for a reset link
    /// or a sign-in code.
    #[must_use]
    pub fn unsubscribe(mut self, url: impl Into<String>) -> Self {
        self.unsubscribe = Some(url.into());
        self
    }

    /// The subject.
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The plain-text body, before the layout.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The HTML body the sender gave, before the layout.
    pub fn html_body(&self) -> Option<&str> {
        self.html.as_deref()
    }

    /// The unsubscribe link, when the sender gave one.
    pub fn unsubscribe_url(&self) -> Option<&str> {
        self.unsubscribe.as_deref()
    }
}

/// The two parts of a mail after the layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Body {
    /// The plain-text part.
    pub text: String,
    /// The HTML part: a whole document.
    pub html: String,
}

/// The frame around every mail of an application.
///
/// [`Standard`] is the one a new project starts with. A project that wants
/// its own markup implements this trait and hands it to
/// [`Mail::with_layout`](crate::Mail::with_layout).
pub trait Layout: Send + Sync + 'static {
    /// Both parts of `letter`, in the frame.
    fn wrap(&self, letter: &Letter) -> Body;
}

/// The application's name above, a footer below, and the unsubscribe
/// link when the letter has one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standard {
    name: String,
    footer: String,
}

impl Standard {
    /// A layout that shows `name` above each mail. Empty for none.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            footer: String::new(),
        }
    }

    /// The line below each mail. Empty for none.
    #[must_use]
    pub fn footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = footer.into();
        self
    }
}

/// The font every part of [`Standard`] uses.
const FONT: &str = "font-family:-apple-system,'Segoe UI',Helvetica,Arial,sans-serif;";

impl Layout for Standard {
    fn wrap(&self, letter: &Letter) -> Body {
        let mut text = String::new();
        if !self.name.is_empty() {
            let _ = write!(text, "{}\n\n", self.name);
        }
        text.push_str(letter.text().trim_end());
        text.push('\n');
        if !self.footer.is_empty() || letter.unsubscribe_url().is_some() {
            text.push_str("\n-- \n");
            if !self.footer.is_empty() {
                let _ = writeln!(text, "{}", self.footer);
            }
            if let Some(url) = letter.unsubscribe_url() {
                let _ = writeln!(text, "Unsubscribe: {url}");
            }
        }

        let body = match letter.html_body() {
            Some(html) => html.to_string(),
            None => text_to_html(letter.text()),
        };
        let mut html = String::new();
        let _ = write!(
            html,
            "<!doctype html>\n<html><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
             <title>{}</title></head>\n\
             <body style=\"margin:0;padding:0;background:#f4f4f5;\">\n\
             <table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" \
             style=\"background:#f4f4f5;\"><tr><td align=\"center\" style=\"padding:24px 12px;\">\n\
             <table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" \
             style=\"max-width:560px;background:#ffffff;border:1px solid #e4e4e7;\">\n",
            escape(letter.subject())
        );
        if !self.name.is_empty() {
            let _ = writeln!(
                html,
                "<tr><td style=\"padding:24px 32px 0;{FONT}font-size:18px;font-weight:bold;\
                 color:#18181b;\">{}</td></tr>",
                escape(&self.name)
            );
        }
        let _ = write!(
            html,
            "<tr><td style=\"padding:16px 32px 24px;{FONT}font-size:16px;line-height:1.6;\
             color:#27272a;\">\n{body}\n</td></tr>\n</table>\n"
        );
        if !self.footer.is_empty() || letter.unsubscribe_url().is_some() {
            let _ = write!(
                html,
                "<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" \
                 style=\"max-width:560px;\"><tr><td style=\"padding:16px 32px;{FONT}\
                 font-size:13px;line-height:1.5;color:#71717a;\">"
            );
            if !self.footer.is_empty() {
                html.push_str(&escape(&self.footer));
            }
            if let Some(url) = letter.unsubscribe_url() {
                if !self.footer.is_empty() {
                    html.push_str("<br>");
                }
                let _ = write!(
                    html,
                    "<a href=\"{}\" style=\"color:#71717a;\">Unsubscribe</a>",
                    escape(url)
                );
            }
            html.push_str("</td></tr></table>\n");
        }
        html.push_str("</td></tr></table>\n</body></html>\n");
        Body { text, html }
    }
}

/// `text` with `&`, `<`, `>`, `"` and `'` written as entities, so it is
/// safe in an element and in a quoted attribute.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Plain text as HTML: escaped, a `<p>` per paragraph, a `<br>` per line
/// break, and each `http://` or `https://` URL as a link.
pub fn text_to_html(text: &str) -> String {
    let mut out = String::new();
    for paragraph in text.trim().split("\n\n") {
        let paragraph = paragraph.trim_matches('\n');
        if paragraph.is_empty() {
            continue;
        }
        out.push_str("<p style=\"margin:0 0 16px;\">");
        for (n, line) in paragraph.lines().enumerate() {
            if n > 0 {
                out.push_str("<br>\n");
            }
            link_line(line, &mut out);
        }
        out.push_str("</p>\n");
    }
    out.trim_end().to_string()
}

/// One line, escaped, with each URL as a link.
fn link_line(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(start) = next_url(rest) {
        out.push_str(&escape(&rest[..start]));
        let url_and_more = &rest[start..];
        let end = url_and_more
            .find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"')
            .unwrap_or(url_and_more.len());
        // A full stop or a comma after a URL ends the sentence, not the URL.
        let url = url_and_more[..end].trim_end_matches(['.', ',', ';', ':', ')', '!', '?']);
        let url = if url.is_empty() {
            &url_and_more[..end]
        } else {
            url
        };
        let shown = escape(url);
        let _ = write!(
            out,
            "<a href=\"{shown}\" style=\"color:#2563eb;word-break:break-all;\">{shown}</a>"
        );
        rest = &url_and_more[url.len()..];
    }
    out.push_str(&escape(rest));
}

/// Where the next `http://` or `https://` starts in `text`.
fn next_url(text: &str) -> Option<usize> {
    match (text.find("http://"), text.find("https://")) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_part_has_the_name_the_body_and_the_footer() {
        let layout = Standard::new("Shop").footer("You have an account at Shop.");
        let body = layout.wrap(&Letter::new("Hi", "Hello\n"));
        assert_eq!(
            body.text,
            "Shop\n\nHello\n\n-- \nYou have an account at Shop.\n"
        );
        assert!(body.html.contains(">Shop</td>"), "{}", body.html);
        assert!(body.html.contains("You have an account at Shop."));
        assert!(!body.html.contains("Unsubscribe"));
    }

    #[test]
    fn an_unsubscribe_link_shows_in_both_parts_only_when_given() {
        let layout = Standard::new("Shop");
        let letter = Letter::new("News", "Hello").unsubscribe("https://shop.test/u/1");
        let body = layout.wrap(&letter);
        assert!(body.text.contains("Unsubscribe: https://shop.test/u/1"));
        assert!(body.html.contains("href=\"https://shop.test/u/1\""));
    }

    #[test]
    fn the_html_part_escapes_the_text_and_links_each_url() {
        let html =
            text_to_html("Open <b>this</b>: https://example.test/reset/a?b=1&c=2.\n\nBye & thanks");
        assert!(html.contains("&lt;b&gt;this&lt;/b&gt;"), "{html}");
        assert!(
            html.contains("<a href=\"https://example.test/reset/a?b=1&amp;c=2\""),
            "{html}"
        );
        assert!(html.contains("2</a>."), "the full stop stays out: {html}");
        assert!(html.contains("Bye &amp; thanks"), "{html}");
        assert_eq!(html.matches("<p ").count(), 2, "{html}");
    }

    #[test]
    fn a_name_or_a_subject_cannot_open_an_element() {
        let layout = Standard::new("<script>").footer("\"quoted\"");
        let body = layout.wrap(&Letter::new("<img src=x>", "text"));
        assert!(!body.html.contains("<script>"), "{}", body.html);
        assert!(!body.html.contains("<img"), "{}", body.html);
        assert!(body.html.contains("&quot;quoted&quot;"));
    }

    #[test]
    fn the_html_part_has_no_stylesheet_and_no_class() {
        let body = Standard::new("Shop")
            .footer("f")
            .wrap(&Letter::new("s", "https://a.test"));
        assert!(!body.html.contains("<style"), "{}", body.html);
        assert!(!body.html.contains("<link"), "{}", body.html);
        assert!(!body.html.contains("class="), "{}", body.html);
    }

    #[test]
    fn a_letter_with_its_own_html_is_wrapped_too() {
        let body = Standard::new("Shop").wrap(&Letter::new("s", "plain").html("<p>mine</p>"));
        assert!(body.html.contains("<p>mine</p>"));
        assert!(body.html.contains(">Shop</td>"));
        assert!(body.text.contains("plain"));
    }
}
