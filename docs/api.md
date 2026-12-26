# API: what changed from the Python Meshview

The API documents itself: every endpoint, its parameters and its answers are
in the reference Meshview serves, generated from the code that answers, so it
cannot disagree with it.

| Address | |
|---|---|
| `/api/docs` | The reference, as a page to read and try calls from. |
| `/api/openapi.json` | The OpenAPI document behind it, for clients and code generators. |

Both are in the visitor's language, as the pages are: the one chosen in the
preferences, else the first the browser asks for that there is a translation
of the reference for (`es`), else English.
`/api/openapi.json?lang=en` (or `es`) asks for one; a language there
is no translation for gets English.

The reference opens asking whoever uses the data to credit the site as its
source, by its `title` and `domain`, and, when `contact_name`,
`contact_email` or `contact_url` are set, tells who runs it: in `info.contact`
of the document too, for a program to read. See the
[configuration](configuration.md#site).

This page is only about what is different for someone coming from the Python
meshview 4.0: where the API moved to, and what it answers differently.

## Versions

The API is now served under a version, `/api/v1/...`. A version's addresses and
the shape of its answers do not change once published; anything that would break
a client goes into the next version instead, served beside it.

`v1` is the Python Meshview 4.0 API, address for address and answer for answer,
apart from the [differences](#differences-from-the-python-version) below. Every
endpoint was checked against the Python version, on a copy of a real database,
before it was called ported.

`/health` and `/version` stay where they were, outside any version, as do the
probes `/livez` and `/readyz` (see [Deployment](deployment.md#probes)).

## The Python addresses

The Python version served the same API without a version: `/api/nodes`,
`/api/stats/top` and so on. Those addresses keep working until 1 April
2027 at least, as permanent redirects to their `/api/v1` counterparts:

```text
GET /api/stats/top?limit=5

HTTP/1.1 308 Permanent Redirect
location: /api/v1/stats/top?limit=5
link: </api/v1/stats/top>; rel="successor-version"
deprecation: @1794355200
sunset: Thu, 01 Apr 2027 00:00:00 GMT
```

- **308**, so the method and body are kept along with the query string.
- **`Deprecation`** ([RFC 9745](https://www.rfc-editor.org/rfc/rfc9745)) says
  since when the address is on its way out, here 2026-11-11.
- **`Sunset`** ([RFC 8594](https://www.rfc-editor.org/rfc/rfc8594)) says from
  when it may stop answering.
- **`Link`** names the address that replaces it.

Browsers and `fetch` follow the redirect by themselves. A client that does not
follow redirects, `curl` without `-L` among them, sees the 308 instead of the
answer and needs pointing at `/api/v1`. The redirects will be removed in a
release after that date, whose notes will say so.

## Differences from the Python version

What `v1` answers is what the Python version answers, with these exceptions.
Plain bugs (a crash, a wrong figure, an answer that depends on chance) are fixed;
behaviour a client could rely on is kept even where it is odd, and is a candidate
for changing in a future version instead.

| | Python version | Meshview |
|---|---|---|
| JSON | Python's `json.dumps`: spaces after `,` and `:`, everything outside ASCII escaped, and bare `NaN` or `Infinity`, which is not JSON, where a value is not a number | Standard compact JSON in UTF-8; a value that is not a number is `null`. The values are the same. |
| Errors the handlers did not foresee | Plain text: `404: Not Found`, `500 Internal Server Error` | JSON under `/api/v1`, `{"error": "..."}`, as the errors the handlers do foresee already were. |
| Compression | gzip whenever `Accept-Encoding` contains `gzip`, even `gzip;q=0` | `Accept-Encoding` negotiated properly. Same content types, same 1 KiB threshold. |
| `/api/v1/channels` window | Computed from the local time taken as UTC: off by the server's offset from UTC | From now. The same answer on a server running in UTC. |
| `/version` `release_date` | The release's date | The date of the commit the build comes from. |
| `/version` `git_revision` | Asked of git on every request, from the checkout the server runs from | Recorded at build time. |
| `/version` `flavor` | Not there | `rust`, to tell this Meshview from others that answer `/version`. |
| `/version` `network` | Not there | `meshtastic`, the mesh network it reads, as Meshview Core answers `meshcore`. |
| `/api/v1/config` `mqtt` and `cleanup` | The broker's host, the topics read and the cleanup's settings | Not there: only `site`, which is all the pages read. They describe the server rather than the site. The cleanup's schedule is still in `/health`. |
| `/api/v1/config` `site.version` | The Python version's | Meshview's |
| `/api/v1/config` `site.map_channel_colors` | Only the configured colours | The colours built in for the presets' channels too, which the configured ones replace. |
| `/api/v1/config` `site.weekly_net_message` when not configured | `Weekly Mesh check-in message.` | Empty: the weekly net page then explains the net itself, in the visitor's language. |
| `/health` `cleanup` | From the JSON file the cleanup wrote, with its path as `status_file` | From the cleanup's latest run in `job_run`, with no `status_file`; `last_run` has the same keys. |
| `/health` `backup` | The scheduled backups' settings and last run | `{"enabled": false, "status": "disabled"}`: Meshview does not back up by itself (see [Deployment](deployment.md#backups)). |
| `/health` `snapshot` | Not reported | The daily snapshot's schedule, status and latest run, as `cleanup`'s. |
| Empty filters (`?channel=`, `?type=`) | Sometimes a filter on the empty string, which matches nothing, sometimes no filter, sometimes a different default | Always no filter: a filter on nothing filters nothing. The one exception is `ids=` in `/api/v1/nodes`, a list of no nodes, which still matches none, as the list of favourites needs when there are none. |
| `/api/v1/stats?node=` | `sent` and `seen` always 0: it read a key its query does not return | The totals it meant: packets the node sent, and packets sent to it, in the window. |
| `/api/v1/stats` invalid `period_type` | The message lists `{'hour', 'day'}` in an order that changes from one start to the next | Always `{'hour', 'day'}`. |
| `/api/v1/stats/count` unknown `period_type` | 500, in plain text | 400, `{"error": "period_type must be 'hour' or 'day'"}`. |
| `/api/v1/stats/count` with only a window | `total_seen` counts the sightings of the packets imported in it | It counts the sightings imported in it, which an index alone answers: nearly the same, as few packets are heard again later. |
| `/api/v1/stats/count` without filters | Counted on every request | Counted again at most every five minutes, when asked for, in the background: the totals can be that far behind, and no request waits for a count but the first. |
| `/api/v1/stats/channels` | Not there | The packets of the latest hours or days by channel, to everyone and to a single node, each channel marked as named by a preset or not, for the statistics' packets by channel and by destination. |
| `/api/v1/edges` `count` and `snr` | Not there | How many traceroutes went through each link, and the SNR heard on it, for the mesh graph to weigh its links by. |
| `/api/v1/edges?initiator=` and `target=` | Not there | Only the links of the traceroutes a node started, or that went to it. |
| `/api/v1/packets_seen?packet_ids=` | Not there | For each of several packets, how many gateways heard it and the range of signal and hops they heard it with, for the tables of packets. |
| `/api/v1/messages` | Not there | The text messages, as `/api/v1/packets?portnum=1` answers them, filtered by channel and searched in their text and their senders' names by the database, in full pages, for the chat's filters. From the messages kept for it, which are those stored since this version, not before. |
| `/api/v1/messages/channels` | Not there | The channels of the text messages `/api/v1/messages` can find, for the chat's channel filter. |
| `/api/v1/node/{node_id}/packet_counts` | Not there | How many packets from or to a node were stored each hour of the latest 30 days at most, by port, counted by the server, for the node page's packets chart. |
| `/api/v1/node/{node_id}/direct_receptions` | Not there | The packets a gateway heard straight from other nodes, at no hops, or those of a node that gateways heard straight from it, with their signal, by node, for the node page's direct receptions chart. |
| `/api/v1/node/{node_id}/relays` | Not there | The relays a gateway heard packets through, by the last byte of their id, which is all the firmware tells, with their signal and the nodes heard straight that each may be. |
| `/api/v1/packets_seen/{packet_id}/relays` | Not there | Who each gateway heard a packet through, by the same byte, and the nodes it had lately heard straight that it may be. The sightings of `/api/v1/packets_seen/{packet_id}` have the byte too, as `relay_node`. |
| `/api/v1/node/{node_id}/relayed` | Not there | The gateways that heard packets through a node, among those that heard it straight, with their signal. |
| `/api/v1/node/{node_id}/checks` | Not there | What may be wrong with how a node is set up, from its latest packets only: a public key other nodes share, a key or hardware its node info disagrees on, more hops than `[checks]` takes for the mesh, a position with no coordinates, broadcasts far more frequent than usual, the firmware's default name. |
| `/api/v1/node/{node_id}/qr` | From every node info packet the node ever sent | From its latest 50: an old key the node no longer sends does not keep the contact from being offered. |
| `/api/v1/nodes` when the database fails | `{"nodes": []}`, as if there were none | 500, `{"error": "Failed to fetch nodes"}`. |
| `/api/v1/nodes` with a `node_id` or `days_active` too large | An empty list without paging, a 500 with it | No nodes; or, for `days_active`, every node. |
| `/api/v1/nodes` `position_precision` | Not there | The bits its latest position keeps, for the map's position precision layer. Only when `fields` asks for it, as it takes reading the node's latest position packets. |
| `/api/v1/nodes` `channel_utilization` and `air_util_tx` | Not there | From the node's latest device telemetry in the latest two hours, for the map's channel utilization layer. Only when `fields` asks for them, as they take reading the telemetry packets. |
| `/api/v1/packets?contains=` outside text messages | `%` and `_` are wildcards: `contains=%` matches every packet | Taken literally, as the parameter is documented: a substring. Text messages (`portnum=1`) were searched literally already. |
| `/api/v1/packets?contains=` outside text messages, how far back | Every packet, back to the oldest: one with no match read the whole table, however small `limit` | The 24 hours before `before`, or before now, and after `since` if that is later. Older packets by passing an earlier `before`. |
| `/api/v1/packets?contains=` outside text messages, in the stored bytes | Looked for up to the packet's first zero byte only, which in a protobuf is usually a few bytes in: SQLite's LIKE stops there. In PostgreSQL, in the text of its hex dump, where only digits and the letters a to f could ever match | In every byte, ASCII letters in either case, on either database. |
| `/api/v1/packets` with a packet whose port or payload is null | 500 for the whole page | The packet, with a null `portnum`, or `Did not decode`. |
| `/api/v1/packets` `payload` of waypoints (port 8), node statuses (36) and store and forward (65) | `Did not decode` | Decoded, in the protobuf text format. A waypoint sent to one node, and store and forward replaying a message from history, which can be a direct one, are `<redacted>`, as a direct text message is. |
| `/api/v1/traceroute/{id}` with a report that has no route | 500 | The report left out, as one whose route cannot be read. |
| `/api/v1/traceroute/{id}` `forward_snr` and `reverse_snr` | Not there | The SNR of each step, in dB, in each report and in `winning_paths`, for the traceroute page to show over its lines. |
| `/api/v1/coverage/{id}`: the model | pyitm 0.3, a Python translation of ITM 1.2.2 with four bugs of its own | NTIA's ITM, version 1.4, through the [`longley-rice`](https://github.com/meshview/longley-rice) crate. At a reliability of 50% or more, as the pages ask for, the loss differs by about 0.001 dB and the reach comes out the same, or one step shorter; below 50% pyitm was up to 6.6 dB too pessimistic. |
| `/api/v1/coverage/{id}` when the model refuses the inputs (an antenna height of 0 m) | 500 | The points it refuses are left out, and the answer has those it does not. |
| `/api/v1/coverage/{id}` asked for at the same time | pyitm keeps its working values in globals and the predictions run in threads, so predictions made at once can mix them up and come out wrong | Each prediction is computed on its own; answers do not depend on what else is asked for. |
| `/api/v1/coverage/{id}` without the model | 503, when pyitm is not installed | Always available: the model is built in. |
