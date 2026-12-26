// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The API endpoints, against a small database. They were checked to answer
//! what the Python version answered; these keep them answering it.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use meshview::app::Role;
use meshview::config::Config;
use meshview::db::{Reader, sqlite};
use meshview::state::{AppState, CHECK_DATABASE, Readiness};
use meshview::web;
use serde_json::{Value, json};
use sqlx::SqlitePool;
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;

struct Api {
    app: Router,
    pool: SqlitePool,
    _dir: TempDir,
}

async fn api() -> Api {
    let dir = TempDir::new().unwrap();
    let pool = sqlite::open_for_writing(&dir.path().join("packets.db"))
        .await
        .unwrap();
    let reader = Reader::new(pool.clone());
    let state = AppState::new(
        Arc::new(Readiness::new([CHECK_DATABASE])),
        Config::default(),
    );
    state.reader.set(reader).unwrap();
    Api {
        app: web::router(Role::Serve, state),
        pool,
        _dir: dir,
    }
}

impl Api {
    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let response = self
            .app
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn exec(&self, sql: &'static str) {
        sqlx::query(sql).execute(&self.pool).await.unwrap();
    }
}

fn now_us() -> i64 {
    jiff::Timestamp::now().as_microsecond()
}

#[tokio::test]
async fn version_says_which_build_this_is() {
    let api = api().await;
    let (status, body) = api.get("/version").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["flavor"], "rust");
    assert_eq!(body["network"], "meshtastic");
    for key in ["release_date", "git_revision", "git_revision_short"] {
        assert!(body[key].is_string(), "{key}");
    }
}

#[tokio::test]
async fn channels_are_those_heard_in_the_window() {
    let api = api().await;
    let now = now_us();
    for (id, channel, ago_hours) in [(1, "MediumFast", 1), (2, "LongFast", 2), (3, "Old", 30)] {
        sqlx::query("INSERT INTO packet (id, channel, import_time_us) VALUES (?, ?, ?)")
            .bind(id)
            .bind(channel)
            .bind(now - ago_hours * 3_600_000_000_i64)
            .execute(&api.pool)
            .await
            .unwrap();
    }

    assert_eq!(
        api.get("/api/v1/channels").await,
        (
            StatusCode::OK,
            json!({"channels": ["LongFast", "MediumFast"]})
        )
    );
    assert_eq!(
        api.get("/api/v1/channels?period_type=day&length=2").await.1,
        json!({"channels": ["LongFast", "MediumFast", "Old"]})
    );
    assert_eq!(
        api.get("/api/v1/channels?period_type=week").await,
        (
            StatusCode::OK,
            json!({"channels": [], "error": "period_type must be 'hour' or 'day'"})
        )
    );
    assert_eq!(
        api.get("/api/v1/channels?length=x").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "length must be an integer"})
        )
    );
}

#[tokio::test]
async fn daily_snapshots_come_oldest_first() {
    let api = api().await;
    api.exec(
        "INSERT INTO daily_snapshot VALUES ('2026-11-09', 1, 10, 2, 100), \
         ('2026-11-10', 3, 30, 4, 200), ('2026-11-08', 5, 50, 6, 50)",
    )
    .await;

    let (_, all) = api.get("/api/v1/snapshots/daily").await;
    let dates: Vec<&str> = all["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|day| day["date"].as_str().unwrap())
        .collect();
    assert_eq!(dates, ["2026-11-08", "2026-11-09", "2026-11-10"]);

    let (_, latest) = api.get("/api/v1/snapshots/daily?length=2").await;
    assert_eq!(
        latest["data"],
        json!([
            {"date": "2026-11-09", "node_count": 1, "packet_count": 10, "gateway_count": 2, "captured_at_us": 100},
            {"date": "2026-11-10", "node_count": 3, "packet_count": 30, "gateway_count": 4, "captured_at_us": 200},
        ])
    );

    // Present and empty is not absent, for this one parameter.
    assert_eq!(
        api.get("/api/v1/snapshots/daily?length=").await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn sightings_come_latest_first() {
    let api = api().await;
    api.exec("INSERT INTO topic (id, name) VALUES (1, 'msh/a'), (2, 'msh/b')")
        .await;
    api.exec(
        "INSERT INTO packet_seen (packet_id, node_id, rx_time, hop_limit, hop_start, channel, \
         rx_snr, rx_rssi, topic_id, import_time_us) VALUES \
         (7, 20, 100, 3, 3, 'LongFast', 6.25, -90, 1, 1000), \
         (7, 21, 101, 2, 3, 'LongFast', NULL, -95, 2, 2000)",
    )
    .await;

    let (status, body) = api.get("/api/v1/packets_seen/7").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"seen": [
            {"packet_id": 7, "node_id": 21, "rx_time": 101, "hop_limit": 2, "hop_start": 3,
             "channel": "LongFast", "rx_snr": null, "rx_rssi": -95, "topic": "msh/b",
             "import_time_us": 2000, "relay_node": null},
            {"packet_id": 7, "node_id": 20, "rx_time": 100, "hop_limit": 3, "hop_start": 3,
             "channel": "LongFast", "rx_snr": 6.25, "rx_rssi": -90, "topic": "msh/a",
             "import_time_us": 1000, "relay_node": null},
        ]})
    );

    assert_eq!(
        api.get("/api/v1/packets_seen/8").await.1,
        json!({"seen": []})
    );
    assert_eq!(
        api.get("/api/v1/packets_seen/x").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid or missing packet_id"})
        )
    );
}

