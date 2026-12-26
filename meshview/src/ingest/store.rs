// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Óscar García Amor <ogarcia@connectical.com>

//! What becomes of a packet once it has been opened: the rows it adds and the
//! nodes it updates.
//!
//! This follows the Python Meshview's `mqtt_store.process_envelope` closely,
//! quirks included, because the point of this stage of the port is that both
//! write the same database from the same traffic. Where the Python version does
//! something odd it is kept and said so, to be changed deliberately later rather
//! than by accident now.

use super::opened::Opened;
use crate::db::Pool;
use crate::db::write::{self, Arg, Tx};
use crate::decode::{self, BROADCAST};
use anyhow::{Context, Result};
use meshview_proto::meshtastic::config::device_config::Role;
use meshview_proto::meshtastic::mesh_packet::PayloadVariant;
use meshview_proto::meshtastic::{
    Data, HardwareModel, MapReport, MeshPacket, PortNum, Position, User,
};
use meshview_proto::wire;
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::warn;

/// The largest envelope stored. The largest MeshPacket the firmware can encode is
/// 381 bytes, and whatever is accepted here is stored and later sent to every
/// browser, so a message no node could have produced is not stored at all.
const MAX_ENVELOPE_BYTES: usize = 1024;

/// The longest topic stored, in characters, for the same reason.
const MAX_TOPIC_CHARS: usize = 256;

/// What map reports are recorded as being sent to: they go to the broker, not to
/// any node.
const MQTT_DIRECT_NODE_ID: i64 = 1;

/// The name a node gets when the one it sent is empty or has control characters
/// in it.
const UNKNOWN_NODE_NAME: &str = "unknown name";

/// The length of a Meshtastic public key.
const PUBLIC_KEY_LEN: usize = 32;

/// The number a topic is stored under, giving it one if it is new.
async fn store_topic(tx: &mut Tx<'_>, topic: &str) -> Result<i64> {
    tx.execute(
        "INSERT INTO topic (name) VALUES (?) ON CONFLICT (name) DO NOTHING",
        &[Arg::Text(topic)],
    )
    .await
    .context("storing the topic")?;
    tx.integer(
        "SELECT CAST(id AS BIGINT) FROM topic WHERE name = ?",
        &[Arg::Text(topic)],
    )
    .await
    .context("looking the topic up")?
    .context("the topic just stored is not there")
}

/// What happened to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Stored, with everything it implies.
    Stored,
    /// Too large to be a real packet; nothing stored.
    Oversized,
    /// A packet with no id that is not a map report: there is nothing to store
    /// it under. A map report in it may still have updated its node.
    NoPacketId,
    /// The packet was stored, but the gateway that relayed it did not say who it
    /// was, so not that it was seen.
    NoGateway,
    /// Node info naming a node by an id that is not one. Packet and sighting were
    /// stored; the node was not touched.
    BadNodeInfo,
    /// Not decoded, which the reader should have made sure of.
    NotDecoded,
}

/// The writer, and what it remembers between messages.
pub struct Store {
    pool: Pool,
    /// Gateways already marked as such, so the mark is written once per process
    /// rather than once per packet.
    gateways: HashSet<i64>,
    /// The number each topic is stored under, so that it is looked for once per
    /// process rather than once per packet.
    topics: HashMap<String, i64>,
}

impl Store {
    /// Takes the writer pool, and loads the gateways already marked.
    pub async fn new(pool: impl Into<Pool>) -> Result<Self> {
        let pool = pool.into();
        let gateways = write::integers(
            &pool,
            "SELECT node_id FROM node WHERE is_mqtt_gateway IS TRUE AND node_id IS NOT NULL",
            &[],
        )
        .await
        .context("loading the known gateways")?;

        Ok(Self {
            pool,
            gateways: gateways.into_iter().collect(),
            topics: HashMap::new(),
        })
    }

