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
use std::collections::hash_map::Entry;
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

/// One traceroute in the window: its ends, as far as known, and the links it
/// went through in the order they were heard, each with the first SNR any
/// report of it gave. Every gateway that heard it reports it, and its answer
/// is another packet that brings the way there again: they are all one.
#[derive(Debug, Default)]
struct Traced {
    initiator: Option<i64>,
    target: Option<i64>,
    links: Vec<((i64, i64), Option<f64>)>,
}

/// What the links are counted from: the traceroutes in the window, in the
/// order first heard, and the neighbour links, from each node's latest report
/// in it, the latest first. Read at most once a minute; each request counts
/// the links it asks for from it.
#[derive(Debug, Default)]
pub struct Heard {
    traceroutes: Vec<Traced>,
    neighbors: Vec<Edge>,
}

async fn hear(db: &Reader) -> anyhow::Result<Heard> {
    let since_us = now_us() - WINDOW_US;
    let mut heard = Heard::default();

    let mut traceroutes: HashMap<i64, usize> = HashMap::new();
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
        // An answer went the other way through its own links, as far as the
        // gateway heard it.
        if done {
            let hops: Vec<i64> = route.route_back.iter().map(|&hop| i64::from(hop)).collect();
            let complete =
                traceroute::return_is_complete(route.snr_back.len(), route.route_back.len());
            let back = traceroute::return_path(row.from_node_id, row.to_node_id, &hops, complete);
            links.extend(traceroute::links(&back, &route.snr_back));
        }

        let index = *traceroutes.entry(request).or_insert_with(|| {
            heard.traceroutes.push(Traced::default());
            heard.traceroutes.len() - 1
        });
        let traced = &mut heard.traceroutes[index];
        let (initiator, target) = traceroute::endpoints(row.from_node_id, row.to_node_id, done);
        traced.initiator = traced.initiator.or(initiator);
        traced.target = traced.target.or(target);
        for (link, snr) in links {
            match traced.links.iter_mut().find(|(known, _)| *known == link) {
                Some((_, known)) => *known = known.or(snr),
                None => traced.links.push((link, snr)),
            }
        }
    }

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
            // In dB already, as a float: to the hundredth, which the float's
            // own digits beyond are not.
            let snr = f64::from(neighbor.snr);
            heard.neighbors.push(Edge {
                from: i64::from(neighbor.node_id),
                to: reporter,
                kind: NEIGHBOR,
                count: None,
                snr: snr.is_finite().then(|| (snr * 100.0).round() / 100.0),
            });
        }
    }

    Ok(heard)
}

/// Which links a request asks for.
#[derive(Debug, Default)]
struct Wanted {
    kind: Option<&'static str>,
    /// Only those of the traceroutes this node started, or that went to this
    /// one: traceroutes' only.
    initiator: Option<i64>,
    target: Option<i64>,
}

/// The links, in the order they were first heard: traceroutes' first, the
/// oldest first, then neighbours', the latest report first. A link known both
/// as a traceroute's and as a neighbour's is listed once, as a traceroute's.
fn count(heard: &Heard, wanted: &Wanted) -> Vec<Edge> {
    let mut edges: Vec<Edge> = Vec::new();
    let mut snrs: Vec<Vec<f64>> = Vec::new();
    let mut index: HashMap<(i64, i64), usize> = HashMap::new();

    if wanted.kind.is_none_or(|kind| kind == TRACEROUTE) {
        let traceroutes = heard.traceroutes.iter().filter(|traced| {
            wanted
                .initiator
                .is_none_or(|node| traced.initiator == Some(node))
                && wanted.target.is_none_or(|node| traced.target == Some(node))
        });
        for traced in traceroutes {
            for &((from, to), snr) in &traced.links {
                let i = *index.entry((from, to)).or_insert_with(|| {
                    edges.push(Edge {
                        from,
                        to,
                        kind: TRACEROUTE,
                        count: Some(0),
                        snr: None,
                    });
                    snrs.push(Vec::new());
                    edges.len() - 1
                });
                edges[i].count = edges[i].count.map(|count| count + 1);
                snrs[i].extend(snr);
            }
        }
        for (edge, snrs) in edges.iter_mut().zip(snrs) {
            edge.snr = median(snrs);
        }
    }

    let only_traceroutes = wanted.initiator.is_some() || wanted.target.is_some();
    if wanted.kind.is_none_or(|kind| kind == NEIGHBOR) && !only_traceroutes {
        for edge in &heard.neighbors {
            if let Entry::Vacant(place) = index.entry((edge.from, edge.to)) {
                place.insert(edges.len());
                edges.push(edge.clone());
            }
        }
    }
    edges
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
/// With `initiator` or `target`, or both, only the traceroutes that node
/// started, or that went to it, count: the links they went through, with
/// their counts and SNRs alone, and no neighbour links.
///
/// A node with no links, or that is not there, gets none, with 200.
#[utoipa::path(
    get,
    path = "/edges",
    tag = "nodes",
    params(
        ("type" = Option<String>, Query, description = "Only `traceroute` or only `neighbor` links. Anything else gets none."),
        ("node_id" = Option<i64>, Query, description = "Only links from or to this node."),
        ("initiator" = Option<i64>, Query, description = "Only the links of the traceroutes this node started."),
        ("target" = Option<i64>, Query, description = "Only the links of the traceroutes to this node."),
    ),
    responses(
        (status = 200, description = "The links", body = Edges, example = json!({
            "edges": [
                {"from": 12345678, "to": 87654321, "type": "traceroute", "count": 4, "snr": 6.25},
                {"from": 11111111, "to": 22222222, "type": "neighbor", "count": null, "snr": -3.5},
            ],
        })),
        (status = 400, description = "`node_id`, `initiator` or `target` is not an integer", body = ErrorBody),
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
    let node = |name: &str| match params.text(name) {
        None => Ok(None),
        Some(raw) => parse_python_int(raw)
            .map(Some)
            .ok_or_else(|| ApiError::bad_request(format!("{name} must be integer"))),
    };
    let (node, initiator, target) = (node("node_id")?, node("initiator")?, node("target")?);
    // A node beyond what an id can be has no links.
    let as_id = |node: Option<i128>| node.map(i64::try_from).transpose();
    let (Ok(initiator), Ok(target)) = (as_id(initiator), as_id(target)) else {
        return Ok(Json(Edges { edges: Vec::new() }));
    };

    let cached = {
        let cache = state.caches.edges.lock().expect("never poisoned");
        cache
            .as_ref()
            .filter(|(expiry, _)| *expiry > Instant::now())
            .map(|(_, heard)| Arc::clone(heard))
    };
    let heard = match cached {
        Some(heard) => heard,
        None => {
            let heard = Arc::new(
                hear(state.db()?)
                    .await
                    .map_err(|e| ApiError::internal("Failed to fetch edges", &e))?,
            );
            *state.caches.edges.lock().expect("never poisoned") =
                Some((Instant::now() + CACHE_FOR, Arc::clone(&heard)));
            heard
        }
    };

    let mut edges = count(
        &heard,
        &Wanted {
            kind,
            initiator,
            target,
        },
    );
    if let Some(node) = node {
        edges.retain(|edge| i128::from(edge.from) == node || i128::from(edge.to) == node);
    }
    Ok(Json(Edges { edges }))
}