#[tokio::test]
async fn direct_receptions_are_those_heard_at_no_hops() {
    let api = api().await;
    let now = now_us();
    // 10 is a gateway; 20 and 30 send. 20's packets: heard by 10 at no hops,
    // twice, then after a hop, with no hops said, and with no signal. 10's
    // own packet, which it reports itself, and 30's, heard by 10 an hour ago.
    api.exec(
        "INSERT INTO node (id, node_id, long_name, short_name) VALUES \
         ('!00000014', 20, 'Twenty', 'T20'), ('!0000000a', 10, 'Gateway', 'GW')",
    )
    .await;
    for (id, from) in [
        (1, 20),
        (2, 20),
        (3, 20),
        (4, 20),
        (5, 20),
        (6, 10),
        (7, 30),
    ] {
        sqlx::query("INSERT INTO packet (id, from_node_id, import_time_us) VALUES (?, ?, ?)")
            .bind(id)
            .bind(from)
            .bind(now)
            .execute(&api.pool)
            .await
            .unwrap();
    }
    for (packet, gateway, start, limit, rssi, snr, ago) in [
        (1, 10, 3, 3, -110, -4.0, 2),
        (2, 10, 3, 3, -100, 6.0, 1),
        (3, 10, 3, 2, -90, 8.0, 1),
        (4, 10, 0, 0, -90, 8.0, 1),
        (5, 10, 3, 3, 0, 0.0, 1),
        (6, 10, 3, 3, 0, 0.0, 1),
        (6, 20, 7, 7, -95, 3.5, 1),
        (7, 10, 3, 3, -120, -9.5, 3_600),
    ] {
        sqlx::query(
            "INSERT INTO packet_seen (packet_id, node_id, rx_time, hop_start, hop_limit, \
             rx_rssi, rx_snr, import_time_us) VALUES (?, ?, 0, ?, ?, ?, ?, ?)",
        )
        .bind(packet)
        .bind(gateway)
        .bind(start)
        .bind(limit)
        .bind(rssi)
        .bind(snr)
        .bind(now - ago * 1_000_000)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    api.exec(
        "UPDATE packet_seen SET from_node_id = \
         (SELECT from_node_id FROM packet WHERE packet.id = packet_id)",
    )
    .await;

    let (status, body) = api.get("/api/v1/node/10/direct_receptions").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["direction"], "received");
    assert_eq!(body["truncated"], false);
    let nodes = body["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    assert_eq!(
        nodes[0],
        json!({"node_id": 20, "long_name": "Twenty", "short_name": "T20", "packets": 2,
        "rssi_avg": -105.0, "rssi_min": -110, "rssi_max": -100,
        "snr_avg": 1.0, "snr_min": -4.0, "snr_max": 6.0,
        "receptions": [
            {"packet_id": 1, "time_us": now - 2_000_000, "rssi": -110, "snr": -4.0},
            {"packet_id": 2, "time_us": now - 1_000_000, "rssi": -100, "snr": 6.0},
        ]})
    );
    // A node with no name stored comes without one.
    assert_eq!(
        (nodes[1]["node_id"].clone(), nodes[1]["long_name"].clone()),
        (json!(30), json!(null))
    );

    // Since a time: 30's reception, an hour ago, is left out.
    let since = now - 60 * 1_000_000;
    let (_, recent) = api
        .get(&format!("/api/v1/node/10/direct_receptions?since={since}"))
        .await;
    assert_eq!(recent["nodes"].as_array().unwrap().len(), 1);

    // Transmitted: the gateways that heard 10, here 20 at no hops.
    let (_, sent) = api
        .get("/api/v1/node/10/direct_receptions?direction=transmitted")
        .await;
    assert_eq!(sent["direction"], "transmitted");
    let gateways: Vec<i64> = sent["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["node_id"].as_i64().unwrap())
        .collect();
    assert_eq!(gateways, [20]);

    // A node that is not a gateway heard nothing.
    assert_eq!(
        api.get("/api/v1/node/30/direct_receptions").await.1["nodes"],
        json!([])
    );
    assert_eq!(
        api.get("/api/v1/node/10/direct_receptions?direction=sideways")
            .await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "direction must be 'received' or 'transmitted'"})
        )
    );
    assert_eq!(
        api.get("/api/v1/node/x/direct_receptions").await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn relays_are_told_by_the_last_byte_of_their_id() {
    let api = api().await;
    let now = now_us();
    // 10 and 40 are gateways. 10 heard 20 and 276 straight, which both end in
    // 0x14; 30's packets reached 10 through 0x14, once an hour ago, and
    // through 0x63, which no node 10 heard straight ends in, with no signal.
    // 40 heard one through 0x14 too, but never heard 20 straight. 0x163 and
    // 0x263 end in 0x63, seen but not heard straight by 10: hints, the one
    // with a position, 11.1 km from 10, first.
    api.exec(
        "INSERT INTO node (id, node_id, long_name, short_name, last_lat, last_long, last_seen_us) \
         VALUES ('!00000014', 20, 'Twenty', 'T20', NULL, NULL, NULL), \
         ('!0000000a', 10, 'Gateway', 'GW', 430000000, -80000000, 1), \
         ('!00000263', 611, 'Far', NULL, NULL, NULL, 2), \
         ('!00000163', 355, 'Near', NULL, 431000000, -80000000, 1)",
    )
    .await;
    for (id, from) in [
        (1, 20),
        (2, 276),
        (3, 30),
        (4, 30),
        (5, 30),
        (6, 30),
        (7, 30),
    ] {
        sqlx::query("INSERT INTO packet (id, from_node_id, import_time_us) VALUES (?, ?, ?)")
            .bind(id)
            .bind(from)
            .bind(now)
            .execute(&api.pool)
            .await
            .unwrap();
    }
    for (packet, gateway, start, limit, relay, rssi, snr, ago) in [
        (1, 10, 3, 3, Some(0x14), -80, Some(9.0), 1),
        (2, 10, 3, 3, Some(0x14), -85, Some(8.0), 1),
        (3, 10, 3, 2, Some(0x14), -100, Some(4.0), 1),
        (4, 10, 3, 1, Some(0x14), -90, Some(6.0), 1),
        (7, 10, 3, 2, Some(0x14), -110, Some(2.0), 3_600),
        (5, 10, 3, 2, Some(0x63), 0, None, 1),
        (6, 40, 3, 2, Some(0x14), -100, Some(1.0), 1),
        // Stored before relays were, or from firmware that does not tell.
        (3, 50, 3, 2, None, -100, Some(1.0), 1),
    ] {
        sqlx::query(
            "INSERT INTO packet_seen (packet_id, node_id, rx_time, hop_start, hop_limit, \
             relay_node, rx_rssi, rx_snr, import_time_us) VALUES (?, ?, 0, ?, ?, ?, ?, ?, ?)",
        )
        .bind(packet)
        .bind(gateway)
        .bind(start)
        .bind(limit)
        .bind(relay)
        .bind(rssi)
        .bind(snr)
        .bind(now - ago * 1_000_000)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    api.exec(
        "UPDATE packet_seen SET from_node_id = \
         (SELECT from_node_id FROM packet WHERE packet.id = packet_id)",
    )
    .await;

    let (status, body) = api.get("/api/v1/node/10/relays").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"node_id": 10, "relays": [
            {"relay_node": 0x14, "packets": 3,
             "rssi_avg": -100.0, "rssi_min": -110, "rssi_max": -90,
             "snr_avg": 4.0, "snr_min": 2.0, "snr_max": 6.0,
             "candidates": [
                {"node_id": 20, "long_name": "Twenty", "short_name": "T20", "direct_packets": 1},
                {"node_id": 276, "long_name": null, "short_name": null, "direct_packets": 1},
             ],
             "hints": []},
            {"relay_node": 0x63, "packets": 1,
             "rssi_avg": null, "rssi_min": null, "rssi_max": null,
             "snr_avg": null, "snr_min": null, "snr_max": null,
             "candidates": [],
             "hints": [
                {"node_id": 355, "long_name": "Near", "short_name": null, "last_seen_us": 1, "distance_km": 11.1},
                {"node_id": 611, "long_name": "Far", "short_name": null, "last_seen_us": 2, "distance_km": null},
             ]},
        ]})
    );

    // Since a time: the packet an hour ago is left out.
    let since = now - 60 * 1_000_000;
    let (_, recent) = api
        .get(&format!("/api/v1/node/10/relays?since={since}"))
        .await;
    assert_eq!(recent["relays"][0]["packets"], 2);

    // Through 20: only 10 counts, as 40 never heard 20 straight.
    let (status, body) = api.get("/api/v1/node/20/relayed").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"node_id": 20, "relay_node": 0x14, "gateways": [
            {"node_id": 10, "long_name": "Gateway", "short_name": "GW", "packets": 3,
             "rssi_avg": -100.0, "rssi_min": -110, "rssi_max": -90,
             "snr_avg": 4.0, "snr_min": 2.0, "snr_max": 6.0, "direct_packets": 1},
        ]})
    );

    // A packet's: 3 through 0x14, shared by the two 10 hears straight, and by
    // 50, which does not say through whom; 5 through a byte 10 hears nobody
    // straight end in.
    let (status, body) = api.get("/api/v1/packets_seen/3/relays").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"relays": [{"node_id": 10, "relay_node": 0x14, "candidates": [
            {"node_id": 20, "long_name": "Twenty", "short_name": "T20"},
            {"node_id": 276, "long_name": null, "short_name": null},
        ]}]})
    );
    assert_eq!(
        api.get("/api/v1/packets_seen/5/relays").await.1,
        json!({"relays": [{"node_id": 10, "relay_node": 0x63, "candidates": []}]})
    );
    // Heard straight, it was through none; and what was heard an hour after
    // it was says nothing of who relayed it.
    for (packet, relays) in [
        (1, json!([])),
        (
            7,
            json!([{"node_id": 10, "relay_node": 0x14, "candidates": []}]),
        ),
    ] {
        assert_eq!(
            api.get(&format!("/api/v1/packets_seen/{packet}/relays"))
                .await
                .1["relays"],
            relays
        );
    }
    // The sender is not its own relay.
    api.exec("UPDATE packet_seen SET from_node_id = 20 WHERE packet_id = 4")
        .await;
    assert_eq!(
        api.get("/api/v1/packets_seen/4/relays").await.1["relays"][0]["candidates"],
        json!([{"node_id": 276, "long_name": null, "short_name": null}])
    );
    assert_eq!(
        api.get("/api/v1/packets_seen/x/relays").await.0,
        StatusCode::BAD_REQUEST
    );

    // A node no gateway heard straight relayed to none.
    assert_eq!(
        api.get("/api/v1/node/30/relayed").await.1["gateways"],
        json!([])
    );
    assert_eq!(
        api.get("/api/v1/node/x/relays").await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn packet_counts_are_by_hour_and_port() {
    let api = api().await;
    const HOUR: i64 = 3_600_000_000;
    let now = now_us();
    let hour = now / HOUR * HOUR;
    // 10's packets: two telemetry and a text in this hour, one sent to it the
    // hour before, one with no port, one of another node, and one 40 days
    // old, past the most the counts go back.
    for (id, from, to, port, time) in [
        (1, 10, -1, Some(67), hour + 1),
        (2, 10, -1, Some(67), hour + 2),
        (3, 10, -1, Some(1), hour + 3),
        (4, 20, 10, Some(1), hour - HOUR + 5),
        (5, 10, -1, None, hour - HOUR + 6),
        (6, 20, -1, Some(1), hour + 4),
        (7, 10, -1, Some(1), now - 40 * 24 * HOUR),
    ] {
        sqlx::query(
            "INSERT INTO packet (id, from_node_id, to_node_id, portnum, import_time_us) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(from)
        .bind(to)
        .bind(port)
        .bind(time)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    let (status, body) = api.get("/api/v1/node/10/packet_counts").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"node_id": 10, "counts": [
            {"hour_us": hour - HOUR, "portnum": null, "packets": 1},
            {"hour_us": hour - HOUR, "portnum": 1, "packets": 1},
            {"hour_us": hour, "portnum": 1, "packets": 1},
            {"hour_us": hour, "portnum": 67, "packets": 2},
        ]})
    );

    // Since this hour; and asked for further back than 30 days, 30 days.
    let (_, recent) = api
        .get(&format!("/api/v1/node/10/packet_counts?since={hour}"))
        .await;
    assert_eq!(recent["counts"].as_array().unwrap().len(), 2);
    let (_, all) = api.get("/api/v1/node/10/packet_counts?since=0").await;
    assert_eq!(all["counts"], body["counts"]);

    assert_eq!(
        api.get("/api/v1/node/10/packet_counts?since=x").await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn unknown_api_addresses_are_json_404s() {
    let api = api().await;
    assert_eq!(
        api.get("/api/v1/nothing").await,
        (StatusCode::NOT_FOUND, json!({"error": "Not found"}))
    );
}

#[tokio::test]
async fn large_answers_are_compressed_for_clients_that_take_it() {
    let api = api().await;
    for day in 1..=28 {
        sqlx::query("INSERT INTO daily_snapshot VALUES (?, 1, 1, 1, 1)")
            .bind(format!("2026-10-{day:02}"))
            .execute(&api.pool)
            .await
            .unwrap();
    }

    let get = |encoding: &'static str| {
        api.app.clone().oneshot(
            Request::get("/api/v1/snapshots/daily")
                .header(header::ACCEPT_ENCODING, encoding)
                .body(Body::empty())
                .unwrap(),
        )
    };

    let gzipped = get("gzip").await.unwrap();
    assert_eq!(gzipped.headers()[header::CONTENT_ENCODING], "gzip");
    let refused = get("gzip;q=0").await.unwrap();
    assert!(refused.headers().get(header::CONTENT_ENCODING).is_none());
}

async fn api_with(config: Config) -> Api {
    let dir = TempDir::new().unwrap();
    let database = dir.path().join("packets.db");
    let pool = sqlite::open_for_writing(&database).await.unwrap();
    let reader = Reader::new(pool.clone());
    let mut config = config;
    config.database.connection_string = format!("sqlite:///{}", database.display());
    let state = AppState::new(Arc::new(Readiness::new([CHECK_DATABASE])), config);
    state.reader.set(reader).unwrap();
    Api {
        app: web::router(Role::Serve, state),
        pool,
        _dir: dir,
    }
}

#[tokio::test]
async fn the_site_configuration_keeps_the_python_shapes() {
    let config = Config::parse(include_str!("../../sample.config.toml")).unwrap();
    let api = api_with(config).await;
    let (status, body) = api.get("/api/v1/config").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["site"]["title"], "My Mesh");
    // Switches are strings, as the pages expect them.
    assert_eq!(body["site"]["nodes"], "true");
    assert_eq!(body["site"]["map_tile_name"], "OpenStreetMap");
    // The presets' colours are built in, the 2.8 ones too.
    assert_eq!(body["site"]["map_channel_colors"]["longfast"], "#245ea8");
    assert_eq!(body["site"]["map_channel_colors"]["narrowfast"], "#7a4cc8");
    // Only the site: nothing about the server, the broker least of all.
    assert_eq!(
        body.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["site"]
    );
    assert!(!body.to_string().contains("mqtt.example.org"));
}

