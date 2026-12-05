//! Which binary this process is, and which paths it serves
//! (docs/backoffice.md §7.2, B2).

use std::net::SocketAddr;

/// Which binary an application serves as.
///
/// A value, and not process-wide state. `src/bin/backoffice.rs` builds its
/// application with `Role::Backoffice` in the services
/// (`app::serve_with`), and the generated `backoffice` plugin reads it in
/// `register` and builds the [`Gate`] from it. An application built
/// without one is [`Role::App`]. So two applications in one process (two
/// tests, say) can serve as two roles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// The application: every path, and the backoffice's too while it is
    /// embedded.
    #[default]
    App,
    /// The backoffice binary: the backoffice's mount and nothing else.
    Backoffice,
}

/// Which paths an application answers.
///
/// The backoffice binary answers its mount and the paths under it. The
/// application answers every path, except the mount when the backoffice
/// is not embedded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gate {
    role: Role,
    mount: String,
    embedded: bool,
}

impl Gate {
    /// The gate of an application in `role`, with the backoffice at `mount`.
    /// `embedded` is whether the application serves the mount too.
    pub fn new(role: Role, mount: &str, embedded: bool) -> Gate {
        Gate {
            role,
            mount: mount.trim_end_matches('/').to_string(),
            embedded,
        }
    }

    /// Whether this application answers `path`.
    pub fn admits(&self, path: &str) -> bool {
        match self.role {
            Role::Backoffice => self.under_mount(path),
            Role::App => self.embedded || !self.under_mount(path),
        }
    }

    /// The role this gate is for.
    pub fn role(&self) -> Role {
        self.role
    }

    /// Where the application sends a browser back to the backoffice after
    /// a sign-in: `<mount>/_return?to=<a page of the backoffice>`. The `_`
    /// keeps it apart from a model's or a tab's key. The standalone
    /// binary's 403 page puts it in the sign-in link's `next`, so `next`
    /// stays a path on the application's host (docs/backoffice.md §8.9.11,
    /// 17).
    pub fn return_path(&self) -> String {
        format!("{}/_return", self.mount)
    }

    /// Where a request to [`Gate::return_path`] with `query` sends the
    /// browser: `office_url`, the backoffice's origin as the application's
    /// configuration names it, then the page `to` names. Empty
    /// `office_url`: the page on this host, as when one host serves both.
    ///
    /// `None` unless `to` is a page of the backoffice: a path under the
    /// mount, with no `\`, no control character and no second `/` at its
    /// start. The origin never comes from the request, so no other site
    /// can be reached through it.
    pub fn return_location(&self, office_url: &str, query: &str) -> Option<String> {
        let raw = query.split('&').find_map(|pair| pair.strip_prefix("to="))?;
        let to = percent_decoded(raw)?;
        let page = to.starts_with('/')
            && !to.starts_with("//")
            && !to.contains('\\')
            && !to.chars().any(char::is_control)
            && {
                let path = to.split(['?', '#']).next().unwrap_or_default();
                self.under_mount(path) && !path.split('/').any(|step| step == "..")
            };
        page.then(|| format!("{office_url}{}", location_safe(&to)))
    }

