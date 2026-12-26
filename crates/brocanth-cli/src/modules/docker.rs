//! `docker`: a container image for the project, and `docker-kubernetes`, a
//! minimal deployment of it.
//!
//! A module rather than a file every project gets, because the image is one
//! way to ship among several, and a project that deploys some other way
//! should not carry a Dockerfile nobody builds.
//!
//! With path dependencies (`brocanth create --brocanth-path`), the builder
//! does without cargo-chef: its recipe holds no path dependency outside the
//! project's workspace, so `cargo chef cook` cannot build a project whose
//! brocanth checkout was copied into the context. That form copies the
//! whole context and runs one `cargo build` with cargo's caches on BuildKit
//! cache mounts. Every other project keeps cargo-chef, whose dependency
//! layer a CI cache keeps (docs/backoffice.md §8.9.11, item 14).
//!
//! The Dockerfile's text depends on the project name and on one module: a
//! serve-only binary ignores the `serve` argument, and the config and
//! migrations directories are made empty when there are none. The health
//! check is the exception. With `observability-health`, `/up` must answer
//! 2xx (`curl -f`). Without it, any HTTP answer passes, so the 404 from a
//! missing `/up` still means "the process answers".
//!
//! With `db-embedded-prod`, the image carries Postgres: the builder bundles
//! the pinned archive into the binary (`BROCANTH_POSTGRES_BUNDLE`), and the
//! runtime declares a `VOLUME` for the data directory. The archive comes in
//! through `ADD --checksum=sha256:…`, with the version and the hashes of
//! `brocanth_db::embedded_pins`, so the build fails on any other file
//! before brocanth-db's build script checks it again.
//!
//! With `backoffice`, one image holds both binaries (docs/backoffice.md
//! §8, S15): the builder builds `backoffice` too, the runtime copies it,
//! and `<APP>_BACKOFFICE__ADDR=0.0.0.0:3000` makes it listen where the
//! application does, so `EXPOSE` and the `HEALTHCHECK` hold for both. The
//! manifest then runs it as a second Deployment beside the application,
//! with the wire on a listener of its own, the service secret as a mounted
//! file, and an Ingress that routes the admin's mount to it (S16, S17). It
//! downloads nothing new, so the download rule adds no hash.
//!
//! Every download the Dockerfile makes is pinned. The frontend, the Rust
//! image and the Debian image name a tag and the registry's index digest,
//! `image:tag@sha256:…`: Docker checks what it pulls against the digest
//! and refuses anything else, and the tag tells a reader which release it
//! is. cargo-chef is built at a fixed version with `--locked`, and cargo
//! checks each crate it downloads against the crates.io index checksum.
//! The pins are the constants from [`DOCKERFILE_FRONTEND`] on. A test ties
//! the Rust image to `brocanth_scaffold::RUST_VERSION`, so a toolchain bump
//! fails until the image is bumped too. The images are not an `ARG`, because
//! `--build-arg` would then swap one without a check.
//!
//! The Kubernetes manifest names its objects with `@K8S_NAME@`: the project
//! name with `_` replaced by `-`, because a Kubernetes object name and a
//! container name must be DNS labels and `blog_2` is not one.

use brocanth_scaffold::{Category, Manifest, Module, Project, Scaffold, Upgrade};

pub struct Docker;

impl Module for Docker {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "docker",
            "a cargo-chef Dockerfile: slim Debian, a user that is not root, a HEALTHCHECK on /up",
        )
        // 2: the volume comment names `db-backup`, the name `#[cmd]` derives.
        // 3: every image is pinned by digest, and cargo-chef by version.
        .revision(3)
        .upgrade(Upgrade::to(
            2,
            "the generated text names the commands in kebab-case: the volume comment says `db-backup`",
        ))
        .upgrade(Upgrade::to(
            3,
            "the Dockerfile pins each image as `tag@sha256:…` and cargo-chef with `--version`, so a build pulls only what was checked",
        ))
        .category(Category::External)
        .asked_in("operations", "A container image")
        .recommends(
            "observability-logs",
            "the image sets <APP>_ENV=production; without it production writes no log line a machine can read",
        )
        .recommends(
            "observability-health",
            "the HEALTHCHECK calls /up; without it every check is a 404 that passes, so a hung process looks alive",
        )
        .adapts_to(
            "observability-health",
            "the HEALTHCHECK fails on a non-2xx answer from /up (curl -f)",
        )
        .adapts_to(
            "db-embedded-prod",
            "the binary bundles the pinned Postgres archive (ADD --checksum), and the data directory is a VOLUME",
        )
        .adapts_to(
            "backoffice",
            "the image builds and holds `backoffice` too, listening on 3000 like the application",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let curl = if project.has("observability-health") {
            "curl -fsS"
        } else {
            "curl -sS"
        };
        let embedded = project.has("db-embedded-prod");
        let pick = |text: &str| {
            if embedded {
                text.to_string()
            } else {
                String::new()
            }
        };
        let (note, stages, out) = if project.path_dependencies() {
            (PATH_NOTE, PATH_STAGES, "/out")
        } else {
            (CHEF_NOTE, CHEF_STAGES, "/app/target/release")
        };
        let dockerfile = DOCKERFILE
            .replace("@BUILD_NOTE@", note)
            .replace("@BUILD_STAGES@", stages)
            .replace("@OUT@", out)
            .replace("@POSTGRES_RUN@", &pick(POSTGRES_RUN))
            .replace("@POSTGRES_STAGES@", &pick(&postgres_stages()))
            .replace("@POSTGRES_BUNDLE@", &pick(POSTGRES_BUNDLE))
            .replace("@POSTGRES_VOLUME@", &pick(POSTGRES_VOLUME))
            .replace("@POSTGRES_ENV@", &pick(POSTGRES_ENV));
        let backoffice = project.has("backoffice");
        let office = |text: &str| {
            if backoffice {
                text.to_string()
            } else {
                String::new()
            }
        };
        let dockerfile = dockerfile
            .replace("@BACKOFFICE_RUN@", &office(BACKOFFICE_RUN))
            .replace("@BACKOFFICE_BIN@", &office(" --bin backoffice"))
            .replace("@BACKOFFICE_OUT@", &office(" target/release/backoffice"))
            .replace("@BACKOFFICE_COPY@", &office(BACKOFFICE_COPY))
            .replace("@BACKOFFICE_ENV@", &office(BACKOFFICE_ENV))
            .replace("@OUT@", out);
        s.file(
            "Dockerfile",
            fill(&dockerfile, project).replace("@CURL@", curl),
        );
        s.file(
            ".dockerignore",
            format!("{DOCKERIGNORE}{}", pick(POSTGRES_IGNORE)),
        );
    }
}

