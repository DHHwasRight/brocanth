// The pinned Postgres release and the SHA-256 of its archive per target.
//
// Read three times: as the module `brocanth_db::embedded_pins`, which
// `src/embedded.rs` checks every archive against before it extracts it; by
// `build.rs` (`include!`), which checks a bundled archive before it embeds
// it; and by the `docker` module of the CLI, which writes the version and
// the Linux hashes into a generated Dockerfile's `ADD --checksum`. One file,
// so the three cannot drift.
//
// BUMP BOTH TOGETHER. A new version needs the eight new hashes. Take each
// one from the release's `postgresql-<version>-<target>.tar.gz.sha256`
// file (github.com/theseus-rs/postgresql-binaries/releases), and confirm it
// against your own download of the archive (`shasum -a 256 -c`). Never
// compute a hash from a download alone.
//
// 18.7.0: taken from the release and confirmed against a download of each
// archive, 2026-11-22.
//
// The previous major (`PREVIOUS_VERSION`, `PREVIOUS_ARCHIVE_SHA256`) follows
// the same rule: BUMP BOTH TOGETHER, and bump them with each new major of
// `POSTGRES_VERSION`. `db-upgrade` reads them only when `server/<old>/` is
// gone from the volume (docs/embedded-postgres-operations.md E26).
// 17.12.0: taken from the release's `.sha256` files and confirmed against a
// download of each archive (`shasum -a 256 -c`), 2026-12-27.

/// The Postgres release the server runs. Pinned, so a start never asks
/// which release is the latest, and every machine runs the same server.
/// Bump it together with [`ARCHIVE_SHA256`].
pub const POSTGRES_VERSION: &str = "18.7.0";

/// The SHA-256 of `postgresql-<POSTGRES_VERSION>-<target>.tar.gz`, per
/// target, in lower-case hex. Bump it together with [`POSTGRES_VERSION`].
pub const ARCHIVE_SHA256: &[(&str, &str)] = &[
    (
        "aarch64-apple-darwin",
        "86456c0ed99d2466524eaa074db6580cf7d748b91042e252c83eaca9a9d216e7",
    ),
    (
        "x86_64-apple-darwin",
        "9cd649259d6bf4af60a235e772c83853df215b63f4c1967c2eed7f9376aefb89",
    ),
    (
        "x86_64-unknown-linux-gnu",
        "53ca01952cb581145e4fb16b6b3b675da345a82879f350707b9f65863a0642f4",
    ),
    (
        "aarch64-unknown-linux-gnu",
        "6fcf45163aa044fe58597885b0e27c4b1614c53ad088d4d0ebbbfdf5df510eaf",
    ),
    (
        "x86_64-unknown-linux-musl",
        "d1aa6f1a7bd9b746897562e73e99c0e66a099038faeda69d60c3cb00c157faa1",
    ),
    (
        "aarch64-unknown-linux-musl",
        "5bb1730daec296f2162ab32f7f6ac418920a565ce9110675103c70d1f25d47a0",
    ),
    (
        "x86_64-pc-windows-msvc",
        "6e054adb854dbed1f78f9933a1c65737d85a47d2446ce0e9b5f055fb3794fe5c",
    ),
    (
        "aarch64-pc-windows-msvc",
        "6226f348f07bd6d9b9928aab53ce3c694fde769633ebd805488866949adc562f",
    ),
];

/// One release of the previous major, the one `db-upgrade` upgrades from
/// when the old binaries are not on the volume. Bump it together with
/// [`PREVIOUS_ARCHIVE_SHA256`], and with each new major of
/// [`POSTGRES_VERSION`].
// `build.rs` includes this file and reads the current pins only.
#[allow(dead_code)]
pub const PREVIOUS_VERSION: &str = "17.12.0";

/// The SHA-256 of `postgresql-<PREVIOUS_VERSION>-<target>.tar.gz`, per
/// target, in lower-case hex. Bump it together with [`PREVIOUS_VERSION`].
#[allow(dead_code)]
pub const PREVIOUS_ARCHIVE_SHA256: &[(&str, &str)] = &[
    (
        "aarch64-apple-darwin",
        "2f752033b208f9a6a12ef64a9ee23bf19149cff160841980db1e221bf7d24809",
    ),
    (
        "x86_64-apple-darwin",
        "34ba0eca0f15776b4ab9a07b2decc6fb0b1910a57870ad7d7dacb7399b43c9bd",
    ),
    (
        "x86_64-unknown-linux-gnu",
        "af316b6e42266ec0a153bdc9194e0b1b5f12c9ce4f0b13d9a96dfca77d9aaecc",
    ),
    (
        "aarch64-unknown-linux-gnu",
        "9b3ca376cbdecb297711f9b09bfe834ae0f7c231042de58b7cb4bb2c0a526301",
    ),
    (
        "x86_64-unknown-linux-musl",
        "7d8c14c474d12d3521847a35d139e19af874802505965e05d5e939e267717c50",
    ),
    (
        "aarch64-unknown-linux-musl",
        "82c5331d3c9b3c3041c6bb19369f5d07372045141e44793e22c37fa7d1562db4",
    ),
    (
        "x86_64-pc-windows-msvc",
        "11c843939c303aceb70ad79d4c3c27da4b7dec2ffb2d5022ec8edd501517b21b",
    ),
    (
        "aarch64-pc-windows-msvc",
        "65de60f8b27d64266483f1f34d49ea69d207984f7485210f110a3f75abdbfda1",
    ),
];

/// The pinned SHA-256 of the archive for `target`, or `None` for a target
/// with no archive.
pub fn pinned_sha256(target: &str) -> Option<&'static str> {
    lookup(ARCHIVE_SHA256, target)
}

/// The pinned SHA-256 of the previous major's archive for `target`, or
/// `None` for a target with no archive.
#[allow(dead_code)]
pub fn previous_pinned_sha256(target: &str) -> Option<&'static str> {
    lookup(PREVIOUS_ARCHIVE_SHA256, target)
}

fn lookup(table: &[(&str, &'static str)], target: &str) -> Option<&'static str> {
    table
        .iter()
        .find(|(t, _)| *t == target)
        .map(|(_, hash)| *hash)
}
