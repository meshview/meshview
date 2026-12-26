// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! The read queries, in SQLite's dialect. Each is the Python Meshview's, as
//! SQLAlchemy emitted it, so that both answer the same; where an ordering had no
//! tiebreak, one is added, so that the answer does not depend on the query plan.

use crate::db::MessageQuery;
use crate::db::{
    DailySnapshot, DirectReception, Direction, Facet, JobRun, Node, NodeFacet, NodeFilter,
    NodeQuery, PacketFilter, PacketSeen, Period, PeriodCount, SightingsOf, TopNode, TopQuery,
};
use crate::db::{DirectCount, PortCount, RelayedCount};
use crate::db::{HourlyPortCount, PacketQuery, PacketRow, TracerouteHop, TracerouteRow};
use anyhow::{Context, Result};
use sqlx::SqlitePool;
use sqlx::{QueryBuilder, Sqlite};

pub async fn channels_since(pool: &SqlitePool, since_us: i64) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT channel FROM packet \
         WHERE import_time_us >= ? AND channel IS NOT NULL ORDER BY channel",
    )
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("listing the channels")
}

pub async fn message_channels(pool: &SqlitePool) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT channel FROM text_message WHERE channel IS NOT NULL ORDER BY channel",
    )
    .fetch_all(pool)
    .await
    .context("listing the channels of the text messages")
}

pub async fn daily_snapshots(pool: &SqlitePool, latest: Option<i64>) -> Result<Vec<DailySnapshot>> {
    let rows = match latest {
        Some(latest) => {
            let mut rows: Vec<DailySnapshot> = sqlx::query_as(
                "SELECT snapshot_date, node_count, packet_count, gateway_count, captured_at_us \
                 FROM daily_snapshot ORDER BY snapshot_date DESC LIMIT ?",
            )
            .bind(latest)
            .fetch_all(pool)
            .await?;
            rows.reverse();
            rows
        }
        None => {
            sqlx::query_as(
                "SELECT snapshot_date, node_count, packet_count, gateway_count, captured_at_us \
                 FROM daily_snapshot ORDER BY snapshot_date",
            )
            .fetch_all(pool)
            .await?
        }
    };
    Ok(rows)
}

pub async fn packet_sightings(pool: &SqlitePool, packet_id: i64) -> Result<Vec<PacketSeen>> {
    sqlx::query_as(
        "SELECT packet_id, node_id, rx_time, hop_limit, hop_start, channel, rx_snr, rx_rssi, \
                (SELECT topic.name FROM topic WHERE topic.id = packet_seen.topic_id) AS topic, \
                import_time_us, relay_node, from_node_id \
         FROM packet_seen WHERE packet_id = ? \
         ORDER BY import_time_us DESC, node_id, rx_time",
    )
    .bind(packet_id)
    .fetch_all(pool)
    .await
    .context("listing the sightings of a packet")
}

pub async fn sightings_of(pool: &SqlitePool, packet_ids: &[i64]) -> Result<Vec<PacketSeen>> {
    let mut query = QueryBuilder::new(
        "SELECT packet_id, node_id, rx_time, hop_limit, hop_start, channel, rx_snr, rx_rssi, \
                (SELECT topic.name FROM topic WHERE topic.id = packet_seen.topic_id) AS topic, \
                import_time_us, relay_node, from_node_id \
         FROM packet_seen WHERE packet_id IN (",
    );
    let mut ids = query.separated(", ");
    for id in packet_ids {
        ids.push_bind(*id);
    }
    query.push(")");
    query
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("listing the sightings of packets")
}