/// The platforms the image builds for, as BuildKit's `TARGETARCH` names
/// them, and the Rust target of the Postgres archive for each. The runtime
/// is Debian, so the archives are the glibc ones.
const POSTGRES_PLATFORMS: &[(&str, &str)] = &[
    ("amd64", "x86_64-unknown-linux-gnu"),
    ("arm64", "aarch64-unknown-linux-gnu"),
];

/// One `FROM scratch` stage per platform that fetches the archive with
/// `ADD --checksum`, and the stage the builder copies it from.
///
/// The version and the hashes come from `brocanth_db::embedded_pins`, the
/// file brocanth-db checks every archive against: a bump there reaches the
/// next generated Dockerfile.
fn postgres_stages() -> String {
    use brocanth_db::embedded_pins::{pinned_sha256, POSTGRES_VERSION};
    let mut out = String::from(
        "ARG TARGETARCH

# The Postgres archive that `db-embedded-prod` bundles into the binary, one
# stage per platform; the build uses the one of its own. Each ADD checks the
# SHA-256 that brocanth-db pins for the archive, and fails the build on any
# other file. The version and the hashes come from
# crates/brocanth-db/src/embedded_pins.rs (POSTGRES_VERSION, ARCHIVE_SHA256)
# of the brocanth this project builds with: bump them together, and never
# compute a hash from a download alone.
",
    );
    for (arch, target) in POSTGRES_PLATFORMS {
        let sha = pinned_sha256(target).expect("brocanth-db pins every Linux target");
        out.push_str(&format!(
            "FROM scratch AS postgres-{arch}
ADD --checksum=sha256:{sha} \\
    https://github.com/theseus-rs/postgresql-binaries/releases/download/{POSTGRES_VERSION}/postgresql-{POSTGRES_VERSION}-{target}.tar.gz \\
    /postgresql.tar.gz

"
        ));
    }
    out.push_str("FROM postgres-${TARGETARCH} AS postgres\n");
    out
}

/// The `docker run` line of the header, with the data volume.
const POSTGRES_RUN: &str = " -v @NAME@-data:/var/lib/@NAME@";

/// The builder stage: the archive, for brocanth-db's build script.
const POSTGRES_BUNDLE: &str =
    "# The checked archive goes into the binary: brocanth-db's build script reads
# BROCANTH_POSTGRES_BUNDLE, checks the file against its pin again, and embeds
# it. Set before `cook`, so the bundle stays in the cached dependency layer.
COPY --from=postgres /postgresql.tar.gz /postgres/postgresql.tar.gz
ENV BROCANTH_POSTGRES_BUNDLE=/postgres/postgresql.tar.gz
";

/// The runtime stage: the data directory, owned by the user that runs the
/// server, and its volume.
const POSTGRES_VOLUME: &str =
    "# The embedded database's directory: the extracted binaries, the cluster and
# the passwords. A volume, so a new container finds the data. Back it up with
# `@NAME@ db-backup`, not with a copy of the files.
RUN mkdir -p /var/lib/@NAME@ && chown 10001 /var/lib/@NAME@
VOLUME /var/lib/@NAME@
";

/// The runtime's environment: `[db_embedded] dir` on the volume.
const POSTGRES_ENV: &str = " \\\n    @UPPER@_DB_EMBEDDED__DIR=/var/lib/@NAME@";

/// The header's line for the second container, with `backoffice`.
const BACKOFFICE_RUN: &str = "
#   docker run --rm -p 3001:3000 @NAME@ /app/backoffice    # the backoffice alone";

/// The runtime's copy of the second binary, with `backoffice`.
const BACKOFFICE_COPY: &str = "COPY --from=builder @OUT@/backoffice /app/backoffice\n";

/// The runtime's environment, with `backoffice`: the second binary listens
/// where the application does, inside its own container (S15).
const BACKOFFICE_ENV: &str = " \\\n    @UPPER@_BACKOFFICE__ADDR=0.0.0.0:3000";

/// The development server's directory, out of the build context.
const POSTGRES_IGNORE: &str = "/tmp/postgres\n";

pub struct Kubernetes;

