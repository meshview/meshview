-- From here on the database belongs to Meshview, as in SQLite: what the Python
-- version kept for itself goes, and what Meshview keeps for itself arrives.
--
-- alembic_version is where Alembic remembered its revision, migration_status was
-- how the Python writer told the Python reader to wait during a migration, and
-- example is a table an example migration added to every Python database and
-- nothing ever used. Dropping alembic_version also stops the Python version from
-- running its migrations over a schema it no longer owns.
--
-- There is no way back to the Python version from here, unlike in SQLite: try
-- Meshview on a copy restored from a backup, beside the Python instance, first.
DROP TABLE IF EXISTS alembic_version;
DROP TABLE IF EXISTS migration_status;
DROP TABLE IF EXISTS example;

-- The topics the sightings arrived on, each once, and in a sighting the number
-- of its own, and who sent its packet; see the SQLite migration of the same
-- number. Both are filled by changing the columns' types, which writes the
-- table once, where an UPDATE would leave every row twice; the functions are
-- there because USING takes no subquery.
CREATE TABLE topic (
	id SERIAL NOT NULL,
	name VARCHAR NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (name)
);
INSERT INTO topic (name) SELECT DISTINCT topic FROM packet_seen WHERE topic IS NOT NULL;
CREATE FUNCTION pg_temp.topic_number(VARCHAR) RETURNS INTEGER LANGUAGE sql
	AS 'SELECT id FROM topic WHERE name = $1';
CREATE FUNCTION pg_temp.packet_sender(BIGINT) RETURNS BIGINT LANGUAGE sql
	AS 'SELECT from_node_id FROM packet WHERE id = $1';
ALTER TABLE packet_seen ADD COLUMN from_node_id BIGINT;
ALTER TABLE packet_seen
	ALTER COLUMN topic TYPE INTEGER USING pg_temp.topic_number(topic),
	ALTER COLUMN from_node_id TYPE BIGINT USING pg_temp.packet_sender(packet_id);
ALTER TABLE packet_seen RENAME COLUMN topic TO topic_id;
DROP FUNCTION pg_temp.topic_number(VARCHAR);
DROP FUNCTION pg_temp.packet_sender(BIGINT);

-- The Python models declared this index, but no migration ever created it.
-- Looking a traceroute up by its packet is what the traceroute page does.
CREATE INDEX IF NOT EXISTS idx_traceroute_packet_id ON traceroute (packet_id);

-- The packets to a node and those of a port in a recent window, each read by
-- its window alone; see the SQLite migration of the same number. The indexes on
-- a node alone go.
CREATE INDEX IF NOT EXISTS idx_packet_to_node_time_us ON packet (to_node_id, import_time_us DESC, portnum);
CREATE INDEX IF NOT EXISTS idx_packet_portnum_time_us ON packet (portnum, import_time_us DESC);
DROP INDEX IF EXISTS idx_packet_seen_node_id;
DROP INDEX IF EXISTS idx_packet_to_node_id;
DROP INDEX IF EXISTS idx_packet_from_node_id;

-- Two Python indexes that repeat the start of packet_seen's primary key and
-- node's UNIQUE (node_id); see the SQLite migration of the same number.
DROP INDEX IF EXISTS idx_packet_seen_packet_id;
DROP INDEX IF EXISTS idx_node_node_id;

-- The packets of a channel, newest first; see the SQLite migration of the
-- same number. The one the Python version added after 4.0 has the channel and
-- the time only, and is made again.
DROP INDEX IF EXISTS idx_packet_channel_time_us;
CREATE INDEX idx_packet_channel_time_us ON packet (channel, import_time_us DESC, portnum, to_node_id);

-- Only the direct receptions, with what is shown of them; see the SQLite
-- migration of the same number.
CREATE INDEX IF NOT EXISTS idx_packet_seen_direct
	ON packet_seen (node_id, import_time_us DESC, from_node_id, packet_id, rx_rssi, rx_snr)
	WHERE hop_start > 0 AND hop_limit = hop_start AND rx_rssi <> 0;

-- The same receptions from the other side: which gateways hear a node straight.
CREATE INDEX IF NOT EXISTS idx_packet_seen_direct_from
	ON packet_seen (from_node_id, import_time_us DESC, node_id, packet_id, rx_rssi, rx_snr)
	WHERE hop_start > 0 AND hop_limit = hop_start AND rx_rssi <> 0;

-- Who a gateway heard each packet from, as the last byte of the relay's id;
-- see the SQLite migration of the same number.
ALTER TABLE packet_seen ADD COLUMN IF NOT EXISTS relay_node INTEGER;

-- The packets a gateway heard through a relay, by that relay, with their
-- signal; see the SQLite migration of the same number.
CREATE INDEX IF NOT EXISTS idx_packet_seen_relayed
	ON packet_seen (node_id, relay_node, import_time_us DESC, rx_rssi, rx_snr)
	WHERE relay_node IS NOT NULL AND hop_start > hop_limit;

-- A node's public key, from its latest node info that carried a whole one,
-- to find the nodes that share it; see the SQLite migration of the same
-- number.
ALTER TABLE node ADD COLUMN IF NOT EXISTS public_key BYTEA;
CREATE INDEX IF NOT EXISTS idx_node_public_key ON node (public_key)
	WHERE public_key IS NOT NULL;

-- The precision of a node's position, from its latest position or map
-- report; see the SQLite migration of the same number.
ALTER TABLE node ADD COLUMN IF NOT EXISTS position_precision INTEGER;

-- What the scheduled jobs did, one row for each time one ran; see the SQLite
-- migration of the same number. `details` is JSON, kept as text as there.
CREATE TABLE IF NOT EXISTS job_run (
	id BIGSERIAL NOT NULL,
	job VARCHAR NOT NULL,
	status VARCHAR NOT NULL,
	started_us BIGINT NOT NULL,
	finished_us BIGINT,
	details TEXT,
	error TEXT,
	PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS idx_job_run_job_started_us ON job_run (job, started_us DESC);

-- The text messages, one row for each, with what the chat filters and searches
-- them by; see the SQLite migration of the same number. Only those that arrive
-- from here on.
CREATE TABLE IF NOT EXISTS text_message (
	packet_id BIGINT NOT NULL,
	import_time_us BIGINT NOT NULL,
	channel VARCHAR,
	from_node_id BIGINT,
	text TEXT,
	PRIMARY KEY (packet_id)
);
CREATE INDEX IF NOT EXISTS idx_text_message_time_us ON text_message (import_time_us DESC);
CREATE INDEX IF NOT EXISTS idx_text_message_channel_time_us
	ON text_message (channel, import_time_us DESC);

-- Any piece of a text, by its trigrams. pg_trgm comes with PostgreSQL, and
-- since PostgreSQL 13 the owner of a database can add it without being a
-- superuser.
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE INDEX IF NOT EXISTS idx_text_message_text
	ON text_message USING gin (text gin_trgm_ops);