    /// Stores one opened message that arrived on `topic`.
    pub async fn process(&mut self, topic: &str, opened: &Opened) -> Result<Outcome> {
        let envelope = &opened.envelope;
        let packet = opened.packet();
        let Some(PayloadVariant::Decoded(data)) = &packet.payload_variant else {
            return Ok(Outcome::NotDecoded);
        };

        let size = opened.size;
        let topic_chars = topic.chars().count();
        if size > MAX_ENVELOPE_BYTES || topic_chars > MAX_TOPIC_CHARS {
            // Sizes only: the content is whatever the sender chose.
            warn!(
                "Skipping oversized MQTT message: {size} bytes, topic of {topic_chars} characters"
            );
            return Ok(Outcome::Oversized);
        }

        // A map report updates its node in a transaction of its own, before and
        // whatever becomes of the packet, as in the Python version.
        if data.portnum == PortNum::MapReportApp as i32 {
            self.map_report(packet, data, &envelope.channel_id).await?;
        }

        let Some(packet_id) = storage_packet_id(packet, data) else {
            return Ok(Outcome::NoPacketId);
        };

        let mut tx = write::begin(&self.pool).await?;
        let imported_us = now_us();
        let to_node_id = storage_to_node_id(packet, data);

        let new_packet = tx
            .execute(
                "INSERT INTO packet \
                 (id, portnum, from_node_id, to_node_id, payload, import_time_us, channel) \
                 VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT (id) DO NOTHING",
                &[
                    Arg::Int(packet_id),
                    Arg::Int(i64::from(data.portnum)),
                    Arg::Int(i64::from(packet.from)),
                    Arg::Int(to_node_id),
                    Arg::Bytes(&opened.packet_bytes),
                    Arg::Int(imported_us),
                    Arg::Text(&envelope.channel_id),
                ],
            )
            .await
            .context("storing the packet")?
            > 0;

        // A text message sent to everyone, as the pages show it, for the chat
        // to filter and search; not one sent to one node, which says nothing
        // but who wrote to whom, nor one the pages leave out.
        if new_packet && data.portnum == PortNum::TextMessageApp as i32 && to_node_id == BROADCAST {
            let shown = decode::show(Some(&opened.packet_bytes), Some(1), Some(to_node_id));
            let text = decode::python_strip(&shown.text);
            if !text.is_empty() && !decode::is_sequence_only(text) {
                tx.execute(
                    "INSERT INTO text_message \
                     (packet_id, import_time_us, channel, from_node_id, text) \
                     VALUES (?, ?, ?, ?, ?) ON CONFLICT (packet_id) DO NOTHING",
                    &[
                        Arg::Int(packet_id),
                        Arg::Int(imported_us),
                        Arg::Text(&envelope.channel_id),
                        Arg::Int(i64::from(packet.from)),
                        Arg::Text(text),
                    ],
                )
                .await
                .context("storing the text message")?;
            }
        }

        // Whatever a node sends, a traceroute's answer or its telemetry, it is
        // heard, and not only when it tells its name or position, as in the
        // Python version. Once per packet, however many gateways report it,
        // and only for a node already known: a sender is no reason for a row.
        if new_packet {
            tx.execute(
                "UPDATE node SET last_seen_us = ? WHERE node_id = ?",
                &[Arg::Int(now_us()), Arg::Int(i64::from(packet.from))],
            )
            .await
            .context("marking the sender as heard")?;
        }

        let Some(gateway) = parse_node_id(&envelope.gateway_id) else {
            // Most likely a misconfigured publisher.
            warn!(
                "Skipping PacketSeen entry: missing or malformed gateway_id {:?}",
                envelope.gateway_id
            );
            tx.commit().await?;
            return Ok(Outcome::NoGateway);
        };

        // Marked once per process, and remembered even if the node does not
        // exist yet, in which case nothing is marked until the next start loads
        // the cache from the database again. The Python version's behaviour.
        if self.gateways.insert(gateway) {
            tx.execute(
                "UPDATE node SET is_mqtt_gateway = TRUE WHERE node_id = ?",
                &[Arg::Int(gateway)],
            )
            .await
            .context("marking the gateway")?;
        }

        let known_topic = self.topics.get(topic).copied();
        let topic_id = match known_topic {
            Some(id) => id,
            None => store_topic(&mut tx, topic).await?,
        };

        // Whether this gateway's report of the packet is new: a repeated one,
        // such as a bridge's echo or a gateway sending it again, adds nothing.
        let new_sighting = tx
            .execute(
                "INSERT INTO packet_seen \
                 (packet_id, node_id, channel, rx_time, rx_snr, rx_rssi, hop_limit, hop_start, \
                  topic_id, import_time_us, relay_node, from_node_id) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (packet_id, node_id, rx_time) DO NOTHING",
                &[
                    Arg::Int(packet_id),
                    Arg::Int(gateway),
                    Arg::Text(&envelope.channel_id),
                    Arg::Int(i64::from(packet.rx_time.unwrap_or(0))),
                    // Not finite is not a reading, and JSON could not carry it anyway.
                    Arg::OptReal(
                        packet
                            .rx_snr
                            .is_finite()
                            .then_some(f64::from(packet.rx_snr)),
                    ),
                    Arg::Int(i64::from(packet.rx_rssi.unwrap_or(0))),
                    Arg::Int(i64::from(packet.hop_limit)),
                    Arg::Int(i64::from(packet.hop_start)),
                    Arg::Int(topic_id),
                    Arg::Int(now_us()),
                    Arg::OptInt(relay_node(packet)),
                    Arg::Int(i64::from(packet.from)),
                ],
            )
            .await
            .context("storing the sighting")?
            > 0;

        let mut outcome = Outcome::Stored;

        if data.portnum == PortNum::NodeinfoApp as i32
            && let Some(user) = wire::decode::<User>("meshtastic.User", &data.payload)
            && !user.id.is_empty()
        {
            match parse_node_id(&user.id) {
                Some(node_id) => {
                    let broadcast = i64::from(packet.to) == BROADCAST;
                    node_info(&mut tx, &user, node_id, &envelope.channel_id, broadcast).await?
                }
                None => {
                    warn!(
                        "Skipping NODEINFO_APP packet {}: unable to determine node_id",
                        packet.id
                    );
                    outcome = Outcome::BadNodeInfo;
                }
            }
        }

        if data.portnum == PortNum::PositionApp as i32
            && let Some(position) = wire::decode::<Position>("meshtastic.Position", &data.payload)
        {
            let (lat, lon) = (
                position.latitude_i.unwrap_or(0),
                position.longitude_i.unwrap_or(0),
            );
            if has_valid_location(lat, lon) {
                let node_id = i64::from(packet.from);
                ensure_node_exists(&mut tx, node_id, &envelope.channel_id).await?;
                tx.execute(
                    "UPDATE node SET last_lat = ?, last_long = ?, \
                     last_altitude = COALESCE(?, last_altitude), last_seen_us = ?, \
                     first_seen_us = COALESCE(first_seen_us, ?) WHERE node_id = ?",
                    &[
                        Arg::Int(i64::from(lat)),
                        Arg::Int(i64::from(lon)),
                        Arg::OptInt(position.altitude.map(i64::from)),
                        Arg::Int(now_us()),
                        Arg::Int(now_us()),
                        Arg::Int(node_id),
                    ],
                )
                .await
                .context("storing the position")?;
            }
        }

        // The precision of every position, located or not, as the node's
        // latest: 0 when it says none, or cannot be read.
        if data.portnum == PortNum::PositionApp as i32 {
            let precision = wire::decode::<Position>("meshtastic.Position", &data.payload)
                .and_then(|position| decode::precision_bits(position.precision_bits))
                .unwrap_or(0);
            tx.execute(
                "UPDATE node SET position_precision = ? WHERE node_id = ?",
                &[
                    Arg::Int(i64::from(precision)),
                    Arg::Int(i64::from(packet.from)),
                ],
            )
            .await
            .context("storing the position's precision")?;
        }

        // One row per gateway that heard it, under the packet's own id; the
        // Python version added one for every repeated report as well.
        if new_sighting && data.portnum == PortNum::TracerouteApp as i32 {
            tx.execute(
                "INSERT INTO traceroute \
                 (packet_id, route, done, gateway_node_id, import_time_us) \
                 VALUES (?, ?, ?, ?, ?)",
                &[
                    Arg::Int(i64::from(packet.id)),
                    Arg::Bytes(&data.payload),
                    Arg::Bool(!data.want_response),
                    Arg::Int(gateway),
                    Arg::Int(now_us()),
                ],
            )
            .await
            .context("storing the traceroute")?;
        }

        tx.commit().await?;
        // Only now: had it been undone, its number could go to another topic.
        if known_topic.is_none() {
            self.topics.insert(topic.to_owned(), topic_id);
        }
        Ok(outcome)
    }

