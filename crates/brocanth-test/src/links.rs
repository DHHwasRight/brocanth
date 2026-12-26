//! Every link on a page lands, with no redirect on the way.
//!
//! # Why a link check, and why this one
//!
//! With per-language URLs (`docs/i18n-urls.md`), a link that forgets its
//! locale still works: the i18n hook answers it with a 307 to the same page
//! under the visitor's locale. So a test that follows the link passes, and
//! the cost -- one round trip per click, and a second URL a crawler can
//! index -- never shows. [`LinkCheck`] does not follow: it asks for each
//! target once and fails on one that answers 307 or 404. It checks
//! behaviour, not markup: a link that forgot its locale fails because it
//! costs a redirect, whatever wrote it.
//!
//! # What it reads
//!
//! Each start page is asked for. Every same-site `a[href]`, `link[href]` and
//! `form[action]` of a form that a browser sends with a GET is a target, and
//! each target is asked for once. A target is not read for more links: the
//! check is one level deep, so it never walks into a page that deletes
//! something or into the whole site.
//!
//! Left out, on purpose:
//!
//! - an absolute or protocol-relative URL (`https://`, `//`). The check
//!   serves one application and cannot tell which host is its own;
//! - `mailto:`, `tel:`, `javascript:` and any other scheme;
//! - a link to a fragment of the same page (`#top`);
//! - a form that posts. A POST gets no locale redirect, so a form may post
//!   to a bare path (`docs/i18n-urls.md` §6), and posting to every form of
//!   a page would change data;
//! - the `x-default` alternate (`<link rel="alternate" hreflang="x-default"
//!   href="/about">`). It names the path with no locale on purpose: the
//!   chooser, which redirects to the visitor's locale (U1).
//!
//! # Two ways to drive it
//!
//! [`TestClient::assert_links_resolve`](crate::TestClient::assert_links_resolve)
//! drives it for an application this client serves. A generated project
//! tests through its own `crate::app::handle`, which is `async` and is not
//! a [`TestClient`](crate::TestClient), so the check is a loop the caller
//! runs:
//!
//! ```
//! use brocanth_test::LinkCheck;
//!
//! let mut check = LinkCheck::new(&["/en"]);
//! while let Some(target) = check.next_target() {
//!     // Ask the application for `target`, with no redirect followed.
//!     let (status, location, body) = match target.as_str() {
//!         "/en" => (200, None, r#"<a href="/en/about">About</a>"#),
//!         _ => (200, None, ""),
//!     };
//!     check.record(&target, status, location, body.as_bytes());
//! }
//! check.assert_resolve();
//! ```

use std::collections::{BTreeMap, VecDeque};

use crate::html::Html;
use crate::request::resolve;

/// Where a target was found: on which page, and in which element.
#[derive(Debug, Clone)]
struct Found {
    page: String,
    how: &'static str,
}

/// A link check in progress: the targets still to ask for, and what failed.
///
/// See the module documentation for what it reads and what it leaves out.
#[derive(Debug, Default)]
pub struct LinkCheck {
    starts: Vec<String>,
    queue: VecDeque<String>,
    /// Every target ever queued, with where it was first found. A start
    /// page has no entry.
    found: BTreeMap<String, Found>,
    asked: Vec<String>,
    failures: Vec<String>,
}

impl LinkCheck {
    /// A check that starts from these pages: `&["/en", "/fr"]`.
    #[must_use]
    pub fn new(start: &[&str]) -> Self {
        let mut check = Self::default();
        for page in start {
            if !check.starts.iter().any(|known| known == page) {
                check.starts.push((*page).to_string());
                check.queue.push_back((*page).to_string());
            }
        }
        check
    }

    /// The next target to ask for, or `None` when every one was asked.
    ///
    /// Ask with a GET and follow no redirect, then hand the answer to
    /// [`record`](Self::record): a target found on a start page is queued
    /// only when that page is recorded.
    pub fn next_target(&mut self) -> Option<String> {
        let target = self.queue.pop_front()?;
        self.asked.push(target.clone());
        Some(target)
    }

    /// What `target` answered: the status, the `location` header, and the
    /// body.
    ///
    /// A start page must answer 2xx; its links are then queued. A target
    /// fails when it answers 307 (a link that costs a redirect) or 404 (a
    /// link to nothing).
    pub fn record(&mut self, target: &str, status: u16, location: Option<&str>, body: &[u8]) {
        if self.starts.iter().any(|start| start == target) {
            if !(200..300).contains(&status) {
                self.failures.push(format!(
                    "the start page `{target}` answered {status}{}, so its links were not read",
                    to(location)
                ));
                return;
            }
            let Ok(text) = std::str::from_utf8(body) else {
                self.failures
                    .push(format!("the start page `{target}` is not UTF-8"));
                return;
            };
            for (link, how) in targets(&Html::new(text)) {
                let Some(resolved) = resolve(target, &link, None) else {
                    continue;
                };
                if self.starts.contains(&resolved) || self.found.contains_key(&resolved) {
                    continue;
                }
                self.found.insert(
                    resolved.clone(),
                    Found {
                        page: target.to_string(),
                        how,
                    },
                );
                self.queue.push_back(resolved);
            }
            return;
        }
        if !matches!(status, 307 | 404) {
            return;
        }
        let Some(found) = self.found.get(target) else {
            return;
        };
        let why = if status == 307 {
            "costs a redirect"
        } else {
            "leads nowhere"
        };
        self.failures.push(format!(
            "`{}` links to `{target}` ({}), which answers {status}{}: the link {why}",
            found.page,
            found.how,
            to(location)
        ));
    }