impl Module for Kubernetes {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "docker-kubernetes",
            "deploy/kubernetes.yaml: a Deployment and a Service whose probes and grace period match the drain",
        )
        .category(Category::External)
        .asked_in("operations", "A Kubernetes deployment of the image")
        .part_of_but_off("docker")
        .because("it deploys the image the Dockerfile builds")
        .needs(
            "observability-health",
            "its liveness and readiness probes are `/up` and `/readyz`",
        )
        // Not health: that one is a need above, and a need is stronger.
        .recommends(
            "observability-logs",
            "the pods run with <APP>_ENV=production; without it the cluster collects no JSON log line",
        )
        .adapts_to(
            "observability-metrics",
            "/metrics moves to port 9090, which the Service does not expose",
        )
        .adapts_to(
            "backoffice",
            "a second Deployment runs `backoffice`, the wire has a listener and a Service of its own, and an Ingress routes the admin's mount to it",
        )
        .adapts_to(
            "backoffice-standalone",
            "the backoffice's container gets no observability variable: the standalone binary answers its probes itself and refuses a section it does not read",
        )
    }

    fn contribute(&self, project: &Project, s: &mut Scaffold) {
        let metrics = if project.has("observability-metrics") {
            METRICS_ENV
        } else {
            ""
        };
        let backoffice = project.has("backoffice");
        let office = |text: &str| {
            if backoffice {
                text.to_string()
            } else {
                String::new()
            }
        };
        let yaml = KUBERNETES_YAML
            .replace("@METRICS@", metrics)
            .replace("@APP_ARGS@", &office(APP_ARGS))
            .replace("@APP_WIRE_PORT@", &office(APP_WIRE_PORT))
            .replace("@SECRET_MOUNT@", &office(SECRET_MOUNT))
            .replace("@SECRET_VOLUME@", &office(SECRET_VOLUME))
            .replace("@BACKOFFICE_HEAD@", &office(BACKOFFICE_HEAD))
            .replace(
                "@BACKOFFICE_OBJECTS@",
                &office(&BACKOFFICE_OBJECTS.replace(
                    "@OFFICE_OBSERVE@",
                    if project.has("backoffice-standalone") {
                        ""
                    } else {
                        OFFICE_OBSERVE
                    },
                )),
            )
            .replace("@METRICS@", metrics);
        s.file("deploy/kubernetes.yaml", fill(&yaml, project));
    }
}

/// The Dockerfile frontend (`# syntax=`), by tag and index digest.
///
/// Bump each image's tag and digest together. Take the digest of the
/// multi-platform index from the registry (`docker buildx imagetools
/// inspect <image>:<tag>`) and confirm it a second way (the registry's tag
/// page, or `--raw | sha256sum`). Never take it from a local pull alone.
const DOCKERFILE_FRONTEND: &str =
    "docker/dockerfile:1.29.0@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183";

/// The builder's image: the toolchain of `brocanth_scaffold::RUST_VERSION`.
/// A test fails when the two disagree. Bump it by the frontend's rule.
const RUST_IMAGE: &str =
    "rust:1.98.1-slim-bookworm@sha256:ff521445a372125ed4f76e1453a1f8098f2d05332d1601d30db1c1f62757e730";

/// The runtime's image: a dated release of the builder's Debian
/// (`bookworm`), so the binary finds the glibc it was linked against. Bump
/// it by the frontend's rule.
const DEBIAN_IMAGE: &str =
    "debian:bookworm-20261218-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c";

/// cargo-chef, built from crates.io with `--locked`. Cargo checks each
/// crate against the index checksum, so the version is the whole pin.
const CARGO_CHEF_VERSION: &str = "0.1.78";

fn fill(template: &str, project: &Project) -> String {
    template
        .replace("@DOCKERFILE_FRONTEND@", DOCKERFILE_FRONTEND)
        .replace("@RUST_IMAGE@", RUST_IMAGE)
        .replace("@DEBIAN_IMAGE@", DEBIAN_IMAGE)
        .replace("@CARGO_CHEF_VERSION@", CARGO_CHEF_VERSION)
        .replace("@K8S_NAME@", &k8s_name(project.name))
        .replace("@NAME@", project.name)
        .replace("@TITLE@", project.title)
        .replace("@UPPER@", &project.name.replace('-', "_").to_uppercase())
}

/// `name` as a DNS label (RFC 1123), which a Kubernetes object name and a
/// container name must be. A project name is lowercase letters, digits, `-`
/// and `_`, so only `_` needs a change.
fn k8s_name(name: &str) -> String {
    name.replace('_', "-").to_ascii_lowercase()
}

/// The container env and port that move `/metrics` off the public listener.
///
/// Without them, `/metrics` answers on the port the Service exposes, with
/// no token. A scrape inside the cluster reaches the pod on 9090 directly.
const METRICS_ENV: &str = "            - name: @UPPER@_OBSERVABILITY__METRICS_BIND
              value: \"0.0.0.0:9090\"
";

/// The application's arguments, with `backoffice`: it serves the wire on
/// its own listener and hands the admin's mount to the backoffice (S16,
/// S17). The secret is a file, never a value flag (W3).
const APP_ARGS: &str = r#"          args:
            - serve
            - --backoffice.wire=true
            - --backoffice.embedded=false
            - --backoffice.wire_addr=0.0.0.0:3002
            - --backoffice.service_secret_file=/run/secrets/backoffice
"#;

