import Vue from 'vue';
import store from '../store';

// Anchored .NET TimeSpan ("[d.]hh:mm:ss[.fffffff]"): the old
// unanchored pattern with unescaped dots matched a substring of
// almost anything ("x1x02:03:04y") and accepted 99-minute fields.
const timeSpanRegex = /^(?:(\d+)\.)?(\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,7}))?$/;

export const BotStatus = {
  DISABLED: 'disabled',
  OFFLINE: 'offline',
  ONLINE: 'online',
  FARMING: 'farming',
};

// Cheap structural hash of the raw payload for the poll's
// reuse check. Stringifying the payload every 2.5s per bot built (and
// retained, as the fingerprint) a full copy of the bot config -
// Steam password included. Hashing walks the values in place,
// allocates no big string, and retains only two 32-bit numbers;
// secret values contribute to the hash (so a password-only change
// still refreshes the bot) without being copied anywhere.
/* eslint-disable no-bitwise -- hash arithmetic */
function fingerprintOf(value, hashes) {
  if (value === null || typeof value === 'undefined') {
    hashes[0] = Math.imul(hashes[0] ^ 0x9e3779b9, 0x01000193);
    hashes[1] = Math.imul(hashes[1] ^ 0x85ebca6b, 33);
    return;
  }
  if (Array.isArray(value)) {
    hashes[0] = Math.imul(hashes[0] ^ value.length, 0x01000193);
    value.forEach(item => fingerprintOf(item, hashes));
    return;
  }
  if (typeof value === 'object') {
    Object.keys(value).forEach(key => {
      fingerprintOf(key, hashes);
      fingerprintOf(value[key], hashes);
    });
    return;
  }
  const text = `${typeof value}:${value}`;
  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    hashes[0] = Math.imul(hashes[0] ^ code, 0x01000193);
    hashes[1] = Math.imul(hashes[1], 33) ^ code;
  }
}

/* eslint-enable no-bitwise */

// Game names can arrive with badge-page HTML residue
// ("Banishers...\t\t\t&nbsp;") from older servers/caches. Clean at
// the model boundary so cards, tiles, and status text never show
// entities or tab runs, whatever the server sent.
const NAMED_ENTITIES = {
  amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ',
};

export function cleanGameName(name) {
  if (typeof name !== 'string') return '';
  return name
    // Decode HTML entities left in badge-page names ("Tom &amp;
    // Jerry", "&#39;...") in a single pass, so a double-encoded
    // "&amp;lt;" stays the literal "&lt;" it encodes. Unknown or
    // out-of-range entities are left as-is.
    .replace(/&(#x[0-9a-fA-F]+|#\d+|[a-zA-Z]+);/g, (match, entity) => {
      if (entity[0] === '#') {
        const code = (entity[1] === 'x' || entity[1] === 'X')
          ? parseInt(entity.slice(2), 16)
          : parseInt(entity.slice(1), 10);
        if (!Number.isFinite(code) || code <= 0 || code > 0x10FFFF
          || (code >= 0xD800 && code <= 0xDFFF)) return match;
        try {
          return String.fromCodePoint(code);
        } catch (err) {
          return match;
        }
      }
      const decoded = NAMED_ENTITIES[entity.toLowerCase()];
      return (typeof decoded === 'string') ? decoded : match;
    })
    .replace(/\s+/g, ' ')
    .trim();
}

function cleanGames(games) {
  if (!Array.isArray(games)) return [];
  return games
    .filter(game => game && typeof game === 'object')
    .map(game => ({ ...game, GameName: cleanGameName(game.GameName) }));
}