pub async fn node_packets_per_hour(
    pool: &SqlitePool,
    node_id: i64,
    since_us: i64,
) -> Result<Vec<HourlyPortCount>> {
    sqlx::query_as(
        "SELECT import_time_us / 3600000000 AS hour, portnum, count(*) AS packets \
         FROM packet \
         WHERE (from_node_id = ? OR to_node_id = ?) AND import_time_us >= ? \
         GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .bind(node_id)
    .bind(node_id)
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("counting a node's packets by hour")
}

pub async fn direct_receptions(
    pool: &SqlitePool,
    node_id: i64,
    direction: Direction,
    since_us: i64,
    limit: i64,
) -> Result<Vec<DirectReception>> {
    // Received: what the node, as a gateway, heard of others. Transmitted:
    // what gateways heard of the node. Either way at no hops, a reading and
    // not a gateway's own packet.
    let sql = match direction {
        Direction::Received => {
            "SELECT s.from_node_id AS peer, n.long_name, n.short_name, s.packet_id, \
                    s.import_time_us AS time_us, s.rx_rssi AS rssi, s.rx_snr AS snr \
             FROM packet_seen s \
             LEFT JOIN node n ON n.node_id = s.from_node_id \
             WHERE s.node_id = ? AND s.import_time_us >= ? \
               AND s.hop_start > 0 AND s.hop_limit = s.hop_start AND s.rx_rssi <> 0 \
               AND s.from_node_id IS NOT NULL AND s.from_node_id <> s.node_id \
             ORDER BY s.import_time_us DESC, s.packet_id DESC LIMIT ?"
        }
        Direction::Transmitted => {
            "SELECT s.node_id AS peer, n.long_name, n.short_name, s.packet_id, \
                    s.import_time_us AS time_us, s.rx_rssi AS rssi, s.rx_snr AS snr \
             FROM packet_seen s \
             LEFT JOIN node n ON n.node_id = s.node_id \
             WHERE s.from_node_id = ? AND s.import_time_us >= ? \
               AND s.hop_start > 0 AND s.hop_limit = s.hop_start AND s.rx_rssi <> 0 \
               AND s.node_id <> s.from_node_id \
             ORDER BY s.import_time_us DESC, s.packet_id DESC LIMIT ?"
        }
    };
    sqlx::query_as(sql)
        .bind(node_id)
        .bind(since_us)
        .bind(limit)
        .fetch_all(pool)
        .await
        .context("listing direct receptions")
}

pub async fn direct_counts(
    pool: &SqlitePool,
    node_id: i64,
    direction: Direction,
    since_us: i64,
) -> Result<Vec<DirectCount>> {
    // The same receptions as direct_receptions, counted by the node on the
    // other side.
    let sql = match direction {
        Direction::Received => {
            "SELECT s.from_node_id AS peer, n.long_name, n.short_name, count(*) AS packets \
             FROM packet_seen s \
             LEFT JOIN node n ON n.node_id = s.from_node_id \
             WHERE s.node_id = ? AND s.import_time_us >= ? \
               AND s.hop_start > 0 AND s.hop_limit = s.hop_start AND s.rx_rssi <> 0 \
               AND s.from_node_id IS NOT NULL AND s.from_node_id <> s.node_id \
             GROUP BY s.from_node_id, n.long_name, n.short_name \
             ORDER BY packets DESC, peer"
        }
        Direction::Transmitted => {
            "SELECT s.node_id AS peer, n.long_name, n.short_name, count(*) AS packets \
             FROM packet_seen s \
             LEFT JOIN node n ON n.node_id = s.node_id \
             WHERE s.from_node_id = ? AND s.import_time_us >= ? \
               AND s.hop_start > 0 AND s.hop_limit = s.hop_start AND s.rx_rssi <> 0 \
               AND s.node_id <> s.from_node_id \
             GROUP BY s.node_id, n.long_name, n.short_name \
             ORDER BY packets DESC, peer"
        }
    };
    sqlx::query_as(sql)
        .bind(node_id)
        .bind(since_us)
        .fetch_all(pool)
        .await
        .context("counting direct receptions")
}

pub async fn latest_direct_counts(
    pool: &SqlitePool,
    gateway: i64,
    since_us: i64,
    until_us: i64,
    limit: i64,
) -> Result<Vec<DirectCount>> {
    // From idx_packet_seen_direct alone, whose conditions these are.
    sqlx::query_as(
        "SELECT s.from_node_id AS peer, n.long_name, n.short_name, count(*) AS packets \
         FROM (SELECT from_node_id FROM packet_seen \
               WHERE node_id = ? AND import_time_us >= ? AND import_time_us <= ? \
                 AND hop_start > 0 AND hop_limit = hop_start AND rx_rssi <> 0 \
               ORDER BY import_time_us DESC LIMIT ?) s \
         LEFT JOIN node n ON n.node_id = s.from_node_id \
         WHERE s.from_node_id IS NOT NULL \
         GROUP BY s.from_node_id, n.long_name, n.short_name \
         ORDER BY packets DESC, peer",
    )
    .bind(gateway)
    .bind(since_us)
    .bind(until_us)
    .bind(limit)
    .fetch_all(pool)
    .await
    .context("counting the latest direct receptions")
}

pub async fn latest_payloads(
    pool: &SqlitePool,
    node_id: i64,
    portnum: i64,
    limit: i64,
) -> Result<Vec<Option<Vec<u8>>>> {
    sqlx::query_scalar(
        "SELECT payload FROM packet WHERE from_node_id = ? AND portnum = ? \
         ORDER BY import_time_us DESC NULLS LAST, id DESC LIMIT ?",
    )
    .bind(node_id)
    .bind(portnum)
    .bind(limit)
    .fetch_all(pool)
    .await
    .context("reading a node's latest packets of a port")
}

pub async fn latest_hop_starts(
    pool: &SqlitePool,
    node_id: i64,
    limit: i64,
) -> Result<Vec<Option<i64>>> {
    // The sender sets the hops a packet starts with, so any gateway's word
    // for it will do: one sighting of each, not all of them.
    sqlx::query_scalar(
        "SELECT (SELECT s.hop_start FROM packet_seen s \
                 WHERE s.packet_id = p.id AND s.hop_start > 0 LIMIT 1) \
         FROM packet p WHERE p.from_node_id = ? \
         ORDER BY p.import_time_us DESC NULLS LAST, p.id DESC LIMIT ?",
    )
    .bind(node_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .context("reading the hops a node's packets started with")
}

pub async fn broadcasts_by_port(
    pool: &SqlitePool,
    node_id: i64,
    since_us: i64,
) -> Result<Vec<PortCount>> {
    sqlx::query_as(
        "SELECT portnum, count(*) AS packets FROM packet \
         WHERE from_node_id = ? AND import_time_us >= ? AND to_node_id = 4294967295 \
           AND portnum IS NOT NULL \
         GROUP BY portnum ORDER BY portnum",
    )
    .bind(node_id)
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("counting a node's broadcasts by port")
}

pub async fn nodes_sharing_key(
    pool: &SqlitePool,
    node_id: i64,
    since_us: i64,
) -> Result<Vec<Node>> {
    // By idx_node_public_key: the node's key, then the nodes that have it.
    sqlx::query_as(
        "SELECT o.id, o.node_id, o.long_name, o.short_name, o.hw_model, o.firmware, o.role, \
         o.last_lat, o.last_long, o.last_altitude, o.channel, o.is_mqtt_gateway, \
         o.first_seen_us, o.last_seen_us \
         FROM node n JOIN node o ON o.public_key = n.public_key \
         WHERE n.node_id = ? AND n.public_key IS NOT NULL AND o.public_key IS NOT NULL \
         AND o.node_id IS NOT NULL AND o.node_id <> n.node_id AND o.last_seen_us >= ? \
         ORDER BY o.last_seen_us DESC, o.node_id",
    )
    .bind(node_id)
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("listing the nodes that share a key")
}

pub async fn nodes_ending_in(pool: &SqlitePool, bytes: &[i64], since_us: i64) -> Result<Vec<Node>> {
    let mut query = QueryBuilder::new(
        "SELECT id, node_id, long_name, short_name, hw_model, firmware, role, last_lat, \
         last_long, last_altitude, channel, is_mqtt_gateway, first_seen_us, last_seen_us \
         FROM node WHERE node_id IS NOT NULL AND last_seen_us >= ",
    );
    query.push_bind(since_us).push(" AND (node_id & 255) IN (");
    let mut list = query.separated(", ");
    for byte in bytes {
        list.push_bind(*byte);
    }
    query.push(") ORDER BY last_seen_us DESC, node_id");
    query
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("listing the nodes whose id ends in a byte")
}

pub async fn relayed_counts(
    pool: &SqlitePool,
    gateways: &[i64],
    relay_node: Option<i64>,
    since_us: i64,
) -> Result<Vec<RelayedCount>> {
    // Word for word the conditions of idx_packet_seen_relayed, which answers
    // it alone.
    let mut query = QueryBuilder::new(
        "SELECT node_id AS gateway, relay_node, count(*) AS packets, \
                avg(nullif(rx_rssi, 0)) AS rssi_avg, min(nullif(rx_rssi, 0)) AS rssi_min, \
                max(nullif(rx_rssi, 0)) AS rssi_max, \
                avg(rx_snr) AS snr_avg, min(rx_snr) AS snr_min, max(rx_snr) AS snr_max \
         FROM packet_seen \
         WHERE relay_node IS NOT NULL AND hop_start > hop_limit AND node_id IN (",
    );
    let mut ids = query.separated(", ");
    for id in gateways {
        ids.push_bind(*id);
    }
    query.push(") AND import_time_us >= ").push_bind(since_us);
    if let Some(relay_node) = relay_node {
        query.push(" AND relay_node = ").push_bind(relay_node);
    }
    query.push(" GROUP BY node_id, relay_node ORDER BY packets DESC, node_id, relay_node");
    query
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("counting the packets heard through relays")
}

pub async fn last_import_us(pool: &SqlitePool) -> Result<Option<i64>> {
    sqlx::query_scalar("SELECT max(import_time_us) FROM packet")
        .fetch_one(pool)
        .await
        .context("finding the latest import")
}

pub async fn latest_job_run(pool: &SqlitePool, job: &str) -> Result<Option<JobRun>> {
    sqlx::query_as(
        "SELECT job, status, started_us, finished_us, details, error FROM job_run \
         WHERE job = ? ORDER BY started_us DESC, id DESC LIMIT 1",
    )
    .bind(job)
    .fetch_optional(pool)
    .await
    .context("reading the latest job run")
}

/// Adds a filter's conditions, each only when it is set, after a WHERE that
/// is already there, on a query whose packet table is `packet`.
///
/// The channel is asked for in any case, which no index can look up: the names
/// there are, a handful, are gone through first, jumping in the index from each
/// to the next, and the packets are then those of the names that match.
fn push_filter(query: &mut QueryBuilder<Sqlite>, filter: &PacketFilter) {
    query
        .push(" packet.import_time_us >= ")
        .push_bind(filter.since_us);
    if let Some(channel) = &filter.channel {
        query
            .push(
                " AND packet.channel IN ( \
                   WITH RECURSIVE names (name) AS ( \
                     SELECT min(channel) FROM packet \
                     UNION ALL \
                     SELECT (SELECT min(channel) FROM packet WHERE channel > names.name) \
                       FROM names WHERE names.name IS NOT NULL) \
                   SELECT name FROM names WHERE lower(name) = ",
            )
            .push_bind(channel.to_lowercase())
            .push(")");
    }
    if let Some(portnum) = filter.portnum {
        query.push(" AND packet.portnum = ").push_bind(portnum);
    }
    if let Some(to_node) = filter.to_node {
        query.push(" AND packet.to_node_id = ").push_bind(to_node);
    }
    if let Some(from_node) = filter.from_node {
        query
            .push(" AND packet.from_node_id = ")
            .push_bind(from_node);
    }
}

pub async fn packets_per_period(
    pool: &SqlitePool,
    period: Period,
    filter: &PacketFilter,
) -> Result<Vec<PeriodCount>> {
    let format = match period {
        Period::Hour => "%Y-%m-%d %H:00",
        Period::Day => "%Y-%m-%d",
    };
    let mut query = QueryBuilder::new("SELECT strftime(");
    query.push_bind(format).push(
        ", datetime(packet.import_time_us / (1000000 + 0.0), 'unixepoch')) AS period, \
             count(*) AS count FROM packet WHERE",
    );
    push_filter(&mut query, filter);
    query.push(" GROUP BY period ORDER BY period");
    query
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("counting packets per period")
}

pub async fn count_packets(pool: &SqlitePool, filter: Option<&PacketFilter>) -> Result<i64> {
    let mut query = QueryBuilder::new("SELECT count(*) FROM packet");
    if let Some(filter) = filter {
        query.push(" WHERE");
        push_filter(&mut query, filter);
    }
    query
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .context("counting packets")
}

pub async fn count_sightings(pool: &SqlitePool, of: SightingsOf<'_>) -> Result<i64> {
    let mut query = QueryBuilder::new("SELECT count(*) FROM packet_seen");
    match of {
        SightingsOf::All => {}
        SightingsOf::Packet(id) => {
            query.push(" WHERE packet_seen.packet_id = ").push_bind(id);
        }
        SightingsOf::Since(since_us) => {
            query
                .push(" WHERE packet_seen.import_time_us >= ")
                .push_bind(since_us);
        }
        SightingsOf::Packets(filter) => {
            query.push(" JOIN packet ON packet.id = packet_seen.packet_id WHERE");
            push_filter(&mut query, filter);
        }
    }
    query
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .context("counting sightings")
}

/// The traffic of each node in the window, as the `sent` and `seen` common
/// table expressions. The windows are anchored to the latest packet and the
/// latest sighting rather than to now, as in the Python version, so that a mesh
/// that has gone quiet still has a top list.
fn push_top_traffic(query: &mut QueryBuilder<Sqlite>, window_us: i64) {
    query
        .push(
            "WITH sent AS ( \
               SELECT packet.from_node_id AS node_id, count(*) AS sent FROM packet \
                WHERE packet.import_time_us >= (SELECT max(import_time_us) FROM packet) - ",
        )
        .push_bind(window_us)
        .push(
            " GROUP BY packet.from_node_id), \
             seen AS ( \
               SELECT packet_seen.from_node_id AS node_id, count(*) AS seen FROM packet_seen \
                WHERE packet_seen.import_time_us >= \
                      (SELECT max(import_time_us) FROM packet_seen) - ",
        )
        .push_bind(window_us)
        .push(" GROUP BY packet_seen.from_node_id) ");
}

fn push_top_conditions(query: &mut QueryBuilder<Sqlite>, top: &TopQuery) {
    let mut first = true;
    let mut condition = |query: &mut QueryBuilder<Sqlite>| {
        query.push(if first { " WHERE " } else { " AND " });
        first = false;
    };
    if let Some(channel) = &top.channel {
        condition(query);
        query.push("node.channel = ").push_bind(channel.clone());
    }
    if top.active {
        condition(query);
        query.push("(sent.sent IS NOT NULL OR seen.seen IS NOT NULL)");
    }
}

pub async fn top_nodes(pool: &SqlitePool, top: &TopQuery) -> Result<(i64, Vec<TopNode>)> {
    let joins = " FROM node LEFT OUTER JOIN sent ON sent.node_id = node.node_id \
                 LEFT OUTER JOIN seen ON seen.node_id = node.node_id";

    let mut list = QueryBuilder::new("");
    push_top_traffic(&mut list, top.window_us);
    list.push(
        "SELECT node.node_id, node.long_name, node.short_name, node.channel, \
         coalesce(sent.sent, 0) AS sent, coalesce(seen.seen, 0) AS seen",
    )
    .push(joins);
    push_top_conditions(&mut list, top);
    list.push(
        " ORDER BY coalesce(seen.seen, 0) DESC, coalesce(sent.sent, 0) DESC, node.node_id \
         LIMIT ",
    )
    .push_bind(top.limit)
    .push(" OFFSET ")
    .push_bind(top.offset);
    let nodes = list
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("listing the top nodes")?;

    let mut count = QueryBuilder::new("");
    push_top_traffic(&mut count, top.window_us);
    count.push("SELECT count(*)").push(joins);
    push_top_conditions(&mut count, top);
    let total = count
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .context("counting the top nodes")?;

    Ok((total, nodes))
}

/// `text` with LIKE's wildcards, and the escape itself, escaped with `/`: what
/// is searched for is the text, not a pattern.
fn like_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '/' | '%' | '_') {
            out.push('/');
        }
        out.push(c);
    }
    out
}

