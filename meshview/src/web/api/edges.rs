// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The links between nodes heard in the latest hours, for the node graph and
//! the map: those traceroutes went through, and those nodes reported having.

use super::error::{ApiError, ErrorBody};
use super::now_us;
use super::params::{Params, parse_python_int};
use crate::db::{Edge, PacketQuery, Reader};
use crate::decode;
use crate::state::AppState;
use crate::traceroute;
use axum::Json;
use axum::extract::State;
use meshview_proto::meshtastic::mesh_packet::PayloadVariant;
use meshview_proto::meshtastic::{MeshPacket, NeighborInfo, PortNum};
use meshview_proto::wire;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use utoipa::ToSchema;

/// How far back links are looked for.
const WINDOW_US: i64 = 12 * 3600 * 1_000_000;

/// How long a built list of links is answered from before it is built again.
/// Building it reads half a day of traceroutes and neighbour reports.
const CACHE_FOR: Duration = Duration::from_secs(60);

const TRACEROUTE: &str = "traceroute";
const NEIGHBOR: &str = "neighbor";

#[derive(Debug, Serialize, ToSchema)]
pub struct Edges {
    /// The links, each once each way.
    pub edges: Vec<Edge>,
}

/// The links, in the order they were first heard: traceroutes' first, the
/// oldest first, then neighbours', the latest report first. A link known both
/// as a traceroute's and as a neighbour's is listed once, as a traceroute's.
async fn build(db: &Reader, kind: Option<&'static str>) -> anyhow::Result<Vec<Edge>> {
    let since_us = now_us() - WINDOW_US;
    let mut edges = Vec::new();
    let mut known = HashSet::new();
    // How many traceroutes went through each of their links, and the SNRs.
    let mut through: HashMap<(i64, i64), (u32, Vec<f64>)> = HashMap::new();
    let mut add = |from: i64, to: i64, kind: &'static str, snr: Option<f64>| {
        if known.insert((from, to)) {
            edges.push(Edge {
                from,
                to,
                kind,
                count: None,
                snr,
            });
        }
    };

    if kind.is_none_or(|kind| kind == TRACEROUTE) {
        // Each traceroute's links, with the first SNR any report of it gave
        // for each: every gateway that heard it reports it, and its answer is
        // another packet that brings the way there again.
        let mut traceroutes: HashMap<i64, HashMap<(i64, i64), Option<f64>>> = HashMap::new();
        for row in db.traceroutes_since(since_us).await? {
            let Some(route) = row.route.as_deref().and_then(decode::route) else {
                continue;
            };
            let (true, Some(packet_id)) = (row.has_packet, row.packet_id) else {
                continue;
            };
            let done = row.done == Some(true);
            let request = done
                .then(|| answered_request(row.payload.as_deref()))
                .flatten()
                .unwrap_or(packet_id);

            let hops: Vec<i64> = route.route.iter().map(|&hop| i64::from(hop)).collect();
            let there = traceroute::forward_path(
                row.from_node_id,
                row.to_node_id,
                &hops,
                done,
                row.gateway_node_id,
            );
            let mut links: Vec<_> = traceroute::links(&there, &route.snr_towards).collect();
            // An answer went the other way through its own links, as far as
            // the gateway heard it.
            if done {
                let hops: Vec<i64> = route.route_back.iter().map(|&hop| i64::from(hop)).collect();
                let complete =
                    traceroute::return_is_complete(route.snr_back.len(), route.route_back.len());
                let back =
                    traceroute::return_path(row.from_node_id, row.to_node_id, &hops, complete);
                links.extend(traceroute::links(&back, &route.snr_back));
            }

            let heard = traceroutes.entry(request).or_default();
            for ((a, b), snr) in links {
                add(a, b, TRACEROUTE, None);
                let known = heard.entry((a, b)).or_default();
                *known = known.or(snr);
            }
        }

        for (link, snr) in traceroutes.into_values().flatten() {
            let (count, snrs) = through.entry(link).or_default();
            *count += 1;
            snrs.extend(snr);
        }
    }

    if kind.is_none_or(|kind| kind == NEIGHBOR) {
        let reports = db
            .packets(&PacketQuery {
                portnum: Some(PortNum::NeighborinfoApp as i64),
                after_us: Some(since_us),
                limit: -1,
                ..PacketQuery::default()
            })
            .await?;
        // Only each node's latest report counts.
        let mut reported = HashSet::new();
        for report in reports {
            let Some(reporter) = report.from_node_id else {
                continue;
            };
            if reported.contains(&reporter) {
                continue;
            }
            let Some(info) = report
                .payload
                .as_deref()
                .and_then(|bytes| wire::decode::<MeshPacket>("meshtastic.MeshPacket", bytes))
                .and_then(|mesh| match mesh.payload_variant {
                    Some(PayloadVariant::Decoded(data))
                        if data.portnum == PortNum::NeighborinfoApp as i32 =>
                    {
                        wire::decode::<NeighborInfo>("meshtastic.NeighborInfo", &data.payload)
                    }
                    _ => None,
                })
            else {
                continue;
            };
            reported.insert(reporter);
            for neighbor in info.neighbors {
                // In dB already, as a float: to the hundredth, which the
                // float's own digits beyond are not.
                let snr = f64::from(neighbor.snr);
                let snr = snr.is_finite().then(|| (snr * 100.0).round() / 100.0);
                add(i64::from(neighbor.node_id), reporter, NEIGHBOR, snr);
            }
        }
    }

    for edge in &mut edges {
        if let Some((count, snrs)) = through.remove(&(edge.from, edge.to)) {
            edge.count = Some(count);
            edge.snr = median(snrs);
        }
    }
    Ok(edges)
}

