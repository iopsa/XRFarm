// English-only duration formatting. The panel is English-only, so
// bundling humanize-duration with all of its locales (~47KB) for
// three call sites was pure weight. Output matches the library's
// English defaults for the values the panel shows: whole units,
// largest first, zero units omitted ("1 day, 3 hours, 2 minutes"),
// plus the short "1 d 3 h" form used for uptime.
const UNITS = [
  ['year', 365.25 * 24 * 60 * 60 * 1000],
  ['month', (365.25 / 12) * 24 * 60 * 60 * 1000],
  ['week', 7 * 24 * 60 * 60 * 1000],
  ['day', 24 * 60 * 60 * 1000],
  ['hour', 60 * 60 * 1000],
  ['minute', 60 * 1000],
  ['second', 1000],
];

export default function humanizeDuration(ms) {
  if (!Number.isFinite(ms) || ms <= 0) return '0 seconds';
  let remaining = Math.round(ms);
  const parts = [];
  UNITS.forEach(([name, size]) => {
    const value = Math.floor(remaining / size);
    if (value > 0) {
      parts.push(`${value} ${name}${value === 1 ? '' : 's'}`);
      remaining -= value * size;
    }
  });
  return parts.length ? parts.join(', ') : '0 seconds';
}

// Compact time-remaining form for the header aggregate and bot
// detail (user request): no seconds. Desktop reads
// "0Day 12Hour 24Min", mobile (<=700px, the panel breakpoint)
// "0D 12H 24M". Leading zero units are omitted sensibly: days
// only when >0, then hours always show beside minutes once days
// or hours are present ("1Day 0Hour 5Min", "2Hour 0Min",
// "45Min"). Rounded up to whole minutes so a remaining 30
// seconds never reads as finished.
export function formatCompactDuration(seconds, longForm) {
  const long = (longForm === undefined)
    ? !(typeof window !== 'undefined' && window.matchMedia
      && window.matchMedia('(max-width: 700px)').matches)
    : longForm;
  const unit = long
    ? { d: 'Day', h: 'Hour', m: 'Min' }
    : { d: 'D', h: 'H', m: 'M' };
  if (!Number.isFinite(seconds) || seconds <= 0) return `0${unit.m}`;
  const totalMinutes = Math.ceil(seconds / 60);
  const days = Math.floor(totalMinutes / 1440);
  const hours = Math.floor((totalMinutes % 1440) / 60);
  const minutes = totalMinutes % 60;
  if (days > 0) return `${days}${unit.d} ${hours}${unit.h} ${minutes}${unit.m}`;
  if (hours > 0) return `${hours}${unit.h} ${minutes}${unit.m}`;
  return `${minutes}${unit.m}`;
}

// Uptime form: "2 d 3 h 4 m 5 s", rounded to whole seconds, units
// capped at days (the old humanizer config).
export function humanizeUptime(ms) {
  if (!Number.isFinite(ms) || ms <= 0) return '0 s';
  let remaining = Math.round(ms / 1000);
  const parts = [];
  [['d', 86400], ['h', 3600], ['m', 60], ['s', 1]].forEach(([name, size]) => {
    const value = Math.floor(remaining / size);
    if (value > 0 || (name === 's' && !parts.length)) {
      parts.push(`${value} ${name}`);
      remaining -= value * size;
    }
  });
  return parts.join(' ');
}