/// The application's wire port, with `backoffice`.
const APP_WIRE_PORT: &str = r#"            - name: wire
              containerPort: 3002
"#;

/// The service secret, mounted as a file, in each container that signs the
/// wire.
const SECRET_MOUNT: &str = r#"          volumeMounts:
            - name: backoffice-secret
              mountPath: /run/secrets/backoffice
              subPath: service_secret
              readOnly: true
"#;

/// The Secret the mount reads, in each pod that signs the wire.
const SECRET_VOLUME: &str = r#"      volumes:
        - name: backoffice-secret
          secret:
            secretName: @K8S_NAME@-backoffice
"#;

/// The header's lines for the backoffice, with `backoffice`.
const BACKOFFICE_HEAD: &str = r#"#
# With the backoffice, the admin runs as a service of its own
# (docs/backoffice.md §8): a second Deployment of the same image runs
# `/app/backoffice`, and reads the admin's rows over the wire, which the
# application serves on port 3002 alone. Both sign the wire with one
# secret, mounted as a file. Make it once:
#
#   kubectl create secret generic @K8S_NAME@-backoffice #     --from-literal=service_secret="$(openssl rand -hex 32)"
"#;

/// The backoffice container's observability settings, for the linked
/// binary, which runs the application's observer. The standalone binary
/// runs no plugin of the application and refuses a variable of a section
/// it does not read: it answers `/up` and `/readyz` itself
/// (docs/backoffice.md §8.9, S18).
const OFFICE_OBSERVE: &str = r#"            - name: @UPPER@_OBSERVABILITY__DRAIN_DELAY_SECS
              value: "5"
            - name: @UPPER@_OBSERVABILITY__LIVE_PATH
              value: /up
            - name: @UPPER@_OBSERVABILITY__READY_PATH
              value: /readyz
@METRICS@"#;

/// The backoffice's Deployment, its Service, the wire's Service and the
/// Ingress, with `backoffice` (S16, S17).
const BACKOFFICE_OBJECTS: &str = r#"---
# The backoffice: the same image, the second binary. Its only state is a
# short cache of members of staff, so more replicas are safe. It answers
# `/up` while it runs and `/readyz` only while the application's wire
# answers, so it starts before the application and stays unready until then.
apiVersion: apps/v1
kind: Deployment
metadata:
  name: @K8S_NAME@-backoffice
spec:
  replicas: 1
  selector:
    matchLabels:
      app: @K8S_NAME@-backoffice
  template:
    metadata:
      labels:
        app: @K8S_NAME@-backoffice
    spec:
      terminationGracePeriodSeconds: 30
      securityContext:
        runAsNonRoot: true
        runAsUser: 10001
      containers:
        - name: @K8S_NAME@-backoffice
          image: @NAME@:latest
          command: ["/app/backoffice"]
          args:
            - --backoffice.data_url=http://@K8S_NAME@-wire:3002
            - --backoffice.service_secret_file=/run/secrets/backoffice
          ports:
            - name: http
              containerPort: 3000
          env:
            - name: @UPPER@_SERVER__SHUTDOWN_GRACE_SECS
              value: "25"
@OFFICE_OBSERVE@          livenessProbe:
            httpGet:
              path: /up
              port: http
            periodSeconds: 10
          readinessProbe:
            httpGet:
              path: /readyz
              port: http
            periodSeconds: 2
            timeoutSeconds: 3
            failureThreshold: 3
          volumeMounts:
            - name: backoffice-secret
              mountPath: /run/secrets/backoffice
              subPath: service_secret
              readOnly: true
      volumes:
        - name: backoffice-secret
          secret:
            secretName: @K8S_NAME@-backoffice
---
apiVersion: v1
kind: Service
metadata:
  name: @K8S_NAME@-backoffice
spec:
  selector:
    app: @K8S_NAME@-backoffice
  ports:
    - name: http
      port: 80
      targetPort: http
---
# The wire, inside the cluster only. A held transaction lives in one
# application pod, so the backoffice keeps talking to the pod that holds it.
apiVersion: v1
kind: Service
metadata:
  name: @K8S_NAME@-wire
spec:
  selector:
    app: @K8S_NAME@
  sessionAffinity: ClientIP
  ports:
    - name: wire
      port: 3002
      targetPort: wire
---
# One host: the admin's mount goes to the backoffice and every other path
# to the application, so the session cookie the application sets reaches
# both. `/admin` is `mount_at` in src/modules/admin.rs; keep them the same.
# No ingress class is set: set the one your cluster runs.
apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: @K8S_NAME@
spec:
  rules:
    - host: @K8S_NAME@.example.com
      http:
        paths:
          - path: /admin
            pathType: Prefix
            backend:
              service:
                name: @K8S_NAME@-backoffice
                port:
                  name: http
          - path: /
            pathType: Prefix
            backend:
              service:
                name: @K8S_NAME@
                port:
                  name: http
"#;