/// A node filter's conditions, after a WHERE already written.
fn push_node_filter(query: &mut QueryBuilder<Sqlite>, filter: &NodeFilter) {
    query.push(" node.last_seen_us IS NOT NULL");
    match filter.node_id {
        None => {}
        Some(Some(node_id)) => {
            query.push(" AND node.node_id = ").push_bind(node_id);
        }
        // Asked for by something that is not a node number: no node is that.
        Some(None) => {
            query.push(" AND 0");
        }
    }
    if let Some(role) = &filter.role {
        query
            .push(" AND node.role = ")
            .push_bind(role.to_uppercase());
    }
    for (column, value) in [
        ("channel", &filter.channel),
        ("hw_model", &filter.hw_model),
        ("firmware", &filter.firmware),
    ] {
        if let Some(value) = value {
            query
                .push(format!(" AND node.{column} = "))
                .push_bind(value.clone());
        }
    }
    if let Some(since) = filter.seen_since_us {
        query.push(" AND node.last_seen_us > ").push_bind(since);
    }
    if let Some(ids) = &filter.ids {
        if ids.is_empty() {
            query.push(" AND 0");
        } else {
            query.push(" AND node.node_id IN (");
            let mut separated = query.separated(", ");
            for id in ids {
                separated.push_bind(*id);
            }
            query.push(")");
        }
    }
    match filter.is_mqtt_gateway {
        None => {}
        Some(true) => {
            query.push(" AND node.is_mqtt_gateway IS 1");
        }
        Some(false) => {
            query.push(" AND (node.is_mqtt_gateway IS 0 OR node.is_mqtt_gateway IS NULL)");
        }
    }
    if let Some(has_position) = filter.has_position {
        query
            .push(if has_position { " AND " } else { " AND NOT " })
            .push(
                "(node.last_lat IS NOT NULL AND node.last_long IS NOT NULL \
              AND node.last_lat != 0 AND node.last_long != 0)",
            );
    }
    if let Some(search) = &filter.search {
        // Names in any case, whatever their alphabet: "παναγια" finds
        // "Παναγια", which lower() and LIKE, ASCII's only, would not.
        let name = format!("(?i){}", regex::escape(search));
        let term = like_literal(&search.to_lowercase());
        query
            .push(" AND (node.long_name REGEXP ")
            .push_bind(name.clone())
            .push(" OR node.short_name REGEXP ")
            .push_bind(name);
        for column in ["lower(node.id)", "CAST(node.node_id AS VARCHAR)"] {
            query
                .push(format!(" OR {column} LIKE '%' || "))
                .push_bind(term.clone())
                .push(" || '%' ESCAPE '/'");
        }
        query.push(")");
    }
}