export class Bot {
  constructor(data) {
    // Non-enumerable fingerprint of the raw payload, so the bots
    // poll can reuse this object (and skip re-rendering its card)
    // when a poll returns identical data. Non-enumerable keeps it
    // out of Vue's reactivity walk and any serialization.
    const hashes = [0x811c9dc5, 5381];
    fingerprintOf(data, hashes);
    Object.defineProperty(this, '_fingerprint', {
      // eslint-disable-next-line no-bitwise
      value: `${hashes[0] >>> 0}:${hashes[1] >>> 0}`,
      enumerable: false,
    });
    this.name = data.BotName;
    this.nickname = data.Nickname;
    this.steamid = data.s_SteamID;
    this.avatarHash = data.AvatarHash;
    this.bgrCount = data.GamesToRedeemInBackgroundCount;
    this.walletBalance = data.WalletBalance;
    this.walletBalanceDelayed = data.WalletBalanceDelayed;
    this.walletCurrency = data.WalletCurrency;
    this.requiredInput = data.RequiredInput;
    this.awaitingDeviceConfirmation = data.AwaitingDeviceConfirmation || false;
    this.guardCodeRejected = data.GuardCodeRejected || 0;

    this.active = data.KeepRunning;
    this.config = (data.BotConfig && typeof data.BotConfig === 'object') ? data.BotConfig : {};
    this.isConnected = data.IsConnectedAndLoggedOn;
    // Server-driven lifecycle for the Start/Stop button. Older
    // servers without the field fall back to connected-or-not.
    this.lifecycleState = data.LifecycleState || (this.isConnected ? 'running' : 'stopped');

    // Occupied: the user is playing on another client (their PC)
    // on this bot's account, so the bot has stepped aside. Older
    // servers without the fields read as not occupied.
    this.playingBlocked = data.PlayingBlocked || false;
    this.playingBlockedAppID = data.PlayingBlockedAppID || 0;
    this.playingBlockedGameName = cleanGameName(data.PlayingBlockedGameName);

    // Badge discovery throttled by Steam (HTTP 429): the server
    // reports the flag plus the epoch second the next discovery is
    // due. Older servers without the fields read as not blocked.
    this.badgeRateLimited = data.BadgeRateLimited || false;
    this.badgeDiscoveryBlockedUntil = data.BadgeDiscoveryBlockedUntil || null;

    // Defensive: one malformed payload (missing CardsFarmer,
    // non-array games) must not throw and take the whole poll
    // down with it. Missing pieces read as idle/empty.
    const cardsFarmer = (data.CardsFarmer && typeof data.CardsFarmer === 'object')
      ? data.CardsFarmer : {};
    this.paused = cardsFarmer.Paused || false;
    this.gamesToFarm = cleanGames(cardsFarmer.GamesToFarm);
    this.timeRemaining = (typeof cardsFarmer.TimeRemaining === 'string')
      ? cardsFarmer.TimeRemaining : '00:00:00';
    this.currentGamesFarming = cleanGames(cardsFarmer.CurrentGamesFarming);
    this.currentGamesPlaying = cleanGames(cardsFarmer.CurrentGamesPlaying);
  }

  get lifecycleTransitional() {
    return ['queued', 'starting', 'stopping'].includes(this.lifecycleState);
  }

  get lifecycleRunning() {
    return this.lifecycleState === 'running';
  }

  get lifecycleStopped() {
    return this.lifecycleState === 'stopped';
  }

  get status() {
    if (this.lifecycleStopped) return BotStatus.DISABLED;
    if (this.lifecycleState === 'queued' || this.lifecycleState === 'starting') return BotStatus.OFFLINE;
    if (!this.active) return BotStatus.DISABLED;
    if (!this.isConnected) return BotStatus.OFFLINE;
    if (this.paused || this.timeRemaining === '00:00:00') return BotStatus.ONLINE;
    if (!this.currentGamesFarming.length) return BotStatus.ONLINE; // Farming module active, something is preventing the bot from farming though
    return BotStatus.FARMING;
  }

  get statusText() {
    if (this.lifecycleTransitional) return Vue.i18n.translate(`bot-status-${this.lifecycleState}`);

    // Occupied by the user playing on another device: the bot is
    // online but deliberately playing nothing until the account
    // is free again.
    if (this.playingBlocked && this.isConnected) {
      const game = this.playingBlockedGameName || this.playingBlockedAppID;
      return game ? `Occupied — playing ${game}` : 'Occupied';
    }

    const statusText = Vue.i18n.translate(`bot-status-${this.status}`);

    // User-chosen status wording (2026-12-11): playing one game is
    // "On <game>", several games "On Game's", online with nothing
    // playing "Do Nothing".
    const games = (this.status === 'farming') ? this.currentGamesFarming : this.currentGamesPlaying;

    if ((this.status === 'farming' || this.status === 'online') && games.length === 1) return `On ${games[0].GameName || games[0].AppID}`;
    if ((this.status === 'farming' || this.status === 'online') && games.length > 1) return "On Game's";
    if (this.status === 'online') return 'Do Nothing';
    if (this.status === 'disabled' && this.requiredInput !== 0) return Vue.i18n.translate('bot-status-input');

    return statusText;
  }