    /// A map report: the node as it describes itself to the broker.
    async fn map_report(&self, packet: &MeshPacket, data: &Data, channel: &str) -> Result<()> {
        let Some(report) = wire::decode::<MapReport>("meshtastic.MapReport", &data.payload) else {
            warn!("Error processing MAP_REPORT_APP: not a map report");
            return Ok(());
        };

        let node_id = i64::from(packet.from);
        let now = now_us();
        let located = has_valid_location(report.latitude_i, report.longitude_i);
        let (lat, lon) = if located {
            (
                Some(i64::from(report.latitude_i)),
                Some(i64::from(report.longitude_i)),
            )
        } else {
            (None, None)
        };
        // A map report has no way to say it has no altitude, so 0 is taken to
        // mean exactly that.
        let altitude = (located && report.altitude != 0).then_some(i64::from(report.altitude));
        let hw_model = hw_model_name(report.hw_model);
        let role = role_name(report.role);
        let precision = i64::from(decode::precision_bits(report.position_precision).unwrap_or(0));

        let mut tx = write::begin(&self.pool).await?;

        // Names as they come, unlike node info: the Python version does not
        // clean these.
        let updated = tx
            .execute(
                "UPDATE node SET long_name = ?, short_name = ?, hw_model = ?, role = ?, \
                 channel = CASE WHEN channel IS NULL OR channel = '' THEN ? ELSE channel END, \
                 last_lat = COALESCE(?, last_lat), last_long = COALESCE(?, last_long), \
                 last_altitude = COALESCE(?, last_altitude), position_precision = ?, \
                 firmware = ?, last_seen_us = ?, \
                 first_seen_us = COALESCE(first_seen_us, ?) WHERE node_id = ?",
                &[
                    Arg::Text(&report.long_name),
                    Arg::Text(&report.short_name),
                    Arg::Text(&hw_model),
                    Arg::Text(&role),
                    Arg::Text(channel),
                    Arg::OptInt(lat),
                    Arg::OptInt(lon),
                    Arg::OptInt(altitude),
                    Arg::Int(precision),
                    Arg::Text(&report.firmware_version),
                    Arg::Int(now),
                    Arg::Int(now),
                    Arg::Int(node_id),
                ],
            )
            .await
            .context("updating a node from its map report")?;

        if updated == 0 {
            tx.execute(
                "INSERT INTO node \
                 (id, node_id, long_name, short_name, hw_model, role, channel, firmware, \
                  first_seen_us, last_seen_us, last_lat, last_long, last_altitude, \
                  position_precision) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    Arg::Text(&node_user_id(node_id)),
                    Arg::Int(node_id),
                    Arg::Text(&report.long_name),
                    Arg::Text(&report.short_name),
                    Arg::Text(&hw_model),
                    Arg::Text(&role),
                    Arg::Text(channel),
                    Arg::Text(&report.firmware_version),
                    Arg::Int(now),
                    Arg::Int(now),
                    Arg::OptInt(lat),
                    Arg::OptInt(lon),
                    Arg::OptInt(altitude),
                    Arg::Int(precision),
                ],
            )
            .await
            .context("adding a node from its map report")?;
        }