pub async fn nodes(pool: &SqlitePool, node_query: &NodeQuery) -> Result<Vec<Node>> {
    let mut query = QueryBuilder::new(
        "SELECT id, node_id, long_name, short_name, hw_model, firmware, role, last_lat, \
         last_long, last_altitude, channel, is_mqtt_gateway, first_seen_us, last_seen_us \
         FROM node WHERE",
    );
    push_node_filter(&mut query, &node_query.filter);
    match node_query.sort {
        // As it always was: by short name, exactly, those without one first.
        None => query.push(" ORDER BY node.short_name ASC"),
        Some((sort, descending)) => {
            let column = if sort.is_text() {
                format!("lower(node.{})", sort.column())
            } else {
                format!("node.{}", sort.column())
            };
            let direction = if descending { "DESC" } else { "ASC" };
            query.push(format!(" ORDER BY {column} {direction} NULLS LAST"))
        }
    };
    query.push(", node.node_id ASC");
    if node_query.limit.is_some() || node_query.offset != 0 {
        query
            .push(" LIMIT ")
            .push_bind(node_query.limit.unwrap_or(-1))
            .push(" OFFSET ")
            .push_bind(node_query.offset);
    }
    query
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("listing nodes")
}

pub async fn count_nodes(pool: &SqlitePool, filter: &NodeFilter) -> Result<i64> {
    let mut query = QueryBuilder::new("SELECT count(*) FROM node WHERE");
    push_node_filter(&mut query, filter);
    query
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .context("counting nodes")
}

