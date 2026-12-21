<template>
  <div class="terminal-container">
    <div class="form-item">
      <div class="form-item__buttons">
        <button class="button button--small" :disabled="fullLogLoaded" @click="onLoadPrevious">
          <FontAwesomeIcon v-if="loading" icon="spinner" spin></FontAwesomeIcon>
          <span v-else>{{ loadLogText }}</span>
        </button>
        <span class="log-status" :class="`log-status--${connectionState}`" role="status">{{ connectionText }}</span>
        <button v-if="connectionState === 'disconnected'" class="button button--small" @click="retryNow">
          {{ $t('log-retry') }}
        </button>
        <button class="button button--small pull-right" @click="onDownload">
          <FontAwesomeIcon v-if="downloading" icon="spinner" spin></FontAwesomeIcon>
          <span v-else>{{ $t('log-download') }}</span>
        </button>
      </div>
    </div>

    <div ref="terminal" class="terminal" role="log" aria-label="Log" @scroll="onScroll">
      <div v-if="topSpacerHeight" class="terminal-spacer" aria-hidden="true" :style="{ height: `${topSpacerHeight}px` }"></div>
      <div v-for="entry in visibleLog" :key="entry.id" class="terminal-message terminal-message--truncated">
        <span class="terminal-message__content">
          <span v-if="entry.message.time && selectedLayout.includes('time')" class="terminal-message__time">[{{ formatTime(entry) }}]</span>
          <span v-if="entry.message.process && selectedLayout.includes('process')" class="terminal-message__process">{{ entry.message.process }}</span>
          <span v-if="entry.message.level && selectedLayout.includes('level')" class="terminal-message__level" :class="`terminal-message__level--${entry.message.level.toLowerCase()}`">{{ entry.message.level }}</span>
          <span v-if="entry.message.logger && selectedLayout.includes('logger')" class="terminal-message__logger">{{ entry.message.logger }}</span>
          <span>></span>
          <span v-if="entry.message.text" class="terminal-message__text">{{ entry.message.text }}</span>
        </span>
      </div>
      <div v-if="bottomSpacerHeight" class="terminal-spacer" aria-hidden="true" :style="{ height: `${bottomSpacerHeight}px` }"></div>
    </div>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';
  import { downloadLog } from '../../utils/download';

  const layoutOptions = ['time', 'process', 'level', 'logger'];
  // Live lines are capped so a long-lived tab cannot grow without
  // bound; history stays available through Load previous/download.
  const MAX_LIVE_LINES = 2000;
  // Pending (not yet rendered) lines are capped too: in a hidden
  // tab the 50ms flush timer is throttled hard while the socket
  // keeps delivering, so the queue used to grow without bound.
  const MAX_PENDING_LINES = 2000;
  // Only a window of rows is in the DOM (2000 rows used to be
  // ~12k nodes re-laid-out on every line). Scrolling towards an
  // edge expands the window that way; spacers stand in for the
  // unrendered rows so the scrollbar still spans the whole log.
  const WINDOW_STEP = 300;
  const WINDOW_MAX = 700;
  // The server caps one NLog/File page at 1000 lines.
  const MAX_FILE_PAGE = 1000;
  const PING_INTERVAL = 20000;
  const WATCHDOG_TIMEOUT = 55000;
  // The upgrade/auth handshake gets its own bound: the
  // heartbeat watchdog only starts on open, so a proxy that
  // accepts the connection but never completes the upgrade
  // (or never answers auth) left the pane "connecting"
  // forever with no retry.
  const HANDSHAKE_TIMEOUT = 10000;
  // Automatic reconnects are bounded; after this many failed
  // attempts the pane stays disconnected with its Retry
  // button instead of hammering a dead server forever.
  const MAX_RECONNECT_ATTEMPTS = 8;

  export default {
    name: 'AsfLog',
    data() {
      return {
        log: [],
        loading: false,
        downloading: false,
        initialized: false,
        lastAt: 0,
        totalLines: 0,
        nextId: 1,
        reconnectTimer: null,
        reconnectDelay: 1000,
        reconnectAttempts: 0,
        handshakeTimer: null,
        stableTimer: null,
        authProven: false,
        destroyed: false,
        renderStart: 0,
        renderEnd: 0,
        estRowHeight: 19,
        followTail: true,
        pendingLines: [],
        flushTimer: null,
        pingTimer: null,
        watchdogTimer: null,
        lastSeenAt: 0,
        connectionState: 'connecting',
      };
    },
    computed: {
      ...mapGetters({
        password: 'auth/password',
        count: 'settings/previousAmount',
        logInformation: 'settings/logInformation',
        logTimestamp: 'settings/logTimestamp',
      }),
      effectiveCount() {
        return Math.min(Math.max(this.count || 1, 1), MAX_FILE_PAGE);
      },
      fullLogLoaded() {
        return this.initialized && this.lastAt <= 0;
      },
      connectionText() {
        return this.$t(`log-${this.connectionState === 'auth-error' ? 'auth-error' : this.connectionState}`);
      },
      loadLogText() {
        if (this.fullLogLoaded) return this.$t('log-previous-done');
        return this.$t('log-previous', { amount: this.effectiveCount });
      },
      selectedLayout() {
        return Array.from(this.logInformation.toString(2))
          .reverse()
          .reduce((activeOptions, selected, index) => {
            if (selected === '1') activeOptions.push(layoutOptions[index]);
            return activeOptions;
          }, []);
      },
      visibleLog() {
        return this.log.slice(this.renderStart, this.renderEnd);
      },
      topSpacerHeight() {
        return Math.round(this.renderStart * this.estRowHeight);
      },
      bottomSpacerHeight() {
        return Math.round(Math.max(0, this.log.length - this.renderEnd) * this.estRowHeight);
      },
    },
    watch: {
      password() {
        // The IPC password changed (login/logout/password save):
        // the live socket authenticated with the old one, so
        // reconnect and re-authenticate with the new one.
        if (this.destroyed) return;
        if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
        this.reconnectTimer = null;
        this.reconnectAttempts = 0;
        this.reconnectDelay = 1000;
        this.closeSocket();
        this.connect();
      },
    },
    created() {
      if (typeof document !== 'undefined') document.addEventListener('visibilitychange', this.onVisibilityChange);
      this.connect();
      // The live stream only sends lines logged after connect,
      // and log events are sparse (discovery every ~15 min), so
      // a fresh pane used to sit empty under a "Live" status
      // until the user clicked Load previous. Load the latest
      // history page up front; live lines dedupe against it.
      this.onLoadPrevious(true);
    },
    updated() {
      this.measureRowHeight();
    },
    beforeDestroy() {
      this.destroyed = true;
      if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', this.onVisibilityChange);
      if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
      if (this.stableTimer) clearTimeout(this.stableTimer);
      if (this.handshakeTimer) clearTimeout(this.handshakeTimer);
      if (this.flushTimer) clearTimeout(this.flushTimer);
      this.stopHeartbeat();
      this.closeSocket();
    },
    methods: {
      connect() {
        if (this.destroyed) return;
        this.connectionState = 'connecting';
        this.authProven = false;
        if (this.stableTimer) clearTimeout(this.stableTimer);
        this.stableTimer = null;
        // No password in the URL: query strings land in proxy and
        // server logs and browser history. Browsers cannot set
        // headers on a WebSocket, so the password goes in the
        // first message after the upgrade instead; the server
        // streams nothing until it verifies (see nlog_ws).
        const websocketURL = `${window.__BASE_URL__.replace(/^http/, 'ws')}api/nlog`;
        const ws = new WebSocket(websocketURL);
        this.ws = ws;
        this.lastSeenAt = Date.now();
        if (this.handshakeTimer) clearTimeout(this.handshakeTimer);
        this.handshakeTimer = setTimeout(() => {
          this.handshakeTimer = null;
          if (this.ws !== ws || this.authProven || this.destroyed) return;
          // Force the close path, which reconnects with
          // backoff (bounded by MAX_RECONNECT_ATTEMPTS).
          try {
            ws.close();
          } catch (err) { /* already closed */ }
          // A socket stuck in CONNECTING may not fire close
          // promptly; if it is still ours, run the close path
          // ourselves so the retry is actually scheduled.
          if (this.ws === ws && !this.destroyed) {
            this.ws = null;
            this.onClose({ code: 1006 });
          }
        }, HANDSHAKE_TIMEOUT);
        ws.onopen = () => {
          if (this.ws !== ws) return;
          // Not "Live" yet: the upgrade succeeding says nothing
          // about the password, and a rejected auth closes with
          // 4401 a moment later. The status only claims connected
          // once the server proves auth (see onMessage), and the
          // reconnect backoff is not reset here either - a server
          // that accepts the upgrade then drops the socket ~1s
          // later used to be retried every second forever.
          this.lastSeenAt = Date.now();
          ws.send(JSON.stringify({ type: 'auth', password: this.password || null }));
          // The server sends no auth-ok frame; it answers a ping
          // with "pong" only inside the authenticated loop (a
          // failed auth closes instead), so an immediate ping is
          // the auth proof. It queues behind the auth message.
          ws.send(JSON.stringify({ type: 'ping' }));
          this.startHeartbeat(ws);
        };
        ws.onmessage = event => {
          if (this.ws === ws) this.onMessage(event);
        };
        ws.onclose = event => {
          if (this.ws === ws) this.onClose(event);
        };
        ws.onerror = () => {
          // The close event that follows owns reconnect/backoff;
          // just stop claiming the log is live.
          if (this.ws === ws && this.connectionState === 'connected') {
            this.connectionState = 'disconnected';
          }
        };
      },
      closeSocket() {
        if (this.handshakeTimer) clearTimeout(this.handshakeTimer);
        this.handshakeTimer = null;
        this.stopHeartbeat();
        this.authProven = false;
        if (this.stableTimer) clearTimeout(this.stableTimer);
        this.stableTimer = null;
        if (this.ws) {
          this.ws.onopen = null;
          this.ws.onmessage = null;
          this.ws.onclose = null;
          this.ws.onerror = null;
          try {
            this.ws.close();
          } catch (err) { /* already closed */ }
          this.ws = null;
        }
      },
      startHeartbeat(ws) {
        this.stopHeartbeat();
        // Application-level ping/pong: protocol pings are invisible
        // to JS, so only a text pong (or a log line) proves the
        // socket is alive. A half-open socket (sleeping laptop,
        // dropped NAT) otherwise looks open forever.
        this.pingTimer = setInterval(() => {
          if (ws.readyState === WebSocket.OPEN) {
            ws.send(JSON.stringify({ type: 'ping' }));
          }
        }, PING_INTERVAL);
        this.watchdogTimer = setInterval(() => {
          // Timers are throttled while hidden; do not churn
          // reconnects nobody can see. The first tick after the
          // tab returns still catches a dead socket.
          if (document.hidden) return;
          if (Date.now() - this.lastSeenAt > WATCHDOG_TIMEOUT) {
            // Force the close path, which reconnects with backoff.
            try {
              ws.close();
            } catch (err) { /* already closed */ }
          }
        }, 5000);
      },
      stopHeartbeat() {
        if (this.pingTimer) clearInterval(this.pingTimer);
        if (this.watchdogTimer) clearInterval(this.watchdogTimer);
        this.pingTimer = null;
        this.watchdogTimer = null;
      },
      onVisibilityChange() {
        if (!document.hidden && this.pendingLines.length) this.flushPending();
      },
      makeEntry(message) {
        // Frozen: log rows never change, and Vue observing every
        // entry/message object was pure overhead per line.
        // (formatTime caches on the entry, so freeze only the
        // parsed message, not the entry shell.)
        const entry = {
          id: this.nextId, type: 'in', raw: message, message: Object.freeze(this.parseMessage(message)),
        };
        this.nextId += 1;
        return entry;
      },
      proveAuth() {
        if (this.handshakeTimer) clearTimeout(this.handshakeTimer);
        this.handshakeTimer = null;
        if (this.authProven) return;
        this.authProven = true;
        this.connectionState = 'connected';
        // Backoff resets only after the authenticated socket has
        // stayed up a while: resetting on open/auth let a socket
        // that dies ~1s in reconnect at the minimum delay
        // forever. A long-lived connection that later drops
        // still gets the fast first retry.
        if (this.stableTimer) clearTimeout(this.stableTimer);
        this.stableTimer = setTimeout(() => {
          this.stableTimer = null;
          if (this.authProven && this.connectionState === 'connected') {
            this.reconnectDelay = 1000;
            this.reconnectAttempts = 0;
          }
        }, 10000);
      },
      onMessage(event) {
        this.lastSeenAt = Date.now();
        // "pong" is the server's plain-text ping answer, sent
        // only from inside the authenticated loop.
        if (event.data === 'pong') {
          this.proveAuth();
          return;
        }
        let frame;
        try {
          frame = JSON.parse(event.data);
        } catch (err) {
          return;
        }
        // Control frames are not log lines.
        if (!frame || typeof frame.Result !== 'string') return;
        // A log line only streams after auth, so it proves it too
        // (covers a pong that raced a log burst).
        this.proveAuth();
        // Coalesce bursts into one render instead of one per line.
        this.pendingLines.push(frame.Result);
        if (this.pendingLines.length > MAX_PENDING_LINES) {
          // Newest lines win; the dropped middle is still in
          // the downloadable file log.
          this.pendingLines.splice(0, this.pendingLines.length - MAX_PENDING_LINES);
        }
        if (document.hidden) return;
        if (!this.flushTimer) {
          this.flushTimer = setTimeout(() => this.flushPending(), 50);
        }
      },
      flushPending() {
        this.flushTimer = null;
        if (this.destroyed || !this.pendingLines.length) return;
        const lines = this.pendingLines;
        this.pendingLines = [];
        const wasAtTail = this.renderEnd >= this.log.length;
        lines.forEach(line => this.log.push(this.makeEntry(line)));
        if (this.log.length > MAX_LIVE_LINES) {
          const removed = this.log.length - MAX_LIVE_LINES;
          this.log.splice(0, removed);
          this.renderStart = Math.max(0, this.renderStart - removed);
          this.renderEnd = Math.max(this.renderStart, this.renderEnd - removed);
        }
        if (this.followTail || wasAtTail) this.renderEnd = this.log.length;
        if (this.followTail) {
          if (this.renderEnd - this.renderStart > WINDOW_MAX) {
            this.renderStart = this.renderEnd - WINDOW_STEP;
          }
          this.scrollToBottom();
        } else if (this.renderEnd - this.renderStart > WINDOW_MAX) {
          // Reading older lines while the tail keeps extending
          // the window used to grow the DOM to the whole log.
          // Cap the rendered end; scrolling down re-expands.
          this.renderEnd = this.renderStart + WINDOW_MAX;
        }
      },
      scrollToBottom() {
        this.$nextTick(() => {
          const { terminal } = this.$refs;
          if (terminal) terminal.scrollTop = terminal.scrollHeight;
        });
      },
      onScroll() {
        const { terminal } = this.$refs;
        if (!terminal) return;
        const nearBottom = terminal.scrollTop >= terminal.scrollHeight - terminal.clientHeight - 20;
        // Following the tail only while the reader is at it;
        // reading older lines must not yank the scroll position.
        this.followTail = nearBottom && this.renderEnd >= this.log.length;
        if (terminal.scrollTop < 400 && this.renderStart > 0) this.expandWindowUp();
        const renderedBottom = terminal.scrollHeight - this.bottomSpacerHeight;
        if (this.renderEnd < this.log.length
          && terminal.scrollTop + terminal.clientHeight > renderedBottom - 400) {
          this.expandWindowDown();
        }
      },
      expandWindowUp() {
        const { terminal } = this.$refs;
        const previousHeight = terminal ? terminal.scrollHeight : 0;
        const previousTop = terminal ? terminal.scrollTop : 0;
        this.renderStart = Math.max(0, this.renderStart - WINDOW_STEP);
        // Hard cap, always: trimming the bottom only when the
        // reader was far from it let the window grow past
        // WINDOW_MAX whenever they were near the rendered
        // bottom. The bottom spacer keeps the scrollbar span
        // and the height-delta adjustment below keeps the
        // reader on the same line; scrolling down re-expands.
        if (this.renderEnd - this.renderStart > WINDOW_MAX) {
          this.renderEnd = this.renderStart + WINDOW_MAX;
        }
        // Keep the reader on the same line: the added rows and the
        // shrunken spacer change the height by a measured delta.
        this.$nextTick(() => {
          if (this.$refs.terminal) {
            this.$refs.terminal.scrollTop = previousTop
              + (this.$refs.terminal.scrollHeight - previousHeight);
          }
        });
      },
      expandWindowDown() {
        this.renderEnd = Math.min(this.log.length, this.renderEnd + WINDOW_STEP);
        // Hard cap in this direction too (see expandWindowUp).
        if (this.renderEnd - this.renderStart > WINDOW_MAX) {
          this.renderStart = this.renderEnd - WINDOW_MAX;
        }
      },
      measureRowHeight() {
        const { terminal } = this.$refs;
        const rendered = this.renderEnd - this.renderStart;
        if (!terminal || rendered < 50) return;
        const contentHeight = terminal.scrollHeight - this.topSpacerHeight - this.bottomSpacerHeight;
        if (contentHeight <= 0) return;
        const average = contentHeight / rendered;
        if (average >= 10 && average <= 80 && Math.abs(average - this.estRowHeight) > 1) {
          this.estRowHeight = average;
        }
      },
      parseMessage(message) {
        const [time, process, level, logger, ...text] = message.split('|');

        // Only the server NLog layout (date time|process|level|
        // logger|text) is structured; a raw line that merely
        // contains pipes must render as-is, not as shifted fields.
        if (!process || !level || !logger || !/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(time)) {
          return {
            time: null,
            process: null,
            level: null,
            logger: null,
            text: message,
          };
        }

        // older safari versions do not support YYYY-MM-DD, that's why we replace the dashes
        const parsedTime = new Date(time.replace(/-/g, '/'));
        return {
          time: (Number.isNaN(parsedTime.getTime())) ? null : parsedTime,
          process,
          level,
          logger,
          text: text.join('|'),
        };
      },
      retryNow() {
        if (this.destroyed || this.connectionState === 'connected') return;
        if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
        this.reconnectTimer = null;
        this.reconnectDelay = 1000;
        this.reconnectAttempts = 0;
        this.closeSocket();
        this.connect();
      },
      onClose(event) {
        if (this.handshakeTimer) clearTimeout(this.handshakeTimer);
        this.handshakeTimer = null;
        this.stopHeartbeat();
        this.authProven = false;
        if (this.stableTimer) clearTimeout(this.stableTimer);
        this.stableTimer = null;
        if (this.destroyed) return;
        if (event.code === 4401) {
          this.connectionState = 'auth-error';
          // Auth rejected (wrong/changed password or banned):
          // reconnecting would just rack up failed-auth counts.
          // Re-check status so the router returns to Setup.
          this.$store.dispatch('auth/updateStatus');
          return;
        }
        // Reconnect with backoff instead of leaving a dead log
        // page after a server restart or a dropped socket. The
        // status line says so instead of silently freezing.
        this.connectionState = 'disconnected';
        if (event.code !== 1000) console.error(`Websocket closed! Error code: ${event.code}`);
        this.reconnectAttempts += 1;
        if (this.reconnectAttempts > MAX_RECONNECT_ATTEMPTS) return;
        this.reconnectTimer = setTimeout(() => {
          if (!this.destroyed) this.connect();
        }, this.reconnectDelay);
        this.reconnectDelay = Math.min(this.reconnectDelay * 2, 30000);
      },
      async onDownload() {
        if (this.downloading) return;
        this.downloading = true;

        try {
          const fullLog = await this.$http.get(`nlog/file?count=${MAX_FILE_PAGE}`);
          const { downloaded } = downloadLog(fullLog.Content || []);
          const total = fullLog.TotalLines || downloaded;
          if (total > downloaded) {
            this.$info(this.$t('log-download-capped', { n: downloaded, total }));
          }
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.downloading = false;
        }
      },
      async onLoadPrevious(auto = false) {
        if (this.loading || this.fullLogLoaded) return;
        this.loading = true;
        // A manual click reads history (stop following the
        // tail); the automatic first load lands on the tail.
        if (!auto) this.followTail = false;

        try {
          if (!this.initialized) {
            // First click loads the latest page of history. It can
            // overlap the live tail, so drop the overlapping
            // suffix before prepending, and remember where the
            // loaded history starts (absolute sequence numbers).
            const initialCall = await this.$http.get(`nlog/file?count=${this.effectiveCount}`);
            this.totalLines = initialCall.TotalLines;
            const content = initialCall.Content || [];
            this.lastAt = this.totalLines - content.length;
            this.initialized = true;
            this.prependHistory(content, true);
            if (auto) {
              this.followTail = true;
              this.renderEnd = this.log.length;
              this.renderStart = Math.max(0, this.renderEnd - WINDOW_STEP);
              this.scrollToBottom();
            }
            return;
          }

          const previous = await this.$http.get(`nlog/file?count=${this.effectiveCount}&lastAt=${this.lastAt}`);
          const content = previous.Content || [];
          this.lastAt -= content.length;
          if (content.length < this.effectiveCount) this.lastAt = Math.min(this.lastAt, 0);
          this.prependHistory(content, false);
        } catch (err) {
          // The automatic first load failing (e.g. a network
          // blip) must not toast over a working live stream;
          // the Load previous button remains the manual retry.
          if (!auto) this.$error(err.message);
        } finally {
          this.loading = false;
        }
      },
      prependHistory(content, dedupeTail) {
        let lines = content;
        if (dedupeTail) {
          // Live lines that arrived during the history fetch may
          // still sit in the pending queue (50ms coalescing, or a
          // hidden tab): dedupe against them too, or the flush
          // right after the prepend duplicates the overlap.
          if (this.pendingLines.length) this.flushPending();
        }
        if (dedupeTail && this.log.length) {
          // Find the longest overlap between the end of the
          // fetched page and the start of the live lines.
          // Compare whole raw lines, not just the message text:
          // identical texts logged at different times (same
          // "Discovery finished" an hour apart) are different
          // lines and must not dedupe each other away.
          const liveTexts = this.log.map(entry => entry.raw);
          const fetchedTexts = lines;
          let overlap = 0;
          const maxOverlap = Math.min(lines.length, liveTexts.length);
          for (let size = maxOverlap; size > 0; size -= 1) {
            const offset = fetchedTexts.length - size;
            let matches = true;
            for (let index = 0; index < size; index += 1) {
              if (fetchedTexts[offset + index] !== liveTexts[index]) {
                matches = false;
                break;
              }
            }
            if (matches) {
              overlap = size;
              break;
            }
          }
          lines = lines.slice(0, lines.length - overlap);
        }
        if (!lines.length) return;

        const { terminal } = this.$refs;
        const previousHeight = terminal ? terminal.scrollHeight : 0;
        const previousTop = terminal ? terminal.scrollTop : 0;
        const added = lines.length;
        this.log = lines.map(line => this.makeEntry(line)).concat(this.log);
        // Load-previous respects the same cap as the live tail:
        // repeated clicks used to grow the DOM without bound. The
        // loaded (older) window is kept; the newest tail beyond
        // the cap remains available via download/reload.
        if (this.log.length > MAX_LIVE_LINES) this.log = this.log.slice(0, MAX_LIVE_LINES);
        // Shift the render window with the lines it was showing,
        // expanded upwards so the loaded history is visible.
        this.renderEnd = Math.min(this.log.length, this.renderEnd + added);
        this.renderStart = Math.max(0, this.renderStart + added - WINDOW_STEP);
        if (this.renderEnd - this.renderStart > WINDOW_MAX) {
          this.renderEnd = this.renderStart + WINDOW_MAX;
        }
        // Keep the reader on the same line after prepending.
        this.$nextTick(() => {
          if (this.$refs.terminal) {
            this.$refs.terminal.scrollTop = previousTop
              + (this.$refs.terminal.scrollHeight - previousHeight);
          }
        });
      },
      formatTime(entry) {
        // Formatted once per entry (and again only if the user
        // changes the timestamp format), not for every rendered
        // row on every incoming line.
        if (entry.timeTextFormat === this.logTimestamp && entry.timeText) return entry.timeText;
        const text = this.handleTime(entry.message.time);
        entry.timeText = text;
        entry.timeTextFormat = this.logTimestamp;
        return text;
      },
      handleTime(time) {
        const timeDateOptions = {
          year: '2-digit', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit',
        };

        const timeOnlyOptions = {
          hour: '2-digit', minute: '2-digit', second: '2-digit',
        };

        if (this.logTimestamp === 'timeOnlyEu') return time.toLocaleTimeString('de-DE', timeOnlyOptions);
        if (this.logTimestamp === 'timeOnlyLocale') return time.toLocaleTimeString();
        if (this.logTimestamp === 'timeOnlyUs') return time.toLocaleTimeString('en-US', timeOnlyOptions);
        if (this.logTimestamp === 'timeDateEu') return time.toLocaleString('de-DE', timeDateOptions);
        if (this.logTimestamp === 'timeDateLocale') return time.toLocaleString();
        if (this.logTimestamp === 'timeDateUs') return time.toLocaleString('en-US', timeDateOptions);
        return time.toLocaleTimeString();
      },
    },
  };
</script>

<style lang="scss">
	.terminal-container {
    height: 100%;
    display: flex;
    flex-direction: column;
	}

  .terminal-spacer {
    flex: none;
    width: 100%;
  }

  .log-status {
    align-self: center;
    color: var(--color-text-secondary);
    font-size: 0.85em;
    margin-left: 0.75em;
    margin-right: auto;
  }

  .log-status--connected {
    color: var(--color-text-dark);
  }

  .log-status--disconnected,
  .log-status--auth-error {
    color: var(--color-button-cancel);
    font-weight: 600;
  }
</style>
