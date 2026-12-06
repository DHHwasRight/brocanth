//! The upload and download routes through the whole pipeline, beside the
//! CSRF hook.

#![cfg(feature = "routes")]

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use brocanth::plugin_body::{BodyError, RequestBody, RequestChunk, RequestStream};
use brocanth::plugin_hooks::RequestState;

use brocanth::plugin_api::{Plugin, PluginError};
use brocanth::plugin_app::AppBuilder;
use brocanth::plugin_context::NoContext;
use brocanth::plugin_hooks::{HookRegistrar, HookSource, OnAsyncRequest};
use brocanth::plugin_order::{Order, Phase};
use brocanth::routing::Verb;
use brocanth_middleware::{Csrf, CsrfConfig};
use brocanth_storage::routes::{Downloads, FileRoutes, RoutesConfig, UploadSlots};
use brocanth_storage::{
    FileTokenKey, FileTokens, LocalDisk, ObjectInfo, ObjectKey, Storage, VariantFormat, VariantSpec,
};
use brocanth_test::{TestClient, TestRequest, TestResponse};

/// The one future at a time a test needs. The disk backend never waits on
/// a socket, so polling on this thread and parking is enough.
fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
        std::thread::park();
    }
}

/// The plugin a project writes, cut down: the two hooks around the CSRF
/// check.
struct Files {
    routes: FileRoutes,
}

impl Plugin for Files {
    type Config = FileRoutes;
    type Provides = NoContext;
    const NAME: &'static str = "storage_routes";
    const INSTALLS_HOOKS: bool = true;

    fn new(routes: FileRoutes) -> Self {
        Self { routes }
    }

    /// As the generated plugin does: the upload's body streams.
    fn after_config(
        &mut self,
        lc: &mut brocanth::plugin_api::Lifecycle<'_>,
    ) -> Result<(), PluginError> {
        self.routes.plan_uploads(lc.body_plans());
        Ok(())
    }
}

impl HookSource for Files {
    type Families = OnAsyncRequest;

    fn install_hooks(&self, registrar: &mut HookRegistrar<'_>) -> Result<(), PluginError> {
        registrar.request_async("lift", Phase::Guard, Order::new(), self.routes.csrf_lift());
        registrar.request_async("answer", Phase::Cache, Order::new(), self.routes.clone());
        Ok(())
    }
}

const CSRF: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

struct Rig {
    /// The client, behind a closure: its type names the application's
    /// plugin list.
    send: Box<dyn Fn(TestRequest) -> TestResponse>,
    routes: FileRoutes,
    store: Arc<dyn Storage>,
    _dir: tempfile::TempDir,
}

/// Identical uploads share one content address, so a test can name it.
fn deduping() -> RoutesConfig {
    RoutesConfig {
        dedupe: true,
        ..RoutesConfig::default()
    }
}

fn rig(config: RoutesConfig, open: bool) -> Rig {
    rig_with(config, open, CsrfConfig::default(), &[])
}

/// The token service the rig signs with, so a test can mint its own.
fn tokens() -> FileTokens {
    FileTokens::new(FileTokenKey::from_secret(b"test secret"))
}

/// A rig with its own CSRF configuration and the `storage_routes` hooks
/// named in `off` turned off, as `src/modules/storage_routes.rs` does.
fn rig_with(config: RoutesConfig, open: bool, csrf: CsrfConfig, off: &[&'static str]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
    rig_over(dir, store, config, open, csrf, off)
}

/// A rig over a store the test built.
fn rig_over(
    dir: tempfile::TempDir,
    store: Arc<dyn Storage>,
    config: RoutesConfig,
    open: bool,
    csrf: CsrfConfig,
    off: &[&'static str],
) -> Rig {
    let tokens = tokens();
    let routes = FileRoutes::new(
        store.clone(),
        tokens,
        config,
        move |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| open,
    )
    .unwrap();
    let app = AppBuilder::new()
        .plugin_hooking(Csrf::new(csrf))
        .plugin_hooking(Files::new(routes.clone()))
        .hooks_off("storage_routes", off.iter().copied())
        .build()
        .expect("an application");
    let client = TestClient::new(app);
    Rig {
        send: Box::new(move |request| block_on(client.send_async(request))),
        routes,
        store,
        _dir: dir,
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(width, height, image::Rgb([200, 30, 30]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A plain HTML form: the CSRF token in a field, the file in another.
fn form(fields: &[(&str, &str)], file: (&str, &str, &[u8])) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                .as_bytes(),
        );
    }
    let (filename, content_type, bytes) = file;
    body.extend_from_slice(
        format!(
            "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
             Content-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n--b--\r\n");
    body
}

fn upload(rig: &Rig, body: Vec<u8>) -> TestResponse {
    (rig.send)(
        TestRequest::post("/files")
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .body("multipart/form-data; boundary=b", body),
    )
}

fn get(rig: &Rig, target: &str) -> TestResponse {
    (rig.send)(TestRequest::get(target))
}

#[test]
fn a_form_uploads_without_a_script_and_comes_back_to_its_page() {
    let rig = rig(deduping(), true);
    let image = png(40, 20);
    let sent = upload(
        &rig,
        form(
            &[("_csrf_token", CSRF), ("return_to", "/posts/new")],
            ("cat.png", "text/html", &image),
        ),
    );
    assert_eq!(sent.status(), 303, "{}", sent.text());
    let back = sent.location().unwrap().to_string();
    assert!(back.starts_with("/posts/new?file="), "{back}");
    let key = ObjectKey::of(&image);
    assert!(
        back.contains(&key.to_hex()),
        "the address is the content: {back}"
    );

    // The link it handed back opens the file, served as what the bytes are.
    let token = back.split("token=").nth(1).unwrap();
    let file = get(&rig, &format!("/files/{}?token={token}", key.to_hex()));
    assert_eq!(file.status(), 200);
    assert_eq!(file.header("content-type"), Some("image/png"));
    assert_eq!(file.body(), image.as_slice());
    assert_eq!(file.header("x-content-type-options"), Some("nosniff"));
    assert!(
        file.header("content-disposition").is_none(),
        "an image is inline"
    );

    // A copy the browser holds is not sent again.
    let etag = file.header("etag").unwrap().to_string();
    let again = (rig.send)(
        TestRequest::get(format!("/files/{}?token={token}", key.to_hex()))
            .header("if-none-match", &etag),
    );
    assert_eq!(again.status(), 304);
}

#[test]
fn an_upload_with_no_csrf_token_stops_at_the_check() {
    let rig = rig(deduping(), true);
    let sent = upload(&rig, form(&[], ("a.png", "image/png", &png(2, 2))));
    assert_eq!(sent.status(), 403);
    let forged = upload(
        &rig,
        form(
            &[("_csrf_token", &"cd".repeat(32))],
            ("a.png", "image/png", &png(2, 2)),
        ),
    );
    assert_eq!(forged.status(), 403);
    assert!(!block_on(rig.store.exists(&ObjectKey::of(&png(2, 2)))).unwrap());
}

#[test]
fn the_guard_decides_who_may_upload() {
    let rig = rig(RoutesConfig::default(), false);
    let sent = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.png", "image/png", &png(2, 2))),
    );
    assert_eq!(sent.status(), 403);
    assert!(sent.text().contains("help:"), "{}", sent.text());
}

#[test]
fn a_file_past_the_limit_is_refused() {
    let config = RoutesConfig {
        max_bytes: 10,
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let sent = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.bin", "x/y", &[7_u8; 64])),
    );
    assert_eq!(sent.status(), 413);
}

#[test]
fn a_download_needs_a_token_for_that_file() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(b"secret notes", &ObjectInfo::new())).unwrap();
    let other = block_on(rig.store.put(b"other", &ObjectInfo::new())).unwrap();
    let hex = key.to_hex();

    assert_eq!(get(&rig, &format!("/files/{hex}")).status(), 403);
    assert_eq!(
        get(&rig, &format!("/files/{hex}?token=forged.token")).status(),
        403
    );
    // A token for another file opens only that one.
    let wrong = rig.routes.url(&other);
    let wrong_token = wrong.split("token=").nth(1).unwrap();
    assert_eq!(
        get(&rig, &format!("/files/{hex}?token={wrong_token}")).status(),
        403
    );

    // Not an image, so an attachment that runs nothing when opened.
    let file = get(&rig, &rig.routes.url(&key));
    assert_eq!(file.status(), 200);
    assert_eq!(file.body(), b"secret notes");
    assert_eq!(
        file.header("content-type"),
        Some("application/octet-stream")
    );
    assert!(file
        .header("content-disposition")
        .unwrap()
        .starts_with("attachment"));
    assert_eq!(file.header("content-security-policy"), Some("sandbox"));
    assert!(file.header("cache-control").unwrap().starts_with("private"));

    assert_eq!(get(&rig, "/files/not-an-address").status(), 404);
    let post = (rig.send)(
        TestRequest::post(format!("/files/{hex}"))
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .header("x-csrf-token", CSRF),
    );
    assert_eq!(post.status(), 405);
}

#[test]
fn public_routes_serve_without_a_token_and_cache_for_ever() {
    let config = RoutesConfig {
        public: true,
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let key = block_on(rig.store.put(b"public", &ObjectInfo::new())).unwrap();
    let file = get(&rig, &format!("/files/{}", key.to_hex()));
    assert_eq!(file.status(), 200);
    assert!(file.header("cache-control").unwrap().contains("immutable"));
}

#[test]
fn a_thumbnail_is_rendered_once_and_then_read_from_the_cache() {
    let config = RoutesConfig {
        thumb_sizes: vec!["30x20".parse().unwrap()],
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let key = block_on(rig.store.put(&png(300, 200), &ObjectInfo::new())).unwrap();
    let url = rig.routes.url(&key);
    let thumb = get(&rig, &format!("{url}&thumb=30x20"));
    assert_eq!(thumb.status(), 200, "{}", thumb.text());
    let small = image::load_from_memory(thumb.body()).unwrap();
    assert_eq!((small.width(), small.height()), (30, 20));
    let spec = "30x20".parse().unwrap();
    assert!(
        block_on(rig.store.get_variant(&key, spec))
            .unwrap()
            .is_some(),
        "cached"
    );

    assert_eq!(get(&rig, &format!("{url}&thumb=huge")).status(), 400);
    let text = block_on(rig.store.put(b"plain text", &ObjectInfo::new())).unwrap();
    let text_url = rig.routes.url(&text);
    assert_eq!(get(&rig, &format!("{text_url}&thumb=30x20")).status(), 415);
}

#[test]
fn a_size_outside_the_list_is_refused_before_anything_is_rendered() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(&png(300, 200), &ObjectInfo::new())).unwrap();
    let url = rig.routes.url(&key);
    let refused = get(&rig, &format!("{url}&thumb=31x20"));
    assert_eq!(refused.status(), 400);
    assert!(refused
        .text()
        .contains("help: ask for one of 150x150t, 300x200, 600x600f"));
    let spec = "31x20".parse().unwrap();
    assert!(block_on(rig.store.get_variant(&key, spec))
        .unwrap()
        .is_none());
    assert_eq!(get(&rig, &format!("{url}&thumb=300x200")).status(), 200);
}

#[test]
fn two_uploads_of_one_file_get_two_addresses_unless_the_config_dedupes() {
    let send = |rig: &Rig| {
        upload(
            rig,
            form(&[("_csrf_token", CSRF)], ("a.txt", "text/plain", b"same")),
        )
    };
    let rig = rig(RoutesConfig::default(), true);
    let (one, two) = (send(&rig), send(&rig));
    assert_eq!((one.status(), two.status()), (201, 201));
    assert_ne!(one.text(), two.text(), "each upload has its own address");

    let config = RoutesConfig {
        dedupe: true,
        ..RoutesConfig::default()
    };
    let rig = rig_with(config, true, CsrfConfig::default(), &[]);
    let (one, two) = (send(&rig), send(&rig));
    assert_eq!(one.text(), two.text(), "one address for one content");
}

#[test]
fn a_name_outside_ascii_keeps_its_attachment_header() {
    let rig = rig(RoutesConfig::default(), true);
    let about = ObjectInfo::new().with_filename("résumé.pdf");
    let key = block_on(rig.store.put(b"%PDF-1.7", &about)).unwrap();
    let file = get(&rig, &rig.routes.url(&key));
    assert_eq!(file.status(), 200);
    assert_eq!(
        file.header("content-disposition").unwrap(),
        "attachment; filename=\"r_sum_.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf"
    );
}

#[test]
fn thumbnails_turned_off_are_not_found() {
    let config = RoutesConfig {
        thumbnails: false,
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let key = block_on(rig.store.put(&png(30, 20), &ObjectInfo::new())).unwrap();
    let thumb = get(&rig, &format!("{}&thumb=10x10", rig.routes.url(&key)));
    assert_eq!(thumb.status(), 404);
}

#[test]
fn every_other_path_reaches_the_router() {
    let rig = rig(RoutesConfig::default(), true);
    // No route table, so the router answers 404 for both; the point is that
    // the hooks let them through rather than answering 403 or 405.
    assert_eq!(get(&rig, "/files").status(), 404);
    assert_eq!(get(&rig, "/filesystem").status(), 404);
    assert_eq!(get(&rig, "/files/a/b").status(), 404);
}

/// A multipart body with only text fields.
fn fields_only(fields: &[(&str, &str)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                .as_bytes(),
        );
    }
    body.extend_from_slice(b"--b--\r\n");
    body
}

/// The token in a `Location` or a URL.
fn token_in(url: &str) -> &str {
    url.split("token=")
        .nth(1)
        .unwrap()
        .split(['&', '#'])
        .next()
        .unwrap()
}

#[test]
fn a_form_with_no_file_part_is_a_400_that_names_the_field() {
    let rig = rig(RoutesConfig::default(), true);
    let sent = upload(&rig, fields_only(&[("_csrf_token", CSRF), ("title", "x")]));
    assert_eq!(sent.status(), 400, "{}", sent.text());
    assert!(sent.text().contains("`file`"), "{}", sent.text());
}

#[test]
fn an_empty_file_is_a_400() {
    let rig = rig(RoutesConfig::default(), true);
    let sent = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.txt", "text/plain", b"")),
    );
    assert_eq!(sent.status(), 400, "{}", sent.text());
}

#[test]
fn a_body_that_is_not_multipart_is_a_415_with_help() {
    let rig = rig(RoutesConfig::default(), true);
    let sent = (rig.send)(
        TestRequest::post("/files")
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .header("x-csrf-token", CSRF)
            .body("application/x-www-form-urlencoded", b"file=abc".to_vec()),
    );
    assert_eq!(sent.status(), 415);
    assert!(sent.text().contains("help:"), "{}", sent.text());

    let no_boundary = (rig.send)(
        TestRequest::post("/files")
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .header("x-csrf-token", CSRF)
            .body("multipart/form-data", b"--b--\r\n".to_vec()),
    );
    assert_eq!(no_boundary.status(), 400, "{}", no_boundary.text());
}

#[test]
fn a_file_of_exactly_max_bytes_is_taken_and_one_byte_more_is_not() {
    let config = RoutesConfig {
        max_bytes: 64,
        ..deduping()
    };
    let rig = rig(config, true);
    let fits = [1_u8; 64];
    let sent = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.bin", "x/y", &fits)),
    );
    assert_eq!(sent.status(), 201, "{}", sent.text());
    assert_eq!(sent.text(), ObjectKey::of(&fits).to_hex());

    let over = [2_u8; 65];
    let sent = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.bin", "x/y", &over)),
    );
    assert_eq!(sent.status(), 413, "{}", sent.text());
    assert!(!block_on(rig.store.exists(&ObjectKey::of(&over))).unwrap());
}