pub async fn node_facet(
    pool: &SqlitePool,
    field: NodeFacet,
    filter: &NodeFilter,
) -> Result<Vec<Facet>> {
    let column = field.column();
    let mut query = QueryBuilder::new(format!(
        "SELECT node.{column} AS value, count(*) AS count FROM node WHERE"
    ));
    push_node_filter(&mut query, filter);
    query.push(format!(
        " GROUP BY node.{column} ORDER BY count(*) DESC, node.{column}"
    ));
    query
        .build_query_as()
        .fetch_all(pool)
        .await
        .with_context(|| format!("counting nodes by {column}"))
}

const PACKET_COLUMNS: &str = "SELECT packet.id, packet.portnum, packet.from_node_id, \
     packet.to_node_id, packet.payload, packet.import_time_us, packet.channel, \
     sender.node_id IS NOT NULL AS from_known, sender.long_name AS from_long_name, \
     recipient.node_id IS NOT NULL AS to_known, recipient.long_name AS to_long_name \
     FROM packet \
     LEFT OUTER JOIN node AS sender ON packet.from_node_id = sender.node_id \
     LEFT OUTER JOIN node AS recipient ON packet.to_node_id = recipient.node_id";

pub async fn packet(pool: &SqlitePool, id: i64) -> Result<Option<PacketRow>> {
    let mut query = QueryBuilder::new(PACKET_COLUMNS);
    query.push(" WHERE packet.id = ").push_bind(id);
    query
        .build_query_as()
        .fetch_optional(pool)
        .await
        .context("reading a packet")
}

