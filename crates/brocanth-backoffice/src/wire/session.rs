//! The session of the request the backoffice binary serves (S4, S5).
//!
//! The admin hands its data source a principal, not a request, so the
//! session cannot travel down the admin's calls. The binary's server wrap
//! runs each request inside [`with_cookies`] instead: the request's
//! `Cookie` header, scoped to that request's task. The wire client reads
//! it there and sends the value of the cookie the application named. It is
//! a value of one task, not of the process: two requests, two
//! applications, or two tests never see each other's.

use std::future::Future;

tokio::task_local! {
    static COOKIES: Option<String>;
}

/// Runs `serve` with `cookies`, a request's `Cookie` header, as the session
/// every wire call it makes carries.
pub async fn with_cookies<F: Future>(cookies: Option<String>, serve: F) -> F::Output {
    COOKIES.scope(cookies, serve).await
}

/// The `Cookie` header of the request this task serves, when
/// [`with_cookies`] gave one.
pub fn cookies() -> Option<String> {
    COOKIES.try_with(Clone::clone).ok().flatten()
}

/// The value of the cookie `name` in a `Cookie` header.
pub fn cookie_value(header: &str, name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    header.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then(|| value.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cookie_is_read_by_its_name() {
        let header = "theme=dark; __Host-session=abc; other=1";
        assert_eq!(
            cookie_value(header, "__Host-session").as_deref(),
            Some("abc")
        );
        assert_eq!(cookie_value(header, "session"), None);
        assert_eq!(cookie_value(header, ""), None);
    }

    #[tokio::test]
    async fn the_cookies_belong_to_one_task() {
        assert_eq!(cookies(), None);
        let seen = with_cookies(Some("a=1".into()), async { cookies() }).await;
        assert_eq!(seen.as_deref(), Some("a=1"));
        assert_eq!(cookies(), None);
    }
}