const DOCKERFILE: &str = r#"# syntax=@DOCKERFILE_FRONTEND@
#
# The image of @TITLE@.
#
#   docker build -t @NAME@ .
#   docker run --rm -p 3000:3000@POSTGRES_RUN@ @NAME@@BACKOFFICE_RUN@
#
@BUILD_NOTE@
# Each image is pinned as `tag@sha256:…`, and Docker refuses any other
# image. Bump the tag and the digest together. Take the digest of the
# multi-platform index from the registry (`docker buildx imagetools
# inspect <image>:<tag>`), never from a local pull alone. The Rust tag is
# the toolchain of rust-toolchain.toml.
@POSTGRES_STAGES@
@BUILD_STAGES@
FROM @DEBIAN_IMAGE@ AS runtime
# ca-certificates for TLS to a database or an API; curl for HEALTHCHECK.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10001 --home-dir /app --shell /usr/sbin/nologin app
@POSTGRES_VOLUME@WORKDIR /app
COPY --from=builder @OUT@/@NAME@ /app/@NAME@
@BACKOFFICE_COPY@COPY --from=builder /app/config /app/config
COPY --from=builder /app/migrations /app/migrations
USER 10001

# Every interface, inside the container. `$@UPPER@_ENV` picks
# config/production.toml, and a variable such as `$@UPPER@_DB__URL`
# overrides one key of it.
ENV @UPPER@_ADDR=0.0.0.0:3000 \
    @UPPER@_ENV=production@POSTGRES_ENV@@BACKOFFICE_ENV@
EXPOSE 3000

# `/up` is the liveness probe of `observability-health`. With that module,
# `curl -f` fails the check on any status that is not 2xx. Without it, any
# HTTP answer passes, so the 404 from a missing `/up` means "the process
# answers".
HEALTHCHECK --interval=10s --timeout=3s --start-period=10s --retries=3 \
  CMD @CURL@ -o /dev/null --max-time 2 http://127.0.0.1:3000/up || exit 1

# `serve` drains on SIGTERM for `[server] shutdown_grace_secs` (25 by
# default). Give `docker stop` more than that: `docker stop -t 30`.
STOPSIGNAL SIGTERM
CMD ["/app/@NAME@", "serve"]
"#;

/// The header's account of the build, with cargo-chef.
const CHEF_NOTE: &str =
    "# Three stages. `planner` reduces the manifests to a recipe. `builder` builds
# the dependencies from the recipe, in a layer that stays cached until
# Cargo.toml or Cargo.lock changes, and then builds the application. The
# runtime holds the binary, the config directory, the migrations directory
# (`migrate up` reads SQL migrations from it) and nothing else.
#
# Dependencies on a path outside this directory (`brocanth create
# --brocanth-path`) are not in the build context, and cargo-chef cannot cook
# a path dependency outside the project's workspace. Build from git
# dependencies; `brocanth create --brocanth-path` writes a Dockerfile
# without cargo-chef.
";

/// The build stages, with cargo-chef.
const CHEF_STAGES: &str = "FROM @RUST_IMAGE@ AS chef
# A fixed version, built with its own lock file. Cargo checks each crate
# against the crates.io index checksum.
RUN cargo install cargo-chef --version @CARGO_CHEF_VERSION@ --locked
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
@POSTGRES_BUNDLE@RUN cargo chef cook --release --recipe-path recipe.json
COPY . .
RUN cargo build --release --bin @NAME@@BACKOFFICE_BIN@ \\
 && mkdir -p config migrations
";

/// The header's account of the build, with path dependencies.
const PATH_NOTE: &str = "# Two stages. `builder` copies the whole build context and runs one
# `cargo build`, with cargo's registry and the target directory on BuildKit
# cache mounts. The runtime holds the binary, the config directory, the
# migrations directory (`migrate up` reads SQL migrations from it) and
# nothing else.
#
# This project depends on brocanth by path (`brocanth create
# --brocanth-path`). cargo-chef cannot cook a path dependency outside the
# project's workspace, so this file does without it. The checkout is not in
# the build context: copy it in, such as at vendor/brocanth, and point the
# manifest's paths there. A cache mount is not part of the image, so a CI
# runner that starts empty compiles the dependencies on each build. With git
# dependencies, `brocanth create` writes a cargo-chef Dockerfile, whose
# dependency layer a CI cache keeps.
";

/// The build stage, with path dependencies: no recipe, cache mounts.
const PATH_STAGES: &str = "FROM @RUST_IMAGE@ AS builder
WORKDIR /app
@POSTGRES_BUNDLE@COPY . .
# The binaries are copied out of the mounted target to /out: the mount is
# gone when the step ends.
RUN --mount=type=cache,target=/usr/local/cargo/registry \\
    --mount=type=cache,target=/usr/local/cargo/git \\
    --mount=type=cache,target=/app/target,sharing=locked \\
    cargo build --release --bin @NAME@@BACKOFFICE_BIN@ \\
 && mkdir -p /out config migrations \\
 && cp target/release/@NAME@@BACKOFFICE_OUT@ /out/
";

/// What the build context does not need.
const DOCKERIGNORE: &str = "/target
/.git
/db
/node_modules
";

const KUBERNETES_YAML: &str = r#"# A minimal deployment of this image. Change the image, the replica count
# and the secrets; keep the probes and the timings in step.
#
# The stop, in order:
#   1. SIGTERM. `/readyz` answers 503 at once, so the Service stops routing
#      here. The listener stays open for `drain_delay_secs` (5 below), while
#      the endpoint change reaches every node.
#   2. The listener closes. Open requests have what is left of
#      `shutdown_grace_secs` (25) to finish, then the plugins stop.
#   3. terminationGracePeriodSeconds (30) is the hard limit: SIGKILL. It is
#      above the 25, so a clean drain never meets it.
@BACKOFFICE_HEAD@apiVersion: apps/v1
kind: Deployment
metadata:
  name: @K8S_NAME@