pub async fn packets(pool: &SqlitePool, packets: &PacketQuery) -> Result<Vec<PacketRow>> {
    let mut query = QueryBuilder::new(PACKET_COLUMNS);
    match packets.node_id {
        // From or to a node: the newest packets from it and the newest to it,
        // each read in order from its own index, and the newest of both. An OR
        // of the two read every packet the node ever sent or got to sort them,
        // which on a busy node and a cold disk takes many seconds.
        Some(node) => {
            query.push(" WHERE packet.id IN (");
            for (i, column) in ["from_node_id", "to_node_id"].into_iter().enumerate() {
                if i > 0 {
                    query.push(" UNION ");
                }
                query
                    .push("SELECT id FROM (SELECT packet.id FROM packet WHERE packet.")
                    .push(column)
                    .push(" = ")
                    .push_bind(node);
                packet_filters(&mut query, packets);
                packet_order(&mut query, packets.limit);
                query.push(")");
            }
            query.push(")");
        }
        None => {
            query.push(" WHERE 1");
        }
    }
    packet_filters(&mut query, packets);
    packet_order(&mut query, packets.limit);
    query
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("listing packets")
}

/// The conditions of a [`PacketQuery`] but its node, each after an AND.
fn packet_filters(query: &mut QueryBuilder<Sqlite>, packets: &PacketQuery) {
    if let Some(from) = packets.from_node_id {
        query.push(" AND packet.from_node_id = ").push_bind(from);
    }
    if let Some(to) = packets.to_node_id {
        query.push(" AND packet.to_node_id = ").push_bind(to);
    }
    if let Some(channel) = &packets.channel {
        query
            .push(" AND packet.channel = ")
            .push_bind(channel.clone());
    }
    if let Some(portnum) = packets.portnum {
        query.push(" AND packet.portnum = ").push_bind(portnum);
    }
    if let Some(after) = packets.after_us {
        query.push(" AND packet.import_time_us > ").push_bind(after);
    }
    if let Some(before) = packets.before_us {
        query
            .push(" AND packet.import_time_us < ")
            .push_bind(before);
    }
    if let Some(contains) = &packets.contains {
        // instr() goes through every byte; LIKE would stop at the first zero,
        // which in a protobuf is usually a few bytes in.
        query
            .push(" AND instr(lower(CAST(packet.payload AS TEXT)), ")
            .push_bind(contains.to_lowercase())
            .push(") > 0 AND (packet.portnum != 1 OR packet.to_node_id = ")
            .push_bind(crate::decode::BROADCAST)
            .push(")");
    }
}