#[tokio::test]
async fn translations_fall_back_to_english() {
    let api = api().await;

    let (status, spanish) = api.get("/api/v1/lang?lang=es&section=top").await;
    assert_eq!(status, StatusCode::OK);
    assert!(spanish.is_object());

    let (_, unknown) = api.get("/api/v1/lang?lang=fr&section=top").await;
    let (_, english) = api.get("/api/v1/lang?lang=en&section=top").await;
    assert_eq!(unknown, english);

    assert_eq!(
        api.get("/api/v1/lang?lang=fr&section=nothing").await,
        (
            StatusCode::NOT_FOUND,
            json!({"error": "Section 'nothing' not found in fr"})
        )
    );
}

#[tokio::test]
async fn health_reports_the_database_and_the_last_cleanup() {
    let mut config = Config::default();
    config.cleanup.enabled = true;
    let api = api_with(config).await;
    // One packet old enough to go, one recent enough to stay.
    api.exec("INSERT INTO packet (id, import_time_us) VALUES (1, 1)")
        .await;
    sqlx::query("INSERT INTO packet (id, import_time_us) VALUES (2, ?)")
        .bind(now_us() - 5_000_000)
        .execute(&api.pool)
        .await
        .unwrap();
    meshview::jobs::cleanup(&api.pool, 14, false).await.unwrap();

    let (status, body) = api.get("/health").await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "healthy");
    assert_eq!(body["database"], "connected");
    assert!(body["seconds_since_last_message"].as_f64().unwrap() > 0.0);
    assert!(body["database_size_bytes"].as_u64().unwrap() > 0);
    assert_eq!(body["cleanup"]["status"], "ok");
    assert_eq!(body["cleanup"]["last_run"]["rows_deleted"]["packet"], 1);
    assert!(
        body["cleanup"]["last_run"]["cutoff_at"]
            .as_str()
            .unwrap()
            .ends_with("+00:00")
    );
    assert_eq!(
        body["backup"],
        json!({"enabled": false, "status": "disabled"})
    );
}

#[tokio::test]
async fn health_is_503_while_the_database_is_not_ready() {
    let state = AppState::new(
        Arc::new(Readiness::new([CHECK_DATABASE])),
        Config::default(),
    );
    let app = web::router(Role::Serve, state);
    let response = app
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// Packets from node 10 to 20 and back, an hour apart, the latest just now.
async fn traffic(api: &Api) {
    let now = now_us();
    for (id, from, to, hours_ago, channel) in [
        (1, 10, 20, 0, "LongFast"),
        (2, 10, 20, 1, "LongFast"),
        (3, 20, 10, 1, "MediumFast"),
        (4, 10, 30, 50, "LongFast"),
    ] {
        sqlx::query(
            "INSERT INTO packet (id, portnum, from_node_id, to_node_id, import_time_us, channel) \
             VALUES (?, 1, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(from)
        .bind(to)
        .bind(now - hours_ago * 3_600_000_000_i64)
        .bind(channel)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    for (packet, gateway) in [(1, 20), (1, 21), (2, 20), (3, 21)] {
        sqlx::query(
            "INSERT INTO packet_seen (packet_id, node_id, rx_time, import_time_us, from_node_id) \
             VALUES (?1, ?2, 0, ?3, (SELECT from_node_id FROM packet WHERE id = ?1))",
        )
        .bind(packet)
        .bind(gateway)
        .bind(now)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    api.exec(
        "INSERT INTO node (id, node_id, long_name, short_name, channel) VALUES \
         ('!0000000a', 10, 'Ten', 'TEN', 'LongFast'), \
         ('!00000014', 20, 'Twenty', 'TWNT', 'MediumFast'), \
         ('!0000001e', 30, 'Thirty', 'THRT', 'LongFast')",
    )
    .await;
}

#[tokio::test]
async fn stats_count_packets_per_period() {
    let api = api().await;
    traffic(&api).await;

    let (status, body) = api.get("/api/v1/stats?period_type=day&length=1").await;
    assert_eq!(status, StatusCode::OK);
    let total: i64 = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|period| period["count"].as_i64().unwrap())
        .sum();
    assert_eq!(total, 3, "the packet 50 hours ago is outside the day");

    let (_, on_channel) = api
        .get("/api/v1/stats?period_type=day&length=1&channel=longfast")
        .await;
    assert_eq!(on_channel["data"][0]["count"], 2);
    assert_eq!(on_channel["channel"], "longfast");

    let (_, node) = api
        .get("/api/v1/stats?node=10&period_type=day&length=3")
        .await;
    assert_eq!(
        node,
        json!({"node_id": 10, "period_type": "day", "length": 3, "sent": 3, "seen": 1})
    );

    assert_eq!(
        api.get("/api/v1/stats?period_type=week").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid period_type. Must be one of {'hour', 'day'}"})
        )
    );
    assert_eq!(
        api.get("/api/v1/stats?portnum=").await.1,
        json!({"error": "portnum must be an integer"})
    );
}

#[tokio::test]
async fn totals_count_what_is_asked() {
    let api = api().await;
    traffic(&api).await;

    assert_eq!(
        api.get("/api/v1/stats/count").await.1,
        json!({"total_packets": 4, "total_seen": 4})
    );
    // Any filter means the latest day by default.
    assert_eq!(
        api.get("/api/v1/stats/count?from_node=10").await.1,
        json!({"total_packets": 2, "total_seen": 3})
    );
    assert_eq!(
        api.get("/api/v1/stats/count?packet_id=1").await.1,
        json!({"total_packets": 4, "total_seen": 2})
    );
    // A channel, in any case, and one there is not.
    assert_eq!(
        api.get("/api/v1/stats/count?channel=LONGfast").await.1,
        json!({"total_packets": 2, "total_seen": 3})
    );
    assert_eq!(
        api.get("/api/v1/stats/count?channel=nope").await.1,
        json!({"total_packets": 0, "total_seen": 0})
    );
    // A window alone counts what was imported in it: a packet of before heard
    // again is a sighting of it.
    api.exec(
        "INSERT INTO packet_seen (packet_id, node_id, rx_time, import_time_us, from_node_id) \
         SELECT 4, 21, 0, max(import_time_us), 10 FROM packet_seen",
    )
    .await;
    assert_eq!(
        api.get("/api/v1/stats/count?period_type=day").await.1,
        json!({"total_packets": 3, "total_seen": 5})
    );
    // An empty filter filters nothing.
    assert_eq!(
        api.get("/api/v1/stats/count?channel=").await.1,
        json!({"total_packets": 4, "total_seen": 4})
    );
    assert_eq!(
        api.get("/api/v1/stats/count?period_type=week").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "period_type must be 'hour' or 'day'"})
        )
    );
}