#[test]
fn a_refused_upload_stores_nothing() {
    let rig = rig(deduping(), false);
    let bytes = png(3, 3);
    let sent = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.png", "image/png", &bytes)),
    );
    assert_eq!(sent.status(), 403);
    assert!(!block_on(rig.store.exists(&ObjectKey::of(&bytes))).unwrap());
}

#[test]
fn a_fetch_caller_uploads_with_the_header_and_gets_201_with_the_link() {
    let rig = rig(deduping(), true);
    let bytes = b"notes from a script".to_vec();
    let sent = (rig.send)(
        TestRequest::post("/files")
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .header("x-csrf-token", CSRF)
            .body(
                "multipart/form-data; boundary=b",
                form(&[], ("n.txt", "text/plain", &bytes)),
            ),
    );
    assert_eq!(sent.status(), 201, "{}", sent.text());
    let hex = ObjectKey::of(&bytes).to_hex();
    assert_eq!(sent.text(), hex);
    let location = sent.location().unwrap().to_string();
    assert!(
        location.starts_with(&format!("/files/{hex}?token=")),
        "{location}"
    );
    let file = get(&rig, &location);
    assert_eq!(file.status(), 200);
    assert_eq!(file.body(), bytes.as_slice());
}

#[test]
fn an_expired_token_is_refused_like_a_forged_one() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(b"short lived", &ObjectInfo::new())).unwrap();
    let hex = key.to_hex();
    let now = brocanth_storage::token::now();

    let old = tokens().issue_at(&key, now - 10 * 60);
    let expired = get(&rig, &format!("/files/{hex}?token={}", old.as_str()));
    assert_eq!(expired.status(), 403);

    let fresh = tokens().issue_at(&key, now);
    assert_eq!(
        get(&rig, &format!("/files/{hex}?token={}", fresh.as_str())).status(),
        200
    );
    // Signed with another key: the token of another deployment.
    let foreign = FileTokens::new(FileTokenKey::from_secret(b"another secret")).issue(&key);
    let refused = get(&rig, &format!("/files/{hex}?token={}", foreign.as_str()));
    assert_eq!(refused.status(), 403);
    assert_eq!(refused.text(), expired.text(), "one answer for both");
}

#[test]
fn a_token_changed_by_one_character_is_refused() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(b"tamper me", &ObjectInfo::new())).unwrap();
    let url = rig.routes.url(&key);
    let token = token_in(&url).to_string();
    for at in [0, token.len() / 2, token.len() - 1] {
        let mut bytes = token.clone().into_bytes();
        bytes[at] = if bytes[at] == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(bytes).unwrap();
        let answer = get(&rig, &format!("/files/{}?token={tampered}", key.to_hex()));
        assert_eq!(answer.status(), 403, "byte {at}");
    }
}

#[test]
fn a_public_route_still_refuses_a_bad_token() {
    let config = RoutesConfig {
        public: true,
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let key = block_on(rig.store.put(b"public", &ObjectInfo::new())).unwrap();
    let answer = get(&rig, &format!("/files/{}?token=forged.token", key.to_hex()));
    assert_eq!(answer.status(), 403);
}

#[test]
fn a_path_that_climbs_out_of_the_store_is_never_a_file() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(b"inside", &ObjectInfo::new())).unwrap();
    let token = token_in(&rig.routes.url(&key)).to_string();
    for path in [
        "/files/..",
        "/files/../../etc/passwd",
        "/files/..%2f..%2fetc%2fpasswd",
        "/files/%2e%2e",
        "/files/%2e%2e%2f%2e%2e%2fetc%2fpasswd",
        "/files/..\\..\\etc\\passwd",
    ] {
        let answer = get(&rig, &format!("{path}?token={token}"));
        assert_eq!(answer.status(), 404, "{path}: {}", answer.text());
    }
    // An address with a path in it: two segments, so the router's.
    let answer = get(&rig, &format!("/files/{}/..?token={token}", key.to_hex()));
    assert_eq!(answer.status(), 404);
}

#[test]
fn a_return_to_off_this_site_is_never_followed() {
    let rig = rig(RoutesConfig::default(), true);
    for (n, to) in [
        "//evil.example/",
        "https://evil.example/",
        "/\\evil.example",
        "\\\\evil.example",
        "javascript:alert(1)",
        " //evil.example",
        "/ok\r\nset-cookie: a=b",
        "/ok\tx",
        "evil.example",
    ]
    .into_iter()
    .enumerate()
    {
        let bytes = format!("file {n}").into_bytes();
        let sent = upload(
            &rig,
            form(
                &[("_csrf_token", CSRF), ("return_to", to)],
                ("a.txt", "text/plain", &bytes),
            ),
        );
        assert_eq!(sent.status(), 201, "{to:?} was followed");
        let location = sent.location().unwrap();
        assert!(location.starts_with("/files/"), "{to:?}: {location}");
        assert!(sent.header("set-cookie").is_none_or(|c| !c.contains("a=b")));
    }
}

#[test]
fn a_return_to_keeps_its_query_and_its_fragment() {
    let rig = rig(deduping(), true);
    let bytes = b"with a query".to_vec();
    let hex = ObjectKey::of(&bytes).to_hex();
    let sent = upload(
        &rig,
        form(
            &[("_csrf_token", CSRF), ("return_to", "/posts/new?draft=1")],
            ("a.txt", "text/plain", &bytes),
        ),
    );
    assert_eq!(sent.status(), 303);
    let back = sent.location().unwrap();
    assert!(
        back.starts_with(&format!("/posts/new?draft=1&file={hex}&token=")),
        "{back}"
    );

    let sent = upload(
        &rig,
        form(
            &[("_csrf_token", CSRF), ("return_to", "/posts/new#photos")],
            ("a.txt", "text/plain", &bytes),
        ),
    );
    let back = sent.location().unwrap();
    assert!(
        back.starts_with(&format!("/posts/new?file={hex}&token=")),
        "the query is before the fragment: {back}"
    );
    assert!(back.ends_with("#photos"), "{back}");
    // The token in it still opens the file.
    let file = get(&rig, &format!("/files/{hex}?token={}", token_in(back)));
    assert_eq!(file.status(), 200);
}

