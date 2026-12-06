// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

use super::error::{ApiError, ErrorBody};
use super::params::parse_db_int;
use crate::decode;
use crate::state::AppState;
use crate::traceroute::{endpoints, forward_path, return_is_complete, return_path, snr_db};
use axum::Json;
use axum::extract::{Path, State};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

/// The most traceroute rows read for one packet: one per gateway that heard it.
const MAX_ROWS: i64 = 200;

#[derive(Debug, Serialize, ToSchema)]
pub struct Traceroute {
    /// The packet asked for, and who the traceroute is between.
    pub packet: TraceroutePacket,
    /// What each gateway reported, in the order they were heard, leaving out
    /// those that could not be read; `index` counts them all.
    pub traceroute_packets: Vec<Report>,
    /// Every forward route reported, once, with how many reported it and
    /// whether any of those was a finished traceroute.
    pub unique_forward_paths: Vec<UniquePath>,
    /// Every return route reported, once.
    #[schema(example = json!([[555, 444]]))]
    pub unique_reverse_paths: Vec<Vec<i64>>,
    /// The whole paths of the finished traceroutes, endpoints included.
    pub winning_paths: WinningPaths,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TraceroutePacket {
    /// Its stored id.
    #[schema(example = 123)]
    pub id: i64,
    /// The node that sent this packet: for an answer, the one traced.
    #[schema(example = 222)]
    pub from: Option<i64>,
    /// The node it was sent to: for an answer, the one that started it.
    #[schema(example = 111)]
    pub to: Option<i64>,
    /// The node that started the traceroute.
    #[schema(example = 111)]
    pub initiator: Option<i64>,
    /// The node it traced.
    #[schema(example = 222)]
    pub target: Option<i64>,
    /// The channel it was heard on.
    #[schema(example = "LongFast")]
    pub channel: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Report {
    /// Its place among every report stored, read or not.
    #[schema(example = 0)]
    pub index: usize,
    /// The gateway that heard it.
    #[schema(example = 333)]
    pub gateway_node_id: Option<i64>,
    /// Whether this was the finished traceroute, its answer.
    pub done: Option<bool>,
    /// The hops on the way to the target, without either end.
    #[schema(example = json!([444, 555]))]
    pub forward_hops: Vec<i64>,
    /// The SNR, in dB, each node on the way to the target heard the one
    /// before it with, from the first hop on: one for each step, so one more
    /// than the hops once the target is reached. `null` where the node could
    /// not tell.
    #[schema(example = json!([7.75, -7.0, 12.25]))]
    pub forward_snr: Vec<Option<f64>>,
    /// The hops on the way back, without either end: as far as the answer
    /// had come when the gateway heard it.
    #[schema(example = json!([555, 444]))]
    pub reverse_hops: Vec<i64>,
    /// The SNR, in dB, of each step on the way back, as `forward_snr`.
    #[schema(example = json!([13.25, -3.0, 4.5]))]
    pub reverse_snr: Vec<Option<f64>>,
    /// Whether the answer had made it back to the node that started it.
    pub reverse_complete: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UniquePath {
    /// The hops, without either end.
    #[schema(example = json!([444, 555]))]
    pub path: Vec<i64>,
    /// How many reports had it.
    #[schema(example = 2)]
    pub count: usize,
    /// Whether one of them was an answer, which shows the route reached the
    /// target.
    pub complete: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WinningPaths {
    /// From the node that started it to the target, from the answers.
    #[schema(example = json!([[111, 444, 555, 222]]))]
    pub forward: Vec<Vec<i64>>,
    /// The SNR, in dB, of each step of each path in `forward`, in its order:
    /// `forward_snr[i][j]` is that of the step from `forward[i][j]` to
    /// `forward[i][j + 1]`, `null` where it could not be told.
    #[schema(example = json!([[7.75, -7.0, 12.25]]))]
    pub forward_snr: Vec<Vec<Option<f64>>>,
    /// From the target back, from the answers: to the node that started it
    /// when the answer was heard there, otherwise as far as it had come.
    #[schema(example = json!([[222, 555, 444, 111]]))]
    pub reverse: Vec<Vec<i64>>,
    /// The SNR of each step of each path in `reverse`, as `forward_snr`.
    #[schema(example = json!([[13.25, -3.0, 4.5]]))]
    pub reverse_snr: Vec<Vec<Option<f64>>>,
}

/// Traceroute
///
/// A traceroute as the gateways reported it: the hops each saw, the different
/// routes among them, and the whole paths of the finished traceroutes from the
/// node that started it to the one it traced and back.
///
/// A finished traceroute is heard as its answer, which goes the other way: its
/// `from` and `to` are the traced node and the one that started it. That is
/// what `initiator` and `target` sort out. The way there is `initiator`,
/// `forward_hops`, `target`; the way back, `target`, `reverse_hops`,
/// `initiator`; the hops never include either end.
///
/// A gateway usually hears the answer on its way back, before it gets there,
/// so `reverse_hops` is often only part of the way: `reverse_complete` says
/// whether it had arrived. `winning_paths` are built from the answers, because
/// an answer proves the request reached the target.
///
/// A packet with no reports answers them empty.
#[utoipa::path(
    get,
    path = "/traceroute/{packet_id}",
    tag = "packets",
    params(("packet_id" = i64, Path, description = "The traceroute packet's stored id, in decimal.")),
    responses(
        (status = 200, description = "The traceroute", body = Traceroute),
        (status = 400, description = "`packet_id` is not an integer", body = ErrorBody),
        (status = 404, description = "There is no such packet", body = ErrorBody),
        (status = 500, description = "It could not be read", body = ErrorBody),
    )
)]
pub async fn traceroute(
    State(state): State<AppState>,
    Path(packet_id): Path<String>,
) -> Result<Json<Traceroute>, ApiError> {
    let packet_id = parse_db_int(&packet_id)
        .ok_or_else(|| ApiError::bad_request("packet_id must be an integer"))?;
    let db = state.db()?;
    let failed = |e| ApiError::internal("Failed to fetch traceroute", &e);

    let rows = db.traceroutes(packet_id, MAX_ROWS).await.map_err(failed)?;
    let packet = db
        .packet(packet_id)
        .await
        .map_err(failed)?
        .ok_or_else(|| ApiError::not_found("Packet not found"))?;
    let (from, to) = (packet.from_node_id, packet.to_node_id);

    let reports: Vec<Report> = rows
        .into_iter()
        .enumerate()
        .filter_map(|(index, row)| {
            // A row without a route is one that cannot be read, as one whose
            // route does not decode: the Python version failed on it instead.
            let route = decode::route(row.route.as_deref()?)?;
            Some(Report {
                index,
                gateway_node_id: row.gateway_node_id,
                done: row.done,
                reverse_complete: return_is_complete(route.snr_back.len(), route.route_back.len()),
                forward_hops: route.route.iter().map(|&hop| i64::from(hop)).collect(),
                forward_snr: route.snr_towards.iter().map(|&snr| snr_db(snr)).collect(),
                reverse_hops: route.route_back.iter().map(|&hop| i64::from(hop)).collect(),
                reverse_snr: route.snr_back.iter().map(|&snr| snr_db(snr)).collect(),
            })
        })
        .collect();

    let mut forward_counts: BTreeMap<Vec<i64>, usize> = BTreeMap::new();
    let mut reverse_paths: BTreeSet<Vec<i64>> = BTreeSet::new();
    let mut complete_forward: BTreeSet<Vec<i64>> = BTreeSet::new();
    let mut winning_forward: Vec<(&Report, Vec<i64>)> = Vec::new();
    let mut winning_reverse: Vec<(&Report, bool)> = Vec::new();

    for report in &reports {
        if !report.forward_hops.is_empty() {
            *forward_counts
                .entry(report.forward_hops.clone())
                .or_default() += 1;
        }
        if !report.reverse_hops.is_empty() {
            reverse_paths.insert(report.reverse_hops.clone());
        }
        if report.done == Some(true) {
            complete_forward.insert(report.forward_hops.clone());
            winning_forward.push((report, report.forward_hops.clone()));
            winning_reverse.push((report, report.reverse_complete));
        }
    }

    // Each finished route once, in the order they were first reported, with
    // the SNRs of the first report of it: one per step, as the firmware adds
    // one at each node the packet reaches, the last included.
    let mut forward: Vec<Vec<i64>> = Vec::new();
    let mut forward_snr: Vec<Vec<Option<f64>>> = Vec::new();
    let mut seen_hops: Vec<Vec<i64>> = Vec::new();
    for (report, hops) in winning_forward {
        if seen_hops.contains(&hops) {
            continue;
        }
        let path = forward_path(from, to, &hops, true, None);
        seen_hops.push(hops);
        if path.len() > 1 {
            forward_snr.push(steps(&report.forward_snr, path.len()));
            forward.push(path);
        }
    }
    let mut reverse: Vec<Vec<i64>> = Vec::new();
    let mut reverse_snr: Vec<Vec<Option<f64>>> = Vec::new();
    for (report, complete) in winning_reverse {
        let path = return_path(from, to, &report.reverse_hops, complete);
        if path.len() > 1 && !reverse.contains(&path) {
            reverse_snr.push(steps(&report.reverse_snr, path.len()));
            reverse.push(path);
        }
    }

    let done = reports.iter().any(|report| report.done == Some(true));
    let (initiator, target) = endpoints(from, to, done);

    Ok(Json(Traceroute {
        packet: TraceroutePacket {
            id: packet.id,
            from,
            to,
            initiator,
            target,
            channel: packet.channel,
        },
        unique_forward_paths: forward_counts
            .into_iter()
            .map(|(path, count)| UniquePath {
                complete: complete_forward.contains(&path),
                path,
                count,
            })
            .collect(),
        unique_reverse_paths: reverse_paths.into_iter().collect(),
        winning_paths: WinningPaths {
            forward,
            forward_snr,
            reverse,
            reverse_snr,
        },
        traceroute_packets: reports,
    }))
}

/// The SNRs of a path's steps, one for each: a report with fewer, from a
/// firmware that did not add them, is made up with `null`s.
fn steps(snrs: &[Option<f64>], nodes: usize) -> Vec<Option<f64>> {
    let steps = nodes.saturating_sub(1);
    snrs.iter()
        .copied()
        .chain(std::iter::repeat(None))
        .take(steps)
        .collect()
}