  // Honest badge-discovery state for the bot details view: null
  // when discovery is not throttled, otherwise when it resumes
  // (server estimate, local time) or a plain rate-limited note
  // when the server sent no deadline.
  get badgeDiscoveryText() {
    if (!this.badgeRateLimited) return null;
    const until = Number(this.badgeDiscoveryBlockedUntil);
    if (Number.isFinite(until) && until > 0) {
      const when = new Date(until * 1000);
      if (!Number.isNaN(when.getTime())) {
        return `Badge discovery blocked until ${when.toLocaleString(Vue.i18n.locale)}`;
      }
    }
    return 'Badge discovery rate-limited (HTTP 429)';
  }

  get avatarURL() {
    if (!this.avatarHash) return (window.__BASE_PATH__) ? `${window.__BASE_PATH__}images/defaultAvatar.jpg` : '/images/defaultAvatar.jpg';
    return `https://avatars.akamai.steamstatic.com/${this.avatarHash}_full.jpg`;
  }

  get profileURL() {
    return `https://steamcommunity.com/profiles/${this.steamid}`;
  }

  get cardsRemaining() {
    return this.gamesToFarm.reduce(
      (cardsRemaining, game) => cardsRemaining + (Number(game.CardsRemaining) || 0),
      0,
    );
  }

  get timeRemainingSeconds() {
    const match = timeSpanRegex.exec(this.timeRemaining || '');
    if (!match) return 0;
    const [, days, hours, minutes, seconds] = match;
    // Field ranges: "00:99:99" is not a duration the server sent.
    if (Number(hours) > 23 || Number(minutes) > 59 || Number(seconds) > 59) return 0;

    let time = 0;

    if (days) time += parseInt(days, 10) * 24 * 60 * 60;
    if (hours) time += parseInt(hours, 10) * 60 * 60;
    if (minutes) time += parseInt(minutes, 10) * 60;
    if (seconds) time += parseInt(seconds, 10);

    return time;
  }

  get games() {
    const currentlyFarming = this.currentGamesFarming.map(game => game.AppID);

    return this.gamesToFarm.map(game => ({
      ...game,
      farming: currentlyFarming.includes(game.AppID),
    })).sort((lhs, rhs) => rhs.farming - lhs.farming);
  }

  isVisible(selectedBots) {
    if (selectedBots.length === 0) return true;
    if (this.status === BotStatus.DISABLED && selectedBots.includes('disabled')) return true;
    if (this.status === BotStatus.OFFLINE && selectedBots.includes('offline')) return true;
    if (this.status === BotStatus.ONLINE && selectedBots.includes('online')) return true;
    if (this.status === BotStatus.FARMING && selectedBots.includes('farming')) return true;
    return false;
  }

  get walletInfo() {
    if (this.walletCurrency === 0) return null;

    const balance = this.walletBalance / 100;
    const currency = getCurrencyCode(this.walletCurrency);

    if (typeof currency === 'undefined') return null;

    const options = {
      style: 'currency',
      currency,
      maximumFractionDigits: 2,
    };

    const formattedBalance = balance.toLocaleString(Vue.i18n.locale, options);

    if (this.walletBalanceDelayed !== 0) {
      const balanceDelayed = this.walletBalanceDelayed / 100;
      const formattedBalanceDelayed = balanceDelayed.toLocaleString(Vue.i18n.locale, options);

      return `${formattedBalance} (${formattedBalanceDelayed})`;
    }

    return formattedBalance;
  }

  get viewableName() {
    if (store.getters['settings/nicknames'] && this.nickname) return this.nickname;
    return this.name;
  }
}

function getCurrencyCode(currency) {
  const codes = store.getters['xrf/currencyCodes'];
  return Object.keys(codes).find(value => codes[value] === currency);
}
