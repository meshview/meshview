-- From here on the database belongs to meshview-rs: what the Python version kept
-- for itself goes, and what meshview-rs keeps for itself arrives.
--
-- alembic_version is where Alembic remembered its revision; this program never
-- reads it again once a database has been adopted. migration_status was how the
-- Python writer told the Python reader to wait during a migration, and here the
-- applied migrations themselves answer that. example is a table an example
-- migration added to every Python database and nothing ever used.
--
-- Dropping alembic_version is also what stops the Python version from opening
-- this database afterwards and running its migrations over a schema it no longer
-- owns. scripts/revert-to-python.py undoes exactly this migration, and nothing
-- else, to give a database back.
DROP TABLE IF EXISTS alembic_version;
DROP TABLE IF EXISTS migration_status;
DROP TABLE IF EXISTS example;

-- The topics the sightings arrived on, each once. There are as many as
-- gateways and channels, a few hundred, and the Python version wrote the whole
-- of it in every sighting: a third of packet_seen, the largest table, was the
-- same few topics over and over. A sighting now keeps the number of its own.
--
-- The space goes back to the file as old sightings are cleaned up, or at once
-- with a VACUUM, which is left to whoever runs this as it writes the whole
-- database again.
CREATE TABLE topic (
	id INTEGER NOT NULL,
	name VARCHAR NOT NULL,
	PRIMARY KEY (id),
	UNIQUE (name)
);
INSERT INTO topic (name) SELECT DISTINCT topic FROM packet_seen WHERE topic IS NOT NULL;
ALTER TABLE packet_seen ADD COLUMN topic_id INTEGER;

-- And who sent the packet, which its row in packet already says: whom a
-- gateway hears straight is asked for its sightings by the hundred, and going
-- to the packet of each, scattered over the table, was nearly all it cost.
-- Filled for the sightings already there too, as they are written again
-- anyway for their topics.
ALTER TABLE packet_seen ADD COLUMN from_node_id BIGINT;
UPDATE packet_seen SET
	topic_id = (SELECT topic.id FROM topic WHERE topic.name = packet_seen.topic),
	from_node_id = (SELECT packet.from_node_id FROM packet WHERE packet.id = packet_seen.packet_id);
ALTER TABLE packet_seen DROP COLUMN topic;

-- The Python models declared this index, but no migration ever created it, so no
-- database has it. Looking a traceroute up by its packet is what the traceroute
-- page does.
CREATE INDEX IF NOT EXISTS idx_traceroute_packet_id ON traceroute (packet_id);

-- What a node page asks for is a node's packets in a recent window, and the
-- Python indexes on a node alone made that read the node's whole history to
-- keep the window. With the time beside the node, only the window is read. The
-- same for the packets of a port, which the chat and the statistics by port ask
-- for: without it they walk every packet back in time looking for those of
-- their port. The port goes after the time in the packets to a node, as those
-- to everyone are most of them: those of a port are picked in the index,
-- without reading every packet to find out its port.
--
-- The indexes on the node alone go. The one on the sender was already the start
-- of idx_packet_from_node_time_us, and of a gateway's sightings only the direct
-- and the relayed ones are asked for, which have indexes of their own below.
CREATE INDEX IF NOT EXISTS idx_packet_to_node_time_us ON packet (to_node_id, import_time_us, portnum);
CREATE INDEX IF NOT EXISTS idx_packet_portnum_time_us ON packet (portnum, import_time_us);
DROP INDEX IF EXISTS idx_packet_seen_node_id;
DROP INDEX IF EXISTS idx_packet_to_node_id;
DROP INDEX IF EXISTS idx_packet_from_node_id;

-- Two Python indexes that repeat what another already holds: the sightings of
-- a packet are the start of packet_seen's primary key, and a node by its id is
-- what node's UNIQUE (node_id) is. Each only cost space and writes: every
-- sighting stored or deleted, the busiest of them, updated one index more.
DROP INDEX IF EXISTS idx_packet_seen_packet_id;
DROP INDEX IF EXISTS idx_node_node_id;

-- The packets of a channel, newest first, as the API lists them. Without it a
-- channel was looked for in every packet, and one with none, such as a name
-- mistyped, read the whole table to answer nothing. The port and the recipient
-- go with them, for those of a port to be picked in the index and the packets by
-- channel to be counted from it alone. The Python version added an index of this
-- name after 4.0, on the channel and the time only: it is made again.
DROP INDEX IF EXISTS idx_packet_channel_time_us;
CREATE INDEX idx_packet_channel_time_us ON packet (channel, import_time_us, portnum, to_node_id);

-- A gateway's direct receptions, the packets it heard at no hops, are a small
-- part of its sightings, and this index keeps only those, with what is shown of
-- them: whom a gateway hears straight, and how well, is answered from it alone,
-- without reading each sighting to find out whether it was one. The conditions
-- are the query's own, word for word, as SQLite needs to know it can use it.
CREATE INDEX IF NOT EXISTS idx_packet_seen_direct
	ON packet_seen (node_id, import_time_us, from_node_id, packet_id, rx_rssi, rx_snr)
	WHERE hop_start > 0 AND hop_limit = hop_start AND rx_rssi <> 0;

