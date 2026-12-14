// ViceTunes page script (schema v1). The ONLY place that knows Spotify's markup: when the web player
// changes, fix the selectors in SEL / the readers below and nothing else.
//
// It runs in the user's own logged-in player page and reads what a person sees (Media Session
// metadata, the player bar, the lists on screen) and presses the page's own buttons. It never
// reads tokens, cookies, storage or network traffic, never calls Spotify's endpoints, never
// listens to keyboard input, and does not touch ads, limits or playback internals.
//
// Messages to the host: window.chrome.webview.postMessage(JSON string) with {v:1, t:<type>, ...}.
// Messages from the host: __vt.cmd(JSON string) with {id, op, ...}. Every command is answered by
// one message with the same id (t:"ack" with ok/why, or the data type it asked for).
(() => {
  'use strict';
  if (window.top !== window || window.__vtv1) return;
  const V = 1;
  const LIMIT = { items: 60, tracks: 500, title: 200, device: 60, devices: 24 };

  // ---- selectors: one list per thing, tried in order -------------------------------------------
  const SEL = {
    playpause: ['[data-testid="control-button-playpause"]'],
    next: ['[data-testid="control-button-skip-forward"]'],
    prev: ['[data-testid="control-button-skip-back"]'],
    repeat: ['[data-testid="control-button-repeat"]'],
    position: ['[data-testid="playback-position"]'],
    duration: ['[data-testid="playback-duration"]'],
    progress: ['[data-testid="playback-progressbar"] input[type="range"]'],
    progressBar: ['[data-testid="playback-progressbar"]'],
    volume: ['[data-testid="volume-bar"] input[type="range"]'],
    queueBtn: ['[data-testid="control-button-queue"]'],
    controls: ['[data-testid="general-controls"]', '[data-testid="player-controls"]'],
    nowWidget: ['[data-testid="now-playing-widget-v2"]', '[data-testid="now-playing-widget"]'],
    libGrid: ['nav [role="grid"]', '[aria-label="Your Library"][role="grid"]', '#Desktop_LeftSidebar_Id [role="grid"]'],
    main: ['main'],
    queuePanel: ['aside[aria-label="Queue"]', '[data-testid="queue-panel"]'],
    loginBtn: ['[data-testid="login-button"]'],
    userWidget: ['[data-testid="user-widget-link"]', '[data-testid="user-widget-avatar"]'],
    trackRow: ['[data-testid="tracklist-row"]'],
    heroPlay: ['[data-testid="action-bar-row"] [data-testid="play-button"]', '[data-testid="play-button"][data-encore-id="buttonPrimary"]'],
    nowBar: ['[data-testid="now-playing-bar"]', 'footer'],
    // The strip the page adds under the bar while ANOTHER device has the playback ("Playing on <name>").
    remoteLink: ['button[data-encore-id="textLink"] span[aria-live="polite"]'],
    connectBtn: ['button[aria-describedby="connect-message-nudge"]', 'button[aria-label="Connect to a device"]'],
    devicePanel: ['aside[aria-label="Connect to a device"]'],
    deviceRow: ['[data-testid="device-picker-row-sidepanel"]'],
    deviceTitle: ['p[data-encore-id="listRowTitle"]'],
    panelClose: ['[data-testid="PanelHeader_CloseButton"] button'],
  };
  const $ = (s, r = document) => { try { return r.querySelector(s); } catch (e) { return null; } };
  const $$ = (s, r = document) => { try { return Array.from(r.querySelectorAll(s)); } catch (e) { return []; } };
  const pick = (key, root = document) => { for (const s of SEL[key]) { const e = $(s, root); if (e) return e; } return null; };
  const pickAll = (key, root = document) => { for (const s of SEL[key]) { const e = $$(s, root); if (e.length) return e; } return []; };
  const txt = (e) => (e && e.textContent ? e.textContent.replace(/\s+/g, ' ').trim() : '');
  // Text of a subtitle ("Song", "Radiohead") with its parts apart; the explicit badge is dropped.
  function parts(e) {
    if (!e) return "";
    const out = [];
    const walk = (n) => {
      if (n.nodeType === 3) { const s = n.textContent.replace(/\s+/g, " ").trim(); if (s) out.push(s); return; }
      if (n.nodeType !== 1) return;
      const lab = (n.getAttribute("aria-label") || n.getAttribute("title") || "").toLowerCase();
      if (/explicit/.test(lab) || (n.children.length === 0 && n.textContent.trim() === "E" && n.textContent.length < 3 && n.tagName !== "A")) return;
      for (const c of n.childNodes) walk(c);
    };
    walk(e);
    if (!out.length) return "";
    const rest = out.slice(1).join(" ").replace(/\s+([,.])/g, "$1");
    return rest ? out[0] + " • " + rest : out[0];
  }
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const clip = (s, n) => (s || '').toString().slice(0, n);
  async function until(fn, ms = 4000, step = 80) {
    const end = Date.now() + ms;
    for (;;) { const v = fn(); if (v) return v; if (Date.now() > end) return null; await sleep(step); }
  }
  const post = (o) => {
    try { window.chrome.webview.postMessage(JSON.stringify(Object.assign({ v: V }, o))); } catch (e) { /* host gone */ }
  };

  // ---- small readers --------------------------------------------------------------------------
  function parseClock(s) {
    const m = /^(?:(\d+):)?(\d+):(\d\d)$/.exec((s || '').trim());
    if (!m) return null;
    return ((+(m[1] || 0)) * 3600 + (+m[2]) * 60 + (+m[3])) * 1000;
  }
  function uriOfHref(href) {
    const m = /^(?:https:\/\/open\.spotify\.com)?\/(track|album|artist|playlist|show|episode)\/([A-Za-z0-9]{10,32})(?:[/?#]|$)/.exec(href || '');
    return m ? `spotify:${m[1]}:${m[2]}` : null;
  }
  const isUri = (u) => /^spotify:(track|album|artist|playlist|show|episode|collection):[A-Za-z0-9]{1,32}$/.test(u || '');
  function bestArtwork(md) {
    if (!md || !md.artwork || !md.artwork.length) return null;
    let best = null, bs = 0;
    for (const a of md.artwork) {
      const m = /(\d+)x(\d+)/.exec(a.sizes || '');
      const s = m ? +m[1] : 0;
      // The largest one up to 700 px (the phone shows 340 px); otherwise the smallest above that.
      const score = s <= 700 ? s : 700 - (s - 700) / 100;
      if (!best || score > bs) { best = a; bs = score; }
    }
    return best && best.src ? best.src : null;
  }
  const coverOf = (root) => {
    const img = $('img[src^="https://"]', root);
    return img ? img.src : null;
  };

  // ---- Now Playing ----------------------------------------------------------------------------
  const prevNp = { key: '', t: 0, pos: -1, at: 0 };
  function shuffleBtn() {
    const c = pick('controls');
    const t = pick('prev');
    if (!c || !t) return null;
    const dedicated = $('[data-testid="control-button-shuffle"]');
    if (dedicated) return dedicated;
    // The shuffle button is the one before "previous" in the control row (its label is localised).
    const all = $$('button', c);
    const i = all.indexOf(t);
    return i > 0 ? all[i - 1] : null;
  }
  function shuffleOn(b) {
    if (!b) return false;
    const ac = b.getAttribute('aria-checked'), ap = b.getAttribute('aria-pressed');
    if (ac === 'true' || ap === 'true') return true;
    if (ac === 'false' || ap === 'false') return false;
    const l = (b.getAttribute('aria-label') || '').toLowerCase();
    if (/^(disable|turn off|shuffle(?: is)? on)/.test(l)) return true;
    if (/^(enable|turn on)/.test(l)) return false;
    // Localised label: the active button is drawn in the accent colour (green).
    const svg = $('svg', b) || b;
    const m = /rgb\((\d+), (\d+), (\d+)/.exec(getComputedStyle(svg).color || '');
    return !!m && +m[2] > 150 && +m[2] > +m[1] * 1.4 && +m[2] > +m[3] * 1.4;
  }
  function repeatMode(b) {
    if (!b) return 'off';
    const c = b.getAttribute('aria-checked');
    if (c === 'mixed') return 'one';
    if (c === 'true') return 'all';
    return 'off';
  }
  // ---- another device plays ---------------------------------------------------------------------
  // The page shows a strip "Playing on <name>" (a link button with a live text, no test id) only
  // while the playback belongs to another device. The structure is the signal and works in every
  // language; the text only gives the name, and only when it starts with the English words (other
  // languages get the name from the device list instead). A name that is this browser means us.
  const THIS_DEVICE = /^this (web )?(browser|player)\b/i;
  function readRemote() {
    const bar = pick('nowBar');
    if (!bar) return { remote: false, name: '' };
    let el = pickAll('remoteLink', bar)[0] || null;
    if (!el) el = $$('span', bar).find((s) => s.children.length === 0 && /^playing on\s+\S/i.test(txt(s))) || null;
    const text = txt(el);
    if (!el || !text) return { remote: false, name: '' };
    // The structure alone is the signal; as a check it must carry the speaker icon next to it or say the words.
    const btn = el.closest('button');
    if (!/^playing on\s/i.test(text) && !(btn && btn.parentElement && $('svg', btn.parentElement))) return { remote: false, name: '' };
    const m = /^(?:playing|listening) on\s+(.+)$/i.exec(text);
    const name = m ? clip(m[1], LIMIT.device) : '';
    if (THIS_DEVICE.test(name)) return { remote: false, name: '' };
    return { remote: true, name };
  }
  const remoteNow = () => readRemote().remote;

  function readNp() {
    const md = navigator.mediaSession && navigator.mediaSession.metadata;
    const pp = pick('playpause');
    const nextB = pick('next'), prevB = pick('prev');
    const label = pp ? (pp.getAttribute('aria-label') || '') : '';
    const posMs = parseClock(txt(pick('position')));
    const durText = parseClock(txt(pick('duration')));
    const prog = pick('progress');
    const durMs = prog && +prog.max > 0 ? +prog.max : durText;
    const vol = pick('volume');
    const w = pick('nowWidget');
    const ad = /^advertisement$/i.test(md ? md.title : '') ||
      !!(w && $('[data-testid*="ad-" i], a[href*="/ads/" i]', w)) ||
      !!$('[data-testid="ad-link"], [data-testid="advertisement"]');
    // Playing: the button says "Pause" (English), or - for other languages - the clock is moving.
    let playing = /pause/i.test(label);
    const now = Date.now();
    const moving = posMs !== null && prevNp.pos >= 0 && posMs !== prevNp.pos && now - prevNp.at < 3000;
    if (!/pause|play/i.test(label) && label) playing = moving;
    prevNp.pos = posMs === null ? -1 : posMs; prevNp.at = now;
    const sb = shuffleBtn(), rb = pick('repeat');
    const rem = readRemote();
    return {
      title: md ? clip(md.title, LIMIT.title) : '', artist: md ? clip(md.artist, LIMIT.title) : '',
      album: md ? clip(md.album, LIMIT.title) : '', cover: md ? bestArtwork(md) : null,
      ad, playing: !!pp && playing && !!(md && md.title), hasTrack: !!(md && md.title),
      pos: posMs === null ? 0 : posMs, dur: durMs || 0,
      volume: vol ? Math.round(+vol.value * (100 / (+vol.max || 1))) : null,
      shuffle: shuffleOn(sb), repeat: repeatMode(rb),
      remote: rem.remote, dev: rem.name,
      can: { play: !!pp && pp.getAttribute('aria-disabled') !== 'true' && !pp.disabled,
             next: !!nextB && nextB.getAttribute('aria-disabled') !== 'true' && !nextB.disabled,
             prev: !!prevB && prevB.getAttribute('aria-disabled') !== 'true' && !prevB.disabled,
             seek: !!prog && !prog.disabled },
    };
  }
  let lastNpJson = '', lastNpPost = 0;
  function pushNp(force) {
    const np = readNp();
    const pos = np.pos;
    np.pos = 0;
    const key = JSON.stringify(np);
    const now = Date.now();
    if (force || key !== lastNpJson || now - lastNpPost > 5000) {
      lastNpJson = key; lastNpPost = now;
      np.pos = pos;
      post({ t: 'np', np });
    }
  }

  // ---- health ---------------------------------------------------------------------------------
  function readHealth() {
    const f = {};
    for (const k of ['playpause', 'next', 'prev', 'position', 'progress', 'volume', 'queueBtn', 'connectBtn', 'libGrid', 'main']) f[k] = !!pick(k);
    const loggedOut = !!pick('loginBtn') && !pick('userWidget');
    return { features: f, loggedOut, path: location.pathname === '/' ? '/' : location.pathname.split('/')[1] || '' };
  }
  let lastHealth = '';
  function pushHealth(force) {
    const h = readHealth();
    const k = JSON.stringify(h);
    if (force || k !== lastHealth) { lastHealth = k; post({ t: 'health', health: h }); }
  }

  // ---- navigation (the page's own router; no reload, playback goes on) -------------------------
  function navigate(path) {
    if (location.pathname === path) return;
    history.pushState({}, '', path);
    window.dispatchEvent(new PopStateEvent('popstate', { state: {} }));
  }
  function scrollParent(el) {
    for (let e = el && el.parentElement; e; e = e.parentElement) {
      const cs = getComputedStyle(e);
      if (/(auto|scroll)/.test(cs.overflowY) && e.scrollHeight > e.clientHeight + 4) return e;
    }
    return null;
  }

  // ---- library (the sidebar list the person sees) ----------------------------------------------
  const lib = { rows: new Map(), count: 0 };
  function libKind(u) { return u ? u.split(':')[1] : ''; }
  function readLibRows() {
    const grid = pick('libGrid');
    if (!grid) return false;
    lib.count = +grid.getAttribute('aria-rowcount') || lib.count;
    for (const row of $$('[role="row"]', grid)) {
      const idx = +row.getAttribute('aria-rowindex');
      const t = $('[id^="listrow-title-spotify:"]', row);
      if (!idx || !t) continue;
      const uri = t.id.slice('listrow-title-'.length);
      if (!isUri(uri)) continue;
      const sub = $('[id^="listrow-subtitle-spotify:"]', row);
      lib.rows.set(idx, { u: uri, t: clip(txt(t), LIMIT.title), s: clip(txt(sub), LIMIT.title), c: coverOf(row) });
    }
    return true;
  }
  async function libraryOp(c) {
    const grid = pick('libGrid');
    if (!grid) return { t: 'err', why: 'library-missing' };
    const sc = scrollParent(grid) || grid.parentElement;
    const kinds = c.tab === 'albums' ? ['album'] : ['playlist'];
    if (!c.more) { lib.rows.clear(); sc.scrollTop = 0; await sleep(250); }
    else { sc.scrollTop += Math.max(200, sc.clientHeight * 0.85); await sleep(250); }
    let steps = 0, found = 0, end = false;
    const want = c.more ? 12 : 8;
    for (;;) {
      await until(() => $$('[role="row"]', grid).some((r) => $('[id^="listrow-title-spotify:"]', r)), 2500);
      readLibRows();
      found = Array.from(lib.rows.values()).filter((r) => kinds.includes(libKind(r.u))).length;
      end = sc.scrollTop + sc.clientHeight >= sc.scrollHeight - 6 || (lib.count && Math.max(0, ...lib.rows.keys()) >= lib.count);
      if (end || found >= (c.have || 0) + want || ++steps >= 12) break;
      sc.scrollTop += Math.max(200, sc.clientHeight * 0.85);
      await sleep(250);
    }
    const idxs = Array.from(lib.rows.keys()).sort((a, b) => a - b);
    const items = [];
    for (const i of idxs) {
      const r = lib.rows.get(i);
      if (kinds.includes(libKind(r.u))) items.push(r);
      if (items.length >= LIMIT.tracks) break;
    }
    const liked = Array.from(lib.rows.values()).find((r) => r.u === 'spotify:collection:tracks');
    return { t: 'lib', tab: c.tab, items, end, liked: liked ? liked.s : null };
  }

  // ---- collections (playlist, album, artist, liked songs) --------------------------------------
  const coll = { uri: '', tracks: new Map(), title: '', sub: '', end: false };
  function pathOfUri(uri) {
    const p = uri.split(':');
    if (p[1] === 'collection') return '/collection/tracks';
    return `/${p[1]}/${p[2]}`;
  }
  function readHeader() {
    const main = pick('main');
    const h1 = $('h1', main) || $('[data-testid="entityTitle"]', main);
    const sub = $('[data-testid="creator-link"]', main) || $('[data-testid="entity-header"] a[href^="/artist/"]', main) || $('[data-testid="entity-header"] a[href^="/user/"]', main);
    return { title: clip(txt(h1), LIMIT.title), sub: clip(txt(sub), LIMIT.title), cover: coverOf($('[data-testid="entity-header"]', main) || main) };
  }
  function readTrackRows() {
    const main = pick('main');
    const head = readHeader();
    for (const r of pickAll('trackRow', main)) {
      const rowEl = r.closest('[aria-rowindex]') || r.parentElement;
      const idx = +(rowEl && rowEl.getAttribute('aria-rowindex'));
      if (!idx) continue;
      const link = $('a[data-testid="internal-track-link"]', r) || $('a[href^="/track/"]', r);
      const uri = link ? uriOfHref(link.getAttribute('href')) : null;
      if (!uri) continue;
      const artists = $$('a[href^="/artist/"]', r).map(txt).filter(Boolean);
      const albumA = $('a[href^="/album/"]', r);
      let dur = 0;
      for (const d of $$('div,span', r)) { if (d.children.length === 0) { const ms = parseClock(txt(d)); if (ms !== null) dur = ms; } }
      coll.tracks.set(idx, { u: uri, t: clip(txt(link), LIMIT.title), a: clip(artists.join(', '), LIMIT.title) || head.sub,
        al: clip(txt(albumA), LIMIT.title) || (coll.uri.includes(':album:') ? head.title : ''), d: dur, c: coverOf(r) || (coll.uri.includes(':album:') ? head.cover : null) });
    }
  }
  async function collectionOp(c) {
    if (!isUri(c.uri)) return { t: 'err', why: 'bad-uri' };
    const fresh = !c.more || coll.uri !== c.uri;
    if (fresh) {
      coll.uri = c.uri; coll.tracks.clear(); coll.end = false;
      navigate(pathOfUri(c.uri));
      const ok = await until(() => pick('trackRow') || $('[data-testid="action-bar-row"]'), 6000);
      if (!ok) return { t: 'err', why: 'collection-missing', uri: c.uri };
      await sleep(250);
    }
    const first = pick('trackRow');
    const sc = first ? scrollParent(first) : null;
    if (!fresh && sc) { sc.scrollTop += Math.max(200, sc.clientHeight * 0.85); await sleep(300); }
    await until(() => pick('trackRow'), 2500);
    readTrackRows();
    const head = readHeader();
    if (sc) coll.end = sc.scrollTop + sc.clientHeight >= sc.scrollHeight - 6;
    else coll.end = true;
    // contiguous prefix by row index
    const keys = Array.from(coll.tracks.keys()).sort((a, b) => a - b);
    const out = [];
    const base = keys.length ? keys[0] : 0;
    for (let i = 0; i < keys.length && out.length < LIMIT.tracks; i++) {
      if (i > 0 && keys[i] !== keys[i - 1] + 1) break;
      out.push(coll.tracks.get(keys[i]));
    }
    return { t: 'coll', uri: c.uri, title: head.title, sub: head.sub, cover: head.cover, tracks: out, end: coll.end || out.length >= LIMIT.tracks, base };
  }
  // Presses the play button of a row or header. The same button says "Pause" while that very thing
  // plays: then there is nothing to do. `find` is asked again for a second try.
  function clickPlay(root) {
    const b = $('button[data-testid="play-button"]', root) || $('button[aria-label^="Play"]', root);
    if (!b) return !!$('button[aria-label^="Pause"]', root);
    if (/^pause/i.test(b.getAttribute('aria-label') || '')) return true;
    b.click();
    return true;
  }
  // A click can be lost while the page is busy or its player still connects: when no music runs
  // after a while, press once more. Music that already runs is never touched again.
  async function playSure(find) {
    const first = find();
    if (!first || !clickPlay(first)) return false;
    if (await until(() => readNp().playing, 3000, 100)) return true;
    const again = find();
    if (again) clickPlay(again);
    return true;
  }
  async function playCollection(c) {
    if (!isUri(c.uri)) return { ok: false, why: 'bad-uri' };
    { const h = await ensureHere(); if (!h.ok) return h; }
    navigate(pathOfUri(c.uri));
    await until(() => pick('heroPlay') || pick('trackRow'), 6000);
    const b = pick('heroPlay');
    if (!b) return { ok: false, why: 'play-missing' };
    if (b.disabled || b.getAttribute('aria-disabled') === 'true') return { ok: false, why: 'disabled' };
    await playSure(() => { const h = pick('heroPlay'); return h && h.parentElement; });
    return { ok: true };
  }
  async function playTrackIn(c) {
    { const h = await ensureHere(); if (!h.ok) return h; }
    // c.uri is the collection, c.track the wanted track's uri (and c.idx its row index)
    if (coll.uri !== c.uri) { const r = await collectionOp({ uri: c.uri, more: false }); if (r.t === 'err') return { ok: false, why: r.why }; }
    const findRow = () => pickAll('trackRow').find((r) => { const l = $('a[href^="/track/"]', r); return l && uriOfHref(l.getAttribute('href')) === c.track; });
    let row = null;
    for (let tries = 0; tries < 8 && !row; tries++) {
      row = findRow();
      if (row) break;
      const first = pick('trackRow');
      const sc = first && scrollParent(first);
      if (!sc) break;
      sc.scrollTop = Math.max(0, (c.idx - 2) * 56 + (tries ? tries * 200 : 0));
      await sleep(350);
    }
    if (!row) return { ok: false, why: 'row-missing' };
    if (!(await playSure(findRow))) return { ok: false, why: 'play-missing' };
    return { ok: true };
  }

  // ---- search ---------------------------------------------------------------------------------
  // Spotify has two layouts for the results: one list with everything mixed, and shelves (songs as
  // track rows, the rest as cards). Both are read the same way: one entry per row or card.
  const RESULT = '[data-testid="tracklist-row"], [data-encore-id="card"], [role="grid"] [role="row"]';
  const resultUri = (row) => {
    for (const a of $$('a[href]', row)) { const u = uriOfHref(a.getAttribute('href')); if (u) return u; }
    return null;
  };
  function resultRows() {
    const main = pick('main');
    if (!main || !location.pathname.startsWith('/search/')) return [];
    return $$(RESULT, main).filter((r, i, a) => !a.some((p) => p !== r && p.contains(r)))
      .map((row) => ({ row, u: resultUri(row) })).filter((e) => e.u);
  }
  const resultSig = () => resultRows().map((e) => e.u).join(' ');
  const search = { q: null, latest: 0 };
  const decoded = (p) => { try { return decodeURIComponent(p); } catch (e) { return p; } };
  // Shows the results of `q` and waits until they are really its own and complete: for up to a
  // second and more the page still shows the results of the search before, then builds the new list.
  async function showSearch(q) {
    if (search.q !== q || decoded(location.pathname) !== '/search/' + q) {
      const old = resultSig();
      search.q = null;
      navigate('/search/' + encodeURIComponent(q));
      // The same results as before can be right (a query written differently): go on after a while.
      await until(() => { const s = resultSig(); return s && s !== old; }, old ? 4000 : 6000);
    }
    let last = '', since = Date.now();
    await until(() => {
      const s = resultSig();
      if (s !== last) { last = s; since = Date.now(); }
      return s && Date.now() - since >= 250;
    }, 3000, 60);
    if (last) search.q = q;
    return !!last;
  }
  async function searchOp(c) {
    const q = clip((c.q || '').trim(), 100);
    // A newer search is already waiting: its answer is the one that counts.
    if (!q || (c.id && c.id < search.latest)) return { t: 'search', q, items: [] };
    if (!(await showSearch(q))) return { t: 'search', q, items: [], empty: true };
    const seen = new Set(), by = { track: [], artist: [], album: [], playlist: [] };
    let top = null;
    for (const { row, u } of resultRows()) {
      const kind = u.split(':')[1];
      if (!by[kind] || seen.has(u)) continue;
      seen.add(u);
      const t = $('[id^="listrow-title-"], [id^="card-title-"]', row) ||
        $$('a[href]', row).find((a) => uriOfHref(a.getAttribute('href')) === u && txt(a));
      const s = $('[id^="listrow-subtitle-"], [id^="card-subtitle-"]', row);
      let sub = s ? parts(s) : '';
      if (!s && kind === 'track') sub = ['Song', $$('a[href^="/artist/"]', row).map(txt).join(', ')].filter(Boolean).join(' • ');
      const e = { u, t: clip(txt(t), LIMIT.title), s: clip(sub, LIMIT.title), c: coverOf(row) };
      if (!e.t) continue;
      if (!top) top = e; else by[kind].push(e);
    }
    // The best match, then songs first: the page mixes in so many playlists that they hid the songs.
    const items = top ? [top, ...by.track.slice(0, 20), ...by.artist.slice(0, 6), ...by.album.slice(0, 8), ...by.playlist.slice(0, 10)] : [];
    return { t: 'search', q, items };
  }

  async function playSearch(c) {
    const q = clip((c.q || '').trim(), 100);
    if (!q || !isUri(c.track)) return { ok: false, why: 'bad-uri' };
    { const h = await ensureHere(); if (!h.ok) return h; }
    const findRow = () => { const e = resultRows().find((x) => x.u === c.track); return e && e.row; };
    if (!findRow()) await showSearch(q);
    if (!(await until(findRow, 3000))) return { ok: false, why: 'row-missing' };
    return (await playSure(findRow)) ? { ok: true } : { ok: false, why: 'play-missing' };
  }

  // ---- queue ----------------------------------------------------------------------------------
  // The songs of the queue panel in order, without the one under "Now playing". The list on the phone
  // and "play this one" both use it, so their positions always mean the same song.
  function queueRows(panel) {
    const heads = $$('h2,h3', panel);
    const rows = $$('[role="row"], [data-testid*="queue" i] [role="group"]', panel).filter((r, i, a) => !a.some((p) => p !== r && p.contains(r)));
    // headings in document order: Now playing, [Next in queue], Next from: <context>
    const hOf = (row) => { let n = -1; for (let i = 0; i < heads.length; i++) if (heads[i].compareDocumentPosition(row) & Node.DOCUMENT_POSITION_FOLLOWING) n = i; return n; };
    const out = [];
    for (const row of rows) {
      const sec = hOf(row);
      if (sec <= 0) continue;
      const t = clip(txt($('[id^="listrow-title-"]', row) || $('p', row)), LIMIT.title);
      if (!t) continue;
      const a = clip($$('a[href^="/artist/"]', row).map(txt).join(', '), LIMIT.title);
      out.push({ row, sec, t, a, isUser: heads.length >= 3 && sec === 1 });
    }
    return { heads, list: out };
  }
  async function queueOp() {
    let opened = false;
    let panel = pick('queuePanel');
    const b = pick('queueBtn');
    if (!panel) {
      if (!b) return { t: 'err', why: 'queue-missing' };
      b.click(); opened = true;
      panel = await until(() => pick('queuePanel'), 3000);
      if (!panel) return { t: 'err', why: 'queue-missing' };
    }
    await until(() => $$('[role="row"]', panel).length || $$('h2', panel).length > 1, 2500);
    await sleep(250);
    const { heads, list } = queueRows(panel);
    const user = [], up = [];
    let ctx = '';
    const last = heads.length - 1;
    for (const { row, t, a, isUser } of list) {
      let uri = null;
      for (const a of $$('a[href]', row)) { const u = uriOfHref(a.getAttribute('href')); if (u && u.includes(':track:') ) { uri = u; break; } }
      const e = { u: uri || '', t, a, c: coverOf(row), d: 0 };
      (isUser ? user : up).push(e);
      if (user.length + up.length >= 50) break;
    }
    if (heads.length >= 2) { const m = /:\s*(.+)$/.exec(txt(heads[last])); ctx = m ? clip(m[1], LIMIT.title) : ''; }
    if (opened && b) b.click();
    return { t: 'queue', ctx, user, up };
  }
  async function playQueue(c) {
    { const h = await ensureHere(); if (!h.ok) return h; }
    let panel = pick('queuePanel');
    const b = pick('queueBtn');
    let opened = false;
    if (!panel && b) { b.click(); opened = true; panel = await until(() => pick('queuePanel'), 3000); }
    if (!panel) return { ok: false, why: 'queue-missing' };
    await until(() => queueRows(panel).list.length, 2500);
    await sleep(250);
    // The queue may have moved on since the phone read it: take the song that was chosen, the one
    // nearest to its old position when it is in there twice.
    const find = () => {
      const l = queueRows(panel).list;
      const same = (e) => !c.title || (e.t === c.title && (!c.artist || e.a === c.artist));
      let best = -1;
      l.forEach((e, i) => { if (same(e) && (best < 0 || Math.abs(i - c.index) < Math.abs(best - c.index))) best = i; });
      if (!c.title) best = c.index;
      return l[best] && l[best].row;
    };
    const ok = await playSure(find);
    if (opened && b) { await sleep(200); b.click(); }
    return ok ? { ok: true } : { ok: false, why: 'row-missing' };
  }

  // ---- the device picker (Spotify Connect) -----------------------------------------------------------
  // Opened like the queue panel: we open it only when we need it, read it or click a row, and close it
  // again when we opened it, so the page is left as it was. One picker job at a time.
  let pickerJob = Promise.resolve();
  const withPicker = (fn) => { const r = pickerJob.then(fn, fn); pickerJob = r.catch(() => {}); return r; };
  const devicePanel = () => {
    const p = pick('devicePanel');
    if (p) return p;
    const h = document.getElementById('listrow-title-device-picker-header');
    return h ? h.closest('aside') : null;
  };
  // The rows in the order the person sees them: the current device first, then the others.
  function readPickerRows(panel) {
    const out = [];
    for (const row of pickAll('deviceRow', panel)) {
      const t = pick('deviceTitle', row);
      const name = clip(txt(t), LIMIT.device);
      if (!name) continue;
      const cur = !!row.querySelector('#listrow-title-device-picker-header');
      const m = /^listrow-title-([A-Za-z0-9_-]{1,64})$/.exec((t && t.id) || '');
      const key = !cur && m ? m[1] : '';
      out.push({ i: out.length, key, name, cur, me: THIS_DEVICE.test(name), row });
    }
    return out.slice(0, LIMIT.devices);
  }
  // Open it if it is closed; wait until its rows stop changing (the page fills it in slowly).
  async function openPicker() {
    let panel = devicePanel(), opened = false;
    if (!panel) {
      const b = pick('connectBtn');
      if (!b) return { err: 'connect-missing' };
      b.click(); opened = true;
      panel = await until(devicePanel, 3000);
      if (!panel) return { err: 'devices-missing' };
    }
    let last = '', since = Date.now();
    // The page may build the panel again while it fills in: always look at the one that is there now.
    await until(() => {
      const s = readPickerRows(devicePanel() || panel).map((r) => r.cur + r.name).join('|');
      if (s !== last) { last = s; since = Date.now(); }
      return s && Date.now() - since >= 450;
    }, 4000, 80);
    return { panel: devicePanel() || panel, opened, ok: !!last };
  }
  async function closePicker(opened) {
    if (!opened) return;
    const p = devicePanel();
    if (!p) return;
    const x = pick('panelClose', p);
    if (x) x.click(); else { const b = pick('connectBtn'); if (b) b.click(); }
    await until(() => !devicePanel(), 1500, 60);
  }
  const rowOut = (r) => ({ i: r.i, k: r.key, n: r.name, cur: r.cur, me: r.me });
  function devicesOp() {
    return withPicker(async () => {
      const o = await openPicker();
      if (o.err) return { t: 'err', why: o.err };
      const items = readPickerRows(devicePanel() || o.panel).map(rowOut);
      await closePicker(o.opened);
      if (!o.ok || !items.length) return { t: 'err', why: 'devices-empty' };
      return { t: 'devices', items };
    });
  }
  // Moves the playback to a device of the picker: `here` = this web player, else the row `key` / `name`.
  // It is done when the page says so: the strip "Playing on ..." is gone (here) or names the target.
  function transferOp(c) {
    return withPicker(async () => {
      const o = await openPicker();
      if (o.err) return { ok: false, why: o.err };
      const rows = readPickerRows(devicePanel() || o.panel);
      let want = null;
      if (c.here) want = rows.find((r) => r.me);
      else {
        const name = clip((c.name || '').toString(), LIMIT.device);
        want = (c.key && rows.find((r) => r.key === c.key)) ||
          rows.filter((r) => r.name === name).sort((a, b) => Math.abs(a.i - (+c.index || 0)) - Math.abs(b.i - (+c.index || 0)))[0] || null;
      }
      if (!want) { await closePicker(o.opened); return { ok: false, why: c.here ? 'this-missing' : 'row-missing' }; }
      if (want.cur) { await closePicker(o.opened); return { ok: true, why: 'already' }; }
      const btn = $('[role="button"]', want.row) || want.row;
      btn.click();
      const done = await until(() => {
        const r = readRemote();
        const head = readPickerRows(devicePanel() || o.panel).find((x) => x.cur);
        if (c.here) return !r.remote || (head && head.me);
        return (head && head.name === want.name) || (r.remote && r.name === want.name);
      }, 7000, 100);
      await closePicker(o.opened);
      pushNp(true);
      return done ? { ok: true } : { ok: false, why: 'no-change' };
    });
  }
  // Called before anything that would play: when another device has the playback, take it here first,
  // so a press never lands on the other device. A failed move stops the action.
  async function ensureHere() {
    if (!remoteNow()) return { ok: true };
    const r = await transferOp({ here: true });
    return r.ok ? { ok: true } : r;
  }

  // ---- controls -------------------------------------------------------------------------------
  const disabled = (b) => !b || b.disabled || b.getAttribute('aria-disabled') === 'true';
  function press(key, why) {
    const b = typeof key === 'string' ? pick(key) : key;
    if (!b) return { ok: false, why: 'missing' };
    if (disabled(b)) return { ok: false, why: 'disabled' };
    b.click();
    return { ok: true };
  }
  function setRange(el, value) {
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    set.call(el, String(value));
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  }
  async function seekTo(ms) {
    const bar = pick('progressBar'), inp = pick('progress');
    if (!bar || !inp || disabled(inp)) return { ok: false, why: inp ? 'disabled' : 'missing' };
    const max = +inp.max || 0;
    if (!max) return { ok: false, why: 'missing' };
    const r = bar.getBoundingClientRect();
    if (r.width < 10) { setRange(inp, Math.max(0, Math.min(max, ms))); return { ok: true, how: 'input' }; }
    // As a person does it: press on the bar at the wanted fraction and release.
    const x = r.left + Math.max(1, Math.min(r.width - 1, (ms / max) * r.width));
    const y = r.top + r.height / 2;
    const opt = { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0, view: window, pointerId: 1, pointerType: 'mouse', isPrimary: true };
    for (const [type, C] of [['pointerdown', PointerEvent], ['mousedown', MouseEvent], ['pointerup', PointerEvent], ['mouseup', MouseEvent], ['click', MouseEvent]]) {
      (document.elementFromPoint(x, y) || bar).dispatchEvent(new C(type, opt));
    }
    return { ok: true, how: 'pointer' };
  }
  function pressAt(bar, frac) {
    const r = bar.getBoundingClientRect();
    const x = r.left + Math.max(1, Math.min(r.width - 1, frac * r.width));
    const y = r.top + r.height / 2;
    const opt = { bubbles: true, cancelable: true, clientX: x, clientY: y, button: 0, view: window, pointerId: 1, pointerType: 'mouse', isPrimary: true };
    for (const [type, C] of [['pointerdown', PointerEvent], ['mousedown', MouseEvent], ['pointerup', PointerEvent], ['mouseup', MouseEvent], ['click', MouseEvent]]) {
      (document.elementFromPoint(x, y) || bar).dispatchEvent(new C(type, opt));
    }
  }
  async function setVolume(pct) {
    const v = pick('volume');
    if (!v || disabled(v)) return { ok: false, why: v ? 'disabled' : 'missing' };
    const bar = $('[data-testid="progress-bar"]', v.closest('[data-testid="volume-bar"]') || document);
    const frac = Math.max(0, Math.min(100, pct)) / 100;
    if (bar) await until(() => bar.getBoundingClientRect().width > 10, 800, 50);
    if (bar && bar.getBoundingClientRect().width > 10) { pressAt(bar, frac); return { ok: true, how: 'pointer' }; }
    setRange(v, frac * (+v.max || 1));
    return { ok: true, how: 'input' };
  }
  function setShuffle(on) {
    const b = shuffleBtn();
    if (!b) return { ok: false, why: 'missing' };
    if (shuffleOn(b) === !!on) return { ok: true };
    return press(b);
  }
  function setRepeat(mode) {
    const b = pick('repeat');
    if (!b) return { ok: false, why: 'missing' };
    if (disabled(b)) return { ok: false, why: 'disabled' };
    for (let i = 0; i < 3 && repeatMode(b) !== mode; i++) b.click();
    return { ok: true };
  }

  // ---- play / pause from the phone -------------------------------------------------------------
  // The phone says what it wants (music on or off), not "press the button": a press that is lost
  // while the page is busy or its player still connects is repeated until the page shows it, and a
  // newer wish replaces an older one. It does not wait behind list reads.
  const wish = { seq: 0 };
  async function playWish(want) {
    // The player decided: the retries of our own menu resume and radio start must not undo it.
    menu.resumedAt = 0; radio.seq++;
    // Another device has the playback: play moves it here first, a pause is not ours to give.
    if (remoteNow()) {
      if (!want) return { ok: false, why: 'remote' };
      const h = await ensureHere();
      if (!h.ok) return h;
    }
    const my = ++wish.seq;
    const b0 = pick('playpause');
    // A label we cannot read (another language) tells nothing about the state: one plain press.
    if (b0 && !/pause|play/i.test(b0.getAttribute('aria-label') || '')) return press(b0);
    const end = Date.now() + 8000;
    let presses = 0, pressed = 0, since = 0;
    for (;;) {
      if (wish.seq !== my) return { ok: true, why: 'replaced' };
      const b = pick('playpause'), now = Date.now();
      const on = !!b && /pause/i.test(b.getAttribute('aria-label') || '');
      if (b && on === want) {
        if (!since) { since = now; pushNp(true); }
        if (now - since >= 700) return { ok: true };
      } else {
        since = 0;
        if (now > end) return { ok: false, why: !b ? 'missing' : disabled(b) ? 'disabled' : 'no-start' };
        if (b && !disabled(b) && presses < 4 && now - pressed >= 1500) { presses++; pressed = now; b.click(); }
      }
      await sleep(60);
    }
  }

  // ---- command dispatch ------------------------------------------------------------------------
  const STEERING = new Set(['next', 'prev', 'seek', 'volume', 'shuffle', 'repeat']);
  let busy = Promise.resolve();
  async function run(c) {
    // What another device plays is not ours to steer: these never reach it.
    if (STEERING.has(c.op) && remoteNow()) return { ok: false, why: 'remote' };
    switch (c.op) {
      case 'np': pushNp(true); return { ok: true };
      case 'health': pushHealth(true); return { ok: true };
      case 'next': return press('next');
      case 'prev': return press('prev');
      case 'seek': return seekTo(+c.ms || 0);
      case 'volume': return setVolume(+c.pct || 0);
      case 'shuffle': return setShuffle(!!c.on);
      case 'repeat': return setRepeat(c.mode === 'one' || c.mode === 'all' ? c.mode : 'off');
      case 'devices': return devicesOp();
      case 'transfer': return transferOp(c);
      case 'library': return libraryOp(c);
      case 'open': return collectionOp(c);
      case 'play': return playCollection(c);
      case 'playTrack': return playTrackIn(c);
      case "playSearch": return playSearch(c);
      case 'search': return searchOp(c);
      case 'queue': return queueOp();
      case 'playQueue': return playQueue(c);
      default: return { ok: false, why: 'unknown-op' };
    }
  }
  // ---- the game's pause menu -------------------------------------------------------------------
  // The app tells us when the game's pause menu opens or closes, and only when this page plays the
  // audio itself (WebView2 reported it). We press the page's own play/pause button, never touch an
  // advertisement, and resume only a pause we made, on the same track, that we saw take effect.
  // Menu edges do not wait behind list reads: they are handled here, not in the command queue.
  // `menu.owner` is the pause we made: { key, resume, confirmed, waiting }.
  const menu = { owner: null, resumedAt: 0, resumedKey: '' };
  const trackKey = (np) => np.title + '\u0001' + np.artist;
  function menuEdge(paused) {
    wish.seq++;
    if (remoteNow()) { menu.owner = null; return { ok: false, why: 'remote' }; }
    const np = readNp();
    if (np.ad || !np.hasTrack || !np.can.play) {
      menu.owner = null;
      return { ok: false, why: np.ad ? 'ad' : np.hasTrack ? 'disabled' : 'no-track' };
    }
    return paused ? menuPause(np) : menuResume(np);
  }
  function menuPause(np) {
    if (menu.owner) { menu.owner.resume = false; return { ok: true, why: 'owned' }; }
    const key = trackKey(np);
    if (np.playing) {
      if (!press('playpause').ok) return { ok: false, why: 'press' };
      menu.owner = { key, resume: false, confirmed: false, waiting: false };
      confirmPause(menu.owner, Date.now());
      return { ok: true, why: 'paused' };
    }
    // We pressed play a moment ago and the page does not show it yet (the menu was opened again
    // quickly): pause as soon as it does.
    if (menu.resumedAt && Date.now() - menu.resumedAt < 2500 && menu.resumedKey === key) {
      menu.owner = { key, resume: false, confirmed: false, waiting: true };
      waitForPlay(menu.owner, Date.now());
      return { ok: true, why: 'waiting' };
    }
    return { ok: false, why: 'not-playing' };
  }
  function waitForPlay(owner, start) {
    if (owner !== menu.owner) return;
    const np = readNp();
    if (np.ad || trackKey(np) !== owner.key) { menu.owner = null; return; }
    if (np.playing) {
      owner.waiting = false;
      if (owner.resume) { menu.owner = null; return; } // the menu closed meanwhile: leave it playing
      if (!press('playpause').ok) { menu.owner = null; return; }
      confirmPause(owner, Date.now());
    } else if (Date.now() - start < 2500) setTimeout(() => waitForPlay(owner, start), 20);
    else menu.owner = null;
  }
  function confirmPause(owner, start) {
    if (owner !== menu.owner) return;
    const now = readNp();
    if (now.ad || trackKey(now) !== owner.key) { menu.owner = null; return; }
    if (!now.playing) {
      owner.confirmed = true;
      pushNp(true);
      if (owner.resume) menuEdge(false);
    } else if (Date.now() - start < 2500) setTimeout(() => confirmPause(owner, start), 20);
    else menu.owner = null;
  }
  function menuResume(np) {
    const owner = menu.owner;
    if (!owner) return { ok: false, why: 'not-ours' };
    if (owner.waiting || !owner.confirmed) { owner.resume = true; return { ok: true, why: 'queued' }; }
    menu.owner = null;
    // Someone else (a remote device, a second press) already changed it: leave it alone.
    if (np.playing || trackKey(np) !== owner.key) return { ok: false, why: 'changed' };
    return pressPlay(owner.key);
  }
  function pressPlay(key) {
    if (!press('playpause').ok) return { ok: false, why: 'press' };
    const at = Date.now();
    menu.resumedAt = at;
    menu.resumedKey = key;
    pushNp(true);
    setTimeout(() => pushNp(true), 80);
    // A click can be lost (the page was busy): if the page still shows "Play" 600 ms later and
    // nothing else happened meanwhile, press once more. Never when a new pause has begun.
    setTimeout(() => {
      if (menu.resumedAt !== at || menu.owner) return;
      const n = readNp();
      if (!n.ad && n.hasTrack && !n.playing && trackKey(n) === key && n.can.play) press('playpause');
      pushNp(true);
    }, 600);
    return { ok: true, why: 'resumed' };
  }
  // ---- the game's radio station ----------------------------------------------------------------
  // The app tells us what the station decided (see backend.rs `radio_flags`): play (the station was
  // tuned and the music is paused), pause (the player picked another station, or left the car after
  // the station started the music), or forget (the pause menu holds our pause, but the music must
  // stay paused). Only the page's own play/pause button, never during an ad, never without a track.
  const radio = { seq: 0 };
  function radioOp(action) {
    if (action === 'forget') { menu.owner = null; return { ok: true, why: 'forgot' }; }
    if (action !== 'play' && action !== 'pause') return { ok: false, why: 'unknown-action' };
    if (remoteNow()) return { ok: false, why: 'remote' };
    const np = readNp();
    if (np.ad || !np.hasTrack || !np.can.play) {
      return { ok: false, why: np.ad ? 'ad' : np.hasTrack ? 'disabled' : 'no-track' };
    }
    // The station decides now: a pause or resume of the game menu still pending must not undo it.
    wish.seq++;
    menu.owner = null;
    menu.resumedAt = 0;
    const at = ++radio.seq;
    if (action === 'pause') {
      if (!np.playing) return { ok: true, why: 'already' };
      if (!press('playpause').ok) return { ok: false, why: 'press' };
      pushNp(true);
      setTimeout(() => pushNp(true), 80);
      return { ok: true, why: 'paused' };
    }
    if (np.playing) return { ok: true, why: 'already' };
    if (!press('playpause').ok) return { ok: false, why: 'press' };
    const key = trackKey(np);
    pushNp(true);
    setTimeout(() => pushNp(true), 80);
    // A click can be lost when the page is busy: once more after 600 ms if nothing else happened.
    setTimeout(() => {
      if (radio.seq !== at || menu.owner) return;
      const n = readNp();
      if (!n.ad && n.hasTrack && !n.playing && trackKey(n) === key && n.can.play) press('playpause');
      pushNp(true);
    }, 600);
    return { ok: true, why: 'played' };
  }
  function cmd(json) {
    let c;
    try { c = JSON.parse(json); } catch (e) { return; }
    if (!c || typeof c.op !== 'string') return;
    if (c.op === 'toggle') {
      playWish(!!c.want).then((r) => { post({ t: 'ack', id: c.id, op: 'toggle', ok: r.ok, why: r.why }); pushNp(true); });
      return;
    }
    if (c.op === 'radio') {
      const r = radioOp(c.action);
      post({ t: 'ack', id: c.id, op: 'radio', ok: r.ok, why: r.why });
      return;
    }
    if (c.op === 'menu') {
      const r = menuEdge(!!c.paused);
      post({ t: 'ack', id: c.id, op: 'menu', ok: r.ok, why: r.why });
      return;
    }
    if (c.op === 'search' && c.id) search.latest = Math.max(search.latest, c.id);
    // One command at a time: list reads drive the page's scroll position.
    busy = busy.then(async () => {
      let r;
      try { r = await run(c); } catch (e) { r = { ok: false, why: 'exception' }; }
      if (r && r.t) post(Object.assign({ id: c.id }, r));
      else post({ t: 'ack', id: c.id, op: c.op, ok: !!(r && r.ok), why: r && r.why });
      setTimeout(() => pushNp(false), 250);
    });
  }
  Object.defineProperty(window, '__vtv1', { value: { cmd, run, np: readNp, health: readHealth, menu: menuEdge, radio: radioOp, toggle: playWish }, enumerable: false, configurable: true });
  // Every command goes through window.__vtv1.cmd(json).

  // ---- focus: only whether a text field has the focus (so Backspace can be a delete key) -------
  const editable = (e) => !!e && (e.isContentEditable || e.tagName === "TEXTAREA" || (e.tagName === "INPUT" && !/^(button|checkbox|radio|range|submit|reset|image|file|color)$/.test(e.type)));
  let lastEditable = false;
  const reportFocus = () => { const v = editable(document.activeElement); if (v !== lastEditable) { lastEditable = v; post({ t: "focus", editable: v }); } };
  document.addEventListener("focusin", reportFocus, true);
  document.addEventListener("focusout", () => setTimeout(reportFocus, 0), true);

  // ---- reporting -------------------------------------------------------------------------------
  setInterval(() => { pushNp(false); }, 1000);
  setInterval(() => { pushHealth(true); }, 3000);
  window.addEventListener('load', () => { setTimeout(() => { pushHealth(true); pushNp(true); }, 1500); });
})();
