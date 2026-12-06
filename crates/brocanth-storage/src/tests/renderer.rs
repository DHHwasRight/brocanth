//! The renderer rows of `docs/image-variants.md` §10 (D118): one render
//! per cold variant, weighted permits, a bounded wait, a deadline that
//! frees the request and still caches, and a negative cache.
//!
//! These need a Tokio runtime: the flights are tasks and the waits are
//! timers. Outside one the renderer runs in place, which the route tests
//! already cover.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::key::ObjectKey;
use crate::local::LocalDisk;
use crate::meta::ObjectInfo;
use crate::spec::VariantSpec;
use crate::storage::Storage;
use crate::variants::{RenderLimits, Renderer, MAX_VARIANT_BYTES};
use crate::{StorageError, MAX_SOURCE_PIXELS};

fn png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, seed])
    });
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn disk() -> (tempfile::TempDir, Arc<dyn Storage>) {
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn Storage> = Arc::new(LocalDisk::open(dir.path()).unwrap());
    (dir, store)
}

fn spec(text: &str) -> VariantSpec {
    VariantSpec::parse(text).unwrap()
}

async fn derive(
    renderer: &Renderer,
    store: &Arc<dyn Storage>,
    key: ObjectKey,
    spec: VariantSpec,
) -> Result<crate::variants::Variant, StorageError> {
    renderer
        .derive(
            Arc::clone(store),
            key,
            spec,
            MAX_SOURCE_PIXELS,
            MAX_VARIANT_BYTES,
        )
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_requests_for_one_cold_variant_render_it_once() {
    let (_dir, store) = disk();
    let key = store
        .put(&png(800, 600, 1), &ObjectInfo::new())
        .await
        .unwrap();
    let renderer = Renderer::new(RenderLimits::default());
    let thumb = spec("150x150");
    let requests: Vec<_> = (0..20)
        .map(|_| {
            let (renderer, store) = (renderer.clone(), Arc::clone(&store));
            tokio::spawn(async move { derive(&renderer, &store, key, thumb).await })
        })
        .collect();
    let mut bodies = Vec::new();
    for request in requests {
        bodies.push(request.await.unwrap().unwrap().bytes);
    }
    assert_eq!(renderer.renders_started(), 1);
    assert!(bodies.windows(2).all(|w| w[0] == w[1]));
    assert!(store.get_variant(&key, thumb).await.unwrap().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_weight_of_two_lets_two_renders_run_of_four_permits() {
    let renderer = Renderer::new(RenderLimits {
        max_renders: 4,
        ..RenderLimits::default()
    });
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let jobs: Vec<_> = (0..6)
        .map(|_| {
            let (renderer, running, most) =
                (renderer.clone(), Arc::clone(&running), Arc::clone(&most));
            tokio::spawn(async move {
                renderer
                    .run_weighted(2, move || {
                        let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                        most.fetch_max(now, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(60));
                        running.fetch_sub(1, Ordering::SeqCst);
                    })
                    .await
            })
        })
        .collect();
    for job in jobs {
        job.await.unwrap().unwrap();
    }
    assert_eq!(most.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_wait_past_render_wait_is_busy() {
    let (_dir, store) = disk();
    let key = store
        .put(&png(200, 100, 2), &ObjectInfo::new())
        .await
        .unwrap();
    let renderer = Renderer::new(RenderLimits {
        max_renders: 1,
        render_wait: Duration::from_millis(100),
        deadline: Duration::from_secs(5),
        ..RenderLimits::default()
    });
    // Hold the one permit for longer than the wait.
    let holder = {
        let renderer = renderer.clone();
        tokio::spawn(async move {
            renderer
                .run_weighted(1, || std::thread::sleep(Duration::from_millis(600)))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let started = Instant::now();
    let result = derive(&renderer, &store, key, spec("50x50")).await;
    assert!(
        matches!(result, Err(StorageError::Busy { retry_after }) if retry_after == Duration::from_secs(5)),
        "{result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
    let error = result.unwrap_err().to_string();
    assert!(error.contains("help:"), "{error}");
    holder.await.unwrap().unwrap();
    // Nothing was cached, and nothing is remembered: the next one renders.
    assert!(derive(&renderer, &store, key, spec("50x50")).await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deadline_frees_the_request_and_the_variant_is_cached_after() {
    let (_dir, store) = disk();
    let key = store
        .put(&png(200, 100, 3), &ObjectInfo::new())
        .await
        .unwrap();
    let renderer = Renderer::new(RenderLimits {
        max_renders: 1,
        render_wait: Duration::from_secs(5),
        deadline: Duration::from_millis(100),
        ..RenderLimits::default()
    });
    let holder = {
        let renderer = renderer.clone();
        tokio::spawn(async move {
            renderer
                .run_weighted(1, || std::thread::sleep(Duration::from_millis(400)))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let thumb = spec("50x50");
    let started = Instant::now();
    let result = derive(&renderer, &store, key, thumb).await;
    assert!(
        matches!(result, Err(StorageError::Busy { .. })),
        "{result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_millis(350),
        "{:?}",
        started.elapsed()
    );
    assert!(store.get_variant(&key, thumb).await.unwrap().is_none());
    holder.await.unwrap().unwrap();
    // The render went on without the request, and cached.
    let until = Instant::now() + Duration::from_secs(10);
    while store.get_variant(&key, thumb).await.unwrap().is_none() {
        assert!(Instant::now() < until, "the variant was never cached");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(renderer.renders_started(), 1);
    // And the next request reads it from the cache.
    assert!(derive(&renderer, &store, key, thumb).await.is_ok());
    assert_eq!(renderer.renders_started(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_that_fails_to_decode_is_not_tried_again() {
    let (_dir, store) = disk();
    let broken = b"\x89PNG\r\n\x1a\nnot a chunk stream at all".to_vec();
    let key = store.put(&broken, &ObjectInfo::new()).await.unwrap();
    let renderer = Renderer::new(RenderLimits::default());
    let first = derive(&renderer, &store, key, spec("50x50")).await;
    assert!(matches!(first, Err(StorageError::Image(_))), "{first:?}");
    assert_eq!(renderer.renders_started(), 1);
    // Again, and in another size: the same answer, no read, no decode.
    for size in ["50x50", "100x100", "20x0"] {
        let again = derive(&renderer, &store, key, spec(size)).await;
        assert!(matches!(again, Err(StorageError::Image(_))), "{again:?}");
    }
    assert_eq!(renderer.renders_started(), 1);
    // A good source beside it renders.
    let good = store
        .put(&png(40, 40, 4), &ObjectInfo::new())
        .await
        .unwrap();
    assert!(derive(&renderer, &store, good, spec("20x20")).await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cold_gallery_of_forty_answers_each_request_or_busy_within_10_seconds() {
    let (_dir, store) = disk();
    let mut keys = Vec::new();
    for seed in 0..40u8 {
        keys.push(
            store
                .put(&png(640, 480, seed), &ObjectInfo::new())
                .await
                .unwrap(),
        );
    }
    // The defaults: 4 permits, a wait of 10 s, a deadline of 20 s.
    let renderer = Renderer::new(RenderLimits::default());
    let started = Instant::now();
    let requests: Vec<_> = keys
        .into_iter()
        .map(|key| {
            let (renderer, store) = (renderer.clone(), Arc::clone(&store));
            tokio::spawn(async move {
                let result = derive(&renderer, &store, key, spec("300x200")).await;
                (result, started.elapsed())
            })
        })
        .collect();
    let (mut served, mut busy) = (0u64, 0u64);
    for request in requests {
        let (result, took) = request.await.unwrap();
        match result {
            Ok(_) => served += 1,
            Err(StorageError::Busy { .. }) => busy += 1,
            Err(e) => panic!("{e}"),
        }
        assert!(took < Duration::from_secs(10), "an answer took {took:?}");
    }
    assert_eq!(served + busy, 40);
    assert_eq!(renderer.renders_started(), served);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shared_renderer_is_one_set_of_permits() {
    let a = Renderer::shared();
    let b = Renderer::default();
    assert!(a.is(&b), "one renderer, two handles");
    assert!(!a.is(&Renderer::new(RenderLimits::default())));
    assert_eq!(a.limits(), RenderLimits::default());
    assert_eq!(a.limits().max_renders, 4);
    assert_eq!(a.limits().render_wait, Duration::from_secs(10));
    assert_eq!(a.limits().deadline, Duration::from_secs(20));
    // Zero permits would refuse every render for ever: it is one.
    let one = Renderer::new(RenderLimits {
        max_renders: 0,
        ..RenderLimits::default()
    });
    assert_eq!(one.limits().max_renders, 1);
}
