// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The text messages, latest first, filtered by channel and searched, as the
//! chat asks for them when a filter is on.

use super::channels::Channels;
use super::error::{ApiError, ErrorBody};
use super::packets::{DEFAULT_LIMIT, MAX_LIMIT, Packets, listed};
use super::params::{Params, parse_db_int, parse_python_int};
use crate::db::MessageQuery;
use crate::decode;
use crate::state::AppState;
use axum::Json;
use axum::extract::State;

/// Text messages
///
/// The latest text messages, as `/packets` with `portnum=1` answers them, but
/// filtered and searched by the database, so that every page is full: from the
/// messages kept for this, which are those stored since this version of
/// Meshview, and as long as the packets themselves.
///
/// `search` is looked for, ignoring case in any alphabet, in the text of the
/// messages sent to everyone, and in the long and short names of their senders.
/// A message sent to one node is `<redacted>` as everywhere, and found only by
/// its channel or sender. Messages that only carry a link test (`seq 123`) are
/// not there.
///
/// Pages of up to `limit`, older ones by passing `next_before` as `before`; to
/// follow new ones, poll with `since` set to the `latest_import_time` of the
/// previous answer.
#[utoipa::path(
    get,
    path = "/messages",
    tag = "packets",
    params(
        ("limit" = Option<i64>, Query, description = "Up to this many, 1 to 1000. Default 50, which is also what anything not a number gets."),
        ("before" = Option<i64>, Query, description = "Only messages imported before this time, in microseconds: the page cursor."),
        ("since" = Option<i64>, Query, description = "Only messages imported after this time, in microseconds. Ignored if not a number."),
        ("channel" = Option<String>, Query, description = "Only messages on this channel, exactly."),
        ("search" = Option<String>, Query, description = "Only messages with this in their text or their sender's name, ignoring case."),
    ),
    responses(
        (status = 200, description = "The messages", body = Packets, example = json!({
            "packets": [{
                "id": 123,
                "storage_id": 123,
                "packet_id": 3314808102_i64,
                "import_time_us": 1736370123456789_i64,
                "channel": "LongFast",
                "from_node_id": 5678,
                "to_node_id": 4294967295_i64,
                "portnum": 1,
                "long_name": "Alice",
                "payload": "Hello, mesh!",
                "to_long_name": null,
                "reply_id": 3314808101_i64,
            }],
            "latest_import_time": 1736370123456789_i64,
            "next_before": 1736370023456789_i64,
        })),
        (status = 400, description = "`before` is not a number", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn messages(
    State(state): State<AppState>,
    params: Params,
) -> Result<Json<Packets>, ApiError> {
    let before = params.int("before", None, Some(0), None)?;
    let limit = params
        .get("limit")
        .and_then(parse_python_int)
        .map_or(DEFAULT_LIMIT, |limit| {
            limit.clamp(1, i128::from(MAX_LIMIT)) as i64
        });
    let rows = state
        .db()?
        .messages(&MessageQuery {
            channel: params.text("channel").map(str::to_string),
            search: params
                .text("search")
                .map(str::trim)
                .filter(|search| !search.is_empty())
                .map(str::to_string),
            after_us: params.text("since").and_then(parse_db_int),
            before_us: before,
            limit,
        })
        .await
        .map_err(|e| ApiError::internal("Failed to fetch messages", &e))?;

    let next_before = if rows.len() as i64 == limit {
        rows.last().and_then(|row| row.import_time_us)
    } else {
        None
    };
    let latest_import_time = rows
        .iter()
        .filter_map(|row| row.import_time_us)
        .filter(|&time| time > 0)
        .max();
    let packets = rows
        .into_iter()
        .map(|row| {
            let shown = decode::show(row.payload.as_deref(), row.portnum, row.to_node_id);
            listed(row, &shown)
        })
        .collect();

    Ok(Json(Packets {
        packets,
        latest_import_time,
        next_before,
    }))
}

/// Channels of the text messages
///
/// The channels of the text messages `/messages` can find, in byte order:
/// those stored since this version of Meshview, as long as their packets are
/// kept. For the chat's channel filter, which can find them whenever they were
/// sent rather than only lately.
#[utoipa::path(
    get,
    path = "/messages/channels",
    tag = "channels",
    responses(
        (status = 200, description = "The channels", body = Channels),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn channels(State(state): State<AppState>) -> Result<Json<Channels>, ApiError> {
    let channels = state
        .db()?
        .message_channels()
        .await
        .map_err(|e| ApiError::internal("Failed to fetch channels", &e))?;
    Ok(Json(Channels {
        channels,
        error: None,
    }))
}
