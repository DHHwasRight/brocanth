
    /// `mise run backoffice` beside `mise run serve`, in development. The
    /// task sets `$<APP>_ENV` to `backoffice`, so the binary reads
    /// `config/backoffice.toml` and not `config/development.toml`, which
    /// holds `[db] url`. Its settings pass the binary's own refusal, and it
    /// signs the wire with the secret the development application serves it
    /// with. Its 403 page links to that application's sign-in page. Read
    /// from the files alone, with no variable of whoever runs it.
    #[test]
    fn mise_run_backoffice_starts_beside_the_development_application() {
        let load = |env: &str| {
            brocanth_config::Loader::new(crate::app::APP)
                .env(env)
                .env_lookup(|_| None)
                .load()
                .unwrap_or_else(|e| panic!("config/{env}.toml: {e}"))
        };
        let office = load("backoffice");
        let application = load("development");
        super::Office::new(&office).unwrap_or_else(|e| panic!("{e}"));
        let reads = crate::plugins::backoffice_settings(&office).expect("[backoffice] parses");
        let serves =
            crate::plugins::backoffice_settings(&application).expect("[backoffice] parses");
        assert!(serves.wire, "the development application serves the wire");
        assert!(reads.service_secret.is_some());
        assert_eq!(reads.service_secret, serves.service_secret);
        // The 403 page links to the sign-in of that same application.
        assert!(reads.app_url.is_some());
        assert_eq!(reads.app_url, reads.data_url);
    }