#[test]
fn an_uploaded_page_is_served_as_an_attachment_that_runs_nothing() {
    let rig = rig(RoutesConfig::default(), true);
    let page = b"<html><script>alert(document.cookie)</script></html>".to_vec();
    let sent = upload(
        &rig,
        form(
            &[("_csrf_token", CSRF)],
            ("evil\".html; x=\"y", "text/html", &page),
        ),
    );
    assert_eq!(sent.status(), 201, "{}", sent.text());
    let file = get(&rig, sent.location().unwrap());
    assert_eq!(file.status(), 200);
    assert_ne!(file.header("content-type"), Some("text/html"));
    assert!(!file.header("content-type").unwrap().contains("html"));
    let disposition = file.header("content-disposition").unwrap();
    assert!(
        disposition.starts_with("attachment; filename=\""),
        "{disposition}"
    );
    assert_eq!(
        disposition.matches('"').count(),
        2,
        "the name cannot close the quotes: {disposition}"
    );
    assert_eq!(file.header("content-security-policy"), Some("sandbox"));
    assert_eq!(file.header("x-content-type-options"), Some("nosniff"));
}

#[test]
fn a_thumbnail_size_out_of_bounds_is_a_400_with_the_shape() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(&png(40, 40), &ObjectInfo::new())).unwrap();
    let url = rig.routes.url(&key);
    for size in [
        "0x0",
        "4097x10",
        "10x4097",
        "-1x10",
        "99999999999x1",
        "10x10q",
        "10",
        "x",
        "0x10f",
        "1234567890123x1",
    ] {
        let answer = get(&rig, &format!("{url}&thumb={size}"));
        assert_eq!(answer.status(), 400, "{size}: {}", answer.text());
        assert!(answer.text().contains("300x200"), "{}", answer.text());
    }
}

#[test]
fn a_source_image_too_large_for_a_thumbnail_is_a_413() {
    let rig = rig(RoutesConfig::default(), true);
    let wide = png(brocanth_storage::MAX_SOURCE_DIM + 1, 1);
    let key = block_on(rig.store.put(&wide, &ObjectInfo::new())).unwrap();
    let answer = get(&rig, &format!("{}&thumb=150x150t", rig.routes.url(&key)));
    assert_eq!(answer.status(), 413, "{}", answer.text());
    // The original is still served: the limit is on decoding, not storing.
    assert_eq!(get(&rig, &rig.routes.url(&key)).status(), 200);
}

#[test]
fn a_thumbnail_has_its_own_entity_tag() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(&png(60, 40), &ObjectInfo::new())).unwrap();
    let url = rig.routes.url(&key);
    let original = get(&rig, &url);
    let thumb = get(&rig, &format!("{url}&thumb=150x150t"));
    let tag = thumb.header("etag").unwrap().to_string();
    assert_ne!(Some(tag.as_str()), original.header("etag"));
    let again =
        (rig.send)(TestRequest::get(format!("{url}&thumb=150x150t")).header("if-none-match", &tag));
    assert_eq!(again.status(), 304);
    assert!(again.body().is_empty());
    // The original's tag does not stand for the thumbnail.
    let other = (rig.send)(
        TestRequest::get(format!("{url}&thumb=300x200"))
            .header("if-none-match", original.header("etag").unwrap()),
    );
    assert_eq!(other.status(), 200);
}

#[test]
fn head_sends_the_headers_without_the_bytes() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(b"twelve bytes", &ObjectInfo::new())).unwrap();
    let answer = (rig.send)(TestRequest::new(Verb::Head, rig.routes.url(&key)));
    assert_eq!(answer.status(), 200);
    assert!(answer.body().is_empty());
    assert_eq!(answer.header("etag"), Some(key.etag().as_str()));
}

#[test]
fn another_verb_on_a_file_is_a_405_that_names_get() {
    let rig = rig(RoutesConfig::default(), true);
    let key = block_on(rig.store.put(b"keep me", &ObjectInfo::new())).unwrap();
    for verb in [Verb::Delete, Verb::Put, Verb::Patch] {
        let answer = (rig.send)(
            TestRequest::new(verb, format!("/files/{}", key.to_hex()))
                .header("cookie", &format!("__Host-csrf_token={CSRF}"))
                .header("x-csrf-token", CSRF),
        );
        assert_eq!(answer.status(), 405, "{verb:?}");
        assert_eq!(answer.header("allow"), Some("GET, HEAD"));
    }
    assert!(block_on(rig.store.exists(&key)).unwrap());
}

#[test]
fn the_lift_never_overrides_a_header_the_caller_sent() {
    let rig = rig(RoutesConfig::default(), true);
    let sent = (rig.send)(
        TestRequest::post("/files")
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .header("x-csrf-token", &"cd".repeat(32))
            .body(
                "multipart/form-data; boundary=b",
                form(&[("_csrf_token", CSRF)], ("a.txt", "text/plain", b"x")),
            ),
    );
    assert_eq!(sent.status(), 403);
}

#[test]
fn with_the_lift_hook_off_a_plain_form_stops_at_the_csrf_check() {
    let rig = rig_with(
        RoutesConfig::default(),
        true,
        CsrfConfig::default(),
        &["lift"],
    );
    let bytes = b"no lift".to_vec();
    let sent = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.txt", "text/plain", &bytes)),
    );
    assert_eq!(
        sent.status(),
        403,
        "the field reached the check: {}",
        sent.text()
    );
    assert!(!block_on(rig.store.exists(&ObjectKey::of(&bytes))).unwrap());
    // A fetch caller's header does not need the hook.
    let sent = (rig.send)(
        TestRequest::post("/files")
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .header("x-csrf-token", CSRF)
            .body(
                "multipart/form-data; boundary=b",
                form(&[], ("a.txt", "text/plain", &bytes)),
            ),
    );
    assert_eq!(sent.status(), 201, "{}", sent.text());
}

#[test]
fn the_csrf_settings_name_the_field_and_the_header() {
    let config = RoutesConfig {
        csrf_field: "authenticity".to_string(),
        csrf_header: "x-authenticity".to_string(),
        ..RoutesConfig::default()
    };
    let csrf = CsrfConfig::default()
        .field("authenticity")
        .header("x-authenticity");
    let rig = rig_with(config, true, csrf, &[]);
    let ok = upload(
        &rig,
        form(&[("authenticity", CSRF)], ("a.txt", "text/plain", b"one")),
    );
    assert_eq!(ok.status(), 201, "{}", ok.text());
    let old_name = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.txt", "text/plain", b"two")),
    );
    assert_eq!(old_name.status(), 403);
}