    /// The targets asked for so far, in order, start pages first.
    #[must_use]
    pub fn asked(&self) -> &[String] {
        &self.asked
    }

    /// One line per failure, empty when every link landed.
    #[must_use]
    pub fn failures(&self) -> &[String] {
        &self.failures
    }

    /// Every link landed.
    ///
    /// # Panics
    ///
    /// When a start page did not answer 2xx, or a target answered 307 or
    /// 404. The message names each page and each link.
    pub fn assert_resolve(&self) {
        assert!(
            self.failures.is_empty(),
            "{} link(s) did not land in one request:\n  {}\n\
             help: build a link to a page with its route helper \
             (`routes::about::path(locale)`), or `ctx.href(..)` for a path \
             from content, so it carries the page's locale",
            self.failures.len(),
            self.failures.join("\n  ")
        );
    }
}

/// ` to /en/about`, for a redirect that says where.
fn to(location: Option<&str>) -> String {
    location.map_or_else(String::new, |location| format!(" to `{location}`"))
}

/// Every same-site GET target of a page, in document order, with the
/// element it came from.
fn targets(html: &Html) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for link in html.links() {
        if let Some(href) = link.href() {
            out.push((href.to_string(), "a href"));
        }
    }
    for link in html.tags("link") {
        let chooser = link
            .attr("hreflang")
            .is_some_and(|tag| tag.eq_ignore_ascii_case("x-default"));
        if let (Some(href), false) = (link.href(), chooser) {
            out.push((href.to_string(), "link href"));
        }
    }
    for form in html.forms() {
        let get = form
            .attr("method")
            .is_none_or(|method| method.eq_ignore_ascii_case("get"));
        match form.attr("action") {
            Some(action) if get && !action.is_empty() => {
                out.push((action.to_string(), "form action"));
            }
            _ => {}
        }
    }
    out.retain(|(target, _)| same_site(target));
    out
}

/// A path of this site: not absolute, not protocol-relative, no scheme, not
/// a fragment of the same page.
fn same_site(target: &str) -> bool {
    let target = target.trim();
    if target.is_empty() || target.starts_with('#') || target.starts_with("//") {
        return false;
    }
    let before_path = target.split(['/', '?', '#']).next().unwrap_or("");
    !before_path.contains(':')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(check: &mut LinkCheck, answer: impl Fn(&str) -> (u16, Option<&'static str>, String)) {
        while let Some(target) = check.next_target() {
            let (status, location, body) = answer(&target);
            check.record(&target, status, location, body.as_bytes());
        }
    }

    #[test]
    fn only_same_site_get_targets_are_asked_for() {
        let page = r##"
            <link rel="stylesheet" href="/site.css">
            <a href="/en/about">About</a>
            <a href="about#team">Team</a>
            <a href="#top">Top</a>
            <a href="https://example.com/">Away</a>
            <a href="//cdn.example.com/x">Cdn</a>
            <a href="mailto:a@example.com">Mail</a>
            <form action="/en/search"><input name="q"></form>
            <form method="post" action="/users/7"></form>
            <!-- <a href="/commented">no</a> -->
        "##;
        let mut check = LinkCheck::new(&["/en"]);
        run(&mut check, |target| match target {
            "/en" => (200, None, page.to_string()),
            _ => (200, None, String::new()),
        });
        assert_eq!(
            check.asked(),
            ["/en", "/en/about", "/about", "/site.css", "/en/search"]
        );
        assert!(check.failures().is_empty(), "{:?}", check.failures());
    }

    #[test]
    fn a_link_that_redirects_or_leads_nowhere_fails_and_says_where() {
        let mut check = LinkCheck::new(&["/fr"]);
        run(&mut check, |target| match target {
            "/fr" => (
                200,
                None,
                r#"<a href="/about">À propos</a><a href="/gone">x</a><a href="/fr/ok">y</a>"#
                    .to_string(),
            ),
            "/about" => (307, Some("/fr/about"), String::new()),
            "/gone" => (404, None, String::new()),
            _ => (200, None, String::new()),
        });
        assert_eq!(
            check.failures(),
            [
                "`/fr` links to `/about` (a href), which answers 307 to `/fr/about`: \
                 the link costs a redirect",
                "`/fr` links to `/gone` (a href), which answers 404: the link leads nowhere",
            ]
        );
    }

    #[test]
    fn a_start_page_that_does_not_answer_fails() {
        let mut check = LinkCheck::new(&["/about"]);
        run(&mut check, |_| (307, Some("/en/about"), String::new()));
        assert_eq!(
            check.failures(),
            ["the start page `/about` answered 307 to `/en/about`, so its links were not read"]
        );
    }

    #[test]
    fn a_target_found_twice_is_asked_for_once() {
        let mut check = LinkCheck::new(&["/en", "/fr"]);
        run(&mut check, |target| match target {
            "/en" | "/fr" => (
                200,
                None,
                r#"<a href="/en">en</a><a href="/fr">fr</a><a href="/style.css">s</a>"#.to_string(),
            ),
            _ => (200, None, String::new()),
        });
        assert_eq!(check.asked(), ["/en", "/fr", "/style.css"]);
    }

    #[test]
    #[should_panic(expected = "the link costs a redirect")]
    fn assert_resolve_panics_with_the_failures() {
        let mut check = LinkCheck::new(&["/en"]);
        run(&mut check, |target| match target {
            "/en" => (200, None, r#"<a href="/about">a</a>"#.to_string()),
            _ => (307, Some("/en/about"), String::new()),
        });
        check.assert_resolve();
    }
}