spec:
  replicas: 2
  selector:
    matchLabels:
      app: @K8S_NAME@
  template:
    metadata:
      labels:
        app: @K8S_NAME@
    spec:
      terminationGracePeriodSeconds: 30
      securityContext:
        runAsNonRoot: true
        runAsUser: 10001
      containers:
        - name: @K8S_NAME@
          image: @NAME@:latest
@APP_ARGS@          ports:
            - name: http
              containerPort: 3000
@APP_WIRE_PORT@          env:
            - name: @UPPER@_SERVER__SHUTDOWN_GRACE_SECS
              value: "25"
            - name: @UPPER@_OBSERVABILITY__DRAIN_DELAY_SECS
              value: "5"
            # The probe paths below, pinned here so a config file that moves
            # them cannot leave the probes asking for a 404.
            - name: @UPPER@_OBSERVABILITY__LIVE_PATH
              value: /up
            - name: @UPPER@_OBSERVABILITY__READY_PATH
              value: /readyz
@METRICS@          livenessProbe:
            httpGet:
              path: /up
              port: http
            periodSeconds: 10
          # `/readyz` runs every plugin check, each with a 2 s budget
          # (`check_timeout`). The probe waits 3 s, and one slow check does
          # not drop every replica at once: it takes three misses. The drain
          # is unaffected, because `/readyz` answers 503 for the whole
          # `drain_delay_secs`.
          readinessProbe:
            httpGet:
              path: /readyz
              port: http
            periodSeconds: 2
            timeoutSeconds: 3
            failureThreshold: 3
@SECRET_MOUNT@@SECRET_VOLUME@---
apiVersion: v1
kind: Service
metadata:
  name: @K8S_NAME@
spec:
  selector:
    app: @K8S_NAME@
  ports:
    - name: http
      port: 80
      targetPort: http