        tx.commit().await?;
        Ok(())
    }
}

/// Node info: the node as it describes itself on the mesh.
///
/// A node broadcasts it on its primary channel only, but sends it as well to a
/// node it has just found, on whichever channel reaches that one: such a node
/// info only gives the node a channel when it has none yet.
async fn node_info(
    tx: &mut Tx<'_>,
    user: &User,
    node_id: i64,
    channel: &str,
    broadcast: bool,
) -> Result<()> {
    let now = now_us();
    let long_name = normalize_node_name(&user.long_name);
    let short_name = normalize_node_name(&user.short_name);
    let hw_model = hw_model_name(user.hw_model);
    let role = role_name(user.role);
    // Only a whole key; a node info without one leaves the one known.
    let public_key =
        (user.public_key.len() == PUBLIC_KEY_LEN).then_some(user.public_key.as_slice());

    // By the id as the node spells it first, and failing that by number: the
    // same node may already be stored under a differently spelled id, such as
    // "!00abcd" and "!abcd", and node_id is unique.
    for column in ["id", "node_id"] {
        let sql = match column {
            "id" => {
                "UPDATE node SET node_id = ?, long_name = ?, short_name = ?, hw_model = ?, \
                 role = ?, \
                 channel = CASE WHEN ? OR channel IS NULL OR channel = '' THEN ? \
                                ELSE channel END, \
                 public_key = COALESCE(?, public_key), \
                 last_seen_us = ?, first_seen_us = COALESCE(first_seen_us, ?) WHERE id = ?"
            }
            _ => {
                "UPDATE node SET node_id = ?, long_name = ?, short_name = ?, hw_model = ?, \
                 role = ?, \
                 channel = CASE WHEN ? OR channel IS NULL OR channel = '' THEN ? \
                                ELSE channel END, \
                 public_key = COALESCE(?, public_key), \
                 last_seen_us = ?, first_seen_us = COALESCE(first_seen_us, ?) WHERE node_id = ?"
            }
        };
        let key = if column == "id" {
            Arg::Text(&user.id)
        } else {
            Arg::Int(node_id)
        };
        let updated = tx
            .execute(
                sql,
                &[
                    Arg::Int(node_id),
                    Arg::Text(&long_name),
                    Arg::Text(&short_name),
                    Arg::Text(&hw_model),
                    Arg::Text(&role),
                    Arg::Bool(broadcast),
                    Arg::Text(channel),
                    Arg::OptBytes(public_key),
                    Arg::Int(now),
                    Arg::Int(now),
                    key,
                ],
            )
            .await
            .context("updating a node from its node info")?;
        if updated > 0 {
            return Ok(());
        }
    }

    tx.execute(
        "INSERT INTO node \
         (id, node_id, long_name, short_name, hw_model, role, channel, public_key, \
          first_seen_us, last_seen_us) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            Arg::Text(&user.id),
            Arg::Int(node_id),
            Arg::Text(&long_name),
            Arg::Text(&short_name),
            Arg::Text(&hw_model),
            Arg::Text(&role),
            Arg::Text(channel),
            Arg::OptBytes(public_key),
            Arg::Int(now),
            Arg::Int(now),
        ],
    )
    .await
    .context("adding a node from its node info")?;

    Ok(())
}