/// Newest first, the page's worth.
fn packet_order(query: &mut QueryBuilder<Sqlite>, limit: i64) {
    query
        .push(" ORDER BY packet.import_time_us DESC, packet.id DESC LIMIT ")
        .push_bind(limit);
}

/// The packets of the text messages kept for the chat, with the same columns
/// as [`PACKET_COLUMNS`], read from `text_message` first. CROSS JOIN is how
/// SQLite is told to: left to choose, it went through every packet looking
/// each one up among the messages, when they are a small part of them.
const MESSAGE_COLUMNS: &str = "SELECT packet.id, packet.portnum, packet.from_node_id, \
     packet.to_node_id, packet.payload, packet.import_time_us, packet.channel, \
     sender.node_id IS NOT NULL AS from_known, sender.long_name AS from_long_name, \
     recipient.node_id IS NOT NULL AS to_known, recipient.long_name AS to_long_name \
     FROM text_message \
     CROSS JOIN packet ON packet.id = text_message.packet_id \
     LEFT OUTER JOIN node AS sender ON packet.from_node_id = sender.node_id \
     LEFT OUTER JOIN node AS recipient ON packet.to_node_id = recipient.node_id";

/// The shortest search the trigram index can answer: a shorter one is looked
/// for in every text instead.
const TRIGRAM: usize = 3;

pub async fn messages(pool: &SqlitePool, messages: &MessageQuery) -> Result<Vec<PacketRow>> {
    let mut query = QueryBuilder::new(MESSAGE_COLUMNS);
    query.push(" WHERE 1");
    if let Some(channel) = &messages.channel {
        query
            .push(" AND text_message.channel = ")
            .push_bind(channel.clone());
    }
    if let Some(after) = messages.after_us {
        query
            .push(" AND text_message.import_time_us > ")
            .push_bind(after);
    }
    if let Some(before) = messages.before_us {
        query
            .push(" AND text_message.import_time_us < ")
            .push_bind(before);
    }
    if let Some(search) = &messages.search {
        // Literally and in any alphabet's case, as the node names are searched.
        let pattern = format!("(?i){}", regex::escape(search));
        if search.chars().count() >= TRIGRAM {
            // A phrase, quoted, which the trigram index finds anywhere in a
            // text, ignoring case.
            let phrase = format!("\"{}\"", search.replace('"', "\"\""));
            query
                .push(
                    " AND (text_message.packet_id IN \
                     (SELECT rowid FROM text_message_fts WHERE text_message_fts MATCH ",
                )
                .push_bind(phrase)
                .push(")");
        } else {
            query
                .push(" AND (text_message.text REGEXP ")
                .push_bind(pattern.clone());
        }
        query
            .push(
                " OR text_message.from_node_id IN \
                 (SELECT node_id FROM node WHERE long_name REGEXP ",
            )
            .push_bind(pattern.clone())
            .push(" OR short_name REGEXP ")
            .push_bind(pattern)
            .push("))");
    }
    query
        .push(" ORDER BY text_message.import_time_us DESC, text_message.packet_id DESC LIMIT ")
        .push_bind(messages.limit);
    query
        .build_query_as()
        .fetch_all(pool)
        .await
        .context("listing text messages")
}