/// The totals of everything are kept, so a packet arriving afterwards is not
/// in them until they are counted again; filtered totals are always counted.
#[tokio::test]
async fn totals_of_everything_are_kept_for_a_while() {
    let api = api().await;
    traffic(&api).await;
    let all = json!({"total_packets": 4, "total_seen": 4});
    assert_eq!(api.get("/api/v1/stats/count").await.1, all);

    api.exec(
        "INSERT INTO packet (id, portnum, from_node_id, to_node_id, import_time_us, channel) \
         VALUES (5, 1, 10, 20, 9223372036854775807, 'LongFast')",
    )
    .await;

    assert_eq!(api.get("/api/v1/stats/count").await.1, all);
    assert_eq!(
        api.get("/api/v1/stats/count?packet_id=5").await.1,
        json!({"total_packets": 4, "total_seen": 0})
    );
    assert_eq!(
        api.get("/api/v1/stats/count?from_node=10").await.1["total_packets"],
        3
    );
}

#[tokio::test]
async fn packets_are_counted_by_channel_and_destination() {
    let api = api().await;
    let now = now_us();
    let hour = 3_600_000_000;
    for (id, channel, to, portnum, hours_ago) in [
        (1_i64, Some("LongFast"), 0xffff_ffff_i64, 1_i64, 1_i64),
        (2, Some("LongFast"), 0xffff_ffff, 3, 2),
        (3, Some("LongFast"), 1234, 1, 3),
        (4, Some("Galicia"), 0xffff_ffff, 1, 1),
        (5, Some("Custom"), 0xffff_ffff, 1, 1),
        (6, None, 5678, 70, 1),
        // A map report, which never went over the mesh, and one too old.
        (7, Some("LongFast"), 1, 73, 1),
        (8, Some("Galicia"), 0xffff_ffff, 1, 30),
    ] {
        sqlx::query(
            "INSERT INTO packet (id, portnum, to_node_id, channel, import_time_us) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(portnum)
        .bind(to)
        .bind(channel)
        .bind(now - hours_ago * hour)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    let (status, body) = api.get("/api/v1/stats/channels").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"channels": [
            {"channel": "LongFast", "preset": true, "broadcast": 2, "direct": 1},
            {"channel": null, "preset": false, "broadcast": 0, "direct": 1},
            {"channel": "Custom", "preset": false, "broadcast": 1, "direct": 0},
            {"channel": "Galicia", "preset": false, "broadcast": 1, "direct": 0},
        ]})
    );
    let (_, two_days) = api
        .get("/api/v1/stats/channels?period_type=day&length=2")
        .await;
    // Galicia's older packet moves it up, the busier.
    assert_eq!(
        two_days["channels"][1],
        json!({"channel": "Galicia", "preset": false, "broadcast": 2, "direct": 0})
    );
    assert_eq!(
        api.get("/api/v1/stats/channels?period_type=week").await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn contains_looks_one_day_back_from_before() {
    let api = api().await;
    const HOUR: i64 = 3_600_000_000;
    let now = now_us();
    // The same bytes an hour, two days and four days ago.
    for (id, time) in [
        (1_i64, now - HOUR),
        (2, now - 48 * HOUR),
        (3, now - 96 * HOUR),
    ] {
        sqlx::query(
            "INSERT INTO packet (id, portnum, from_node_id, to_node_id, payload, channel, \
             import_time_us) VALUES (?, 67, 7, 4294967295, x'00006d657368', 'LongFast', ?)",
        )
        .bind(id)
        .bind(time)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    let ids = async |uri: String| -> Vec<i64> {
        let (status, body) = api.get(&uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        body["packets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|packet| packet["id"].as_i64().unwrap())
            .collect()
    };

    assert_eq!(ids("/api/v1/packets?contains=mesh".into()).await, [1]);
    let before = now - 47 * HOUR;
    assert_eq!(
        ids(format!("/api/v1/packets?contains=mesh&before={before}")).await,
        [2]
    );
    // A later since narrows the window; an earlier one does not widen it.
    let since = now - 30 * 60_000_000;
    assert!(
        ids(format!("/api/v1/packets?contains=mesh&since={since}"))
            .await
            .is_empty()
    );
    let since = now - 200 * HOUR;
    assert_eq!(
        ids(format!("/api/v1/packets?contains=mesh&since={since}")).await,
        [1]
    );
    // Without contains, every packet.
    assert_eq!(ids("/api/v1/packets".into()).await, [1, 2, 3]);
}

#[tokio::test]
async fn a_nodes_packets_are_those_from_and_to_it_newest_first() {
    let api = api().await;
    // Node 7's packets, from it and to it, alternating in time, one it sent
    // itself, and others' around them.
    for (id, from, to, portnum, time) in [
        (1_i64, 7_i64, 0xffff_ffff_i64, 67_i64, 100_i64),
        (2, 8, 7, 1, 200),
        (3, 8, 9, 1, 250),
        (4, 7, 7, 1, 300),
        (5, 9, 7, 67, 400),
        (6, 7, 8, 1, 500),
        (7, 9, 8, 67, 600),
    ] {
        sqlx::query(
            "INSERT INTO packet (id, portnum, from_node_id, to_node_id, channel, \
             import_time_us) VALUES (?, ?, ?, ?, 'LongFast', ?)",
        )
        .bind(id)
        .bind(portnum)
        .bind(from)
        .bind(to)
        .bind(time)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    let ids = async |uri: &str| -> Vec<i64> {
        let (status, body) = api.get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        body["packets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|packet| packet["id"].as_i64().unwrap())
            .collect()
    };

    assert_eq!(ids("/api/v1/packets?node_id=7").await, [6, 5, 4, 2, 1]);
    assert_eq!(ids("/api/v1/packets?node_id=7&limit=3").await, [6, 5, 4]);
    assert_eq!(ids("/api/v1/packets?node_id=7&portnum=67").await, [5, 1]);
    assert_eq!(
        ids("/api/v1/packets?node_id=7&before=400&limit=2").await,
        [4, 2]
    );
    assert_eq!(ids("/api/v1/packets?node_id=7&from_node_id=8").await, [2]);
    assert_eq!(ids("/api/v1/packets?node_id=3").await, Vec::<i64>::new());
}

#[tokio::test]
async fn the_top_nodes_are_the_most_heard() {
    let api = api().await;
    traffic(&api).await;

    let (status, body) = api.get("/api/v1/stats/top?active=true").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 2);
    assert_eq!(
        body["nodes"],
        json!([
            {"node_id": 10, "long_name": "Ten", "short_name": "TEN", "channel": "LongFast",
             "sent": 2, "seen": 3, "avg": 1.5},
            {"node_id": 20, "long_name": "Twenty", "short_name": "TWNT", "channel": "MediumFast",
             "sent": 1, "seen": 1, "avg": 1.0},
        ])
    );

    // Without `active`, every node, the quiet ones last.
    let (_, all) = api.get("/api/v1/stats/top").await;
    assert_eq!(all["total"], 3);
    assert_eq!(all["nodes"][2]["avg"], 0.0);

    assert_eq!(
        api.get("/api/v1/stats/top?active=maybe").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "active must be true or false"})
        )
    );
}

async fn some_nodes(api: &Api) {
    let now = now_us();
    for (node_id, short, long, role, channel, lat, gateway, seen_hours_ago) in [
        (
            1_i64,
            "alfa",
            "Alfa 100%",
            "CLIENT",
            "LongFast",
            423_000_000_i64,
            true,
            1_i64,
        ),
        (2, "Bravo", "Bravo_two", "ROUTER", "LongFast", 0, false, 2),
        (
            3,
            "charlie",
            "Charlie",
            "CLIENT",
            "MediumFast",
            400_000_000,
            false,
            24 * 40,
        ),
    ] {
        sqlx::query(
            "INSERT INTO node (id, node_id, short_name, long_name, role, channel, last_lat, \
             last_long, is_mqtt_gateway, last_seen_us) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(format!("!{node_id:08x}"))
        .bind(node_id)
        .bind(short)
        .bind(long)
        .bind(role)
        .bind(channel)
        .bind(lat)
        .bind(-80_000_000_i64)
        .bind(gateway)
        .bind(now - seen_hours_ago * 3_600_000_000)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    // Never seen: never listed.
    api.exec("INSERT INTO node (id, node_id) VALUES ('!00000004', 4)")
        .await;
}

#[tokio::test]
async fn names_are_searched_in_any_case_and_alphabet() {
    let api = api().await;
    let now = now_us();
    for (node_id, short, long) in [(1_i64, "ΠΤΦ", "ΠαναγιαΤουΦαρου"), (2, "a.b", "Ελλάδα (Σ)")]
    {
        sqlx::query(
            "INSERT INTO node (id, node_id, short_name, long_name, last_seen_us) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(format!("!{node_id:08x}"))
        .bind(node_id)
        .bind(short)
        .bind(long)
        .bind(now)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    let search = |text: &str| {
        let query: String = form_urlencoded::byte_serialize(text.as_bytes()).collect();
        format!("/api/v1/nodes?search={query}")
    };

    for text in ["ΠαναγιαΤουΦαρου", "παναγιατουφαρου", "ΤΟΥΦΑΡ", "πτφ"]
    {
        assert_eq!(ids(&api.get(&search(text)).await.1), [1], "{text}");
    }
    // Final sigma or not, a sigma.
    assert_eq!(ids(&api.get(&search("(σ)")).await.1), [2]);
    // Searched for literally, not as a pattern.
    assert_eq!(ids(&api.get(&search("a.b")).await.1), [2]);
    assert_eq!(ids(&api.get(&search("a")).await.1), [2]);
    assert_eq!(ids(&api.get(&search(".")).await.1), [2]);
    assert_eq!(ids(&api.get(&search("π.*")).await.1), Vec::<i64>::new());
}

fn ids(body: &Value) -> Vec<i64> {
    body["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["node_id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn nodes_are_filtered_sorted_and_paged() {
    let api = api().await;
    some_nodes(&api).await;

    // By short name, exactly, as it always was: uppercase first.
    assert_eq!(ids(&api.get("/api/v1/nodes").await.1), [2, 1, 3]);
    assert_eq!(
        ids(&api.get("/api/v1/nodes?sort=short_name").await.1),
        [1, 2, 3]
    );
    assert_eq!(
        ids(&api.get("/api/v1/nodes?sort=-last_seen_us").await.1),
        [1, 2, 3]
    );
    assert_eq!(
        ids(&api.get("/api/v1/nodes?days_active=30").await.1),
        [2, 1]
    );
    assert_eq!(ids(&api.get("/api/v1/nodes?role=client").await.1), [1, 3]);
    assert_eq!(
        ids(&api.get("/api/v1/nodes?has_position=false").await.1),
        [2]
    );
    assert_eq!(
        ids(&api.get("/api/v1/nodes?is_mqtt_gateway=true").await.1),
        [1]
    );

    // Searched for literally: % and _ are not wildcards.
    assert_eq!(ids(&api.get("/api/v1/nodes?search=100%25").await.1), [1]);
    // As a wildcard, a_f would match "alfa"; literally, nothing has it.
    assert_eq!(
        ids(&api.get("/api/v1/nodes?search=a_f").await.1),
        Vec::<i64>::new()
    );
    // And as text it matches, in any case.
    assert_eq!(ids(&api.get("/api/v1/nodes?search=O_T").await.1), [2]);
    assert_eq!(ids(&api.get("/api/v1/nodes?search=bravo_").await.1), [2]);

    // An empty filter filters nothing, but no favourites are no nodes.
    assert_eq!(ids(&api.get("/api/v1/nodes?role=").await.1), [2, 1, 3]);
    assert_eq!(
        ids(&api.get("/api/v1/nodes?ids=").await.1),
        Vec::<i64>::new()
    );
    assert_eq!(ids(&api.get("/api/v1/nodes?ids=3,1").await.1), [1, 3]);
    assert_eq!(
        ids(&api.get("/api/v1/nodes?node_id=x").await.1),
        Vec::<i64>::new()
    );

    let (_, page) = api
        .get("/api/v1/nodes?sort=node_id&limit=1&offset=1&fields=short_name")
        .await;
    assert_eq!(
        page,
        json!({"nodes": [{"node_id": 2, "short_name": "Bravo"}], "total": 3, "limit": 1, "offset": 1})
    );
    assert_eq!(
        api.get("/api/v1/nodes?offset=0").await.1["limit"],
        Value::Null
    );

    assert_eq!(
        api.get("/api/v1/nodes?sort=nope").await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        api.get("/api/v1/nodes?fields=nope").await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        api.get("/api/v1/nodes?ids=1,x").await.1,
        json!({"error": "ids must be a comma-separated list of integers"})
    );
}

/// A position packet (port 3) or a map report (port 73) from a node, keeping
/// so many bits of its position.
async fn position(api: &Api, id: i64, node_id: i64, portnum: i32, bits: u32, at: i64) {
    use meshview_proto::meshtastic::mesh_packet::PayloadVariant;
    use meshview_proto::meshtastic::{Data, MapReport, MeshPacket, Position};
    use prost::Message;

    let payload = if portnum == 3 {
        Position {
            latitude_i: Some(423_000_000),
            longitude_i: Some(-80_000_000),
            precision_bits: bits,
            ..Default::default()
        }
        .encode_to_vec()
    } else {
        MapReport {
            latitude_i: 423_000_000,
            longitude_i: -80_000_000,
            position_precision: bits,
            ..Default::default()
        }
        .encode_to_vec()
    };
    let packet = MeshPacket {
        from: node_id as u32,
        payload_variant: Some(PayloadVariant::Decoded(Data {
            portnum,
            payload,
            ..Default::default()
        })),
        ..Default::default()
    };
    sqlx::query(
        "INSERT INTO packet (id, portnum, from_node_id, payload, import_time_us) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(portnum)
    .bind(node_id)
    .bind(packet.encode_to_vec())
    .bind(at)
    .execute(&api.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_position_precision_comes_from_the_latest_position_only_when_asked() {
    let api = api().await;
    some_nodes(&api).await;
    let now = now_us();
    // Alfa: an older exact map report, then a position packet keeping 13 bits.
    position(&api, 10, 1, 73, 32, now - 2_000_000).await;
    position(&api, 11, 1, 3, 13, now - 1_000_000).await;
    // Charlie: an older position at 16 bits, then a map report not saying.
    position(&api, 12, 3, 3, 16, now - 2_000_000).await;
    position(&api, 13, 3, 73, 0, now - 1_000_000).await;
    // Bravo has no position, so none of its packets count.
    position(&api, 14, 2, 3, 10, now).await;

    let (status, body) = api
        .get("/api/v1/nodes?sort=node_id&fields=position_precision")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["nodes"],
        json!([
            {"node_id": 1, "position_precision": 13},
            {"node_id": 2, "position_precision": null},
            {"node_id": 3, "position_precision": null},
        ])
    );
    // Not among every field: it takes reading the packets.
    let (_, all) = api.get("/api/v1/nodes?node_id=1").await;
    assert!(all["nodes"][0].get("position_precision").is_none());

    // What the ingester kept with the node wins over its packets, which are
    // read only for a node with none kept: 0 is a kept none.
    api.exec("UPDATE node SET position_precision = 20 WHERE node_id = 1")
        .await;
    api.exec("UPDATE node SET position_precision = 0 WHERE node_id = 3")
        .await;
    let (_, kept) = api
        .get("/api/v1/nodes?sort=node_id&fields=position_precision")
        .await;
    assert_eq!(
        kept["nodes"],
        json!([
            {"node_id": 1, "position_precision": 20},
            {"node_id": 2, "position_precision": null},
            {"node_id": 3, "position_precision": null},
        ])
    );
}

/// A telemetry packet from a node: device metrics with these utilizations, or
/// environment metrics when there are none.
async fn telemetry(api: &Api, id: i64, node_id: i64, utilization: Option<(f32, f32)>, at: i64) {
    use meshview_proto::meshtastic::mesh_packet::PayloadVariant;
    use meshview_proto::meshtastic::telemetry::Variant;
    use meshview_proto::meshtastic::{
        Data, DeviceMetrics, EnvironmentMetrics, MeshPacket, PortNum, Telemetry,
    };
    use prost::Message;

    let variant = match utilization {
        Some((channel, air)) => Variant::DeviceMetrics(DeviceMetrics {
            channel_utilization: Some(channel),
            air_util_tx: Some(air),
            ..Default::default()
        }),
        None => Variant::EnvironmentMetrics(EnvironmentMetrics {
            temperature: Some(21.0),
            ..Default::default()
        }),
    };
    let packet = MeshPacket {
        from: node_id as u32,
        payload_variant: Some(PayloadVariant::Decoded(Data {
            portnum: PortNum::TelemetryApp as i32,
            payload: Telemetry {
                variant: Some(variant),
                ..Default::default()
            }
            .encode_to_vec(),
            ..Default::default()
        })),
        ..Default::default()
    };
    sqlx::query(
        "INSERT INTO packet (id, portnum, from_node_id, payload, import_time_us) \
         VALUES (?, 67, ?, ?, ?)",
    )
    .bind(id)
    .bind(node_id)
    .bind(packet.encode_to_vec())
    .bind(at)
    .execute(&api.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_utilization_is_the_latest_device_telemetry_only_when_asked() {
    let api = api().await;
    some_nodes(&api).await;
    let now = now_us();
    let hour = 3_600_000_000;
    // Alfa: an older report, the latest, then environment metrics after it.
    telemetry(&api, 20, 1, Some((10.0, 1.0)), now - hour).await;
    telemetry(&api, 21, 1, Some((18.3, 2.25)), now - 2_000_000).await;
    telemetry(&api, 22, 1, None, now - 1_000_000).await;
    // Charlie: only one from before the window.
    telemetry(&api, 23, 3, Some((50.0, 9.0)), now - 3 * hour).await;

    let (status, body) = api
        .get("/api/v1/nodes?sort=node_id&fields=channel_utilization,air_util_tx")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["nodes"],
        json!([
            {"node_id": 1, "channel_utilization": 18.3, "air_util_tx": 2.25},
            {"node_id": 2, "channel_utilization": null, "air_util_tx": null},
            {"node_id": 3, "channel_utilization": null, "air_util_tx": null},
        ])
    );
    // One without the other, and neither among every field.
    let (_, one) = api
        .get("/api/v1/nodes?node_id=1&fields=channel_utilization")
        .await;
    assert_eq!(
        one["nodes"],
        json!([{"node_id": 1, "channel_utilization": 18.3}])
    );
    let (_, all) = api.get("/api/v1/nodes?node_id=1").await;
    assert!(all["nodes"][0].get("channel_utilization").is_none());
}

#[tokio::test]
async fn facets_count_the_nodes_by_field() {
    let api = api().await;
    some_nodes(&api).await;

    let (status, body) = api.get("/api/v1/nodes/facets").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 3);
    assert_eq!(
        body["facets"]["role"],
        json!([{"value": "CLIENT", "count": 2}, {"value": "ROUTER", "count": 1}])
    );
    assert_eq!(
        body["facets"]["firmware"],
        json!([{"value": null, "count": 3}])
    );
    assert_eq!(
        api.get("/api/v1/nodes/facets?channel=MediumFast").await.1["total"],
        1
    );
}

#[tokio::test]
async fn a_traceroute_is_assembled_from_what_its_gateways_reported() {
    use meshview_proto::meshtastic::RouteDiscovery;
    use prost::Message;

    let api = api().await;
    // The answer: from the traced node, 222, back to 111, which started it.
    api.exec(
        "INSERT INTO packet (id, portnum, from_node_id, to_node_id, channel) \
         VALUES (9, 70, 222, 111, 'LongFast')",
    )
    .await;
    let finished = RouteDiscovery {
        route: vec![444, 555],
        // In quarters of a dB, and -128 for one the node could not tell.
        snr_towards: vec![31, -128, -19],
        route_back: vec![555, 444],
        snr_back: vec![1, 2, 3],
    };
    let partial = RouteDiscovery {
        route: vec![444],
        ..Default::default()
    };
    for (gateway, done, route, at) in [
        (333, true, finished.encode_to_vec(), 1),
        (334, false, partial.encode_to_vec(), 2),
        // Not a route at all: left out, but counted in the indexes.
        (335, false, vec![0xff], 3),
    ] {
        sqlx::query(
            "INSERT INTO traceroute (packet_id, gateway_node_id, done, route, import_time_us) \
             VALUES (9, ?, ?, ?, ?)",
        )
        .bind(gateway)
        .bind(done)
        .bind(route)
        .bind(at)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    let (status, body) = api.get("/api/v1/traceroute/9").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["packet"],
        json!({"id": 9, "from": 222, "to": 111, "initiator": 111, "target": 222, "channel": "LongFast"})
    );
    assert_eq!(body["traceroute_packets"].as_array().unwrap().len(), 2);
    assert_eq!(body["traceroute_packets"][1]["index"], 1);
    assert_eq!(body["traceroute_packets"][0]["reverse_complete"], true);
    assert_eq!(
        body["traceroute_packets"][0]["forward_snr"],
        json!([7.75, null, -4.75])
    );
    assert_eq!(
        body["traceroute_packets"][0]["reverse_snr"],
        json!([0.25, 0.5, 0.75])
    );
    assert_eq!(body["traceroute_packets"][1]["forward_snr"], json!([]));
    assert_eq!(
        body["unique_forward_paths"],
        json!([
            {"path": [444], "count": 1, "complete": false},
            {"path": [444, 555], "count": 1, "complete": true},
        ])
    );
    assert_eq!(body["unique_reverse_paths"], json!([[555, 444]]));
    assert_eq!(
        body["winning_paths"],
        json!({
            "forward": [[111, 444, 555, 222]],
            "forward_snr": [[7.75, null, -4.75]],
            "reverse": [[222, 555, 444, 111]],
            "reverse_snr": [[0.25, 0.5, 0.75]],
        })
    );

    assert_eq!(
        api.get("/api/v1/traceroute/10").await,
        (StatusCode::NOT_FOUND, json!({"error": "Packet not found"}))
    );
    assert_eq!(
        api.get("/api/v1/traceroute/x").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "packet_id must be an integer"})
        )
    );
}

#[tokio::test]
async fn edges_are_traceroute_hops_and_reported_neighbours() {
    use meshview_proto::meshtastic::mesh_packet::PayloadVariant;
    use meshview_proto::meshtastic::{
        Data, MeshPacket, Neighbor, NeighborInfo, PortNum, RouteDiscovery,
    };
    use prost::Message;

    let api = api().await;
    let now = now_us();

    // A traceroute 111 -> 444 -> 222 and back: its request heard by 333 after
    // 444, and by 444 itself, which adds itself to the route; then its answer,
    // from 222 to 111, which names the request and brings both ways, with an
    // SNR for each step (in quarters of a dB).
    api.exec("INSERT INTO packet (id, portnum, from_node_id, to_node_id) VALUES (8, 70, 111, 222)")
        .await;
    let request = RouteDiscovery {
        route: vec![444],
        snr_towards: vec![24],
        ..Default::default()
    };
    for (gateway, at) in [(333, now - 3), (444, now - 2)] {
        sqlx::query(
            "INSERT INTO traceroute (packet_id, gateway_node_id, done, route, import_time_us) \
             VALUES (8, ?, 0, ?, ?)",
        )
        .bind(gateway)
        .bind(request.encode_to_vec())
        .bind(at)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    let answer = |id: u32, request_id: u32, route: RouteDiscovery| {
        let packet = MeshPacket {
            id,
            from: 222,
            to: 111,
            payload_variant: Some(PayloadVariant::Decoded(Data {
                portnum: PortNum::TracerouteApp as i32,
                payload: route.encode_to_vec(),
                request_id,
                ..Default::default()
            })),
            ..Default::default()
        };
        (packet.encode_to_vec(), route.encode_to_vec())
    };
    // And another one, whose request no gateway heard: the way there only.
    for (id, request_id, route, at) in [
        (
            9,
            8,
            RouteDiscovery {
                route: vec![444],
                snr_towards: vec![24, 16],
                route_back: vec![444],
                snr_back: vec![20, 12],
            },
            now - 1,
        ),
        (
            12,
            11,
            RouteDiscovery {
                route: vec![444],
                snr_towards: vec![32, 16],
                ..Default::default()
            },
            now,
        ),
    ] {
        let (packet, route) = answer(id, request_id, route);
        sqlx::query(
            "INSERT INTO packet (id, portnum, from_node_id, to_node_id, payload) \
             VALUES (?, 70, 222, 111, ?)",
        )
        .bind(i64::from(id))
        .bind(packet)
        .execute(&api.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO traceroute (packet_id, gateway_node_id, done, route, import_time_us) \
             VALUES (?, 333, 1, ?, ?)",
        )
        .bind(i64::from(id))
        .bind(route)
        .bind(at)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    // Node 500 reports 600 as a neighbour.
    let report = MeshPacket {
        from: 500,
        payload_variant: Some(PayloadVariant::Decoded(Data {
            portnum: PortNum::NeighborinfoApp as i32,
            payload: NeighborInfo {
                node_id: 500,
                neighbors: vec![Neighbor {
                    node_id: 600,
                    snr: 6.3,
                    ..Default::default()
                }],
                ..Default::default()
            }
            .encode_to_vec(),
            ..Default::default()
        })),
        ..Default::default()
    };
    sqlx::query(
        "INSERT INTO packet (id, portnum, from_node_id, payload, import_time_us) \
         VALUES (10, 71, 500, ?, ?)",
    )
    .bind(report.encode_to_vec())
    .bind(now)
    .execute(&api.pool)
    .await
    .unwrap();

    let (status, body) = api.get("/api/v1/edges").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["edges"],
        // Each traceroute once however many heard it, and the middle SNR.
        json!([
            {"from": 111, "to": 444, "type": "traceroute", "count": 2, "snr": 7.0},
            {"from": 444, "to": 333, "type": "traceroute", "count": 1, "snr": null},
            {"from": 444, "to": 222, "type": "traceroute", "count": 2, "snr": 4.0},
            {"from": 222, "to": 444, "type": "traceroute", "count": 1, "snr": 5.0},
            {"from": 444, "to": 111, "type": "traceroute", "count": 1, "snr": 3.0},
            {"from": 600, "to": 500, "type": "neighbor", "count": null, "snr": 6.3},
        ])
    );
    // Those of a traceroute's ends are its links alone, not neighbours'.
    let to_222 = api.get("/api/v1/edges?initiator=111&target=222").await.1;
    assert_eq!(to_222["edges"].as_array().unwrap().len(), 5);
    assert!(
        to_222["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|edge| edge["type"] == "traceroute")
    );
    assert_eq!(
        api.get("/api/v1/edges?type=neighbor&node_id=500").await.1["edges"],
        json!([{"from": 600, "to": 500, "type": "neighbor", "count": null, "snr": 6.3}])
    );
    assert_eq!(
        api.get("/api/v1/edges?type=bogus").await.1,
        json!({"edges": []})
    );
    assert_eq!(
        api.get("/api/v1/edges?node_id=x").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "node_id must be integer"})
        )
    );

    // Built once a minute: what arrives in between shows up after.
    api.exec("DELETE FROM traceroute").await;
    assert_eq!(
        api.get("/api/v1/edges").await.1["edges"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
}

#[tokio::test]
async fn edges_can_be_those_of_the_traceroutes_from_or_to_a_node() {
    use meshview_proto::meshtastic::mesh_packet::PayloadVariant;
    use meshview_proto::meshtastic::{Data, MeshPacket, PortNum, RouteDiscovery};
    use prost::Message;

    let api = api().await;
    let now = now_us();

    // Two answered traceroutes from 111 through 444: one to 222, one to 555.
    for (id, request_id, target, snr_towards, at) in [
        (20, 21, 222, vec![24, 16], now - 1),
        (30, 31, 555, vec![40, 20], now),
    ] {
        let route = RouteDiscovery {
            route: vec![444],
            snr_towards,
            ..Default::default()
        };
        let packet = MeshPacket {
            id,
            from: target,
            to: 111,
            payload_variant: Some(PayloadVariant::Decoded(Data {
                portnum: PortNum::TracerouteApp as i32,
                payload: route.encode_to_vec(),
                request_id,
                ..Default::default()
            })),
            ..Default::default()
        };
        sqlx::query(
            "INSERT INTO packet (id, portnum, from_node_id, to_node_id, payload) \
             VALUES (?, 70, ?, 111, ?)",
        )
        .bind(i64::from(id))
        .bind(i64::from(target))
        .bind(packet.encode_to_vec())
        .execute(&api.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO traceroute (packet_id, gateway_node_id, done, route, import_time_us) \
             VALUES (?, 333, 1, ?, ?)",
        )
        .bind(i64::from(id))
        .bind(route.encode_to_vec())
        .bind(at)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    assert_eq!(
        api.get("/api/v1/edges").await.1["edges"],
        json!([
            {"from": 111, "to": 444, "type": "traceroute", "count": 2, "snr": 8.0},
            {"from": 444, "to": 222, "type": "traceroute", "count": 1, "snr": 4.0},
            {"from": 444, "to": 555, "type": "traceroute", "count": 1, "snr": 5.0},
        ])
    );
    // Counted from those traceroutes alone.
    assert_eq!(
        api.get("/api/v1/edges?target=222").await.1["edges"],
        json!([
            {"from": 111, "to": 444, "type": "traceroute", "count": 1, "snr": 6.0},
            {"from": 444, "to": 222, "type": "traceroute", "count": 1, "snr": 4.0},
        ])
    );
    assert_eq!(
        api.get("/api/v1/edges?initiator=111&target=555").await.1["edges"],
        json!([
            {"from": 111, "to": 444, "type": "traceroute", "count": 1, "snr": 10.0},
            {"from": 444, "to": 555, "type": "traceroute", "count": 1, "snr": 5.0},
        ])
    );
    assert_eq!(
        api.get("/api/v1/edges?initiator=222").await.1,
        json!({"edges": []})
    );
    assert_eq!(
        api.get("/api/v1/edges?target=99999999999999999999").await.1,
        json!({"edges": []})
    );
    assert_eq!(
        api.get("/api/v1/edges?target=x").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "target must be integer"})
        )
    );
}

async fn nodeinfo(api: &Api, id: i64, node_id: i64, key: Vec<u8>, at: i64) {
    use meshview_proto::meshtastic::mesh_packet::PayloadVariant;
    use meshview_proto::meshtastic::{Data, MeshPacket, PortNum, User};
    use prost::Message;

    let packet = MeshPacket {
        from: node_id as u32,
        payload_variant: Some(PayloadVariant::Decoded(Data {
            portnum: PortNum::NodeinfoApp as i32,
            payload: User {
                id: format!("!{node_id:08x}"),
                public_key: key,
                is_unmessagable: Some(false),
                ..Default::default()
            }
            .encode_to_vec(),
            ..Default::default()
        })),
        ..Default::default()
    };
    sqlx::query(
        "INSERT INTO packet (id, portnum, from_node_id, payload, import_time_us) \
         VALUES (?, 4, ?, ?, ?)",
    )
    .bind(id)
    .bind(node_id)
    .bind(packet.encode_to_vec())
    .bind(at)
    .execute(&api.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_node_is_offered_as_the_contact_python_encoded() {
    let api = api().await;
    api.exec(
        "INSERT INTO node (id, node_id, long_name, short_name, hw_model, role, last_seen_us) \
         VALUES ('!0000abcd', 43981, 'Ñandú', 'ÑD', 'heltec_v3', 'ROUTER', 1)",
    )
    .await;
    nodeinfo(&api, 1, 0xabcd, (0..32).collect(), 10).await;

    let (status, body) = api.get("/api/v1/node/0xabcd/qr").await;
    assert_eq!(status, StatusCode::OK);
    // Made with Python's protobuf from the same node and key.
    assert_eq!(
        body["meshtastic_url"],
        "https://meshtastic.org/v/#CM3XAhJBCgkhMDAwMGFiY2QSB8ORYW5kw7oaA8ORRCgrOAJCIAABAgMEBQYHCAkKCwwN\
         Dg8QERITFBUWFxgZGhscHR4fSAA"
    );
    assert_eq!(body["public_key_conflict"], false);
    assert_eq!(body["role"], "ROUTER");

    // Two keys: no contact, but the latest key is still reported.
    nodeinfo(&api, 2, 0xabcd, vec![7; 32], 20).await;
    let (_, conflict) = api.get("/api/v1/node/43981/qr").await;
    assert_eq!(conflict["public_key_conflict"], true);
    assert_eq!(conflict["meshtastic_url"], Value::Null);
    assert!(conflict["public_key"].is_string());

    assert_eq!(
        api.get("/api/v1/node/1/qr").await,
        (StatusCode::NOT_FOUND, json!({"error": "Node not found"}))
    );
    assert_eq!(
        api.get("/api/v1/node/x/qr").await,
        (StatusCode::BAD_REQUEST, json!({"error": "Invalid node_id"}))
    );
}

#[tokio::test]
async fn a_node_is_checked_from_its_latest_packets() {
    let mut config = Config::default();
    // A mesh that needs five hops notes them from six on.
    config.checks.hop_limit_notice = 6;
    let api = api_with(config).await;
    let now = now_us();
    api.exec(
        "INSERT INTO node (id, node_id, long_name, last_seen_us) \
         VALUES ('!ae613964', 2925607268, 'Meshtastic 3964', 1)",
    )
    .await;
    // Two keys in its latest node info; then 30 node info broadcasts in the
    // latest day, more than the 24 an hourly one sends, which give no key.
    nodeinfo(&api, 1, 0xae61_3964, vec![1; 32], now).await;
    nodeinfo(&api, 2, 0xae61_3964, vec![2; 32], now).await;
    for id in 10..40 {
        sqlx::query(
            "INSERT INTO packet (id, portnum, from_node_id, to_node_id, import_time_us) \
             VALUES (?, 4, 2925607268, 4294967295, ?)",
        )
        .bind(id)
        .bind(now - 3_600_000_000)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    // Most packets start with six hops, one with three.
    for (packet, start) in [(1, 6), (2, 6), (10, 3)] {
        sqlx::query(
            "INSERT INTO packet_seen (packet_id, node_id, rx_time, hop_start, hop_limit) \
             VALUES (?, 10, 0, ?, 1)",
        )
        .bind(packet)
        .bind(start)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    let (status, body) = api.get("/api/v1/node/2925607268/checks").await;
    assert_eq!(status, StatusCode::OK);
    let check = |check: &str, severity: &str, value: Value, limit: Value, portnum: Value| {
        json!({"check": check, "severity": severity, "value": value, "limit": limit,
               "portnum": portnum, "models": [], "nodes": []})
    };
    // Warnings first.
    assert_eq!(
        body,
        json!({"node_id": 2925607268_i64, "checks": [
            check("public_key_conflict", "warning", json!(2), Value::Null, Value::Null),
            check("frequent_broadcasts", "warning", json!(30), json!(24), json!(4)),
            check("hop_limit", "info", json!(6), json!(5), Value::Null),
            check("default_name", "info", Value::Null, Value::Null, Value::Null),
        ]})
    );

    assert_eq!(
        api.get("/api/v1/node/1/checks").await,
        (StatusCode::OK, json!({"node_id": 1, "checks": []}))
    );
    assert_eq!(
        api.get("/api/v1/node/x/checks").await,
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid or missing node_id"})
        )
    );
}

#[tokio::test]
async fn the_nodes_that_share_a_key_are_told() {
    let api = api().await;
    let now = now_us();
    let week_ago = now - 8 * 86_400_000_000;
    // 1, 2 and 3 have one key, 4 another; 3 was last seen over a week ago.
    for (node_id, key, seen) in [(1, 7, now), (2, 7, now - 1), (3, 7, week_ago), (4, 8, now)] {
        sqlx::query(
            "INSERT INTO node (id, node_id, long_name, short_name, public_key, last_seen_us) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(format!("!{node_id:08x}"))
        .bind(node_id)
        .bind(format!("Node {node_id}"))
        .bind(format!("N{node_id}"))
        .bind(vec![key as u8; 32])
        .bind(seen)
        .execute(&api.pool)
        .await
        .unwrap();
    }

    let (status, body) = api.get("/api/v1/node/1/checks").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["checks"],
        json!([{"check": "public_key_shared", "severity": "warning", "value": 1,
                "limit": null, "portnum": null, "models": [],
                "nodes": [{"node_id": 2, "long_name": "Node 2", "short_name": "N2"}]}])
    );
    let (_, alone) = api.get("/api/v1/node/4/checks").await;
    assert_eq!(alone["checks"], json!([]));
}

#[tokio::test]
async fn coverage_is_predicted_around_a_node_with_a_position() {
    let api = api().await;
    api.exec(
        "INSERT INTO node (id, node_id, last_lat, last_long, last_seen_us) VALUES \
         ('!00000001', 1, 426000000, -84000000, 1), ('!00000002', 2, NULL, NULL, 1)",
    )
    .await;

    let (status, body) = api.get("/api/v1/coverage/1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mode"], "perimeter");
    assert_eq!(body["threshold_dbm"], -120.0);
    let perimeter = body["perimeter"].as_array().unwrap();
    assert_eq!(perimeter.len(), 72, "a point every 5°");
    // Around the node, a few kilometres out.
    let lat = perimeter[0][0].as_f64().unwrap();
    assert!(lat > 42.6 && lat < 43.0, "{lat}");

    let (_, heatmap) = api
        .get("/api/v1/coverage/0x1?mode=heatmap&radius_km=3&step_km=1")
        .await;
    assert_eq!(heatmap["mode"], "heatmap");
    assert_eq!(heatmap["points"].as_array().unwrap().len(), 3 * 72);

    assert_eq!(
        api.get("/api/v1/coverage/2").await,
        (
            StatusCode::NOT_FOUND,
            json!({"error": "Node not found or missing location"})
        )
    );
    assert_eq!(
        api.get("/api/v1/coverage/1?freq_mhz=0.5").await.1,
        json!({"error": "freq_mhz must be between 1.0 and 10000.0"})
    );
}

/// Stores a text message from `from` to `to` on `channel`, as the ingester
/// does, which is what fills the messages the chat filters and searches.
async fn say(api: &Api, id: u32, from: u32, to: u32, channel: &str, text: &str) {
    use meshview::ingest::keys::Keyring;
    use meshview::ingest::opened::Opened;
    use meshview::ingest::store::Store;
    use meshview_proto::meshtastic::mesh_packet::PayloadVariant;
    use meshview_proto::meshtastic::{Data, MeshPacket, PortNum, ServiceEnvelope};
    use prost::Message;

    let envelope = ServiceEnvelope {
        packet: Some(MeshPacket {
            id,
            from,
            to,
            payload_variant: Some(PayloadVariant::Decoded(Data {
                portnum: PortNum::TextMessageApp as i32,
                payload: text.as_bytes().to_vec(),
                ..Default::default()
            })),
            ..Default::default()
        }),
        channel_id: channel.into(),
        gateway_id: "!12345678".into(),
    };
    let opened = Opened::open(&envelope.encode_to_vec(), &Keyring::new::<&str>(&[])).unwrap();
    let mut store = Store::new(api.pool.clone()).await.unwrap();
    store
        .process(&format!("msh/EU_868/2/e/{channel}/!12345678"), &opened)
        .await
        .unwrap();
}

fn packet_ids(body: &Value) -> Vec<i64> {
    body["packets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|packet| packet["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn messages_are_filtered_and_searched_by_the_database() {
    let api = api().await;
    let now = now_us();
    for (node_id, short, long) in [(1_i64, "ALI", "Alice"), (2, "ΕΛ", "Ελλάδα")] {
        sqlx::query(
            "INSERT INTO node (id, node_id, short_name, long_name, last_seen_us) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(format!("!{node_id:08x}"))
        .bind(node_id)
        .bind(short)
        .bind(long)
        .bind(now)
        .execute(&api.pool)
        .await
        .unwrap();
    }
    const ALL: u32 = 0xffff_ffff;
    say(&api, 1, 1, ALL, "LongFast", "Bos días a todos").await;
    say(&api, 2, 2, ALL, "MediumFast", "ΚΑΛΗΜΕΡΑ σε όλους").await;
    say(&api, 3, 1, 2, "PKI", "secreto").await;
    say(&api, 4, 2, ALL, "LongFast", "seq 5").await;
    say(&api, 5, 1, ALL, "LongFast", "ok \"x\"").await;
    let get = |query: &str| {
        let query = query.to_string();
        let api = &api;
        async move {
            let (status, body) = api.get(&format!("/api/v1/messages?{query}")).await;
            assert_eq!(status, StatusCode::OK, "{query}");
            body
        }
    };
    let search = |text: &str| {
        let text: String = form_urlencoded::byte_serialize(text.as_bytes()).collect();
        format!("search={text}")
    };

    // Latest first, without a direct one or those that only test a link.
    let body = get("").await;
    assert_eq!(packet_ids(&body), [5, 2, 1]);
    assert_eq!(body["packets"][2]["payload"], "Bos días a todos");
    assert_eq!(body["packets"][2]["long_name"], "Alice");

    assert_eq!(packet_ids(&get("channel=LongFast").await), [5, 1]);
    assert_eq!(packet_ids(&get("channel=PKI").await), Vec::<i64>::new());
    assert_eq!(packet_ids(&get("channel=Nowhere").await), Vec::<i64>::new());

    // In the text, ignoring case in any alphabet, through the index or, for
    // fewer than three characters, without it.
    assert_eq!(packet_ids(&get(&search("DÍAS")).await), [1]);
    assert_eq!(packet_ids(&get(&search("καλημερα")).await), [2]);
    assert_eq!(packet_ids(&get(&search("OK")).await), [5]);
    assert_eq!(packet_ids(&get(&search("\"x\"")).await), [5]);
    assert_eq!(packet_ids(&get(&search("  días a ")).await), [1]);
    // Not a direct message, not even by its sender's names.
    assert_eq!(
        packet_ids(&get(&search("secreto")).await),
        Vec::<i64>::new()
    );
    assert_eq!(packet_ids(&get(&search("alice")).await), [5, 1]);
    assert_eq!(packet_ids(&get(&search("ελλ")).await), [2]);
    assert_eq!(packet_ids(&get(&search("ε")).await), [2]);
    // Literally, not as a pattern.
    assert_eq!(packet_ids(&get(&search(".*")).await), Vec::<i64>::new());
    assert_eq!(packet_ids(&get(&search("%")).await), Vec::<i64>::new());
    // Both at once.
    assert_eq!(
        packet_ids(&get(&format!("channel=MediumFast&{}", search("alice"))).await),
        Vec::<i64>::new()
    );

    // In full pages, and the next where the last ended.
    let first = get("limit=2").await;
    assert_eq!(packet_ids(&first), [5, 2]);
    let before = first["next_before"].as_i64().unwrap();
    let rest = get(&format!("limit=2&before={before}")).await;
    assert_eq!(packet_ids(&rest), [1]);
    // The channels the filter can find messages on, not those of direct ones.
    assert_eq!(
        get_channels(&api).await,
        json!({"channels": ["LongFast", "MediumFast"]})
    );
    let since = first["latest_import_time"].as_i64().unwrap();
    assert_eq!(
        packet_ids(&get(&format!("since={since}")).await),
        Vec::<i64>::new()
    );
}

async fn get_channels(api: &Api) -> Value {
    let (status, body) = api.get("/api/v1/messages/channels").await;
    assert_eq!(status, StatusCode::OK);
    body
}
