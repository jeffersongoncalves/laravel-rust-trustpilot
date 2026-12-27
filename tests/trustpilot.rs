use laravel::Application;
use laravel::config::Env;
use laravel::http::client;
use laravel_rust_trustpilot::{
    Trustpilot, TrustpilotConfig, TrustpilotError, TrustpilotServiceProvider,
};
use serde_json::json;

fn config() -> TrustpilotConfig {
    TrustpilotConfig {
        api_key: Some("key".into()),
        api_secret: Some("secret".into()),
        business_unit_id: Some("bu-1".into()),
        ..TrustpilotConfig::default()
    }
}

fn app() -> Application {
    Application::configure()
        .replace_env(Env::default())
        .create()
}

#[test]
fn business_unit_id_falls_back_to_the_default() {
    let trustpilot = Trustpilot::new(config());
    assert_eq!(trustpilot.business_unit_id(Some("x")).unwrap(), "x");
    assert_eq!(trustpilot.business_unit_id(None).unwrap(), "bu-1");
    assert!(matches!(
        Trustpilot::default().business_unit_id(None),
        Err(TrustpilotError::Config(_))
    ));
}

#[tokio::test]
async fn public_endpoints_use_the_api_key_and_drop_null_filters() {
    app()
        .scope(async || {
            let http = client::fake().with("*/reviews*", json!({ "reviews": [] }));
            let trustpilot = Trustpilot::new(config());

            trustpilot
                .reviews()
                .list(None, 20, "createdat.desc", None, Some("en"))
                .await
                .unwrap();

            http.assert_sent(|request| {
                let url = request.url();
                url.starts_with("https://api.trustpilot.com/v1/business-units/bu-1/reviews?")
                    && url.contains("language=en")
                    && !url.contains("stars")
                    && request.header("apikey") == Some("key")
            });
        })
        .await;
}

#[tokio::test]
async fn private_endpoints_mint_and_cache_a_bearer_token() {
    app()
        .scope(async || {
            let http = client::fake()
                .with(
                    "*/accesstoken",
                    json!({ "access_token": "tok", "expires_in": "3600" }),
                )
                .with("*/tags*", json!({}));
            let trustpilot = Trustpilot::new(config());

            trustpilot.tags().add("r1", "g", "v").await.unwrap();
            trustpilot.tags().remove("r1", "g", "v").await.unwrap();

            let token_calls = http
                .sent()
                .iter()
                .filter(|r| r.url().ends_with("/accesstoken"))
                .count();
            assert_eq!(token_calls, 1, "token is cached");
            http.assert_sent(|request| {
                request
                    .url()
                    .ends_with("/private/reviews/r1/tags?group=g&value=v")
                    && request.header("authorization") == Some("Bearer tok")
            });
        })
        .await;
}

#[tokio::test]
async fn errors_carry_the_api_message() {
    app()
        .scope(async || {
            let _http = client::fake().with(
                "*",
                client::response()
                    .status(404)
                    .json(json!({ "message": "Not found" })),
            );
            let Err(TrustpilotError::Api { status, message }) =
                Trustpilot::new(config()).reviews().get("x").await
            else {
                panic!("expected an API error");
            };
            assert_eq!((status, message.as_str()), (404, "Not found"));
        })
        .await;
}

#[tokio::test]
async fn provider_reads_the_environment() {
    let env = Env::from_iter::<Vec<(String, String)>>(vec![(
        "TRUSTPILOT_BUSINESS_UNIT_ID".into(),
        "env-bu".into(),
    )]);
    let app = Application::configure()
        .replace_env(env)
        .with_providers(|providers| {
            providers.add(TrustpilotServiceProvider);
        })
        .create();
    let trustpilot = app.resolve::<Trustpilot>().await;
    assert_eq!(trustpilot.business_unit_id(None).unwrap(), "env-bu");
}