#[test]
fn the_path_setting_moves_both_routes() {
    let config = RoutesConfig {
        path: "/uploads/".to_string(),
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    assert_eq!(rig.routes.path(), "/uploads");
    let bytes = b"moved".to_vec();
    let sent = (rig.send)(
        TestRequest::post("/uploads")
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .body(
                "multipart/form-data; boundary=b",
                form(&[("_csrf_token", CSRF)], ("a.txt", "text/plain", &bytes)),
            ),
    );
    assert_eq!(sent.status(), 201, "{}", sent.text());
    let location = sent.location().unwrap();
    assert!(location.starts_with("/uploads/"), "{location}");
    assert_eq!(get(&rig, location).status(), 200);
    // The default path is the router's now.
    let hex = ObjectKey::of(&bytes).to_hex();
    let token = token_in(location);
    assert_eq!(
        get(&rig, &format!("/files/{hex}?token={token}")).status(),
        404
    );
}

#[test]
fn the_field_setting_names_the_file_part() {
    let config = RoutesConfig {
        field: "upload".to_string(),
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let sent = upload(
        &rig,
        form(&[("_csrf_token", CSRF)], ("a.txt", "text/plain", b"x")),
    );
    assert_eq!(sent.status(), 400);
    assert!(sent.text().contains("`upload`"), "{}", sent.text());
}

#[test]
fn a_path_or_a_limit_that_cannot_work_is_refused_when_built() {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
    let build = |config: RoutesConfig| {
        FileRoutes::new(
            store.clone(),
            tokens(),
            config,
            |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| true,
        )
    };
    for path in ["files", "/", "", "//"] {
        let err = build(RoutesConfig {
            path: path.to_string(),
            ..RoutesConfig::default()
        })
        .expect_err(path);
        assert!(err.to_string().contains("help:"), "{err}");
    }
    let err = build(RoutesConfig {
        max_bytes: 0,
        ..RoutesConfig::default()
    })
    .expect_err("max_bytes 0");
    assert!(err.to_string().contains("help:"), "{err}");
}

#[test]
fn an_upload_limit_is_capped_at_5_gib_and_not_by_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
    let build = |config: RoutesConfig| {
        FileRoutes::new(
            store.clone(),
            tokens(),
            config,
            |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| true,
        )
    };
    let ceiling = brocanth_storage::MAX_STREAM_BYTES as usize;
    assert_eq!(ceiling, 5 << 30);
    // Past the server's 16 MiB: the upload streams under its own plan.
    build(RoutesConfig {
        max_bytes: 100 << 20,
        ..RoutesConfig::default()
    })
    .expect("past the server cap");
    build(RoutesConfig {
        max_bytes: ceiling,
        ..RoutesConfig::default()
    })
    .expect("at the ceiling");
    let err = build(RoutesConfig {
        max_bytes: ceiling + 1,
        ..RoutesConfig::default()
    })
    .expect_err("past the ceiling");
    let text = err.to_string();
    assert!(
        text.contains("max_bytes is 5368709121") && text.contains("help:"),
        "{text}"
    );
    let err = build(RoutesConfig {
        uploads: UploadSlots::new(0),
        ..RoutesConfig::default()
    })
    .expect_err("no slot");
    assert!(err.to_string().contains("max_concurrent_uploads"), "{err}");
    let err = build(RoutesConfig {
        upload_timeout: Duration::ZERO,
        ..RoutesConfig::default()
    })
    .expect_err("no time");
    assert!(err.to_string().contains("upload_timeout"), "{err}");
}

#[test]
fn the_upload_plans_its_body_with_the_limit_and_the_timeout() {
    let config = RoutesConfig {
        max_bytes: 100 << 20,
        upload_timeout: Duration::from_secs(600),
        path: "/uploads/".to_string(),
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let plan = rig.routes.body_plan();
    assert_eq!(plan.verb(), Verb::Post);
    assert_eq!(plan.path(), "/uploads");
    // The file, and 64 KiB for the fields and the boundaries.
    assert_eq!(plan.max_bytes(), (100 << 20) + 64 * 1024);
    assert_eq!(plan.total_timeout(), Duration::from_secs(600));
    assert_eq!(plan.idle_timeout(), brocanth::plugin_body::BODY_IDLE);
}

#[test]
fn the_defaults_are_what_the_module_doc_says() {
    let config = RoutesConfig::default();
    assert_eq!(config.path, "/files");
    assert_eq!(config.max_bytes, 2_097_152);
    assert_eq!(config.upload_timeout, Duration::from_secs(3600));
    assert_eq!(config.uploads.size(), 8);
    assert_eq!(config.uploads.wait_time(), Duration::from_secs(30));
    assert_eq!(config.field, "file");
    assert!(!config.public);
    assert!(config.thumbnails);
    assert_eq!(config.csrf_field, "_csrf_token");
    assert_eq!(config.csrf_header, "x-csrf-token");
}

/// A rig that converts thumbnails to the formats listed.
fn converting(formats: &[VariantFormat]) -> RoutesConfig {
    RoutesConfig {
        thumb_sizes: vec!["30x20".parse().unwrap()],
        formats: formats.to_vec(),
        ..RoutesConfig::default()
    }
}

/// A PNG with an alpha channel: a logo, which WebP keeps transparent.
fn logo(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([20, 90, 200, 128]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn fmt_converts_a_thumbnail_to_a_listed_format_and_caches_it_apart() {
    let rig = rig(converting(&[VariantFormat::WebP, VariantFormat::Png]), true);
    let key = block_on(rig.store.put(&logo(300, 200), &ObjectInfo::new())).unwrap();
    let url = rig.routes.url(&key);

    let webp = get(&rig, &format!("{url}&thumb=30x20&fmt=webp"));
    assert_eq!(webp.status(), 200, "{}", webp.text());
    assert_eq!(webp.header("content-type"), Some("image/webp"));
    let decoded = image::load_from_memory_with_format(webp.body(), image::ImageFormat::WebP)
        .expect("a WebP image");
    assert_eq!((decoded.width(), decoded.height()), (30, 20));
    assert!(decoded.color().has_alpha(), "WebP keeps the transparency");

    // The default thumbnail and the WebP one are two cache entries and two
    // entity tags.
    let plain = get(&rig, &format!("{url}&thumb=30x20"));
    assert_eq!(plain.header("content-type"), Some("image/png"));
    assert_ne!(plain.header("etag"), webp.header("etag"));
    let spec: VariantSpec = "30x20".parse().unwrap();
    let cached = block_on(
        rig.store
            .get_variant(&key, spec.with_format(Some(VariantFormat::WebP))),
    );
    assert!(cached.unwrap().is_some(), "the WebP rendering is cached");
}

#[test]
fn fmt_is_refused_unless_listed_and_beside_a_thumbnail() {
    let listing = rig(converting(&[VariantFormat::WebP]), true);
    let key = block_on(listing.store.put(&png(300, 200), &ObjectInfo::new())).unwrap();
    let url = listing.routes.url(&key);
    let unlisted = get(&listing, &format!("{url}&thumb=30x20&fmt=png"));
    assert_eq!(unlisted.status(), 400);
    assert!(
        unlisted.text().contains("help: ask for one of webp"),
        "{}",
        unlisted.text()
    );
    assert_eq!(
        get(&listing, &format!("{url}&thumb=30x20&fmt=jpg")).status(),
        400
    );
    let alone = get(&listing, &format!("{url}&fmt=webp"));
    assert_eq!(alone.status(), 400);
    assert!(
        alone.text().contains("help: add `&thumb=`"),
        "{}",
        alone.text()
    );

    // Without the `image` module the list is empty and every format is
    // refused.
    let plain = rig(RoutesConfig::default(), true);
    let key = block_on(plain.store.put(&png(300, 200), &ObjectInfo::new())).unwrap();
    let url = plain.routes.url(&key);
    assert_eq!(
        get(&plain, &format!("{url}&thumb=300x200&fmt=webp")).status(),
        400
    );
}

#[test]
fn a_source_past_max_pixels_is_a_413_before_it_is_decoded() {
    let config = RoutesConfig {
        max_pixels: 100 * 100,
        ..converting(&[VariantFormat::Jpeg])
    };
    let rig = rig(config, true);
    let big = block_on(rig.store.put(&png(101, 100), &ObjectInfo::new())).unwrap();
    let answer = get(
        &rig,
        &format!("{}&thumb=30x20&fmt=jpeg", rig.routes.url(&big)),
    );
    assert_eq!(answer.status(), 413, "{}", answer.text());
    let small = block_on(rig.store.put(&png(100, 100), &ObjectInfo::new())).unwrap();
    let answer = get(
        &rig,
        &format!("{}&thumb=30x20&fmt=jpeg", rig.routes.url(&small)),
    );
    assert_eq!(answer.status(), 200, "{}", answer.text());
    assert_eq!(answer.header("content-type"), Some("image/jpeg"));
}

#[test]
fn a_pixel_cap_past_the_decoder_budget_or_formats_without_thumbnails_stop_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
    let refuse = |config: RoutesConfig| match FileRoutes::new(
        store.clone(),
        tokens(),
        config,
        |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| false,
    ) {
        Ok(_) => panic!("the routes started"),
        Err(e) => e.to_string(),
    };
    let too_many = refuse(RoutesConfig {
        max_pixels: brocanth_storage::MAX_SOURCE_PIXELS + 1,
        ..RoutesConfig::default()
    });
    assert!(too_many.contains("help: set `max_pixels`"), "{too_many}");
    let no_thumbs = refuse(RoutesConfig {
        thumbnails: false,
        formats: vec![VariantFormat::WebP],
        ..RoutesConfig::default()
    });
    assert!(no_thumbs.contains("help: empty `formats`"), "{no_thumbs}");
}

#[test]
fn srcset_lists_each_sized_thumbnail_with_its_width() {
    let tokens = tokens();
    let key = ObjectKey::parse(&"ab".repeat(32)).unwrap();
    let token = tokens.issue(&key);
    let sizes: Vec<VariantSpec> = ["150x150t", "0x200", "600x600f"]
        .iter()
        .map(|s| {
            s.parse::<VariantSpec>()
                .unwrap()
                .with_format(Some(VariantFormat::WebP))
        })
        .collect();
    let set = brocanth_storage::routes::srcset("/files", &key, &token, &sizes);
    let hex = key.to_hex();
    let t = token.as_str();
    assert_eq!(
        set,
        format!(
            "/files/{hex}?token={t}&thumb=150x150t&fmt=webp 150w, \
             /files/{hex}?token={t}&thumb=600x600f&fmt=webp 600w"
        )
    );
}

// -- redirected downloads (docs/object-storage.md §9.3) -----------------

/// A bucket on a disk that signs like a cloud: a URL on `https://bucket.test`
/// with the overrides in its query and a counter, so a test sees how many
/// URLs were signed.
struct Signing {
    disk: brocanth_storage::FsBucket,
    signed: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl brocanth_storage::Bucket for Signing {
    async fn put(
        &self,
        path: &brocanth_storage::ObjectPath,
        body: brocanth_storage::Body,
        options: brocanth_storage::PutOptions,
    ) -> Result<brocanth_storage::ObjectHead, brocanth_storage::StorageError> {
        self.disk.put(path, body, options).await
    }

    async fn get(
        &self,
        path: &brocanth_storage::ObjectPath,
        range: Option<brocanth_storage::ByteRange>,
    ) -> Result<brocanth_storage::GetObject, brocanth_storage::StorageError> {
        self.disk.get(path, range).await
    }

    async fn head(
        &self,
        path: &brocanth_storage::ObjectPath,
    ) -> Result<brocanth_storage::ObjectHead, brocanth_storage::StorageError> {
        self.disk.head(path).await
    }

    async fn delete(
        &self,
        path: &brocanth_storage::ObjectPath,
    ) -> Result<(), brocanth_storage::StorageError> {
        self.disk.delete(path).await
    }

    async fn list(
        &self,
        prefix: &str,
    ) -> Result<Vec<brocanth_storage::Listed>, brocanth_storage::StorageError> {
        self.disk.list(prefix).await
    }

    async fn signed_url(
        &self,
        _method: brocanth_storage::SignedMethod,
        path: &brocanth_storage::ObjectPath,
        ttl: std::time::Duration,
        overrides: &brocanth_storage::SignedGet,
    ) -> Result<Option<String>, brocanth_storage::StorageError> {
        let n = self
            .signed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut url = format!("https://bucket.test/{path}?expires={}&n={n}", ttl.as_secs());
        for (k, v) in overrides.query() {
            url.push_str(&format!(
                "&{k}={}",
                v.replace(' ', "%20").replace('"', "%22")
            ));
        }
        Ok(Some(url))
    }

    fn can_sign(&self) -> bool {
        true
    }

    async fn probe(&self) -> Result<(), brocanth_storage::StorageError> {
        Ok(())
    }
}

struct Redirecting {
    rig: Rig,
    bucket: Arc<Signing>,
}

fn redirecting(config: RoutesConfig) -> Redirecting {
    let dir = tempfile::tempdir().unwrap();
    let bucket = Arc::new(Signing {
        disk: brocanth_storage::FsBucket::open(dir.path()).unwrap(),
        signed: std::sync::atomic::AtomicUsize::new(0),
    });
    let store: Arc<dyn Storage> = Arc::new(brocanth_storage::ObjectStorage::new(bucket.clone()));
    let config = RoutesConfig {
        downloads: Downloads::Redirect,
        ..config
    };
    let rig = rig_over(dir, store, config, true, CsrfConfig::default(), &[]);
    Redirecting { rig, bucket }
}

fn signed_count(r: &Redirecting) -> usize {
    r.bucket.signed.load(std::sync::atomic::Ordering::SeqCst)
}

#[test]
fn a_png_redirects_inline_and_anything_else_as_an_attachment() {
    let r = redirecting(RoutesConfig::default());
    let png = png(20, 20);
    let key = block_on(r.rig.store.put(&png, &ObjectInfo::new())).unwrap();
    let answer = get(&r.rig, &r.rig.routes.url(&key));
    assert_eq!(answer.status(), 307, "{}", answer.text());
    let to = answer.location().unwrap();
    assert!(to.starts_with("https://bucket.test/objects/"), "{to}");
    assert!(to.contains("response-content-type=image/png"), "{to}");
    assert!(!to.contains("response-content-disposition"), "{to}");
    assert_eq!(answer.header("referrer-policy"), Some("no-referrer"));
    assert!(answer.body().is_empty());

    for (name, declared, bytes) in [
        (
            "page.html",
            "text/html",
            &b"<html><script>alert(1)</script></html>"[..],
        ),
        (
            "logo.svg",
            "image/svg+xml",
            &b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>"[..],
        ),
    ] {
        let about = ObjectInfo::new()
            .with_filename(name)
            .with_declared_type(declared);
        let key = block_on(r.rig.store.put(bytes, &about)).unwrap();
        let answer = get(&r.rig, &r.rig.routes.url(&key));
        assert_eq!(answer.status(), 307, "{name}");
        let to = answer.location().unwrap();
        assert!(
            to.contains("response-content-type=application/octet-stream"),
            "{name}: {to}"
        );
        assert!(
            to.contains(&format!(
                "response-content-disposition=attachment;%20filename=%22{name}%22"
            )),
            "{name}: {to}"
        );
    }
}

#[test]
fn head_and_thumbnails_keep_proxying() {
    let r = redirecting(RoutesConfig::default());
    let key = block_on(r.rig.store.put(&png(60, 40), &ObjectInfo::new())).unwrap();
    let url = r.rig.routes.url(&key);
    let head = (r.rig.send)(TestRequest::new(Verb::Head, url.clone()));
    assert_eq!(head.status(), 200);
    assert_eq!(head.header("etag"), Some(key.etag().as_str()));
    let thumb = get(&r.rig, &format!("{url}&thumb=150x150t"));
    assert_eq!(thumb.status(), 200);
    assert!(thumb.header("content-type").unwrap().starts_with("image/"));
    assert_eq!(signed_count(&r), 0, "neither signs a URL");
}

#[test]
fn a_redirect_is_kept_no_longer_than_the_token_or_half_the_url() {
    let r = redirecting(RoutesConfig::default());
    let key = block_on(r.rig.store.put(b"a document", &ObjectInfo::new())).unwrap();
    // A token with 20 seconds left: the browser keeps the redirect 20 s at
    // most, not the URL's 150.
    let short = tokens().with_ttl(20).issue(&key);
    let answer = get(
        &r.rig,
        &format!("/files/{}?token={}", key.to_hex(), short.as_str()),
    );
    assert_eq!(answer.status(), 307);
    let cache = answer.header("cache-control").unwrap();
    let age: u64 = cache
        .strip_prefix("private, max-age=")
        .unwrap_or_else(|| panic!("{cache}"))
        .parse()
        .unwrap();
    assert!((18..=20).contains(&age), "{cache}");
    // A long token: half the signed URL's life, 300 / 2.
    let long = tokens().with_ttl(3600).issue(&key);
    let answer = get(
        &r.rig,
        &format!("/files/{}?token={}", key.to_hex(), long.as_str()),
    );
    assert_eq!(answer.header("cache-control"), Some("private, max-age=150"));
}

#[test]
fn a_signed_url_is_reused_for_half_its_life() {
    let r = redirecting(RoutesConfig {
        signed_ttl: std::time::Duration::from_secs(2),
        ..RoutesConfig::default()
    });
    let key = block_on(r.rig.store.put(b"cache me", &ObjectInfo::new())).unwrap();
    let url = r.rig.routes.url(&key);
    let first = get(&r.rig, &url).location().unwrap().to_string();
    let second = get(&r.rig, &url).location().unwrap().to_string();
    assert_eq!(first, second, "the browser sees one URL");
    assert_eq!(signed_count(&r), 1);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let third = get(&r.rig, &url).location().unwrap().to_string();
    assert_ne!(first, third, "past half its life, a new URL");
    assert_eq!(signed_count(&r), 2);
}

#[test]
fn a_redirect_still_needs_a_token_and_answers_404_for_nothing() {
    let r = redirecting(RoutesConfig::default());
    let key = block_on(r.rig.store.put(b"guarded", &ObjectInfo::new())).unwrap();
    assert_eq!(
        get(&r.rig, &format!("/files/{}", key.to_hex())).status(),
        403
    );
    let missing = ObjectKey::of(b"never stored");
    assert_eq!(get(&r.rig, &r.rig.routes.url(&missing)).status(), 404);
    assert_eq!(signed_count(&r), 0);
}

#[test]
fn a_public_redirect_is_kept_for_half_the_url() {
    let r = redirecting(RoutesConfig {
        public: true,
        ..RoutesConfig::default()
    });
    let key = block_on(r.rig.store.put(b"public", &ObjectInfo::new())).unwrap();
    let answer = get(&r.rig, &format!("/files/{}", key.to_hex()));
    assert_eq!(answer.status(), 307);
    assert_eq!(answer.header("cache-control"), Some("private, max-age=150"));
}

#[test]
fn redirect_on_a_store_that_cannot_sign_is_refused_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let disk: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
    let refused = FileRoutes::new(
        disk,
        tokens(),
        RoutesConfig {
            downloads: Downloads::Redirect,
            ..RoutesConfig::default()
        },
        |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| false,
    )
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("cannot sign") && refused.contains("help:") && refused.contains("proxy"),
        "{refused}"
    );
}

/// An Azure container signs a SAS with the download overrides inside
/// (D60), so a redirect on it passes `configure`. Built with no request:
/// the client sends nothing, and the start check signs at `serve`.
#[cfg(feature = "azure")]
#[test]
fn redirect_on_an_azure_store_is_taken() {
    use brocanth_storage::cloud::{AzureConfig, CloudBucket};
    let bucket = CloudBucket::azure(&AzureConfig {
        account: "acct".into(),
        container: "uploads".into(),
        access_key: Some("a2V5".into()),
        ..AzureConfig::default()
    })
    .expect("a client");
    let store: Arc<dyn Storage> = Arc::new(brocanth_storage::ObjectStorage::new(Arc::new(bucket)));
    assert!(store.can_sign());
    let routes = FileRoutes::new(
        store,
        tokens(),
        RoutesConfig {
            downloads: Downloads::Redirect,
            ..RoutesConfig::default()
        },
        |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| false,
    )
    .expect("an Azure store may redirect");
    assert!(routes.redirects());
}

#[test]
fn a_signed_ttl_outside_one_second_to_seven_days_is_refused() {
    for ttl in [0, 7 * 24 * 3600 + 1] {
        let dir = tempfile::tempdir().unwrap();
        let disk: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
        let refused = FileRoutes::new(
            disk,
            tokens(),
            RoutesConfig {
                signed_ttl: std::time::Duration::from_secs(ttl),
                ..RoutesConfig::default()
            },
            |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| false,
        )
        .unwrap_err()
        .to_string();
        assert!(
            refused.contains("signed_ttl") && refused.contains("help:"),
            "{refused}"
        );
    }
}

#[test]
fn downloads_takes_two_words() {
    assert_eq!(Downloads::parse("proxy"), Ok(Downloads::Proxy));
    assert_eq!(Downloads::parse("redirect"), Ok(Downloads::Redirect));
    let said = Downloads::parse("redirect-images").unwrap_err();
    assert!(said.contains("help:"), "{said}");
}

#[test]
fn the_start_check_signs_and_names_the_img_src_to_add() {
    // The default policy of `middleware-security-headers`.
    let csp = "default-src 'self'; img-src 'self' data:; object-src 'none'";
    let r = redirecting(RoutesConfig {
        csp: Some(csp.to_string()),
        ..RoutesConfig::default()
    });
    let said = block_on(r.rig.routes.check_signing()).unwrap_err();
    assert!(
        said.contains("https://bucket.test")
            && said.contains("help:")
            && said.contains("img-src = [\"https://bucket.test\"]"),
        "{said}"
    );
    assert_eq!(signed_count(&r), 1, "the check signs one URL");

    // The first `img-src` wins, as in a browser.
    let r = redirecting(RoutesConfig {
        csp: Some(format!("{csp}; img-src 'self' data: https://bucket.test")),
        ..RoutesConfig::default()
    });
    assert!(block_on(r.rig.routes.check_signing()).is_err());
    let r = redirecting(RoutesConfig {
        csp: Some("default-src 'self'; img-src 'self' data: https://bucket.test".to_string()),
        ..RoutesConfig::default()
    });
    assert_eq!(block_on(r.rig.routes.check_signing()), Ok(()));
    assert_eq!(block_on(r.rig.routes.check_signing()), Ok(()));
    assert_eq!(signed_count(&r), 1, "a passed check signs no more");
    let r = redirecting(RoutesConfig::default());
    assert_eq!(block_on(r.rig.routes.check_signing()), Ok(()), "no policy");

    // A proxying route checks nothing.
    let proxy = rig(RoutesConfig::default(), true);
    assert_eq!(block_on(proxy.routes.check_signing()), Ok(()));
}

// ---------------------------------------------------------------------------
// Ranges, HEAD and the stream (docs/object-storage.md D84, D85, §13.8)
// ---------------------------------------------------------------------------

/// A disk store that counts the reads of bytes: `get`, `get_range` and
/// `open`.
struct Counted {
    disk: LocalDisk,
    reads: std::sync::atomic::AtomicUsize,
}

impl Counted {
    fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn read(&self) {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl Storage for Counted {
    async fn put(
        &self,
        c: &[u8],
        a: &ObjectInfo,
    ) -> Result<ObjectKey, brocanth_storage::StorageError> {
        self.disk.put(c, a).await
    }
    async fn put_at(
        &self,
        k: &ObjectKey,
        c: &[u8],
        a: &ObjectInfo,
    ) -> Result<(), brocanth_storage::StorageError> {
        self.disk.put_at(k, c, a).await
    }
    async fn get(&self, k: &ObjectKey) -> Result<Vec<u8>, brocanth_storage::StorageError> {
        self.read();
        self.disk.get(k).await
    }
    async fn get_range(
        &self,
        k: &ObjectKey,
        r: brocanth_storage::ByteRange,
    ) -> Result<Vec<u8>, brocanth_storage::StorageError> {
        self.read();
        self.disk.get_range(k, r).await
    }
    async fn open(
        &self,
        k: &ObjectKey,
        r: Option<brocanth_storage::ByteRange>,
    ) -> Result<brocanth_storage::Opened, brocanth_storage::StorageError> {
        self.read();
        self.disk.open(k, r).await
    }
    async fn meta(
        &self,
        k: &ObjectKey,
    ) -> Result<brocanth_storage::ObjectMeta, brocanth_storage::StorageError> {
        self.disk.meta(k).await
    }
    async fn exists(&self, k: &ObjectKey) -> Result<bool, brocanth_storage::StorageError> {
        self.disk.exists(k).await
    }
    async fn delete(&self, k: &ObjectKey) -> Result<(), brocanth_storage::StorageError> {
        self.disk.delete(k).await
    }
    async fn get_variant(
        &self,
        k: &ObjectKey,
        s: VariantSpec,
    ) -> Result<Option<Vec<u8>>, brocanth_storage::StorageError> {
        self.disk.get_variant(k, s).await
    }
    async fn put_variant(
        &self,
        k: &ObjectKey,
        s: VariantSpec,
        c: &[u8],
    ) -> Result<(), brocanth_storage::StorageError> {
        self.disk.put_variant(k, s, c).await
    }
    fn streams(&self) -> bool {
        true
    }
}

/// A rig over a counting store, and one file of 100 known bytes.
fn ranged() -> (Rig, Arc<Counted>, String, Vec<u8>, ObjectKey) {
    let dir = tempfile::tempdir().unwrap();
    let counted = Arc::new(Counted {
        disk: LocalDisk::open(dir.path()).unwrap(),
        reads: Default::default(),
    });
    let rig = rig_over(
        dir,
        counted.clone(),
        RoutesConfig::default(),
        true,
        CsrfConfig::default(),
        &[],
    );
    let bytes: Vec<u8> = (0..100u8).collect();
    let key = block_on(counted.put(&bytes, &ObjectInfo::new())).unwrap();
    let url = rig.routes.url(&key);
    (rig, counted, url, bytes, key)
}

fn ranged_get(rig: &Rig, url: &str, headers: &[(&str, &str)]) -> TestResponse {
    let mut request = TestRequest::get(url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    (rig.send)(request)
}

#[test]
fn a_whole_file_streams_with_its_length_and_says_it_takes_ranges() {
    let (rig, counted, url, bytes, _) = ranged();
    let whole = get(&rig, &url);
    assert_eq!(whole.status(), 200);
    assert_eq!(whole.body(), bytes.as_slice());
    assert_eq!(whole.header("content-length"), Some("100"));
    assert_eq!(whole.header("accept-ranges"), Some("bytes"));
    assert_eq!(whole.header("content-range"), None);
    assert_eq!(counted.reads(), 1, "one open, no meta-then-get");
}

#[test]
fn one_range_answers_206_with_its_content_range() {
    let (rig, _, url, bytes, key) = ranged();
    for (asked, start, end) in [
        ("bytes=0-9", 0, 10),
        ("bytes=-10", 90, 100),
        ("bytes=10-", 10, 100),
        ("bytes=95-500", 95, 100),
        ("BYTES = 3-3", 3, 4),
    ] {
        let part = ranged_get(&rig, &url, &[("range", asked)]);
        if asked.starts_with("BYTES =") {
            // Not the grammar: a space before `=`. Ignored, so whole.
            assert_eq!(part.status(), 200, "{asked}");
            continue;
        }
        assert_eq!(part.status(), 206, "{asked}: {}", part.text());
        assert_eq!(part.body(), &bytes[start..end], "{asked}");
        assert_eq!(
            part.header("content-range"),
            Some(format!("bytes {start}-{}/100", end - 1).as_str()),
            "{asked}"
        );
        assert_eq!(
            part.header("content-length"),
            Some((end - start).to_string().as_str())
        );
        assert_eq!(part.header("accept-ranges"), Some("bytes"));
        // The same type, disposition and tag as the whole file.
        assert_eq!(
            part.header("content-type"),
            Some("application/octet-stream")
        );
        assert!(part.header("content-disposition").is_some());
        assert_eq!(part.header("etag"), Some(key.etag().as_str()));
    }
}

#[test]
fn a_range_past_the_end_is_416_with_the_size() {
    let (rig, _, url, _, _) = ranged();
    for asked in ["bytes=100-", "bytes=500-600", "bytes=-0"] {
        let refused = ranged_get(&rig, &url, &[("range", asked)]);
        assert_eq!(refused.status(), 416, "{asked}");
        assert_eq!(refused.header("content-range"), Some("bytes */100"));
        assert!(refused.text().contains("help:"), "{}", refused.text());
    }
}

#[test]
fn several_ranges_bad_ranges_and_a_stale_if_range_get_the_whole_file() {
    let (rig, _, url, bytes, key) = ranged();
    for headers in [
        vec![("range", "bytes=0-1,5-6")],
        vec![("range", "bytes=5-2")],
        vec![("range", "bytes=x-")],
        vec![("range", "lines=1-2")],
        vec![("range", "bytes=0-9"), ("if-range", "\"another\"")],
        vec![
            ("range", "bytes=0-9"),
            ("if-range", "Wed, 21 Oct 2015 07:28:00 GMT"),
        ],
    ] {
        let whole = ranged_get(&rig, &url, &headers);
        assert_eq!(whole.status(), 200, "{headers:?}");
        assert_eq!(whole.body(), bytes.as_slice());
    }
    // The strong tag of this object: the range holds.
    let etag = key.etag();
    let part = ranged_get(&rig, &url, &[("range", "bytes=0-9"), ("if-range", &etag)]);
    assert_eq!(part.status(), 206);
    assert_eq!(part.body(), &bytes[..10]);
    // A weak form of it never matches a range (RFC 9110 §13.1.5).
    let weak = format!("W/{etag}");
    let whole = ranged_get(&rig, &url, &[("range", "bytes=0-9"), ("if-range", &weak)]);
    assert_eq!(whole.status(), 200);
}

#[test]
fn head_reads_the_metadata_and_no_byte() {
    let (rig, counted, url, _, key) = ranged();
    let head = (rig.send)(TestRequest::new(Verb::Head, url));
    assert_eq!(head.status(), 200);
    assert!(head.body().is_empty());
    assert_eq!(head.header("content-length"), Some("100"));
    assert_eq!(head.header("accept-ranges"), Some("bytes"));
    assert_eq!(head.header("etag"), Some(key.etag().as_str()));
    assert_eq!(counted.reads(), 0, "a HEAD reads no byte");
}

#[test]
fn a_thumbnail_of_a_source_past_the_cap_is_413_before_a_byte_is_read() {
    /// Says every object is one byte past the cap.
    struct Huge(Counted);
    #[async_trait::async_trait]
    impl Storage for Huge {
        async fn put(
            &self,
            c: &[u8],
            a: &ObjectInfo,
        ) -> Result<ObjectKey, brocanth_storage::StorageError> {
            self.0.put(c, a).await
        }
        async fn put_at(
            &self,
            k: &ObjectKey,
            c: &[u8],
            a: &ObjectInfo,
        ) -> Result<(), brocanth_storage::StorageError> {
            self.0.put_at(k, c, a).await
        }
        async fn get(&self, k: &ObjectKey) -> Result<Vec<u8>, brocanth_storage::StorageError> {
            self.0.get(k).await
        }
        async fn meta(
            &self,
            k: &ObjectKey,
        ) -> Result<brocanth_storage::ObjectMeta, brocanth_storage::StorageError> {
            let mut meta = self.0.meta(k).await?;
            meta.size = brocanth_storage::MAX_SOURCE_BYTES + 1;
            Ok(meta)
        }
        async fn exists(&self, k: &ObjectKey) -> Result<bool, brocanth_storage::StorageError> {
            self.0.exists(k).await
        }
        async fn delete(&self, k: &ObjectKey) -> Result<(), brocanth_storage::StorageError> {
            self.0.delete(k).await
        }
        async fn get_variant(
            &self,
            k: &ObjectKey,
            s: VariantSpec,
        ) -> Result<Option<Vec<u8>>, brocanth_storage::StorageError> {
            self.0.get_variant(k, s).await
        }
        async fn put_variant(
            &self,
            k: &ObjectKey,
            s: VariantSpec,
            c: &[u8],
        ) -> Result<(), brocanth_storage::StorageError> {
            self.0.put_variant(k, s, c).await
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let huge = Arc::new(Huge(Counted {
        disk: LocalDisk::open(dir.path()).unwrap(),
        reads: Default::default(),
    }));
    let rig = rig_over(
        dir,
        huge.clone(),
        RoutesConfig::default(),
        true,
        CsrfConfig::default(),
        &[],
    );
    let key = block_on(huge.put(&png(40, 20), &ObjectInfo::new())).unwrap();
    let thumb = get(&rig, &format!("{}&thumb=150x150t", rig.routes.url(&key)));
    assert_eq!(thumb.status(), 413, "{}", thumb.text());
    assert_eq!(huge.0.reads(), 0, "the source was never read");
}

// ---------------------------------------------------------------------------
// The upload streams (`docs/object-storage.md` §13.8, D82, D83)
// ---------------------------------------------------------------------------

/// A file part, then the fields after it, then the end: a form whose
/// `return_to` or token comes after the file.
fn form_file_first(file: (&str, &str, &[u8]), after: &[(&str, &str)]) -> Vec<u8> {
    let (filename, content_type, bytes) = file;
    let mut body = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
         Content-Type: {content_type}\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n");
    for (name, value) in after {
        body.extend_from_slice(
            format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                .as_bytes(),
        );
    }
    body.extend_from_slice(b"--b--\r\n");
    body
}

/// A form: `before` fields, the file, then `after` fields.
fn form_around(before: &[(&str, &str)], file: &[u8], after: &[(&str, &str)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in before {
        body.extend_from_slice(
            format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                .as_bytes(),
        );
    }
    body.extend(form_file_first(("a.bin", "x/y", file), after));
    body
}

/// Every regular file under `dir`: the store's objects, its sidecars and
/// its temporary files. Not the `.gitignore` the store writes at open.
fn files_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|n| n != ".gitignore") {
                out.push(path);
            }
        }
    }
    out
}

/// Bytes that differ along their length, so a lost or doubled chunk shows.
fn pattern(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}

#[test]
fn an_upload_streams_in_chunks_of_any_size_and_keeps_a_return_to_after_the_file() {
    let config = RoutesConfig {
        max_bytes: 4 << 20,
        ..deduping()
    };
    let rig = rig(config, true);
    let bytes = pattern(3 << 20);
    let body = form_around(
        &[("_csrf_token", CSRF)],
        &bytes,
        &[("return_to", "/posts/1")],
    );
    // Odd chunks: a boundary, a header and the file each cut somewhere.
    let chunks: Vec<Vec<u8>> = body.chunks(7_777).map(<[u8]>::to_vec).collect();
    let sent = (rig.send)(
        TestRequest::post("/files")
            .header("cookie", &format!("__Host-csrf_token={CSRF}"))
            .body_in_chunks("multipart/form-data; boundary=b", chunks),
    );
    assert_eq!(sent.status(), 303, "{}", sent.text());
    let back = sent.location().unwrap().to_string();
    assert!(back.starts_with("/posts/1?file="), "{back}");
    let key = ObjectKey::of(&bytes);
    assert!(back.contains(&key.to_hex()), "{back}");
    assert_eq!(block_on(rig.store.get(&key)).unwrap(), bytes);
}

#[test]
fn a_token_after_the_file_is_a_403_with_help_and_stores_nothing() {
    let rig = rig(deduping(), true);
    let bytes = b"file first".to_vec();
    let sent = upload(
        &rig,
        form_file_first(("a.txt", "text/plain", &bytes), &[("_csrf_token", CSRF)]),
    );
    assert_eq!(sent.status(), 403, "{}", sent.text());
    let text = sent.text();
    assert!(
        text.contains("help:") && text.contains("before the file input"),
        "{text}"
    );
    assert!(!block_on(rig.store.exists(&ObjectKey::of(&bytes))).unwrap());
}

#[test]
fn a_second_file_part_is_read_and_dropped() {
    let rig = rig(deduping(), true);
    let first = b"the first file".to_vec();
    let second = b"the second file".to_vec();
    let mut body = form(&[("_csrf_token", CSRF)], ("a.txt", "text/plain", &first));
    body.truncate(body.len() - b"--b--\r\n".len());
    for name in ["file", "other"] {
        body.extend_from_slice(
            format!(
                "--b\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"b.txt\"\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&second);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--b--\r\n");
    let sent = upload(&rig, body);
    assert_eq!(sent.status(), 201, "{}", sent.text());
    assert_eq!(sent.text(), ObjectKey::of(&first).to_hex());
    assert!(!block_on(rig.store.exists(&ObjectKey::of(&second))).unwrap());
}

#[test]
fn fields_past_64_kib_are_a_413_and_the_file_before_them_is_deleted() {
    let rig = rig(RoutesConfig::default(), true);
    let long = "x".repeat(70 * 1024);
    let body = form_around(&[("_csrf_token", CSRF)], b"kept?", &[("note", &long)]);
    let sent = upload(&rig, body);
    assert_eq!(sent.status(), 413, "{}", sent.text());
    assert!(sent.text().contains("help:"), "{}", sent.text());
    let left = files_under(rig._dir.path());
    assert!(left.is_empty(), "{left:?}");
}

/// A request body from a list of chunks: each chunk or error, then the
/// end, or with `hang` nothing ever again. It counts its polls.
struct Scripted {
    chunks: std::collections::VecDeque<Result<Vec<u8>, BodyError>>,
    hang: bool,
    polls: Arc<AtomicUsize>,
}

impl RequestStream for Scripted {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> RequestChunk {
        self.polls.fetch_add(1, Ordering::SeqCst);
        match self.chunks.pop_front() {
            Some(chunk) => Poll::Ready(Some(chunk)),
            None if self.hang => Poll::Pending,
            None => Poll::Ready(None),
        }
    }
}

/// A multipart `POST /files` whose body streams `chunks`, as a fetch
/// caller sends it, and the count of its polls.
fn streamed(
    chunks: Vec<Result<Vec<u8>, BodyError>>,
    hang: bool,
) -> (http::Request<Vec<u8>>, Arc<AtomicUsize>) {
    let polls = Arc::new(AtomicUsize::new(0));
    let mut request = http::Request::builder()
        .method("POST")
        .uri("/files")
        .header("content-type", "multipart/form-data; boundary=b")
        .body(Vec::new())
        .unwrap();
    request.extensions_mut().insert(RequestBody::new(Scripted {
        chunks: chunks.into(),
        hang,
        polls: Arc::clone(&polls),
    }));
    (request, polls)
}

fn routes_over(dir: &std::path::Path, config: RoutesConfig, open: bool) -> FileRoutes {
    FileRoutes::new(
        Arc::new(LocalDisk::open(dir).unwrap()),
        tokens(),
        config,
        move |_: &http::Request<Vec<u8>>, _: &RequestState| open,
    )
    .unwrap()
}

#[test]
fn a_body_that_breaks_inside_the_file_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let routes = routes_over(dir.path(), RoutesConfig::default(), true);
    let body = form(&[], ("a.bin", "x/y", &pattern(100_000)));
    let (request, _) = streamed(
        vec![
            Ok(body[..60_000].to_vec()),
            Err(BodyError::Broken("the client left".to_string())),
        ],
        false,
    );
    let answer = block_on(routes.upload(&request, &RequestState::new()));
    assert_eq!(answer.status(), 400);
    assert_eq!(
        answer.headers().get("connection").unwrap(),
        "close",
        "the rest of the body is unread"
    );
    let left = files_under(dir.path());
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn the_guard_refuses_before_a_byte_of_the_body_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let routes = routes_over(dir.path(), RoutesConfig::default(), false);
    let (request, polls) = streamed(vec![Ok(form(&[], ("a.txt", "x/y", b"x")))], false);
    let answer = block_on(routes.upload(&request, &RequestState::new()));
    assert_eq!(answer.status(), 403);
    assert_eq!(polls.load(Ordering::SeqCst), 0);
}

#[test]
fn an_upload_with_no_plan_reads_the_collected_body() {
    let dir = tempfile::tempdir().unwrap();
    let routes = routes_over(dir.path(), deduping(), true);
    let bytes = b"collected".to_vec();
    let request = http::Request::builder()
        .method("POST")
        .uri("/files")
        .header("content-type", "multipart/form-data; boundary=b")
        .body(form(&[], ("a.txt", "text/plain", &bytes)))
        .unwrap();
    let answer = block_on(routes.upload(&request, &RequestState::new()));
    assert_eq!(answer.status(), 201);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_waits_for_a_slot_and_is_a_503_when_none_comes_free() {
    let dir = tempfile::tempdir().unwrap();
    let slots = UploadSlots::new(1).wait(Duration::from_millis(200));
    let config = RoutesConfig {
        uploads: slots.clone(),
        ..deduping()
    };
    let routes = routes_over(dir.path(), config, true);
    // The first upload sends a part of its file and then nothing: it holds
    // the one slot.
    let body = form(&[], ("a.bin", "x/y", &pattern(10_000)));
    let (request, _) = streamed(vec![Ok(body[..5_000].to_vec())], true);
    let holder = {
        let routes = routes.clone();
        tokio::spawn(async move {
            let state = RequestState::new();
            routes.upload(&request, &state).await.status()
        })
    };
    while slots.free() > 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let state = RequestState::new();
    let (waiting, polls) = streamed(vec![Ok(form(&[], ("b.txt", "x/y", b"b")))], false);
    let answer = routes.upload(&waiting, &state).await;
    assert_eq!(answer.status(), 503);
    assert_eq!(answer.headers().get("retry-after").unwrap(), "1");
    assert_eq!(
        polls.load(Ordering::SeqCst),
        0,
        "a waiting upload reads nothing"
    );
    // The holder leaves: its slot comes free, and the next upload runs.
    holder.abort();
    let _ = holder.await;
    let (next, _) = streamed(vec![Ok(form(&[], ("c.txt", "x/y", b"c")))], false);
    assert_eq!(routes.upload(&next, &state).await.status(), 201);
}

// ---------------------------------------------------------------------------
// Image variants, phase 1 (`docs/image-variants.md` D110, D117, D122)
// ---------------------------------------------------------------------------

/// The `max-age` of an answer, in seconds.
fn max_age(answer: &TestResponse) -> u64 {
    let cache = answer.header("cache-control").unwrap();
    cache
        .strip_prefix("private, max-age=")
        .unwrap_or_else(|| panic!("{cache}"))
        .parse()
        .unwrap()
}

#[test]
fn a_thumbnail_names_its_render_revision_and_lives_no_longer_than_its_token() {
    let config = RoutesConfig {
        thumb_sizes: vec!["30x20".parse().unwrap()],
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let key = block_on(rig.store.put(&png(300, 200), &ObjectInfo::new())).unwrap();
    let hex = key.to_hex();
    // A token issued 100 seconds ago, of 120: 20 seconds left.
    let token = tokens().issue_at(&key, brocanth_storage::token::now() - 100);
    let url = format!("/files/{hex}?token={}", token.as_str());

    let thumb = get(&rig, &format!("{url}&thumb=30x20"));
    assert_eq!(thumb.status(), 200, "{}", thumb.text());
    let etag = thumb.header("etag").unwrap().to_string();
    assert_eq!(
        etag,
        format!("\"{hex}-r{}_30x20\"", brocanth_storage::RENDER_REVISION)
    );
    assert!(
        (18..=20).contains(&max_age(&thumb)),
        "{:?}",
        thumb.header("cache-control")
    );
    assert_eq!(thumb.header("accept-ranges"), Some("none"));
    assert_eq!(thumb.header("x-content-type-options"), Some("nosniff"));
    // No `Vary: Accept`: the URL names the format (D112). The CSRF check of
    // the rig adds `Vary: Cookie`, which is its own.
    assert!(!thumb.header("vary").unwrap_or("").contains("Accept"));
    // The file itself, too: no longer than the token has left.
    let file = get(&rig, &url);
    assert!((18..=20).contains(&max_age(&file)));
    // A fresh token: the whole life.
    let fresh = get(&rig, &format!("{}&thumb=30x20", rig.routes.url(&key)));
    assert!((118..=120).contains(&max_age(&fresh)));

    // The browser's copy is still good: 304, nothing read.
    let again =
        (rig.send)(TestRequest::get(format!("{url}&thumb=30x20")).header("if-none-match", &etag));
    assert_eq!(again.status(), 304);
    assert_eq!(again.header("etag"), Some(etag.as_str()));

    // `r` busts a browser cache and nothing else: any value, one variant.
    for r in ["1", "2", "junk"] {
        let answer = get(&rig, &format!("{url}&thumb=30x20&r={r}"));
        assert_eq!(answer.status(), 200, "r={r}");
        assert_eq!(answer.header("etag"), Some(etag.as_str()));
        assert_eq!(answer.body(), thumb.body());
    }

    // A range of a variant gets the whole variant.
    let ranged =
        (rig.send)(TestRequest::get(format!("{url}&thumb=30x20")).header("range", "bytes=0-9"));
    assert_eq!(ranged.status(), 200);
    assert_eq!(ranged.body(), thumb.body());
    assert_eq!(ranged.header("content-range"), None);
}

#[test]
fn a_quality_is_served_only_in_a_listed_variant() {
    let q70: VariantSpec = "30x20"
        .parse::<VariantSpec>()
        .unwrap()
        .with_format(Some(VariantFormat::Jpeg))
        .with_quality(Some(brocanth_storage::Quality::new(70).unwrap()));
    let config = RoutesConfig {
        thumb_sizes: vec!["30x20".parse().unwrap()],
        variants: vec![q70],
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let key = block_on(rig.store.put(&png(300, 200), &ObjectInfo::new())).unwrap();
    let url = rig.routes.url(&key);

    let answer = get(&rig, &format!("{url}&thumb=30x20&fmt=jpeg&q=70"));
    assert_eq!(answer.status(), 200, "{}", answer.text());
    assert_eq!(answer.header("content-type"), Some("image/jpeg"));
    assert!(answer
        .header("etag")
        .unwrap()
        .ends_with(&format!("-{}\"", q70.cache_name())));
    assert!(block_on(rig.store.get_variant(&key, q70))
        .unwrap()
        .is_some());
    // The helper writes the same link.
    let link = brocanth_storage::routes::thumb_url("/files", &key, &tokens().issue(&key), q70);
    assert!(link.ends_with("&thumb=30x20&fmt=jpeg&q=70"), "{link}");
    assert_eq!(get(&rig, &link).status(), 200);

    // Off the list: a 400 before a byte is read, with what to do.
    for refused in [
        "&thumb=30x20&fmt=jpeg&q=71",
        "&thumb=30x20&q=70",
        "&thumb=30x20&fmt=webp&q=70",
        "&thumb=31x20&fmt=jpeg&q=70",
        "&thumb=30x20&fmt=jpeg&q=070",
        "&thumb=30x20&fmt=jpeg&q=0",
        "&q=70",
    ] {
        let answer = get(&rig, &format!("{url}{refused}"));
        assert_eq!(answer.status(), 400, "{refused}");
        assert!(
            answer.text().contains("help:"),
            "{refused}: {}",
            answer.text()
        );
    }
    let listed = get(&rig, &format!("{url}&thumb=30x20&fmt=jpeg&q=71"));
    assert!(
        listed.text().contains("thumb=30x20&fmt=jpeg&q=70"),
        "{}",
        listed.text()
    );
    let q71 = q70.with_quality(Some(brocanth_storage::Quality::new(71).unwrap()));
    assert!(block_on(rig.store.get_variant(&key, q71))
        .unwrap()
        .is_none());

    // With no listed variant, any quality is refused, and says what to do.
    let plain_rig = self::rig(RoutesConfig::default(), true);
    let key = block_on(plain_rig.store.put(&png(300, 200), &ObjectInfo::new())).unwrap();
    let answer = get(
        &plain_rig,
        &format!("{}&thumb=300x200&q=70", plain_rig.routes.url(&key)),
    );
    assert_eq!(answer.status(), 400);
    assert!(
        answer.text().contains("help: drop `&q=`"),
        "{}",
        answer.text()
    );
}

#[test]
fn a_quality_on_a_lossless_format_stops_the_start() {
    let q = Some(brocanth_storage::Quality::new(70).unwrap());
    for format in [Some(VariantFormat::WebP), Some(VariantFormat::Png), None] {
        let spec = "30x20"
            .parse::<VariantSpec>()
            .unwrap()
            .with_format(format)
            .with_quality(q);
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
        let refused = FileRoutes::new(
            store,
            tokens(),
            RoutesConfig {
                variants: vec![spec],
                ..RoutesConfig::default()
            },
            |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| false,
        );
        let Err(error) = refused else {
            panic!("a quality on {format:?} started");
        };
        let error = error.to_string();
        assert!(error.contains("help:"), "{error}");
    }
}

#[test]
fn an_image_that_cannot_be_read_is_a_422_with_help() {
    let config = RoutesConfig {
        thumb_sizes: vec!["30x20".parse().unwrap()],
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    // PNG magic, then nothing a decoder can use.
    let broken = b"\x89PNG\r\n\x1a\nthis is not a chunk stream".to_vec();
    let key = block_on(rig.store.put(&broken, &ObjectInfo::new())).unwrap();
    let answer = get(&rig, &format!("{}&thumb=30x20", rig.routes.url(&key)));
    assert_eq!(answer.status(), 422, "{}", answer.text());
    assert!(answer.text().contains("help:"), "{}", answer.text());
}

// ---------------------------------------------------------------------------
// Image variants, phase 2: the renderer behind the route (D118)
// ---------------------------------------------------------------------------

#[test]
fn a_render_past_its_deadline_is_a_503_with_retry_after_and_is_cached_after() {
    use brocanth_storage::variants::{RenderLimits, Renderer};
    // A runtime, so the render runs on a task and the deadline has a clock.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _inside = runtime.enter();
    let config = RoutesConfig {
        thumb_sizes: vec!["300x200".parse().unwrap()],
        // A deadline no render meets.
        renderer: Renderer::new(RenderLimits {
            deadline: Duration::from_millis(1),
            ..RenderLimits::default()
        }),
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let key = block_on(rig.store.put(&png(1200, 800), &ObjectInfo::new())).unwrap();
    let url = format!("{}&thumb=300x200", rig.routes.url(&key));

    let busy = get(&rig, &url);
    assert_eq!(busy.status(), 503, "{}", busy.text());
    assert_eq!(busy.header("retry-after"), Some("5"));
    assert!(busy.text().contains("help:"), "{}", busy.text());

    // The render went on, and cached: the next request reads the cache.
    let spec: VariantSpec = "300x200".parse().unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while block_on(rig.store.get_variant(&key, spec))
        .unwrap()
        .is_none()
    {
        assert!(std::time::Instant::now() < until, "never cached");
        std::thread::sleep(Duration::from_millis(20));
    }
    let served = get(&rig, &url);
    assert_eq!(served.status(), 200, "{}", served.text());
}

/// Phase 4 (`docs/image-variants.md` D109, D110, D123): the specs of a
/// preset fill `variants`; every link of a `<picture>` is served, `&r=` is
/// ignored, and a size off the presets is a 400 before a byte is read.
#[test]
fn a_preset_fills_the_allowed_set_and_its_picture_is_served() {
    let formats: &[&str] = if brocanth_storage::AVIF_ENCODER {
        &["avif", "webp", "jpeg"]
    } else {
        &["webp", "jpeg"]
    };
    let card =
        brocanth_storage::Preset::parse("card", "30x20", &[30, 60], formats, Some(70)).unwrap();
    let presets = brocanth_storage::Presets::new(vec![card.clone()]).unwrap();
    let config = RoutesConfig {
        thumb_sizes: vec!["150x150t".parse().unwrap()],
        variants: presets.specs(),
        ..RoutesConfig::default()
    };
    let rig = rig(config, true);
    let key = block_on(rig.store.put(&png(300, 200), &ObjectInfo::new())).unwrap();
    let tokens = tokens();
    let token = tokens.issue_windowed(&key, tokens.ttl() / 2);
    let picture = brocanth_storage::routes::picture("/files", &key, &token, &card);

    // One <source> per format but the last; the <img> is in the last.
    assert_eq!(picture.sources.len(), formats.len() - 1);
    assert_eq!(
        picture.sources[0].media_type,
        format!("image/{}", formats[0])
    );
    assert_eq!(
        (picture.img.width, picture.img.height),
        (Some(30), Some(20))
    );
    assert_eq!(
        picture.img.dimensions(),
        vec![("width", 30), ("height", 20)]
    );
    // The widest rung at most twice the first.
    assert!(
        picture.img.src.contains("&thumb=60x40&fmt=jpeg&q=70&r=2"),
        "{}",
        picture.img.src
    );
    assert!(
        picture
            .img
            .srcset
            .ends_with("&thumb=60x40&fmt=jpeg&q=70&r=2 60w"),
        "{}",
        picture.img.srcset
    );
    // A lossless source carries no quality.
    let webp = picture
        .sources
        .iter()
        .find(|s| s.media_type == "image/webp")
        .unwrap();
    assert!(
        webp.srcset.contains("&thumb=30x20&fmt=webp&r=2 30w, "),
        "{}",
        webp.srcset
    );

    // Every link the picture holds is served, in its type.
    let mut links: Vec<(String, String)> = Vec::new();
    for source in &picture.sources {
        for item in source.srcset.split(", ") {
            let url = item.rsplit_once(' ').unwrap().0;
            links.push((url.to_string(), source.media_type.to_string()));
        }
    }
    links.push((picture.img.src.clone(), "image/jpeg".to_string()));
    for (url, media_type) in &links {
        let answer = get(&rig, url);
        assert_eq!(answer.status(), 200, "{url}: {}", answer.text());
        assert_eq!(
            answer.header("content-type"),
            Some(media_type.as_str()),
            "{url}"
        );
    }
    // `r` is read by nobody: another value gets the same variant.
    let other_r = picture.img.src.replace("&r=2", "&r=1");
    let answer = get(&rig, &other_r);
    assert_eq!(answer.status(), 200);
    assert_eq!(answer.body(), get(&rig, &picture.img.src).body());

    // Off the presets: 400 before a byte is read.
    let url = rig.routes.url(&key);
    for refused in [
        "&thumb=45x30&fmt=jpeg&q=70&r=2",
        "&thumb=60x40&fmt=jpeg&q=71&r=2",
        "&thumb=60x40&fmt=png&r=2",
    ] {
        let answer = get(&rig, &format!("{url}{refused}"));
        assert_eq!(answer.status(), 400, "{refused}");
        assert!(answer.text().contains("help:"), "{refused}");
    }
}

/// A scale preset gives no laid-out size: the source's aspect is unknown.
#[test]
fn a_scale_preset_gives_no_width_or_height() {
    let hero =
        brocanth_storage::Preset::parse("hero", "1600x0", &[640, 1024, 1600], &["jpeg"], None)
            .unwrap();
    let key = ObjectKey::parse(&"ab".repeat(32)).unwrap();
    let token = tokens().issue(&key);
    let picture = brocanth_storage::routes::picture("/files", &key, &token, &hero);
    assert!(picture.sources.is_empty());
    assert_eq!((picture.img.width, picture.img.height), (None, None));
    assert!(picture.img.dimensions().is_empty());
    // 1024 is the widest rung at most twice 640.
    assert!(
        picture.img.src.ends_with("&thumb=1024x0&fmt=jpeg&r=2"),
        "{}",
        picture.img.src
    );
}

/// An AVIF variant with a quality is listed; without the encoder it stops
/// the start with a help line.
#[test]
fn an_avif_variant_starts_only_with_the_encoder() {
    let avif = "30x20"
        .parse::<VariantSpec>()
        .unwrap()
        .with_format(Some(VariantFormat::Avif))
        .with_quality(Some(brocanth_storage::Quality::new(60).unwrap()));
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
    let started = FileRoutes::new(
        store,
        tokens(),
        RoutesConfig {
            variants: vec![avif],
            ..RoutesConfig::default()
        },
        |_: &http::Request<Vec<u8>>, _: &brocanth::plugin_hooks::RequestState| false,
    );
    match (started, brocanth_storage::AVIF_ENCODER) {
        (Ok(_), true) => {}
        (Err(error), false) => assert!(error.to_string().contains("image-avif"), "{error}"),
        (Ok(_), false) => panic!("avif started with no encoder"),
        (Err(error), true) => panic!("{error}"),
    }
}
