// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The routes each role answers, the probes, and the redirects from the
//! unversioned API.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use meshview::app::Role;
use meshview::config::Config;
use meshview::state::{AppState, CHECK_DATABASE, Readiness};
use meshview::web;
use std::sync::Arc;
use tower::ServiceExt;

fn app(role: Role) -> (Router, AppState) {
    let state = AppState::new(
        Arc::new(Readiness::new([CHECK_DATABASE])),
        Config::default(),
    );
    (web::router(role, state.clone()), state)
}

async fn get(app: &Router, uri: &str) -> axum::response::Response {
    app.clone()
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn json(response: axum::response::Response) -> serde_json::Value {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn alive_at_once_and_ready_once_the_database_is() {
    let (app, state) = app(Role::Serve);

    assert_eq!(get(&app, "/livez").await.status(), StatusCode::OK);

    let waiting = get(&app, "/readyz").await;
    assert_eq!(waiting.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json(waiting).await["checks"]["database"], false);

    state.readiness.set(CHECK_DATABASE, true);
    let ready = get(&app, "/readyz").await;
    assert_eq!(ready.status(), StatusCode::OK);
    assert_eq!(json(ready).await["status"], "ok");
}

#[tokio::test]
async fn the_unversioned_api_redirects_to_v1() {
    let (app, _) = app(Role::Serve);

    let response = get(&app, "/api/stats/top?limit=5&channel=LongFast").await;

    assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT);
    let headers = response.headers();
    assert_eq!(
        headers[header::LOCATION],
        "/api/v1/stats/top?limit=5&channel=LongFast"
    );
    assert_eq!(
        headers[header::LINK],
        "</api/v1/stats/top>; rel=\"successor-version\""
    );
    assert!(headers["deprecation"].to_str().unwrap().starts_with('@'));
    assert_eq!(headers["sunset"], "Thu, 01 Apr 2027 00:00:00 GMT");
}

#[tokio::test]
async fn an_unknown_v1_address_is_not_redirected_again() {
    let (app, _) = app(Role::Serve);

    assert_eq!(
        get(&app, "/api/v1/nothing-here").await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_reference_describes_what_is_served() {
    let (app, _) = app(Role::Serve);

    assert_eq!(get(&app, "/api/docs").await.status(), StatusCode::OK);

    let document = json(get(&app, "/api/openapi.json").await).await;
    assert!(document["paths"]["/livez"].is_object());
    assert!(document["paths"]["/readyz"].is_object());
}

#[tokio::test]
async fn an_ingester_only_answers_the_probes() {
    let (app, _) = app(Role::Ingest);

    assert_eq!(get(&app, "/livez").await.status(), StatusCode::OK);
    assert_eq!(get(&app, "/api/docs").await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        get(&app, "/api/stats").await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_reference_is_in_the_visitors_language() {
    let catalog: std::collections::HashMap<String, String> =
        serde_json::from_str(include_str!("../assets/api-lang/es.json")).unwrap();
    let nodes = |document: &serde_json::Value| {
        document["paths"]["/api/v1/nodes"]["get"]["summary"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let state = AppState::new(
        Arc::new(Readiness::new([CHECK_DATABASE])),
        Config::default(),
    );
    let app = web::router(Role::Serve, state);
    let in_spanish = |uri: &str| {
        let request = Request::get(uri)
            .header(header::ACCEPT_LANGUAGE, "es-ES,es;q=0.9,en;q=0.8")
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request)
    };

    let spanish = json(in_spanish("/api/openapi.json").await.unwrap()).await;
    assert_eq!(nodes(&spanish), catalog["Nodes"]);
    // Asked for none, English.
    let plain = json(get(&app, "/api/openapi.json").await).await;
    assert_eq!(nodes(&plain), "Nodes");
    let english = json(get(&app, "/api/openapi.json?lang=en").await).await;
    assert_eq!(nodes(&english), "Nodes");
    let unknown = json(get(&app, "/api/openapi.json?lang=xx").await).await;
    assert_eq!(nodes(&unknown), "Nodes");

    let page = in_spanish("/api/docs").await.unwrap();
    assert_eq!(page.headers()[header::VARY], "Cookie, Accept-Language");
    let html = page.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(html.to_vec()).unwrap();
    assert!(html.contains(r#""localization":{"locale":"es"}"#));
    assert!(html.contains(&catalog["Nodes"]));

    // The pages' catalog and the configuration they read say the same.
    let top = json(in_spanish("/api/v1/lang?section=top").await.unwrap()).await;
    assert_eq!(top["top_traffic_nodes"], "Nodos con mayor tráfico");
    let top = json(get(&app, "/api/v1/lang?section=top").await).await;
    assert_eq!(top["top_traffic_nodes"], "Top Traffic Nodes");
    let config = json(in_spanish("/api/v1/config").await.unwrap()).await;
    assert_eq!(config["site"]["language"], "es");
    let config = json(get(&app, "/api/v1/config").await).await;
    assert_eq!(config["site"]["language"], "en");
}

#[tokio::test]
async fn the_reference_names_the_site_to_credit_and_who_runs_it() {
    let reference = |config: Config, lang: &'static str| async move {
        let state = AppState::new(Arc::new(Readiness::new([CHECK_DATABASE])), config);
        let app = web::router(Role::Serve, state);
        json(get(&app, &format!("/api/openapi.json?lang={lang}")).await).await["info"].clone()
    };

    // Nothing told, Meshview is credited, and there is no one to contact.
    let info = reference(Config::default(), "en").await;
    let intro = info["description"].as_str().unwrap();
    assert!(intro.contains("should credit **Meshview Rust** as their source."));
    assert!(!intro.contains("{site}"));
    assert!(info.get("contact").is_none());

    let mut config = Config::default();
    config.site.title = "Mesh *Test*".into();
    config.site.domain = "mesh.example.org/".into();
    config.site.contact_name = " The mesh team ".into();
    config.site.contact_email = "mesh@example.org".into();
    config.site.contact_url = "javascript:alert(1)".into();
    let info = reference(config.clone(), "en").await;
    let site = r"**Mesh \*Test\*** (<https://mesh.example.org>)";
    assert!(info["description"].as_str().unwrap().contains(site));
    assert_eq!(
        info["contact"],
        serde_json::json!({"name": "The mesh team", "email": "mesh@example.org"})
    );
    // Translated, and still named.
    let info = reference(config, "es").await;
    let intro = info["description"].as_str().unwrap();
    assert!(intro.contains(&format!("debe citar a {site} como su fuente.")));
}
