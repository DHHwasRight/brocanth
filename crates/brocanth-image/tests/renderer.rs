//! The renderer with no store: a source in memory, as an asset image is
//! (`docs/image-variants.md` D107, D108). The store rows of §10 run in
//! `brocanth-storage`, which renders through this same renderer.

use std::sync::Arc;
use std::time::Duration;

use brocanth_image::{
    is_source, render, ImageError, RenderLimits, Renderer, VariantFormat, VariantSpec,
    MAX_SOURCE_PIXELS,
};

fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 7])
    });
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn spec(text: &str) -> VariantSpec {
    text.parse().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_requests_for_one_asset_variant_render_it_once() {
    let renderer = Renderer::new(RenderLimits::default());
    let source: Arc<[u8]> = png(640, 480).into();
    let id = [7u8; 32];
    let thumb = spec("120x80").with_format(Some(VariantFormat::WebP));
    let requests: Vec<_> = (0..20)
        .map(|_| {
            let (renderer, source) = (renderer.clone(), Arc::clone(&source));
            tokio::spawn(async move { renderer.render(id, source, thumb, MAX_SOURCE_PIXELS).await })
        })
        .collect();
    let mut bodies = Vec::new();
    for request in requests {
        let rendered = request.await.unwrap().unwrap();
        assert_eq!(rendered.format, VariantFormat::WebP);
        bodies.push(rendered.bytes);
    }
    assert_eq!(renderer.renders_started(), 1);
    assert!(bodies.windows(2).all(|w| w[0] == w[1]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_that_fails_to_decode_is_not_tried_again() {
    let renderer = Renderer::new(RenderLimits::default());
    let broken: &'static [u8] = b"\x89PNG\r\n\x1a\nnot a chunk stream at all";
    let id = [9u8; 32];
    let first = renderer
        .render(id, broken, spec("50x50"), MAX_SOURCE_PIXELS)
        .await;
    assert!(matches!(first, Err(ImageError::Codec(_))), "{first:?}");
    let again = renderer
        .render(id, broken, spec("20x0"), MAX_SOURCE_PIXELS)
        .await;
    assert!(matches!(again, Err(ImageError::Codec(_))), "{again:?}");
    assert_eq!(renderer.renders_started(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wait_past_render_wait_is_busy() {
    let renderer = Renderer::new(RenderLimits {
        max_renders: 1,
        render_wait: Duration::from_millis(100),
        deadline: Duration::from_secs(5),
        ..RenderLimits::default()
    });
    // The test holds the one permit, as a running render would, until it
    // drops it: the render below cannot take it first, however late a
    // thread runs.
    let held = renderer.permit(spec("20x20")).await.unwrap();
    let result = renderer
        .render([1; 32], png(40, 40), spec("20x20"), MAX_SOURCE_PIXELS)
        .await;
    assert_eq!(
        result,
        Err(ImageError::Busy {
            retry_after: Duration::from_secs(5)
        })
    );
    assert_eq!(renderer.renders_started(), 0);
    drop(held);
    assert!(renderer
        .render([1; 32], png(40, 40), spec("20x20"), MAX_SOURCE_PIXELS)
        .await
        .is_ok());
}

#[test]
fn outside_a_runtime_a_render_runs_in_place() {
    let renderer = Renderer::new(RenderLimits::default());
    let future = renderer.render([3; 32], png(60, 40), spec("30x0"), MAX_SOURCE_PIXELS);
    // No runtime: a minimal poll loop, as a job or a command has.
    let rendered = futures_block_on(future).unwrap();
    assert_eq!(rendered.format, VariantFormat::Jpeg);
    assert_eq!(renderer.renders_started(), 1);
}

#[test]
fn only_png_jpeg_gif_and_webp_are_sources() {
    assert!(is_source(&png(2, 2)));
    assert!(is_source(b"\xff\xd8\xff\xe0rest"));
    assert!(is_source(b"GIF89a"));
    assert!(is_source(b"RIFF\0\0\0\0WEBPVP8L"));
    assert!(!is_source(b"\0\0\0\x1cftypavif\0\0\0\0"));
    assert!(!is_source(b"%PDF-1.7"));
    assert_eq!(
        render(b"%PDF-1.7", spec("10x10")),
        Err(ImageError::NotAnImage)
    );
}

/// Polls `future` to its end on this thread, with a waker that does
/// nothing: enough for a future that never waits on I/O.
fn futures_block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
        std::thread::yield_now();
    }
}

/// The AVIF rows of §10: the output sniffs as AVIF, a lower quality is
/// smaller, and a render weighs two permits.
mod avif {
    use super::*;
    use brocanth_image::{Quality, AVIF_ENCODER};

    fn avif(text: &str, quality: Option<u8>) -> VariantSpec {
        spec(text)
            .with_format(Some(VariantFormat::Avif))
            .with_quality(quality.map(|q| Quality::new(q).unwrap()))
    }

    #[test]
    fn an_avif_variant_is_avif_and_a_lower_quality_is_smaller() {
        if !AVIF_ENCODER {
            let refused = render(&png(64, 48), avif("32x0", None));
            assert!(matches!(refused, Err(ImageError::Codec(_))), "{refused:?}");
            return;
        }
        let source = png(96, 64);
        let low = render(&source, avif("64x0", Some(30))).unwrap();
        let high = render(&source, avif("64x0", Some(95))).unwrap();
        assert_eq!(low.format, VariantFormat::Avif);
        assert_eq!(&low.bytes[4..12], b"ftypavif");
        assert!(
            low.bytes.len() < high.bytes.len(),
            "{} {}",
            low.bytes.len(),
            high.bytes.len()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_avif_render_takes_two_of_four_permits() {
        let renderer = Renderer::new(RenderLimits {
            max_renders: 4,
            render_wait: Duration::from_millis(100),
            ..RenderLimits::default()
        });
        let avif = avif("10x10", None);
        let jpeg = spec("10x10").with_format(Some(VariantFormat::Jpeg));
        assert_eq!(renderer.weight(avif), 2);
        assert_eq!(renderer.weight(jpeg), 1);
        let first = renderer.permit(avif).await.unwrap();
        let _second = renderer.permit(avif).await.unwrap();
        assert!(matches!(
            renderer.permit(avif).await,
            Err(ImageError::Busy { .. })
        ));
        drop(first);
        let _jpeg = renderer.permit(jpeg).await.unwrap();
        let _another = renderer.permit(jpeg).await.unwrap();
        assert!(matches!(
            renderer.permit(jpeg).await,
            Err(ImageError::Busy { .. })
        ));
    }
}
