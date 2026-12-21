import { restoreUint64Twins } from './uint64';

// Hard cap for a log download: the newest lines win. The server
// already caps one NLog/File page, but the panel must never build
// an unbounded in-memory string / data URI from whatever it is
// handed (the old encodeURIComponent data URI also hit browser
// URL-length limits and silently failed on big logs).
export const MAX_LOG_DOWNLOAD_LINES = 10000;

function prepareModelForDownload(model) {
  // Drop the rounded numeric twin where the exact s_ string exists,
  // then restore the numeric key with the exact digits. The restore
  // is string-aware: the same text inside a nickname is untouched.
  const copy = { ...model };
  Object.keys(copy).forEach(key => {
    const match = /^s_(\w+)$/.exec(key);
    if (match && typeof copy[key] === 'string' && /^\d+$/.test(copy[key])) delete copy[match[1]];
  });
  return restoreUint64Twins(JSON.stringify(copy, null, 2));
}

function handleDownload(text, name, extension) {
  const blob = new Blob([text], { type: 'text/plain;charset=utf-8' });
  const url = URL.createObjectURL(blob);
  const element = document.createElement('a');
  element.setAttribute('href', url);
  element.setAttribute('download', `${name}.${extension}`);
  element.style.display = 'none';
  document.body.appendChild(element);
  element.click();
  document.body.removeChild(element);
  // Revoke after the click has been dispatched; revoking in the
  // same tick can cancel the download in some browsers.
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function downloadConfig(model, name) {
  handleDownload(prepareModelForDownload(model), name, 'json');
}

// Returns { downloaded, total } so the caller can tell the user
// when the cap trimmed older lines.
export function downloadLog(log) {
  const lines = Array.isArray(log) ? log : [];
  const capped = (lines.length > MAX_LOG_DOWNLOAD_LINES)
    ? lines.slice(lines.length - MAX_LOG_DOWNLOAD_LINES)
    : lines;
  handleDownload(capped.join('\n'), 'log', 'txt');
  return { downloaded: capped.length, total: lines.length };
}