    fn under_mount(&self, path: &str) -> bool {
        let mount = self.mount.as_str();
        mount.is_empty()
            || path == mount
            || path
                .strip_prefix(mount)
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// `page` fit for a `Location` header: each space, control or non-ASCII
/// byte as `%XX`.
fn location_safe(page: &str) -> String {
    let mut out = String::with_capacity(page.len());
    for byte in page.bytes() {
        if byte.is_ascii_graphic() {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `text` with each `%XX` decoded, and `+` as a space. `None` for a bad
/// escape or bytes that are not UTF-8.
fn percent_decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                at += 3;
            }
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            byte => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Checks a setting of `[backoffice]` that names an origin: empty, or
/// `http` or `https`, a host and an optional port, with no path, query,
/// fragment or user. Answers it with no trailing `/`. `what` is where a
/// browser reaches through it and `example` an origin to suggest, for the
/// `help:` line.
///
/// # Errors
///
/// It is not an origin, with a `help:` line.
pub fn check_origin(
    setting: &str,
    value: &str,
    what: &str,
    example: &str,
) -> Result<String, String> {
    let url = value.trim();
    if url.is_empty() {
        return Ok(String::new());
    }
    let refuse = || {
        format!(
            "`[backoffice] {setting}` is {value:?}, which is not an origin\n\
             help: set it to where a browser reaches {what}, such as \
             {example}, with no path, or leave it empty when one host serves both"
        )
    };
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(refuse)?;
    let host = rest.strip_suffix('/').unwrap_or(rest);
    if host.is_empty() || host.contains(['/', '?', '#', '@']) || host.contains(char::is_whitespace)
    {
        return Err(refuse());
    }
    Ok(url.strip_suffix('/').unwrap_or(url).to_string())
}

/// Checks the backoffice binary's listen address, at start.
///
/// # Errors
///
/// When `addr` is not a socket address, with a `help:` line.
pub fn check_addr(addr: &str) -> Result<SocketAddr, String> {
    addr.parse().map_err(|_| {
        format!(
            "`[backoffice] addr` is {addr:?}, which is not an address and a port\n\
             help: set it to an address and a port, such as 127.0.0.1:3001 or 0.0.0.0:3001"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoffice_binary_answers_its_mount_and_nothing_else() {
        let gate = Gate::new(Role::Backoffice, "/admin", true);
        assert!(gate.admits("/admin"));
        assert!(gate.admits("/admin/post/1"));
        assert!(!gate.admits("/"));
        assert!(!gate.admits("/about"));
        assert!(
            !gate.admits("/administrator"),
            "a prefix of a segment is another path"
        );
    }

    #[test]
    fn the_application_hands_the_mount_over_when_it_is_not_embedded() {
        let embedded = Gate::new(Role::App, "/admin/", true);
        assert!(embedded.admits("/admin/post"));
        assert!(embedded.admits("/about"));

        let split = Gate::new(Role::App, "/admin", false);
        assert!(!split.admits("/admin"));
        assert!(!split.admits("/admin/post"));
        assert!(split.admits("/administrator"));
        assert!(split.admits("/"));
    }

    /// The return after a sign-in reaches a page of the backoffice at the
    /// configured origin, and nothing else.
    #[test]
    fn the_return_goes_to_a_page_of_the_backoffice_and_nowhere_else() {
        let gate = Gate::new(Role::App, "/admin", false);
        assert_eq!(gate.return_path(), "/admin/_return");
        let office = "http://127.0.0.1:3001";
        for (query, location) in [
            ("to=%2Fadmin", "http://127.0.0.1:3001/admin"),
            (
                "to=%2Fadmin%2Fpost%3Fpage%3D2%26q%3Da%20b",
                "http://127.0.0.1:3001/admin/post?page=2&q=a%20b",
            ),
            ("x=1&to=/admin/post", "http://127.0.0.1:3001/admin/post"),
            (
                "to=%2Fadmin%2Fcaf%C3%A9",
                "http://127.0.0.1:3001/admin/caf%C3%A9",
            ),
        ] {
            assert_eq!(
                gate.return_location(office, query).as_deref(),
                Some(location),
                "{query}"
            );
        }
        // No origin configured: the page on this host.
        assert_eq!(
            gate.return_location("", "to=%2Fadmin%2Fpost").as_deref(),
            Some("/admin/post")
        );
        for refused in [
            "",
            "to=",
            "next=%2Fadmin",
            "to=https%3A%2F%2Fevil.example%2Fadmin",
            "to=%2F%2Fevil.example%2Fadmin",
            "to=%2F%5Cevil.example",
            "to=%2Fadmin%5C..%5Cx",
            "to=evil.example%2Fadmin",
            "to=%2Fabout",
            "to=%2Fadministrator",
            "to=%2Fadmin%2F..%2Faccount",
            "to=%2Fadmin%0D%0ALocation%3A%20x",
            "to=%2Fadmin%ZZ",
            "to=%2Fadmin%",
        ] {
            assert_eq!(gate.return_location(office, refused), None, "{refused}");
        }
    }

    #[test]
    fn an_origin_setting_names_itself_and_the_fix() {
        let check = |value| {
            check_origin(
                "office_url",
                value,
                "the backoffice",
                "http://127.0.0.1:3001",
            )
        };
        assert_eq!(check(""), Ok(String::new()));
        assert_eq!(
            check("https://office.example/").as_deref(),
            Ok("https://office.example")
        );
        let error = check("office.example").expect_err("no scheme");
        assert!(error.contains("[backoffice] office_url"), "{error}");
        assert!(
            error.contains("help: set it to where a browser reaches the backoffice"),
            "{error}"
        );
    }

    #[test]
    fn a_bad_address_names_the_setting_and_the_fix() {
        assert!(check_addr("127.0.0.1:3001").is_ok());
        let error = check_addr("localhost").expect_err("no port");
        assert!(error.contains("[backoffice] addr"), "{error}");
        assert!(error.contains("help:"), "{error}");
    }
}