pub async fn traceroutes(
    pool: &SqlitePool,
    packet_id: i64,
    limit: i64,
) -> Result<Vec<TracerouteRow>> {
    sqlx::query_as(
        "SELECT gateway_node_id, done, route, import_time_us FROM traceroute \
         WHERE packet_id = ? ORDER BY import_time_us, id LIMIT ?",
    )
    .bind(packet_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .context("listing a packet's traceroutes")
}

pub async fn traceroutes_since(pool: &SqlitePool, since_us: i64) -> Result<Vec<TracerouteHop>> {
    sqlx::query_as(
        "SELECT traceroute.packet_id, packet.payload, traceroute.gateway_node_id, traceroute.done, \
                traceroute.route, packet.id IS NOT NULL AS has_packet, packet.from_node_id, \
                packet.to_node_id \
         FROM traceroute LEFT OUTER JOIN packet ON packet.id = traceroute.packet_id \
         WHERE traceroute.import_time_us > ? ORDER BY traceroute.import_time_us, traceroute.id",
    )
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("listing the latest traceroutes")
}

pub async fn node(pool: &SqlitePool, node_id: i64) -> Result<Option<Node>> {
    sqlx::query_as(
        "SELECT id, node_id, long_name, short_name, hw_model, firmware, role, last_lat, \
         last_long, last_altitude, channel, is_mqtt_gateway, first_seen_us, last_seen_us \
         FROM node WHERE node_id = ?",
    )
    .bind(node_id)
    .fetch_optional(pool)
    .await
    .context("reading a node")
}

pub async fn nodeinfo_payloads(
    pool: &SqlitePool,
    node_id: i64,
    limit: i64,
) -> Result<Vec<Option<Vec<u8>>>> {
    sqlx::query_scalar(
        "SELECT payload FROM packet WHERE from_node_id = ? AND portnum = 4 \
         ORDER BY import_time_us DESC NULLS LAST, id DESC LIMIT ?",
    )
    .bind(node_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .context("reading a node's node info")
}

pub async fn stored_precisions(pool: &SqlitePool, node_ids: &[i64]) -> Result<Vec<(i64, i64)>> {
    let mut rows = Vec::new();
    for chunk in node_ids.chunks(500) {
        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT node_id, position_precision FROM node \
             WHERE position_precision IS NOT NULL AND node_id IN (",
        );
        let mut ids = query.separated(", ");
        for id in chunk {
            ids.push_bind(id);
        }
        query.push(")");
        rows.extend(
            query
                .build_query_as::<(i64, i64)>()
                .fetch_all(pool)
                .await
                .context("reading the nodes' position precisions")?,
        );
    }
    Ok(rows)
}

/// For each of these nodes, its latest position packet and its latest map
/// report, each a lookup on the sender, port and time index: the node, the
/// port, the time and the stored packet. By rowid, which the index holds,
/// rather than by id, which is not the rowid and would take another index to
/// find each packet by.
pub async fn latest_positions(
    pool: &SqlitePool,
    node_ids: &[i64],
) -> Result<Vec<(i64, i64, Option<i64>, Option<Vec<u8>>)>> {
    let mut rows = Vec::new();
    // Well under SQLite's limit on bound values.
    for chunk in node_ids.chunks(500) {
        let mut query = QueryBuilder::<Sqlite>::new(
            "SELECT node.node_id, packet.portnum, packet.import_time_us, packet.payload \
             FROM node JOIN packet ON packet.rowid IN (\
               (SELECT rowid FROM packet WHERE from_node_id = node.node_id AND portnum = 3 \
                ORDER BY import_time_us DESC LIMIT 1), \
               (SELECT rowid FROM packet WHERE from_node_id = node.node_id AND portnum = 73 \
                ORDER BY import_time_us DESC LIMIT 1)) \
             WHERE node.node_id IN (",
        );
        let mut ids = query.separated(", ");
        for id in chunk {
            ids.push_bind(id);
        }
        query.push(")");
        rows.extend(
            query
                .build_query_as::<(i64, i64, Option<i64>, Option<Vec<u8>>)>()
                .fetch_all(pool)
                .await
                .context("reading the nodes' latest positions")?,
        );
    }
    Ok(rows)
}

/// The telemetry packets heard since a time, the latest first: the sender and
/// the stored packet.
pub async fn telemetry_since(
    pool: &SqlitePool,
    since_us: i64,
) -> Result<Vec<(Option<i64>, Option<Vec<u8>>)>> {
    sqlx::query_as(
        "SELECT from_node_id, payload FROM packet \
         WHERE portnum = 67 AND import_time_us > ? ORDER BY import_time_us DESC, id DESC",
    )
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("reading the latest telemetry")
}

/// The packets imported since a time, but for map reports, which go to the
/// broker rather than over the mesh, counted by channel and by whether they
/// went to everyone: the channel, the broadcast flag and the count.
pub async fn packets_by_channel(
    pool: &SqlitePool,
    since_us: i64,
) -> Result<Vec<(Option<String>, bool, i64)>> {
    sqlx::query_as(
        "SELECT channel, coalesce(to_node_id = ?, 0) AS broadcast, count(*) FROM packet \
         WHERE import_time_us >= ? AND portnum IS NOT 73 \
         GROUP BY channel, broadcast ORDER BY channel, broadcast",
    )
    .bind(crate::decode::BROADCAST)
    .bind(since_us)
    .fetch_all(pool)
    .await
    .context("counting packets by channel")
}
