# Configuration

Meshview is configured with a TOML file, environment variables, or both.
Every key has a default, so no file at all is a valid configuration as long as
the environment supplies what the role needs (an ingester needs a broker and
topics).

## Where it is read from

| How | File | If the file is missing |
|---|---|---|
| `--config <file>` | that file | error |
| `MESHVIEW_CONFIG=<file>` | that file | error |
| neither | `./config.toml`, or else `/etc/meshview/config.toml` | defaults and environment only |

Without a file named, the working directory comes first and the system's place
second: the first of the two that exists is read, and the log says which.

The file is only ever read, never written, so it can live somewhere Meshview
cannot write to, which is where it usually belongs: on a read-only mount, owned
by root, while the database directory is the one place the process writes. In
the container image that is `/etc/meshview`, apart from the data in `/data`.

When neither `--config` nor `MESHVIEW_CONFIG` is given, neither place has a
`config.toml` and the working directory has a `config.ini`, Meshview refuses to
start.
That is a Python meshview configuration that has not been converted yet, and
starting on the defaults instead would quietly create a new, empty database
somewhere else. Naming an `.ini` file explicitly is refused too. See
[Coming from the Python Meshview](migrating-from-python.md#converting-configini)
for converting it.

## The format

The sections and keys are the Python Meshview's, written as TOML: strings in
quotes, booleans as `true`/`false`, numbers bare, lists in brackets.
[sample.config.toml](../sample.config.toml) has every key.

Anything Meshview does not know is an error, whether it is a section or a
key, and so is a value of the wrong type:

```text
Error: in config.toml or the environment

Caused by:
    unknown field `pasword`, expected one of `server`, `port`, `topics`, `username`, `password`, ...
    in `mqtt`
```

## Environment variables

Any key can be set from the environment, and the environment wins over the
file. The name is built from the section and the key:

```text
MESHVIEW_<SECTION>__<KEY>
```

- `MESHVIEW_` is the prefix, with one underscore.
- Between the section and the key go **two** underscores. Sections and keys have
  underscores of their own (`map_channel_colors`, `connection_string`), and two
  is what tells where one ends and the other begins.
- Case does not matter: everything is lowercased.
- A variable with the prefix but no double underscore, such as
  `MESHVIEW_CONFIG`, is not a configuration key and is left alone.
- One with a section or key that does not exist is an error, as it would be in
  the file.
- At start, the names of the variables that set keys are logged, without their
  values, and the database is logged with where its connection string came
  from: the file, a variable, or the default. A variable left set somewhere
  wins over the file without anything else saying so.

```sh
MESHVIEW_DATABASE__CONNECTION_STRING=sqlite:////data/packets.db
MESHVIEW_MQTT__SERVER=mqtt.example.org
MESHVIEW_MQTT__TOPICS='["msh/EU_868/#", "msh/EU_N_868/#"]'
MESHVIEW_MQTT__TLS=true
MESHVIEW_MAP_CHANNEL_COLORS__LONGFAST="#4363d8"
```

A value from the environment is read as the type of the key it sets, so that a
password made of digits is still a string:

| Key type | Accepted |
|---|---|
| string | anything, as it is |
| boolean | `true`, `false`, `yes`, `no`, `on`, `off`, `1`, `0`, in any case |
| whole number | a TOML integer: `8883`, `0xdeadbeef` |
| number | a TOML number: `43`, `-8.5` |
| list | a TOML list: `["a", "b"]`, `[0xdeadbeef, 305419896]` |

## Database connection strings

`[database] connection_string` keeps the SQLAlchemy form of the Python version,
so existing values carry over unchanged:

| Value | Database |
|---|---|
| `sqlite:///packets.db` | `packets.db`, relative to the working directory |
| `sqlite:////var/lib/meshview/packets.db` | `/var/lib/meshview/packets.db` |
| `sqlite+aiosqlite:///packets.db` | the same as the first: the driver is ignored |
| `postgresql://meshview:secret@db.example:5432/meshview` | the `meshview` database on that PostgreSQL server |
| `postgresql+asyncpg://meshview:secret@localhost/meshview` | the same form, with the Python version's driver, which is ignored |

Three slashes and then the path: a relative path leaves three, an absolute one,
starting with its own slash, makes four. A query string (`?mode=ro`) is ignored.
`sqlite://packets.db`, with two, is refused rather than guessed at.

PostgreSQL takes `postgresql://` or `postgres://`, with or without a driver
after a `+`. The server, the role and the database are yours to create:
Meshview creates its tables in the database it is given, in the schema the
role works in (`public` unless its search path says otherwise), so all the
role needs is to be allowed to create tables there. The query string goes to the driver as it is, so
`sslmode=require` and the like work; asyncpg's `ssl=`, as a Python
configuration may have it, is taken as `sslmode=`. The password never reaches
the log: the database is logged without it.

PostgreSQL is in every published build. One compiled with
`--no-default-features` leaves it out, about 2 MB smaller, and refuses a
PostgreSQL connection string saying so.

## Reference

### `[server]`

Where the web server, and the probes, listen. Every role listens.

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | string | `"*"` | Address to listen on. `*` means every interface. |
| `port` | whole number | `8081` | Port to listen on. |
| `tls_cert` | string | | **Deprecated**, ignored with a warning, and to be removed, not before 1 April 2027: serve HTTPS from a [reverse proxy](deployment.md#https) in front. |

### `[site]`

What the web pages show and how, also given to them, and to anyone, by
`/api/v1/config`. The pages are rendered when the server starts: a change shows
once it is restarted.

| Key | Type | Default | Description |
|---|---|---|---|
| `domain` | string | `""` | The address Meshview is reached at, such as `mesh.example.org` (HTTPS is assumed unless it starts with `http://`). Link previews take their pictures from it, `/static/og.png` and, for a node, `/static/og-node.png`; without it, the same pictures from the project's website. Also exposed by `/api/v1/config`; it does not configure binding or TLS. |
| `language` | string | | **Deprecated**, ignored with a warning, and to be removed, not before 1 April 2027: the pages and the API reference come in the language each visitor's browser asks for, of those there is one for, else English, and a visitor can choose another in the preferences in the header, which keep it in a cookie. |
| `title` | string | `""` | Site title, in the browser title bar, headers and link previews. |
| `message` | string | `""` | Tagline, shown in the footer and used as the page description, link previews included. |
| `announcement` | string | `""` | Banner at the top of every page. Visitors can dismiss it; it shows again when the text changes. |
| `map` | boolean | `true` | Show the Map link. Pages and API routes stay available either way. |
| `everything` | boolean | `true` | Show the Traffic link. |
| `nodes` | boolean | `true` | Show the Nodes link. |
| `chat` | boolean | `true` | Show the Chat link. |
| `graphs` | boolean | `true` | Show the Mesh Graphs link. |
| `top` | boolean | `true` | Show the Top Traffic Nodes link. |
| `stats` | boolean | `true` | Show the Stats link. |
| `net` | boolean | `true` | Show the Weekly Net link. |
| `api` | boolean | `true` | Show the API documentation link. |
| `planet_url` | string | `""` | The address of a Meshview Planet, `http://` or `https://`, for the menu and the about dialog to link to. Empty, there is no link. New in Meshview. |
| `contact_name` | string | `""` | Who runs this site, a person or a group, for those who use its data. Shown, with the next two, at the head of the API reference, `/api/docs`, and in its document's `info.contact`; the reference also asks whoever uses the API to credit the site as its source. Each is optional; none shown while all three are empty. New in Meshview. |
| `contact_email` | string | `""` | An email address to reach them at. One without an `@` is not shown. |
| `contact_url` | string | `""` | A web address to reach them at, `http://` or `https://`: a page, a chat group, a profile. Any other is not shown. |
| `map_top_left_lat` | number | `75.0` | Map bounds: latitude of the top left corner. |
| `map_top_left_lon` | number | `-180.0` | Map bounds: longitude of the top left corner. |
| `map_bottom_right_lat` | number | `-60.0` | Map bounds: latitude of the bottom right corner. |
| `map_bottom_right_lon` | number | `180.0` | Map bounds: longitude of the bottom right corner. |
| `map_tile_url` | string | `""` | Tile server URL template. Empty means OpenStreetMap, and visitors may pick vector maps from OpenFreeMap in their preferences instead; with a tile server of its own, only its tiles are offered. |
| `map_tile_attribution` | string | `""` | Attribution for a custom tile server. |
| `map_tile_max_zoom` | whole number | `19` | Highest zoom level the tiles have. |
| `map_tile_name` | string | `""` | Name of the tile layer in the layer picker. |
| `map_interval` | whole number | `3` | Seconds between map refreshes. Zero or less disables polling. |
| `firehose_interval` | whole number | `3` | Seconds between firehose refreshes. Zero or less disables polling. |
| `map_kiosk_lock` | boolean | `false` | The map's kiosk mode (`/map?kiosk`) without its full screen button, so that nothing on the screen leaves it: for a kiosk proper. New in Meshview. |
| `weekly_net_message` | string | `""` | Text at the top of the weekly net page: what the net is and how to take part. Empty, the page explains it itself, in the visitor's language. There is no schedule: any check-in in the week counts. |
| `net_tag` | string | `"#Meshview"` | Tag that makes a text message a check-in, anywhere in it and in any case. The weekly net page lists them a week at a time, the latest from each node, as they were sent, the tag marked. |
| `net_week_start` | string | `"monday"` | The day the weekly net's weeks start on, from `monday` to `sunday`: each runs seven days from midnight of that day, in the visitor's local time. New in Meshview. |

### `[map_channel_colors]`

A table of channel names to six digit hex colours, such as
`MyChannel = "#18aa18"`. Names are matched ignoring case, spaces, hyphens and
underscores; channels without one get a generated colour. Its keys are the
channel names, so there is no fixed list of them.

These are the colours every visitor starts with. On the map page each visitor
can pick another for a channel, from its dot among the filters, and put the
channel's own back from there; the choice is kept in that browser and the map
on the home page follows it.

The channels of Meshtastic's presets, named as the firmware names them, have
colours built in, which a colour here replaces. They go by family, a hue each,
with the slow presets darker and the turbo ones lighter, and LongFast in the
site's own blue. `Custom` is the channel of a radio set up without a preset.

| Channel | Colour |
|---|---|
| LongSlow | `#133a6c` |
| LongFast | `#245ea8` |
| LongMod | `#617dd1` |
| LongTurbo | `#1f96d6` |
| MediumSlow | `#0b5a5f` |
| MediumFast | `#12858b` |
| MediumTurbo | `#1aa39c` |
| ShortSlow | `#9c4506` |
| ShortFast | `#e07012` |
| ShortTurbo | `#f29a3f` |
| NarrowSlow | `#4b2a8a` |
| NarrowFast | `#7a4cc8` |
| LiteSlow | `#8a1d51` |
| LiteFast | `#cf3d7e` |
| TinySlow | `#765800` |
| TinyFast | `#b38600` |
| Custom | `#6e6e6e` |

On the map every dot gets the border that stands out more from its colour,
white or near-black, so that light and dark colours both show on the day map
and on the night one.

### `[mqtt]`

The broker the ingester reads the mesh from. Needed by `run` and `ingest`.

| Key | Type | Default | Description |
|---|---|---|---|
| `server` | string | `""` | Broker host name or address. **Required** to ingest. |
| `port` | whole number | `1883`, or `8883` with `tls` | Broker port. |
| `protocol` | string | `"auto"` | `auto` tries MQTT 5 and then 3.1.1, and keeps whichever the broker takes; `5` or `3.1.1` speak only that one. New in Meshview. |
| `topics` | list of strings | `[]` | Topics to subscribe to; `/#` includes everything below. **Required** to ingest. |
| `username` | string | `""` | User name, if the broker asks for one. |
| `password` | string | `""` | Password for that user. |
| `skip_node_ids` | list of whole numbers | `[]` | Nodes whose packets are not stored, in decimal or hex: `[0xdeadbeef, 305419896]`. |
| `secondary_keys` | list of strings | `[]` | Base64 AES keys, 16 or 32 bytes, tried after the default one. Meshtastic's one byte PSK shorthand is understood: `"Ag=="` is PSK 2. |
| `tls` | boolean | `false` | Connect over TLS. New in Meshview. |
| `tls_ca_file` | string | `""` | PEM file of CA certificates to trust instead of the public roots built into Meshview, for a broker with its own CA. |
| `tls_client_cert` | string | `""` | PEM client certificate, for a broker that asks for one. Needs `tls_client_key`. |
| `tls_client_key` | string | `""` | PEM private key of that certificate. Needs `tls_client_cert`. |

### `[database]`

| Key | Type | Default | Description |
|---|---|---|---|
| `connection_string` | string | `"sqlite:///packets.db"` | The database, SQLite or PostgreSQL, in SQLAlchemy's form. See [connection strings](#database-connection-strings). |

### `[cleanup]`

The daily cleanup, run by the writer (`run` or `ingest`). See
[Ingestion](ingestion.md#daily-jobs).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | boolean | `false` | Delete old data daily. |
| `days_to_keep` | whole number | `14` | How many days of data to keep. |
| `hour` | whole number | `2` | Hour of the daily cleanup, [local time](#local-time) (0 to 23). |
| `minute` | whole number | `0` | Minute of the daily cleanup (0 to 59). |
| `vacuum` | boolean | `false` | Run `VACUUM` after cleaning up. In SQLite it gives the space freed back to the filesystem, writing the whole database again, which needs room on the disk for it; in PostgreSQL it leaves it to be used again. |
| `backup_enabled` | boolean | | **Deprecated**, ignored with a warning, and to be removed, not before 1 April 2027: Meshview does not back up by itself. Use [`meshview backup`](deployment.md#backups). |
| `backup_dir` | string | | **Deprecated**, as `backup_enabled`. |
| `backup_hour` | whole number | | **Deprecated**, as `backup_enabled`. |
| `backup_minute` | whole number | | **Deprecated**, as `backup_enabled`. |

### `[snapshot]`

The daily snapshot, run by the writer whether or not cleanup is enabled. See
[Ingestion](ingestion.md#daily-jobs).

| Key | Type | Default | Description |
|---|---|---|---|
| `hour` | whole number | `1` | Hour, [local time](#local-time), at which the previous complete UTC day's figures are recorded. |
| `minute` | whole number | `0` | Minute of it. |

### Local time

The daily jobs run at a time of day in the local time zone, as in the Python
version. That is the `TZ` environment variable (`TZ=Europe/Madrid`), or the
system's time zone, or UTC when there is neither, which is the case in the
container image unless `TZ` is set. The time zone database is built into
Meshview, so `TZ` works even where the system has none installed. Daylight
saving time is followed: a job set inside the hour a clock skips runs at the
first time after it, and one inside the hour a clock repeats runs once.

### `[checks]`

What the checks on a node's page take as too much for this mesh. Meshtastic
advises packets to start with three hops, but a sparse mesh, or one spread
along valleys, may need more: set what yours needs, so that only the nodes off
it are told.

| Key | Type | Default | Description |
|---|---|---|---|
| `hop_limit_notice` | whole number | `4` | The hops a node's packets start with from which its page notes them as more than the mesh advises. New in Meshview. |
| `hop_limit_warning` | whole number | `7` | The hops from which it warns of them instead. New in Meshview. |

### `[logging]`

Everything is logged to standard output, for the process's supervisor (systemd,
the container runtime) to collect; a log file is that supervisor's to keep. How
much is logged is controlled with `RUST_LOG`, as in `RUST_LOG=debug` or
`RUST_LOG=meshview::ingest=debug`; the default is `info`.

| Key | Type | Default | Description |
|---|---|---|---|
| `access_log` | boolean | `false` | Log every HTTP request, with its answer's status and how long it took, under `meshview::access`. |
| `db_cleanup_logfile` | string | | **Deprecated**, ignored with a warning, and to be removed, not before 1 April 2027: the cleanup logs where everything else does. |
