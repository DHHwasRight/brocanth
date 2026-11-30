
    /// The accounts of the application, over a schema of their own in the
    /// test database, as `plugins::auth` builds them over the pool. Answers
    /// the services, and the pool that holds the schema.
    async fn accounts(
        url: &str,
        schema: &str,
    ) -> (crate::plugins::auth::Services, brocanth_db::sqlx::PgPool) {
        use brocanth_db::sqlx::postgres::{PgConnectOptions, PgPoolOptions};
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(url)
            .await
            .expect("the test database answers");
        for statement in [
            format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
            format!("CREATE SCHEMA {schema}"),
        ] {
            brocanth_db::sqlx::query(brocanth_db::sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .expect("a schema of its own");
        }
        let options: PgConnectOptions = url.parse().expect("a Postgres URL");
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.options([("search_path", schema)]))
            .await
            .expect("the schema answers");
        let store = std::sync::Arc::new(brocanth_auth::PgStore::from_pool(pool));
        store.migrate().await.expect("the auth tables");
        let services = brocanth_auth::Auth::build(brocanth_auth::plugin::AuthConfig {
            store,
            http: Arc::new(crate::plugins::auth::Http::new()),
            clock: Arc::new(brocanth_auth::SystemClock),
            signing_key: brocanth_auth::SigningKey::from_bytes([7; 32]),
            session: brocanth_auth::SessionConfig {
                cookie_name: "session".to_string(),
                secure: false,
                ..brocanth_auth::SessionConfig::default()
            },
            passwords: Arc::new(
                brocanth_auth::Passwords::new(brocanth_auth::PasswordCost::insecure_for_tests())
                    .expect("a hasher"),
            ),
            providers: Vec::new(),
        })
        .expect("the auth services build");
        (services, admin)
    }

    /// Who a session is, as `plugins::backoffice` resolves it: the member of
    /// staff behind that session cookie of `auth`, or nobody.
    fn staff_of(services: &crate::plugins::auth::Services) -> Arc<dyn Principals> {
        let auth = services.clone();
        brocanth_backoffice::wire::resolve_with(move |session| {
            let auth = auth.clone();
            Box::pin(async move {
                let header = format!("{}={session}", auth.sessions().config().cookie_name);
                let staff = brocanth_auth::Staff::from_cookie_header(&auth, &header)
                    .await
                    .map_err(|e| {
                        brocanth_backoffice::TabError::new(
                            brocanth_backoffice::ErrorKind::Backend,
                            format!("superuser: {e}"),
                            "check that the auth store answers",
                        )
                    })?;
                Ok(staff.map(|staff| {
                    let card = StaffCard {
                        account: staff.account().id.to_string(),
                        email: staff.account().email.as_ref().map(ToString::to_string),
                        email_verified: staff.account().email_verified,
                        superuser: staff.is_superuser(),
                        roles: staff.roles().to_vec(),
                        permissions: staff.permissions().iter().cloned().collect(),
                    };
                    Resolved::of_card(card)
                }))
            })
        })
    }

    /// With `BROCANTH_TEST_DATABASE_URL`, in a schema of its own: an
    /// account signs up and signs in on the application, becomes a
    /// superuser, follows the link of the backoffice's 403 page, and reads
    /// the admin through the backoffice@ROLES_DOC@.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_member_of_staff_signs_in_on_the_application_and_reads_the_backoffice() {
        let Some(url) = std::env::var("BROCANTH_TEST_DATABASE_URL")
            .ok()
            .filter(|url| !url.is_empty())
        else {
            eprintln!("skipped: BROCANTH_TEST_DATABASE_URL is not set");
            return;
        };
        let schema = format!("standalone_t{}", std::process::id());
        let (services, admin) = accounts(&url, &schema).await;

        // Signed up and made a superuser, then signed in: the session
        // cookie the application sets.
        let email = "ops@example.com";
        let password = "a long passphrase for the test";
        brocanth_auth::ensure_superuser(
            services.accounts(),
            services.store().as_ref(),
            email,
            password,
        )
        .await
        .expect("the superuser");
        let signed = services
            .accounts()
            .login(email, password)
            .await
            .expect("the password signs in");
        let enrolled = brocanth_auth::Enrolled::without_asking_the_store(
            signed.account().id.clone(),
            brocanth_auth::FactorSet::empty(),
        );
        let brocanth_auth::Admission::Admit(admitted) =
            brocanth_auth::FactorPolicy::recommended().admit(&enrolled, signed.into_proof())
        else {
            panic!("a password alone admits an account with no second factor");
        };
        let started = services
            .sessions()
            .begin_with_factors(admitted, None)
            .await
            .expect("a session");
        let cookie = started
            .cookie
            .as_str()
            .split(';')
            .next()
            .expect("a cookie")
            .to_string();

        // The application's half, with its accounts on the context the
        // tabs read their handles from.
        let mut plugins = brocanth::plugin_context::ContextBuilder::new();
        plugins.insert(services.clone());
        let ctx = Ctx::new(
            Verb::Post,
            brocanth_backoffice::wire::PATH,
            brocanth::routing::Params::empty(),
        )
        .with_plugins(plugins.build::<crate::plugins::Installed>());
        let sign_in = SignIn {
            cookie: "session".to_string(),
            ..SignIn::default()
        };
        let (base, stopper, _calls) = application(&ctx, staff_of(&services), sign_in.clone()).await;
        let office = office(&base).await;
        let at = crate::modules::admin::MODULE.mount_at;

        let nobody = get(&office, at, None).await;
        assert_eq!(nobody.status, 403);
        let link = brocanth_backoffice::standalone::sign_in_link(&sign_in.login_path, at, "");
        assert!(
            body(&nobody).contains(&format!("href=\"{link}\"")),
            "{}",
            body(&nobody)
        );
        // The link reaches the application's sign-in page.
        let app = crate::app::build().expect("the application builds");
        let (path, query) = link.split_once('?').expect("the link has a query");
        let mut follow = brocanth_server::Request::new(Verb::Get, path);
        follow.query = query.to_string();
        let page = crate::app::handle(&app, follow).await;
        assert_eq!(
            page.status, 200,
            "{link} is not the application's sign-in page"
        );

        let index = get(&office, at, Some(&cookie)).await;
        assert_eq!(index.status, 200, "{}", body(&index));
@ROLES@        stopper.stop();
        brocanth_db::sqlx::query(brocanth_db::sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE"
        )))
        .execute(&admin)
        .await
        .expect("the schema goes");
    }