/// The request a traceroute's answer answers, from the stored packet.
fn answered_request(payload: Option<&[u8]>) -> Option<i64> {
    let packet = wire::decode::<MeshPacket>("meshtastic.MeshPacket", payload?)?;
    match packet.payload_variant {
        Some(PayloadVariant::Decoded(data)) if data.request_id != 0 => {
            Some(i64::from(data.request_id))
        }
        _ => None,
    }
}

/// The middle of some SNRs, or the mean of the middle two.
fn median(mut snrs: Vec<f64>) -> Option<f64> {
    snrs.sort_by(f64::total_cmp);
    let middle = snrs.len() / 2;
    match snrs.len() {
        0 => None,
        n if n % 2 == 1 => Some(snrs[middle]),
        _ => Some((snrs[middle - 1] + snrs[middle]) / 2.0),
    }
}

/// Links
///
/// The links between nodes in the latest 12 hours: those a traceroute went
/// through, the way the packet went, and those a node reported having with its
/// neighbours, from the neighbour to it. A link is one way: a link both ways
/// is listed once each way, as each way has its own SNR. Built at most once a
/// minute, so a new link can take a minute to show.
///
/// A finished traceroute is heard as its answer, which goes the other way, so
/// its links there run from the answer's `to`, through its route, to its
/// `from`; and its links back from its `from` through its way back, as far as
/// the gateway heard it. Hops the mesh could not name come as `0xFFFFFFFF`:
/// the links on either side of one are left out, because the nodes around an
/// unknown hop are not neighbours.
///
/// A traceroute's `count` is how many went through it: each once, however many
/// gateways heard it, its request and its answer together. It says what the
/// traceroutes of the mesh found, not how much traffic the link carries.
///
/// Neighbour links come from each node's latest neighbour info report (port
/// 71) in the window, which lists its neighbours of the moment, with the SNR
/// it heard each with.
///
/// A node with no links, or that is not there, gets none, with 200.
#[utoipa::path(
    get,
    path = "/edges",
    tag = "nodes",
    params(
        ("type" = Option<String>, Query, description = "Only `traceroute` or only `neighbor` links. Anything else gets none."),
        ("node_id" = Option<i64>, Query, description = "Only links from or to this node."),
    ),
    responses(
        (status = 200, description = "The links", body = Edges, example = json!({
            "edges": [
                {"from": 12345678, "to": 87654321, "type": "traceroute", "count": 4, "snr": 6.25},
                {"from": 11111111, "to": 22222222, "type": "neighbor", "count": null, "snr": -3.5},
            ],
        })),
        (status = 400, description = "`node_id` is not an integer", body = ErrorBody),
        (status = 500, description = "They could not be read", body = ErrorBody),
    )
)]
pub async fn edges(State(state): State<AppState>, params: Params) -> Result<Json<Edges>, ApiError> {
    let kind = match params.text("type") {
        None => None,
        Some(TRACEROUTE) => Some(TRACEROUTE),
        Some(NEIGHBOR) => Some(NEIGHBOR),
        Some(_) => return Ok(Json(Edges { edges: Vec::new() })),
    };
    let node = match params.text("node_id") {
        None => None,
        Some(raw) => Some(
            parse_python_int(raw)
                .ok_or_else(|| ApiError::bad_request("node_id must be integer"))?,
        ),
    };

    let cached = {
        let cache = state.caches.edges.lock().expect("never poisoned");
        cache
            .get(&kind)
            .filter(|(expiry, _)| *expiry > Instant::now())
            .map(|(_, edges)| Arc::clone(edges))
    };
    let all = match cached {
        Some(edges) => edges,
        None => {
            let built = Arc::new(
                build(state.db()?, kind)
                    .await
                    .map_err(|e| ApiError::internal("Failed to fetch edges", &e))?,
            );
            state
                .caches
                .edges
                .lock()
                .expect("never poisoned")
                .insert(kind, (Instant::now() + CACHE_FOR, Arc::clone(&built)));
            built
        }
    };

    let edges = match node {
        None => all.as_ref().clone(),
        Some(node) => all
            .iter()
            .filter(|edge| i128::from(edge.from) == node || i128::from(edge.to) == node)
            .cloned()
            .collect(),
    };
    Ok(Json(Edges { edges }))
}