/// Makes sure there is a row for a node about to be given a position, with a
/// placeholder name if this is the first that is heard of it.
async fn ensure_node_exists(tx: &mut Tx<'_>, node_id: i64, channel: &str) -> Result<()> {
    let now = now_us();
    let updated = tx
        .execute(
            "UPDATE node SET last_seen_us = ?, first_seen_us = COALESCE(first_seen_us, ?), \
             channel = CASE WHEN ? <> '' AND (channel IS NULL OR channel = '') THEN ? \
                            ELSE channel END \
             WHERE node_id = ?",
            &[
                Arg::Int(now),
                Arg::Int(now),
                Arg::Text(channel),
                Arg::Text(channel),
                Arg::Int(node_id),
            ],
        )
        .await
        .context("touching a node")?;

    if updated == 0 {
        let id = node_user_id(node_id);
        let short_name = &id[id.len() - 4..];
        tx.execute(
            "INSERT INTO node \
             (id, node_id, long_name, short_name, channel, first_seen_us, last_seen_us) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                Arg::Text(&id),
                Arg::Int(node_id),
                Arg::Text(&node_id.to_string()),
                Arg::Text(short_name),
                Arg::Text(channel),
                Arg::Int(now),
                Arg::Int(now),
            ],
        )
        .await
        .context("adding a node first heard of through its position")?;
    }

    Ok(())
}

/// The id a packet is stored under.
///
/// Its own, normally. A map report may have none, and gets a negative one made
/// of the time and the sender, which cannot collide with a real id and keeps
/// every report rather than only the first.
fn storage_packet_id(packet: &MeshPacket, data: &Data) -> Option<i64> {
    if packet.id != 0 {
        return Some(i64::from(packet.id));
    }
    if data.portnum != PortNum::MapReportApp as i32 {
        return None;
    }
    let from = i64::from(packet.from) & 0x7ff;
    Some(-(now_us() * 2048 + from))
}

/// The last byte of the id of the node the gateway heard the packet from, or
/// none when the firmware did not say.
///
/// Only that byte means anything, and the firmware keeps 0 for not knowing,
/// so a relay whose id ends in 0 cannot be told apart from no relay at all.
fn relay_node(packet: &MeshPacket) -> Option<i64> {
    let byte = packet.relay_node & 0xff;
    (byte != 0).then_some(i64::from(byte))
}

