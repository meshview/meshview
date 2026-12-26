/* Read-only chat presentation using Meshview's packet and message APIs. */
document.addEventListener('DOMContentLoaded', async () => {
    const log = document.getElementById('chat-log');
    const channel = document.getElementById('channel-filter');
    const search = document.getElementById('chat-search');
    // Narrow, the search asks only to search: its whole placeholder would not fit.
    {
        const narrow = matchMedia('(max-width: 900px)');
        const full = search.placeholder;
        const label = () => { search.placeholder = narrow.matches && search.dataset.short ? search.dataset.short : full; };
        narrow.addEventListener('change', label);
        label();
    }
    const status = document.getElementById('chat-status');
    const pause = document.getElementById('chat-pause');
    const latest = document.getElementById('chat-latest');
    // A channel's tag tells its whole name on hover only when it is cut short.
    log.addEventListener('mouseover', event => {
        const tag = event.target.closest?.('.chat-channel');
        const name = tag?.querySelector('.chat-channel-name');
        if (!name) return;
        if (name.scrollWidth > name.clientWidth) tag.title = name.textContent;
        else tag.removeAttribute('title');
    });
    // Where there is no hover, a tap opens a cut-short tag to its whole name, at
    // the sender's expense; another tap, or one anywhere else, closes it.
    document.addEventListener('click', event => {
        const tag = event.target.closest?.('.chat-channel');
        for (const open of log.querySelectorAll('.chat-channel.is-open')) {
            if (open !== tag) open.classList.remove('is-open');
        }
        if (!tag) return;
        const name = tag.querySelector('.chat-channel-name');
        if (tag.classList.contains('is-open')) tag.classList.remove('is-open');
        else if (name && name.scrollWidth > name.clientWidth) tag.classList.add('is-open');
    });
    // A channel in the filter, in its place among the others, unless it is
    // there already: those of the last day and of the messages kept, and any
    // other as its first message arrives, so that a new channel shows without
    // a reload.
    function addChannel(name) {
        if (!name) return;
        const options = [...channel.options].slice(1);
        if (options.some(option => option.value === name)) return;
        const after = options.find(option => option.value > name);
        channel.insertBefore(new Option(name, name), after || null);
    }
    // The messages shown: every text message, or, with a channel or a search
    // on, those the server finds for them. Another filter starts them over.
    const packets = new Map();
    let generation = 0;
    let lastTime = null;
    let paused = false;
    // The generation whose latest messages are being fetched, if any.
    let busy = null;
    let loaded = false;
    let unread = 0;
    // Older messages, a page at a time, from where the first page ended.
    let olderBefore = null, olderLoading = false, olderDone = false;
    let chatLang = {};
    const colors = ['#b54136', '#2563b4', '#23824d', '#8553af', '#a65d19', '#15817b', '#b63b79'];
    const timeOf = p => Number(p.import_time_us) || Date.parse(p.import_time) * 1000 || 0;
    const atBottom = () => log.scrollHeight - log.scrollTop - log.clientHeight < 60;
    const nodeName = p => (p.long_name || '').trim() || MeshI18n.t("Node {id}", {id: p.from_node_id});
    const packetUrl = id => `/packet/${encodeURIComponent(id)}`;
    const searched = () => search.value.trim();
    const filtered = () => Boolean(channel.value || searched());
    // A page of messages, latest first. Every text message comes from the
    // packets, all the history there is; with a filter on, the server looks
    // for them among the messages it keeps for that, so that a quiet channel
    // or a rare word fills a page rather than leaving it empty.
    // Only messages sent to everyone: one sent to a single node says nothing
    // but who wrote to whom.
    const toEveryone = packet => Number(packet.to_node_id) === 4294967295;
    function pageUrl(params) {
        const url = new URL(filtered() ? '/api/v1/messages' : '/api/v1/packets', location.origin);
        if (!filtered()) url.searchParams.set('portnum', '1');
        if (channel.value) url.searchParams.set('channel', channel.value);
        if (searched()) url.searchParams.set('search', searched());
        url.searchParams.set('limit', '100');
        for (const [name, value] of Object.entries(params)) url.searchParams.set(name, value);
        return url;
    }
    function setStatus(text, state) { status.textContent = text; status.dataset.state = state; }
    // Unread messages show as a count badge on the "jump to latest" button.
    function showUnread() {
        const badge = document.getElementById('chat-unread');
        badge.textContent = unread;
        badge.hidden = !unread;
        latest.title = unread ? MeshI18n.t("{count} new messages", {count: unread}) : "";
        syncLatest();
    }
    // Nothing to jump to while the newest message is already in view.
    function syncLatest() { latest.disabled = atBottom(); }
    function goLatest() { log.scrollTop = log.scrollHeight; unread = 0; showUnread(); }

    function render(scrollToBottom = false, highlights = new Set()) {
        const visible = [...packets.values()].sort((a, b) => timeOf(a) - timeOf(b));
        const fragment = document.createDocumentFragment();
        if (packets.size) fragment.append(olderControl());
        let lastDay = '';
        const parents = new Map(visible.map(p => [String(p.packet_id ?? p.id), p]));
        for (const packet of visible) {
            const date = new Date(timeOf(packet) / 1000);
            const day = MeshI18n.named(date.toLocaleDateString(MeshI18n.locale, { weekday:'long', month:'long', day:'numeric', year:'numeric' }));
            if (day !== lastDay) {
                const separator = document.createElement('div');
                separator.className = 'chat-date-sep'; separator.textContent = day;
                fragment.append(separator); lastDay = day;
            }
            const row = document.createElement('article');
            row.className = `chat-line${highlights.has(String(packet.id)) ? ' flash' : ''}`;
            row.dataset.packetId = packet.id;
            let hash = 0;
            for (const char of String(packet.from_node_id)) hash = (hash * 31 + char.charCodeAt(0)) >>> 0;
            // The time is the message's link to its packet, as a chat's timestamps are.
            const time = document.createElement('time');
            time.dateTime = date.toISOString();
            time.textContent = date.toLocaleTimeString(MeshI18n.locale, {hour:'2-digit', minute:'2-digit', hour12:false});
            const stamp = document.createElement('a');
            stamp.className = 'chat-time'; stamp.href = packetUrl(packet.id);
            stamp.title = `${date.toLocaleString(MeshI18n.locale)} · ${chatLang.view_packet_details || MeshI18n.t("View packet details")}`;
            stamp.append(time);
            const nick = document.createElement('a');
            nick.className = 'chat-nick'; nick.href = `/node/${encodeURIComponent(packet.from_node_id)}`;
            nick.textContent = nodeName(packet); nick.title = nodeName(packet); nick.style.color = colors[hash % colors.length];
            const message = document.createElement('div'); message.className = 'chat-message';
            // Mesh payloads and node names are untrusted text, never markup.
            message.textContent = packet.payload ?? '';
            if (packet.reply_id) {
                const reply = document.createElement('span'); reply.className = 'replying-to';
                const parent = parents.get(String(packet.reply_id)) || packets.get(String(packet.reply_id));
                reply.append(`${chatLang.replying_to || MeshI18n.t("Replying to:")} `);
                if (parent) reply.append(`${nodeName(parent)}: ${parent.payload || ''}`);
                else {
                    const link = document.createElement('a'); link.href = packetUrl(packet.reply_id);
                    link.textContent = String(packet.reply_id); reply.append(link);
                }
                message.append(reply);
            }
            const meta = document.createElement('span'); meta.className = 'chat-meta';
            const tag = document.createElement('span'); tag.className = 'chat-channel';
            const tagName = document.createElement('span'); tagName.className = 'chat-channel-name';
            tagName.textContent = packet.channel || MeshI18n.t("Unknown channel");
            tag.append(tagName);
            if (packet.channel && window.MeshChannels) tag.style.setProperty('--channel-color', MeshChannels.color(packet.channel));
            meta.append(tag); row.append(stamp, nick, message, meta); fragment.append(row);
        }
        if (!visible.length) {
            const empty = document.createElement('p'); empty.className = 'chat-empty';
            empty.textContent = filtered() ? MeshI18n.t("No messages match your filters.") : MeshI18n.t("No text messages received yet.");
            fragment.append(empty);
        }
        const previousTop = log.scrollTop;
        log.replaceChildren(fragment);
        document.getElementById('chat-count').textContent = MeshI18n.t(visible.length === 1 ? MeshI18n.t("{count} message") : MeshI18n.t("{count} messages"), {count: visible.length});
        if (scrollToBottom) goLatest(); else log.scrollTop = previousTop;
        syncLatest();
    }

    // The top of the list: earlier messages to load, loading, or no more.
    function olderControl() {
        const top = document.createElement('div');
        top.className = 'chat-older';
        if (olderDone) {
            top.textContent = MeshI18n.t("No earlier messages.");
        } else if (olderLoading) {
            top.textContent = MeshI18n.t("Loading earlier messages…");
        } else {
            const button = document.createElement('button');
            button.type = 'button'; button.className = 'mesh-button';
            button.textContent = MeshI18n.t("Load earlier messages");
            button.addEventListener('click', loadOlder);
            top.append(button);
        }
        return top;
    }

    // The page before the oldest message loaded, keeping in view what was.
    async function loadOlder() {
        if (olderLoading || olderDone || !loaded) return;
        const mine = generation;
        olderLoading = true;
        render();
        try {
            const response = await fetch(pageUrl({before: olderBefore}));
            if (!response.ok) throw new Error(`HTTP ${response.status}`);
            const data = await response.json();
            if (!Array.isArray(data.packets)) throw new Error('Invalid packet response');
            if (mine !== generation) return;
            for (const packet of data.packets) {
                if (!toEveryone(packet) || packets.has(String(packet.id))) continue;
                packets.set(String(packet.id), packet);
                addChannel(packet.channel);
            }
            olderBefore = data.next_before ?? null;
            olderDone = olderBefore === null;
        } catch (error) {
            console.error('Chat older:', error);
        } finally {
            if (mine === generation) {
                olderLoading = false;
                const height = log.scrollHeight, top = log.scrollTop;
                render();
                log.scrollTop = top + log.scrollHeight - height;
            }
        }
    }

    async function fetchMessages() {
        if (paused || busy === generation || document.hidden) return;
        const mine = busy = generation;
        try {
            const response = await fetch(pageUrl(lastTime ? {since: lastTime} : {}));
            if (!response.ok) throw new Error(`HTTP ${response.status}`);
            const data = await response.json();
            if (!Array.isArray(data.packets)) throw new Error('Invalid packet response');
            // Answered for a filter that has changed since: its own fetch follows.
            if (mine !== generation) return;
            // Those shown until now stay until the first page for another
            // filter arrives, rather than blinking out on every key pressed.
            if (!loaded) packets.clear();
            const follow = !loaded || atBottom();
            const added = new Set();
            for (const packet of data.packets) {
                if (!toEveryone(packet)) continue;
                const id = String(packet.id);
                if (!packets.has(id)) { packets.set(id, packet); added.add(id); }
                addChannel(packet.channel);
            }
            // The first page says where the older ones start.
            if (!loaded) {
                olderBefore = data.next_before ?? null;
                olderDone = olderBefore === null;
            }
            if (!loaded || added.size) render(follow, loaded ? added : new Set());
            if (loaded && !follow && added.size) {
                unread += added.size;
                showUnread();
            }
            lastTime = data.latest_import_time || lastTime;
            loaded = true;
            setStatus(paused ? MeshI18n.t("Paused") : MeshI18n.t("Live"), paused ? 'paused' : 'live');
            document.getElementById('chat-updated').textContent = MeshI18n.t("Updated {time}", {time: new Date().toLocaleTimeString(MeshI18n.locale, {hour:"2-digit",minute:"2-digit"})});
        } catch (error) {
            if (mine !== generation) return;
            console.error('Chat fetch:', error);
            if (!paused) setStatus(MeshI18n.t("Retrying…"), 'error');
            if (!loaded) log.innerHTML = `<p class="chat-empty">${MeshI18n.h("Unable to load messages. Retrying automatically…")}</p>`;
        } finally { if (busy === mine) busy = null; }
    }

    // Another filter, other messages: from the latest again, with what was
    // shown kept until they arrive. A search waits for a pause in the typing.
    function refilter() {
        generation++;
        lastTime = null; loaded = false;
        olderBefore = null; olderLoading = false; olderDone = false;
        unread = 0; showUnread();
        if (!paused) setStatus(MeshI18n.t("Connecting…"), 'loading');
        fetchMessages();
    }
    let typing = null;
    channel.addEventListener('change', refilter);
    search.addEventListener('input', () => { clearTimeout(typing); typing = setTimeout(refilter, 300); });
    latest.addEventListener('click', goLatest);
    log.addEventListener('scroll', () => {
        if (atBottom()) { unread = 0; showUnread(); } else syncLatest();
        // Only in a list long enough to scroll, and scrolled near its top: a
        // short, filtered one sits at the top without asking for the whole
        // history, and has the button for that.
        const scrolls = log.scrollHeight > log.clientHeight + 300;
        if (scrolls && log.scrollTop < 150) loadOlder();
    });
    pause.addEventListener('click', () => {
        paused = !paused; pause.setAttribute('aria-pressed', String(paused));
        pause.textContent = paused ? MeshI18n.t("Resume") : MeshI18n.t("Pause");
        setStatus(paused ? MeshI18n.t("Paused") : MeshI18n.t("Connecting…"), paused ? 'paused' : 'loading');
        if (!paused) fetchMessages();
    });
    document.addEventListener('visibilitychange', () => { if (!document.hidden) fetchMessages(); });

    // Load optional translations and channel metadata without delaying messages.
    (async () => {
        try {
            const cfg = await window._siteConfigPromise;
            const response = await fetch(`/api/v1/lang?lang=${encodeURIComponent(window.meshLanguage || cfg?.site?.language || 'en')}&section=chat`);
            if (!response.ok) return;
            chatLang = await response.json();
            document.querySelectorAll('[data-chat-translate]').forEach(el => {
                if (chatLang[el.dataset.chatTranslate]) el.textContent = chatLang[el.dataset.chatTranslate];
            });
            if (loaded) render(atBottom());
        } catch (error) { console.error('Chat translations:', error); }
    })();
    // The channels of every message the filter can find, however long ago it
    // was sent, and none without one.
    (async () => {
        try {
            const response = await fetch('/api/v1/messages/channels');
            if (!response.ok) return;
            const data = await response.json();
            for (const name of data.channels || []) addChannel(name);
        } catch (error) { console.error('Chat channels:', error); }
    })();
    await fetchMessages();
    setInterval(fetchMessages, 5000);
});