@BACKOFFICE_OBJECTS@"#;

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "deploy/kubernetes.yaml";

    /// Whether `text` still holds an `@NAME@` placeholder. A digest's
    /// `@sha256:` is not one.
    fn unfilled(text: &str) -> bool {
        text.replace("@sha256:", "").contains('@')
    }

    fn written(module: &dyn Module, name: &str, on: &[&str], path: &str) -> String {
        written_with(module, name, on, path, false)
    }

    /// `written`, for a project whose brocanth crates are path dependencies
    /// when `pathed`.
    fn written_with(
        module: &dyn Module,
        name: &str,
        on: &[&str],
        path: &str,
        pathed: bool,
    ) -> String {
        let known = crate::modules::keys();
        let project = Project::new(name, "Demo", on, &known).with_path_dependencies(pathed);
        let mut s = Scaffold::new();
        module.contribute(&project, &mut s);
        let text = s
            .files()
            .find(|(p, _)| *p == path)
            .map(|(_, text)| text.to_string());
        text.expect("the module writes the file")
    }

    #[test]
    fn a_name_with_an_underscore_is_a_dns_label_in_the_manifest() {
        let yaml = written(&Kubernetes, "blog_2", &["observability-health"], YAML);
        assert!(yaml.contains("  name: blog-2\n"), "{yaml}");
        assert!(yaml.contains("        - name: blog-2\n"), "{yaml}");
        assert!(yaml.contains("app: blog-2"), "{yaml}");
        // The image keeps the binary's own name, and the env the app's.
        assert!(yaml.contains("image: blog_2:latest"), "{yaml}");
        assert!(
            yaml.contains("BLOG_2_SERVER__SHUTDOWN_GRACE_SECS"),
            "{yaml}"
        );
        assert!(!unfilled(&yaml), "a placeholder was left behind: {yaml}");
    }

    #[test]
    fn one_slow_check_does_not_drop_every_replica() {
        let yaml = written(&Kubernetes, "blog", &["observability-health"], YAML);
        assert!(yaml.contains("timeoutSeconds: 3"), "{yaml}");
        assert!(yaml.contains("failureThreshold: 3"), "{yaml}");
        assert!(yaml.contains("BLOG_OBSERVABILITY__READY_PATH"), "{yaml}");
    }

    #[test]
    fn metrics_leave_the_public_port_only_when_the_project_has_them() {
        let on = ["observability-health", "observability-metrics"];
        let with = written(&Kubernetes, "blog", &on, YAML);
        assert!(with.contains("BLOG_OBSERVABILITY__METRICS_BIND"), "{with}");
        let without = written(&Kubernetes, "blog", &["observability-health"], YAML);
        assert!(!without.contains("METRICS_BIND"), "{without}");
    }

    #[test]
    fn with_the_backoffice_one_image_holds_both_binaries() {
        let with = written(&Docker, "blog", &["admin", "backoffice"], "Dockerfile");
        assert!(
            with.contains("cargo build --release --bin blog --bin backoffice"),
            "{with}"
        );
        assert!(
            with.contains("COPY --from=builder /app/target/release/backoffice /app/backoffice"),
            "{with}"
        );
        assert!(
            with.contains("BLOG_BACKOFFICE__ADDR=0.0.0.0:3000"),
            "{with}"
        );
        assert!(with.contains("EXPOSE 3000"), "{with}");
        assert!(!unfilled(&with), "a placeholder was left behind: {with}");
        let without = written(&Docker, "blog", &["admin"], "Dockerfile");
        assert!(!without.contains("backoffice"), "{without}");
    }

    /// With git or registry dependencies, the image caches the dependencies
    /// in cargo-chef's cooked layer, which a CI cache keeps.
    #[test]
    fn the_image_cooks_its_dependencies_with_cargo_chef() {
        let file = written(&Docker, "blog", &["admin", "backoffice"], "Dockerfile");
        for line in [
            "RUN cargo install cargo-chef --version 0.1.78 --locked",
            "RUN cargo chef prepare --recipe-path recipe.json",
            "RUN cargo chef cook --release --recipe-path recipe.json",
            "COPY --from=builder /app/target/release/blog /app/blog",
        ] {
            assert!(file.contains(line), "{line}: {file}");
        }
        assert!(!file.contains("--mount=type=cache"), "{file}");
        assert!(!unfilled(&file), "a placeholder was left behind: {file}");
    }

    /// With path dependencies (`--brocanth-path`), a path dependency inside
    /// the build context builds: no stage reduces the manifests to a
    /// recipe, which would hold only the project's own workspace
    /// (docs/backoffice.md §8.9.11, item 14). The builder copies the whole
    /// context, builds once with cargo's caches on cache mounts, and copies
    /// the binaries out of the mounted target.
    #[test]
    fn with_path_dependencies_the_image_builds_without_a_recipe() {
        let on = ["db", "db-embedded-prod", "admin", "backoffice"];
        let file = written_with(&Docker, "blog", &on, "Dockerfile", true);
        assert!(!file.contains("cargo chef"), "{file}");
        assert!(!file.contains("cargo install"), "{file}");
        assert!(!file.contains("recipe.json"), "{file}");
        let copy = file
            .find("COPY . .")
            .expect("the builder copies the context");
        let build = file
            .find("cargo build --release --bin blog --bin backoffice")
            .expect("the builder builds both binaries");
        assert!(copy < build, "{file}");
        for mount in [
            "--mount=type=cache,target=/usr/local/cargo/registry",
            "--mount=type=cache,target=/usr/local/cargo/git",
            "--mount=type=cache,target=/app/target",
        ] {
            assert!(file.contains(mount), "{mount}: {file}");
        }
        for line in [
            "cp target/release/blog target/release/backoffice /out/",
            "COPY --from=builder /out/blog /app/blog",
            "COPY --from=builder /out/backoffice /app/backoffice",
            "ENV BROCANTH_POSTGRES_BUNDLE=",
        ] {
            assert!(file.contains(line), "{line}: {file}");
        }
        assert!(!unfilled(&file), "a placeholder was left behind: {file}");
        let plain = written_with(&Docker, "blog", &[], "Dockerfile", true);
        assert!(plain.contains("cp target/release/blog /out/"), "{plain}");
        assert!(!unfilled(&plain), "a placeholder was left behind: {plain}");
    }

    /// Each YAML document of the manifest, parsed.
    fn documents(yaml: &str) -> Vec<saphyr::Yaml<'_>> {
        use saphyr::LoadableYamlNode as _;
        saphyr::Yaml::load_from_str(yaml).expect("the manifest parses")
    }

    fn kinds(docs: &[saphyr::Yaml<'_>]) -> Vec<(String, String)> {
        docs.iter()
            .map(|doc| {
                (
                    doc["kind"].as_str().unwrap_or_default().to_string(),
                    doc["metadata"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn with_the_backoffice_the_manifest_runs_it_beside_the_application() {
        let on = ["observability-health", "admin", "backoffice"];
        let yaml = written(&Kubernetes, "blog", &on, YAML);
        assert!(!unfilled(&yaml), "a placeholder was left behind: {yaml}");
        let docs = documents(&yaml);
        let found = kinds(&docs);
        let want = [
            ("Deployment", "blog"),
            ("Service", "blog"),
            ("Deployment", "blog-backoffice"),
            ("Service", "blog-backoffice"),
            ("Service", "blog-wire"),
            ("Ingress", "blog"),
        ];
        assert_eq!(
            found,
            want.iter()
                .map(|(k, n)| (k.to_string(), n.to_string()))
                .collect::<Vec<_>>()
        );
        // The same probes and drain timings on both Deployments.
        let probes = |doc: &saphyr::Yaml<'_>| {
            let spec = &doc["spec"]["template"]["spec"];
            let container = &spec["containers"][0];
            (
                spec["terminationGracePeriodSeconds"].as_integer(),
                container["readinessProbe"]["timeoutSeconds"].as_integer(),
                container["readinessProbe"]["failureThreshold"].as_integer(),
                container["livenessProbe"]["httpGet"]["path"]
                    .as_str()
                    .map(str::to_string),
            )
        };
        assert_eq!(probes(&docs[0]), probes(&docs[2]));
        // The secret is a mounted file in both, and never a value flag.
        for doc in [&docs[0], &docs[2]] {
            let spec = &doc["spec"]["template"]["spec"];
            assert_eq!(
                spec["volumes"][0]["secret"]["secretName"].as_str(),
                Some("blog-backoffice")
            );
            assert_eq!(
                spec["containers"][0]["volumeMounts"][0]["mountPath"].as_str(),
                Some("/run/secrets/backoffice")
            );
        }
        assert!(yaml.contains("--backoffice.service_secret_file=/run/secrets/backoffice"));
        assert!(!yaml.contains("--backoffice.service_secret="), "{yaml}");
        assert!(
            yaml.contains("--backoffice.wire_addr=0.0.0.0:3002"),
            "{yaml}"
        );
        assert_eq!(
            docs[4]["spec"]["sessionAffinity"].as_str(),
            Some("ClientIP")
        );
        assert_eq!(
            docs[2]["spec"]["template"]["spec"]["containers"][0]["command"][0].as_str(),
            Some("/app/backoffice")
        );
        let paths = &docs[5]["spec"]["rules"][0]["http"]["paths"];
        assert_eq!(paths[0]["path"].as_str(), Some("/admin"));
        assert_eq!(
            paths[0]["backend"]["service"]["name"].as_str(),
            Some("blog-backoffice")
        );

        // Without the backoffice: one Deployment and one Service.
        let plain = written(&Kubernetes, "blog", &["observability-health"], YAML);
        assert_eq!(kinds(&documents(&plain)).len(), 2);
        assert!(!plain.contains("backoffice"), "{plain}");
    }

    #[test]
    fn with_the_production_database_the_image_bundles_the_pinned_archive() {
        use brocanth_db::embedded_pins::{pinned_sha256, POSTGRES_VERSION};
        let on = ["db", "db-embedded-prod"];
        let file = written(&Docker, "blog", &on, "Dockerfile");
        for (arch, target) in POSTGRES_PLATFORMS {
            let sha = pinned_sha256(target).expect("a pin");
            let add = format!(
                "FROM scratch AS postgres-{arch}\nADD --checksum=sha256:{sha} \\\n    \
                 https://github.com/theseus-rs/postgresql-binaries/releases/download/\
                 {POSTGRES_VERSION}/postgresql-{POSTGRES_VERSION}-{target}.tar.gz \\\n"
            );
            assert!(file.contains(&add), "{file}");
        }
        assert!(file.contains("ENV BROCANTH_POSTGRES_BUNDLE="), "{file}");
        assert!(file.contains("VOLUME /var/lib/blog\n"), "{file}");
        assert!(
            file.contains("BLOG_DB_EMBEDDED__DIR=/var/lib/blog"),
            "{file}"
        );
        assert!(!unfilled(&file), "a placeholder was left behind: {file}");
        // The archive is never piped into a shell or tar.
        assert!(!file.contains("| tar") && !file.contains("| sh"), "{file}");
        let ignore = written(&Docker, "blog", &on, ".dockerignore");
        assert!(ignore.contains("/tmp/postgres\n"), "{ignore}");

        let without = written(&Docker, "blog", &["db"], "Dockerfile");
        assert!(!without.contains("postgres"), "{without}");
        assert!(without.contains("production\nEXPOSE 3000"), "{without}");
    }

    #[test]
    fn the_healthcheck_fails_on_an_error_status_only_with_health() {
        let with = written(&Docker, "blog", &["observability-health"], "Dockerfile");
        assert!(with.contains("CMD curl -fsS"), "{with}");
        let without = written(&Docker, "blog", &[], "Dockerfile");
        assert!(without.contains("CMD curl -sS"), "{without}");
        assert!(!unfilled(&without), "a placeholder was left behind");
    }

    /// The image's toolchain is the project's: a bump of `RUST_VERSION`
    /// fails here until the image is bumped with it.
    #[test]
    fn the_rust_image_is_the_project_toolchain() {
        let tag = format!("rust:{}.", brocanth_scaffold::RUST_VERSION);
        assert!(RUST_IMAGE.starts_with(&tag), "{RUST_IMAGE} is not {tag}x");
        assert!(RUST_IMAGE.contains("-slim-bookworm@"), "{RUST_IMAGE}");
        assert!(
            DEBIAN_IMAGE.starts_with("debian:bookworm-"),
            "{DEBIAN_IMAGE}"
        );
    }

    /// Every image a generated Dockerfile pulls names a tag and a whole
    /// SHA-256 digest. Every other `FROM` is a stage of the same file.
    #[test]
    fn every_image_is_pinned_by_digest() {
        let full: &[&str] = &["db", "db-embedded-prod", "admin", "backoffice"];
        for (on, pathed) in [
            (&[][..], false),
            (full, false),
            (&[][..], true),
            (full, true),
        ] {
            let file = written_with(&Docker, "blog", on, "Dockerfile", pathed);
            let frontend = file
                .lines()
                .next()
                .and_then(|l| l.strip_prefix("# syntax="))
                .expect("a frontend");
            let mut images = vec![frontend.to_string()];
            let mut stages = vec!["scratch".to_string()];
            for line in file.lines() {
                let Some(rest) = line.strip_prefix("FROM ") else {
                    continue;
                };
                let words: Vec<&str> = rest.split_whitespace().collect();
                let image = words[0].to_string();
                if !stages.contains(&image) && !image.starts_with("postgres-${") {
                    images.push(image);
                }
                if let ["AS", name] = words[1..] {
                    stages.push(name.to_string());
                }
            }
            assert_eq!(images.len(), 3, "{images:?}");
            for image in images {
                let (name, digest) = image
                    .split_once("@sha256:")
                    .unwrap_or_else(|| panic!("{image} has no digest:\n{file}"));
                assert!(name.contains(':'), "{image} names no tag");
                assert_eq!(digest.len(), 64, "{image}");
                assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()), "{image}");
            }
            assert!(!file.contains("ARG RUST_VERSION"), "{file}");
            assert_eq!(
                file.contains("cargo install cargo-chef --version 0.1.78 --locked"),
                !pathed,
                "{file}"
            );
        }
    }
}