fn storage_to_node_id(packet: &MeshPacket, data: &Data) -> i64 {
    if data.portnum == PortNum::MapReportApp as i32 {
        MQTT_DIRECT_NODE_ID
    } else {
        i64::from(packet.to)
    }
}

/// A `!deadbeef` style id as a number, or none when it is not one.
///
/// Gateway and user ids arrive over MQTT and are not to be trusted. Up to 16 hex
/// digits are accepted, which is more lenient than Meshtastic needs, as long as
/// the result fits the database's signed 64 bit columns. Like the Python regular
/// expression it replaces, a single trailing newline is tolerated.
pub fn parse_node_id(value: &str) -> Option<i64> {
    let value = value.strip_suffix('\n').unwrap_or(value);
    let digits = value.strip_prefix('!')?;
    if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let id = u64::from_str_radix(digits, 16).ok()?;
    i64::try_from(id).ok()
}

/// Whether a position is anywhere: the box within one degree of (0, 0) is where
/// devices without a fix say they are. Coordinates are in 1e-7 degrees.
fn has_valid_location(lat: i32, lon: i32) -> bool {
    lat.unsigned_abs() > 10_000_000 || lon.unsigned_abs() > 10_000_000
}

fn node_user_id(node_id: i64) -> String {
    format!("!{node_id:08x}")
}

/// A node's name with the surrounding space trimmed, or the placeholder when
/// nothing is left or what is left has control characters in it.
///
/// Trimmed as Python's `str.strip` trims, which counts the four ASCII
/// separators (0x1c to 0x1f) as space where Rust does not.
fn normalize_node_name(name: &str) -> String {
    let name = name.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c));
    if name.is_empty() || name.chars().any(|c| c <= '\x1f' || c == '\x7f') {
        UNKNOWN_NODE_NAME.to_string()
    } else {
        name.to_string()
    }
}

/// An enum value's name, or `unknown(N)` for one these protobufs do not know,
/// which a newer firmware or a forged packet can send.
fn hw_model_name(value: i32) -> String {
    HardwareModel::try_from(value)
        .map(|model| model.as_str_name().to_string())
        .unwrap_or_else(|_| format!("unknown({value})"))
}

fn role_name(value: i32) -> String {
    Role::try_from(value)
        .map(|role| role.as_str_name().to_string())
        .unwrap_or_else(|_| format!("unknown({value})"))
}

/// Now, in microseconds since the epoch, which is how every time is stored.
fn now_us() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_micros()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_ids_parse_as_python_parses_them() {
        assert_eq!(parse_node_id("!deadbeef"), Some(0xdead_beef));
        assert_eq!(parse_node_id("!ABCD"), Some(0xabcd));
        assert_eq!(parse_node_id("!abcd\n"), Some(0xabcd));
        assert_eq!(parse_node_id("!7fffffffffffffff"), Some(i64::MAX));
        assert_eq!(parse_node_id("!8000000000000000"), None);
        assert_eq!(parse_node_id("!12345678901234567"), None);
        assert_eq!(parse_node_id("deadbeef"), None);
        assert_eq!(parse_node_id("!"), None);
        assert_eq!(parse_node_id("!+abc"), None);
        assert_eq!(parse_node_id(""), None);
    }

    #[test]
    fn names_are_cleaned_as_python_cleans_them() {
        assert_eq!(normalize_node_name("  Ana  "), "Ana");
        assert_eq!(normalize_node_name("\x1fAna\x1c"), "Ana");
        assert_eq!(normalize_node_name("A\x07na"), UNKNOWN_NODE_NAME);
        assert_eq!(normalize_node_name("   "), UNKNOWN_NODE_NAME);
        assert_eq!(normalize_node_name("Ñandú 📡"), "Ñandú 📡");
    }

    #[test]
    fn enum_names_survive_values_from_the_future() {
        assert_eq!(hw_model_name(HardwareModel::HeltecV3 as i32), "HELTEC_V3");
        assert_eq!(role_name(Role::Router as i32), "ROUTER");
        assert_eq!(hw_model_name(99_999), "unknown(99999)");
    }

    #[test]
    fn the_null_island_box_is_nowhere() {
        assert!(!has_valid_location(0, 0));
        assert!(!has_valid_location(9_999_999, -10_000_000));
        assert!(has_valid_location(423_000_000, -86_000_000));
        assert!(has_valid_location(i32::MIN, 0));
    }
}
