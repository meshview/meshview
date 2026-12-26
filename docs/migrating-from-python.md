# Coming from the Python Meshview

Meshview takes over from the Python Meshview 4.0: its database, as it is,
and its configuration, rewritten in TOML with the same sections and keys.

## The database

Meshview takes over a database only at the Python version's last schema,
**Alembic revision `44612e74a798`**, which is what meshview 4.0 leaves, or at
`e72cc8485956`, a later one that only adds an index Meshview adds too. It does
not carry the Python version's migrations, so a database at an earlier revision
has to be brought up to date by the Python Meshview 4.0 first: start it once
against the database and let it migrate. Until then Meshview refuses the
database, names the revision it found, and changes nothing.

Those two are the revisions Meshview will ever take over: later ones of the
Python version are not followed. Any release takes the database over until one
says in its notes that it no longer does: from then on, take it over with an
earlier one first, such as **Meshview 1.0.0**, which always will, and only then
move on.

To see which revision a database is at:

```sh
sqlite3 packets.db 'SELECT version_num FROM alembic_version'
psql postgresql://meshview@localhost/meshview -c 'SELECT version_num FROM alembic_version'
```

What follows is for SQLite, which is what nearly every Python Meshview uses. A
database in PostgreSQL is taken over the same way, but there is no going back
from it: see [PostgreSQL](#postgresql).

### Taking it over

1. Stop the Python Meshview, both `startdb.py` and the web server (or
   `mvrun.py`). Nothing else must have the database open.
2. Back the database up, with the side files if there are any:
   `packets.db`, `packets.db-wal`, `packets.db-shm`.
3. Convert the configuration, as [below](#converting-configini).
4. Run `meshview migrate`, or start Meshview, which does the same first.

```text
INFO meshview::db::sqlite: database is Python meshview at Alembic 44612e74a798, migrating
INFO meshview::db::sqlite: database migrated to meshview at migration 2
```

No data is lost: every row of the mesh's stays, in the tables and columns it was in, but for
the sightings' topics, which move to a table of their own. What changes:

- The Python version's bookkeeping goes: `alembic_version`, `migration_status`,
  and `example`, a table an example migration added to every Python database and
  nothing used.
- An index the Python models declared but no migration ever created is added:
  `idx_traceroute_packet_id`, for looking traceroutes up by packet.
- The indexes on a node alone go, so that a node's recent packets and sightings
  are read without its whole history: `idx_packet_to_node_time_us`, on the
  recipient and the time, replaces `idx_packet_to_node_id`, and
  `idx_packet_from_node_id` goes, as `idx_packet_from_node_time_us` already
  began with the sender. `idx_packet_portnum_time_us` is added, for the packets
  of a port, as the chat and the statistics by port ask for, and
  `idx_packet_seen_direct` and `idx_packet_seen_direct_from`, of only the
  sightings heard at no hops, by gateway and by sender, for a node's direct
  receptions, in place of `idx_packet_seen_node_id`.
- `idx_packet_channel_time_us` is added, for the packets of a channel, and two
  indexes that repeated what a key already holds go: `idx_packet_seen_packet_id`
  and `idx_node_node_id`.
- The topics go to a table of their own, `topic`, each written once, and
  `packet_seen` keeps its number, `topic_id`, in place of the whole `topic`. It
  is what makes the take over take its time in a large database, as every
  sighting is written again, and it takes about a third off that table. The
  file does not shrink by itself: the space is used again as old sightings are
  cleaned up, or given back at once by `sqlite3 packets.db VACUUM`, with
  Meshview stopped and room on the disk for a second copy.
- `packet_seen` gets a `from_node_id` column: who sent the packet, as `packet`
  has it, so that the nodes a gateway hears straight are read from
  `idx_packet_seen_direct` alone. It is filled for the sightings stored before
  too.
- `packet_seen` gets a `relay_node` column too: who the gateway heard the packet
  from, the node that relayed it last or the sender itself, as the last byte of
  its id, which is all the firmware tells. Sightings stored before have none.
  `idx_packet_seen_relayed` keeps the sightings heard through a relay, by
  gateway and relay.
- `node` gets a `public_key` column: the node's key, from its latest node info
  that carried one, indexed by `idx_node_public_key`, to find the nodes that
  share a key. Nodes stored before have none until they next send node info.
- `node` gets a `position_precision` column too: the precision of the node's
  latest position or map report, so that the map does not read a packet of
  each node's for it. Until a node sends its next one, it is read from its
  packets as before.
- A table of Meshview's own is added: `job_run`, the record of what the daily
  cleanup and snapshot did, which the Python version kept in a JSON file.
- And another, `text_message`, with an index of the words in it: the text
  messages sent to everyone, for the chat to filter and search. Only those
  received from then on: the ones stored before are still in their packets, but
  the chat's search does not find them.
- Meshview records its own migrations in `_sqlx_migrations`.

### Going back

Once Meshview has taken a database over, the Python Meshview cannot open it
as it is: without `alembic_version` it would try to build its schema from
scratch over a database that already has one.

`scripts/revert-to-python.py` gives it back. It comes **with no warranty, and no
responsibility is taken for what it does to your data**: whatever it promises,
back the database up before running it.

```sh
scripts/revert-to-python.py packets.db        # only checks, changes nothing
scripts/revert-to-python.py --yes packets.db  # gives it back
```

It puts the Python version's bookkeeping back exactly as Python creates it, and
removes what Meshview added, in a single transaction: it either all happens
or none of it does. The data is kept, what Meshview ingested in the meantime
included, with the topics back in their sightings, but for what Meshview keeps
for itself: the relays, keys and position precisions go with their columns, and
the copy of the text messages kept for the chat's search, which are still in
their packets, with its table. The sightings are written again whole, so there
has to be room on the disk for as much as they take.
It needs Python 3 and nothing else, with an SQLite that has FTS5, as Python's
usually has: without it, nothing is changed.

It only works on **the schema of Meshview 1.0.0**, which is the one taking the
database over leaves: the way back lasts until the first release that adds a
migration. It refuses, and changes nothing, when:

- Meshview has applied a migration it does not know how to undo, which means
  the schema has moved on from the Python version's: the way back is then a
  backup taken before that version of Meshview;
- the database is in use, or Meshview was not stopped cleanly (its `-wal`
  file has data in it): stop every process using it first;
- the database is already the Python version's, or not meshview's at all.

Every Meshview release says in its notes whether it adds a migration, and so
whether the script still works after it.

### PostgreSQL

A Python Meshview on PostgreSQL is taken over as one on SQLite: the same
revision is needed, no data is lost, and the same bookkeeping goes and comes.
The sightings are written again to number their topics, so there has to be room
for a second copy of `packet_seen` and its indexes while it lasts. Meshview's
log names `meshview::db::postgres` instead.

There is **no way back** from it: `scripts/revert-to-python.py` is for SQLite
only. So rather than taking the database itself over, try Meshview on a copy,
beside the Python instance, and move over once it does what you expect:

1. Copy the database into a new one, with PostgreSQL's own tools:

   ```sh
   createdb -O meshview meshview_new
   pg_dump -Fc meshview | pg_restore --no-owner --role=meshview -d meshview_new
   ```

2. Convert the configuration, as [below](#converting-configini), pointing it at
   the copy, `postgresql://meshview:…@localhost/meshview_new`, and with a port
   of its own if both are to serve at once.
3. Run `meshview migrate` on it, then Meshview. Both can ingest from the same
   broker meanwhile, each into its own database.
4. Once satisfied, stop the Python Meshview. Its database stays as it was, as
   the way back.

The schema Meshview builds in an empty PostgreSQL database, and the one it
leaves in a Python one, are the same, down to the names of the sequences,
constraints and indexes.

## Converting `config.ini`

Meshview reads `config.toml`, not `config.ini`, and never writes either. The
sections and keys are the same, so converting is a matter of syntax, which
`scripts/convert-config.py` does:

```sh
scripts/convert-config.py config.ini -o config.toml
```

It reads the INI file as the Python version reads it and writes every key with
its type. What Meshview has no use for it leaves out, saying why on standard
error: the deprecated keys below, keys the Python version had stopped using
(`starting`), keys neither knows, with the one they look like (a misspelt
`firehose_interal`, which the Python version ignored, is left out rather than
corrected, so the configuration keeps doing what it did), empty values, and the
Python sample's channel colours, which Meshview has its own of.
`conversations` is written as `chat`, and `sqlite+aiosqlite://` as `sqlite://`.
Read its notes, and check the result by starting Meshview with it: anything
it does not take, it refuses.

By hand, the differences are these:

| | `config.ini` | `config.toml` |
|---|---|---|
| Strings get quotes | `title = My Mesh` | `title = "My Mesh"` |
| Booleans are lowercase | `nodes = True` | `nodes = true` |
| Numbers are bare | `port = 1883` | `port = 1883` |
| Leading zeros go | `minute = 00` | `minute = 0` |
| Topics were already a list | `topics = ["msh/EU_868/#"]` | `topics = ["msh/EU_868/#"]` |
| Node ids become a list of numbers | `skip_node_ids = 0xdeadbeef, 305419896` | `skip_node_ids = [0xdeadbeef, 305419896]` |
| Keys become a list of strings | `secondary_keys = AQ==, Ag==` | `secondary_keys = ["AQ==", "Ag=="]` |
| Colours are strings | `MyChannel = #18aa18` | `MyChannel = "#18aa18"` |
| Empty values can go | `announcement =` | `announcement = ""`, or nothing |
| Comments | `# ...` or `; ...` | `# ...` only |

The Python version's backup settings (`[cleanup] backup_enabled`, `backup_dir`,
`backup_hour`, `backup_minute`), `[logging] db_cleanup_logfile` and
`[server] tls_cert` are deprecated: they are accepted with a warning and
ignored, and will be removed, not before 1 April 2027. Leave them out. Backups
are made with `meshview backup` from a scheduler (see
[Deployment](deployment.md#backups)), the cleanup logs where everything else
does, and HTTPS is served by a reverse proxy in front (see
[Deployment](deployment.md#https)).

Two things that the INI file let pass are errors now:

- **Unknown keys.** The Python version warned about unknown keys in `[site]` and
  ignored everything else; Meshview refuses any key it does not know, in any
  section. A setting that was being silently ignored, such as a misspelt
  `firehose_interal`, has to be fixed or removed.
- **Values of the wrong type**, such as `port = "8081"` in quotes.

A value that ran over several lines in the INI file, with the continuation
lines indented, becomes a TOML multi-line string (`"""..."""`).

[sample.config.toml](../sample.config.toml) has every key, and
[Configuration](configuration.md) describes them all.

## What else is different

| | Python version | Meshview |
|---|---|---|
| Processes | `startdb.py` writes, `main.py` serves, `mvrun.py` starts both | one binary: `run`, or `ingest` and `serve` apart. See [Deployment](deployment.md). |
| Configuration | `config.ini` | `config.toml`, plus `MESHVIEW_<SECTION>__<KEY>` environment variables |
| Link to a map of every instance | to MeshviewWorld, unless `meshviewworld = False` | to the Meshview Planet in `planet_url`, none by default |
| API addresses | `/api/...` | `/api/v1/...`; the old ones redirect. See [API](api.md). |
| API reference | `static/api.html` | `/api/docs`, generated from the code; `/api.html` and `/api-chat.html` redirect to it |
| Web pages | rendered on every request | redesigned, rendered once at start, and their files built into the binary |
| Map | the nodes and their packets, a traffic heat map and a kiosk mode | those, and layers for position precision and channel utilization, nodes by how lately they were heard, and vector maps |
| A node's radio | its neighbours, in the node's page | a page of its own, with who it hears and who hears it, straight, as neighbours or through relays |
| A node's set-up | — | checked in its page: shared keys, too many hops, broadcasts too frequent and more. See [`[checks]`](configuration.md#checks). |
| Traceroutes and mesh graph | paths and links | with the SNR of each step, the links by use or by SNR, and the routes to or from a node |
| Chat | filtered and searched among the messages loaded | filtered and searched in the database; messages sent to one node are not shown |
| Appearance | light or dark | that, an accent colour, and a soft or a technical style, for each visitor to choose |
| Database | SQLite or PostgreSQL | the same two, with the same answers from either |
| Language of the pages | `[site] language`, for everyone | each visitor's: the one their browser asks for, or the one they choose in the preferences; `[site] language` is deprecated and ignored |
| Traceroute graph | `/graph/traceroute/{id}`, an SVG drawn by Graphviz | redirects to the traceroute's page, `/traceroute/{id}`, which draws it |
| Scripts and styles | sent as they are | compressed for browsers that take it |
| Channel colours on the map | the presets' in `config.ini`'s `[map_channel_colors]`, without the 2.8 ones and with `LongModerate` for the channel the firmware calls `LongMod` | built in for every preset, `[map_channel_colors]` only for what you change: the Python sample's can be left out |
| Container image | the database in `/var/lib/meshview`, UID 10001 | the database in `/data`, the working directory, as the same UID: mount the Python image's volume at `/data`, or keep it where it is and name it in `connection_string` |
| Coverage help | `docs/COVERAGE*.md`, fetched and rendered when it is opened, also served at `/docs/…` | part of the node page, translated with it |
| Probes | `/health` | `/livez` and `/readyz`, for orchestrators, beside `/health` |
| MQTT over TLS | no | yes |
| MQTT protocol | 3.1.1 | 5, or 3.1.1 for a broker that does not take it (`[mqtt] protocol`); under either, an oversized message is dropped by the broker or skipped, never a broken connection |
| Reconnecting to the broker | every second | every second at first, waiting twice as long after each failure in a row, up to a minute |
| Coverage prediction | pyitm, installed apart | NTIA's model, built in (see [API](api.md#differences-from-the-python-version)) |
| Stopping | the database's side files can be left behind | stops in order and leaves only the database file |
| Backups | scheduled, copying the live file | `meshview backup`, a consistent copy, for your scheduler to run |
| Last cleanup | a JSON file beside the cleanup log | the `job_run` table |
| Cleanup order | packets first, then their sightings and traceroutes: in SQLite an old packet heard again lately left its new sighting pointing at nothing, and in PostgreSQL, whose foreign keys refuse that, the cleanup failed as soon as there was an old packet with a sighting | sightings and traceroutes first, then the packets nothing points at any more: an old packet heard again stays until its sightings go too |
| Cleanup log | a file of its own | standard output, with everything else |
| Stored packets | — | the same, byte for byte. See [Ingestion](ingestion.md). |

The port, 8081, and the database file, `packets.db`, are the same.

