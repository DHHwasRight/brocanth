//! The preset rows of `docs/image-variants.md` §10 and the checks of §3.5:
//! each bad preset is refused at start with a `help:` line, and the specs a
//! preset makes are the allowed set.

use brocanth_image::{Preset, Presets, Quality, VariantFormat, VariantSpec, AVIF_ENCODER};

fn refused(
    name: &str,
    size: &str,
    widths: &[u32],
    formats: &[&str],
    quality: Option<u8>,
) -> String {
    let error = Preset::parse(name, size, widths, formats, quality).unwrap_err();
    assert!(error.contains("\nhelp: "), "no help line: {error}");
    error
}

#[test]
fn each_bad_preset_is_refused_with_a_help_line() {
    assert!(refused("card", "300x200", &[300], &["gif"], None).contains("formats `gif`"));
    assert!(refused("logo", "300x200", &[300], &["webp", "png"], Some(70)).contains("lossless"));
    assert!(refused("big", "300x200", &[300, 5000], &["jpeg"], None).contains("width 5000"));
    // 4096 wide is a spec; its height at 3:2 is not past the limit either.
    assert!(Preset::parse("wide", "300x200", &[4096], &["jpeg"], None).is_ok());
    // A tall base makes a height past the limit at a width that is not.
    assert!(refused("tall", "100x300", &[2000], &["jpeg"], None).contains("width 2000"));
    assert!(refused("card", "300x200", &[600, 300], &["jpeg"], None).contains("go up"));
    assert!(refused("card", "300x200", &[300, 300], &["jpeg"], None).contains("go up"));
    assert!(refused("card", "300x200", &[300], &[], None).contains("no format"));
    assert!(refused("card", "300x200", &[300], &["jpeg", "jpeg"], None).contains("twice"));
    assert!(refused("card", "0x200", &[300], &["jpeg"], None).contains("height only"));
    assert!(refused("card", "300x200", &[300], &["jpeg"], Some(0)).contains("quality"));
    for bad in [
        "Card",
        "1card",
        "",
        "card-big",
        "a_name_that_is_longer_than_24",
    ] {
        assert!(refused(bad, "300x200", &[300], &["jpeg"], None).contains("not a name"));
    }
    if !AVIF_ENCODER {
        assert!(refused("card", "300x200", &[300], &["avif"], None).contains("image-avif"));
    }
}

#[test]
fn a_preset_makes_one_spec_per_width_and_format() {
    let card = Preset::parse("card", "300x200", &[300, 600], &["webp", "jpeg"], Some(70)).unwrap();
    let specs: Vec<String> = card.specs().map(|s| format!("{s:?}")).collect();
    // WebP is lossless: no quality on its specs.
    assert_eq!(
        specs,
        [
            "VariantSpec(300x200.webp)",
            "VariantSpec(600x400.webp)",
            "VariantSpec(300x200.jpeg q70)",
            "VariantSpec(600x400.jpeg q70)",
        ]
    );
    // A scale keeps its height free; a top crop keeps its anchor.
    let hero = Preset::parse("hero", "1600x0", &[640, 1024], &["jpeg"], None).unwrap();
    let hero: Vec<String> = hero.specs().map(|s| s.to_string()).collect();
    assert_eq!(hero, ["640x0.jpeg", "1024x0.jpeg"]);
    let avatar = Preset::parse("avatar", "96x96t", &[96, 192], &["png"], None).unwrap();
    assert_eq!(
        avatar.spec(192, VariantFormat::Png).to_string(),
        "192x192t.png"
    );
    // No widths: the base width alone.
    let thumb = Preset::parse("thumb", "150x150f", &[], &["jpeg"], None).unwrap();
    assert_eq!(thumb.widths(), [150]);
}

#[test]
fn the_presets_are_the_allowed_set_and_count_per_object() {
    let card = Preset::parse("card", "300x200", &[300, 600], &["jpeg"], Some(70)).unwrap();
    let avatar = Preset::parse("avatar", "96x96t", &[96, 192], &["webp", "jpeg"], None).unwrap();
    let presets = Presets::new(vec![card.clone(), avatar]).unwrap();
    assert_eq!(presets.per_object(), 6);
    assert_eq!(presets.specs().len(), 6);
    assert_eq!(presets.names(), ["avatar", "card"]);
    let q70 = Some(Quality::new(70).unwrap());
    let listed: VariantSpec = "600x400".parse().unwrap();
    let listed = listed.with_format(Some(VariantFormat::Jpeg));
    assert!(presets.allows(listed.with_quality(q70)));
    // The same size at another quality, or with none, is not listed.
    assert!(!presets.allows(listed.with_quality(Some(Quality::new(71).unwrap()))));
    assert!(!presets.allows(listed));
    assert!(presets.get("card").is_some() && presets.get("hero").is_none());
    let twice = Presets::new(vec![card.clone(), card]).unwrap_err();
    assert!(
        twice.contains("two presets") && twice.contains("help: "),
        "{twice}"
    );
}

/// The three presets of `docs/image-variants.md` §3.5 make 14 variants
/// per object, as `explain` prints.
#[test]
fn the_sample_presets_make_fourteen_per_object() {
    if !AVIF_ENCODER {
        return;
    }
    let presets = Presets::new(vec![
        Preset::parse("card", "300x200", &[300, 600], &["avif", "jpeg"], Some(70)).unwrap(),
        Preset::parse("avatar", "96x96t", &[96, 192], &["webp", "jpeg"], None).unwrap(),
        Preset::parse(
            "hero",
            "1600x0",
            &[640, 1024, 1600],
            &["avif", "jpeg"],
            Some(60),
        )
        .unwrap(),
    ])
    .unwrap();
    assert_eq!(presets.per_object(), 14);
}