-- The same receptions from the other side: which gateways hear a node straight,
-- without looking for them among the sightings of every packet it sent.
CREATE INDEX IF NOT EXISTS idx_packet_seen_direct_from
	ON packet_seen (from_node_id, import_time_us, node_id, packet_id, rx_rssi, rx_snr)
	WHERE hop_start > 0 AND hop_limit = hop_start AND rx_rssi <> 0;

-- Who a gateway heard each packet from: the node that relayed it last, or the
-- sender itself at no hops. The firmware tells only the last byte of its id,
-- and no longer form of it travels, so a relay is known as the nodes whose id
-- ends in that byte. NULL where the firmware did not say, as older ones do not,
-- and for every sighting stored before this column was.
ALTER TABLE packet_seen ADD COLUMN relay_node INTEGER;

-- The packets a gateway heard through a relay, by that relay: what each relay
-- brought a gateway, and which gateways heard through a given one, are both
-- answered from it alone, with the signal they arrived with, rather than by
-- reading every sighting of the gateway in the window to learn its relay.
CREATE INDEX IF NOT EXISTS idx_packet_seen_relayed
	ON packet_seen (node_id, relay_node, import_time_us, rx_rssi, rx_snr)
	WHERE relay_node IS NOT NULL AND hop_start > hop_limit;

-- A node's public key, from its latest node info that carried a whole one,
-- as the node gave it. The Python version kept no key: the contact for a QR
-- code read it from the packets. Kept here, and indexed, so that the nodes
-- that share a key, which can read each other's direct messages, are found
-- without reading every node info packet. NULL until the node's next node
-- info, for every node stored before this column was.
ALTER TABLE node ADD COLUMN public_key BLOB;
CREATE INDEX IF NOT EXISTS idx_node_public_key ON node (public_key)
	WHERE public_key IS NOT NULL;

-- The precision of a node's position, in bits, from its latest position or
-- map report: 0 when that said none, NULL until the node's next one, for every
-- node stored before this column was. The map shows each node's position as
-- precise as the node shares it, and kept here it is read with the node
-- rather than from a packet of each node's, scattered over the table.
ALTER TABLE node ADD COLUMN position_precision INTEGER;

-- What the scheduled jobs did, one row for each time one ran: the daily cleanup
-- and the daily snapshot, and whatever comes after them.
--
-- The Python version kept the last cleanup in a JSON file beside its log, for
-- its web server, another process, to read back. A table is where that belongs:
-- every process that can open the database can read it, and nothing else has to
-- be shared between them.
--
-- `details` is JSON, its shape the job's own: for a cleanup the cutoff and the
-- rows deleted from each table, for a snapshot the figures recorded. Only a
-- bounded number of runs is kept for each job.
CREATE TABLE IF NOT EXISTS job_run (
	id INTEGER NOT NULL,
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
-- them by. Their text is inside each packet's stored bytes, which SQL cannot
-- read, so the chat used to bring pages of every channel's messages and look
-- through them itself: a quiet channel, or a search, left pages with nothing
-- to show, and older ones had to be asked for until a match turned up.
--
-- Each is kept as the pages show it: its text, trimmed, when it went to
-- everyone, and NULL when it went to one node, as such a text is never shown;
-- that one is found by its channel or sender, never by what it says. Those
-- that only test a link (`seq 123`) are not kept, as the pages leave them out.
-- The packet stays the message as it came: this is only what is looked for,
-- and goes by its own time in the daily cleanup.
--
-- Only the messages that arrive from here on are kept: those already stored
-- are not read again, as the history they belong to is soon gone anyway.
CREATE TABLE IF NOT EXISTS text_message (
	packet_id INTEGER NOT NULL,
	import_time_us BIGINT NOT NULL,
	channel VARCHAR,
	from_node_id BIGINT,
	text TEXT,
	PRIMARY KEY (packet_id)
);
CREATE INDEX IF NOT EXISTS idx_text_message_time_us ON text_message (import_time_us);
CREATE INDEX IF NOT EXISTS idx_text_message_channel_time_us
	ON text_message (channel, import_time_us);

-- The words in the texts, three characters at a time, so that any piece of a
-- text three characters or longer is found without reading every text, in any
-- alphabet's case. The index holds no copy of the texts: it reads them from
-- text_message, which the triggers keep it in step with.
CREATE VIRTUAL TABLE IF NOT EXISTS text_message_fts USING fts5 (
	text, content = 'text_message', content_rowid = 'packet_id', tokenize = 'trigram'
);
CREATE TRIGGER IF NOT EXISTS text_message_fts_insert AFTER INSERT ON text_message
	WHEN new.text IS NOT NULL
BEGIN
	INSERT INTO text_message_fts (rowid, text) VALUES (new.packet_id, new.text);
END;
CREATE TRIGGER IF NOT EXISTS text_message_fts_delete AFTER DELETE ON text_message
	WHEN old.text IS NOT NULL
BEGIN
	INSERT INTO text_message_fts (text_message_fts, rowid, text)
	VALUES ('delete', old.packet_id, old.text);
END;
