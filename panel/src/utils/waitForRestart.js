import Vue from 'vue';
import delay from './delay';
import store from '../store';
import * as http from '../plugins/http';

// Wait until the server has actually restarted. The old check
// ("process start time is under 10s old") false-failed whenever
// the first successful poll landed more than 10s after the new
// process started - a slow restart reported failure while the
// panel was in fact back. Restart is now detected by evidence:
// the server was seen down and then answers again, or its
// ProcessStartTime changed from the pre-restart baseline.
export default async function waitForRestart(timeout = 120000) {
  const waitStarted = Date.now();
  const baseline = store.getters['xrf/startTime'];
  const baselineMs = baseline ? baseline.getTime() : null;
  let sawDown = false;
  let restarted = false;
  let firstStartMs = null;

  while (Date.now() - waitStarted < timeout) {
    try {
      // eslint-disable-next-line no-await-in-loop
      const response = await http.get('xrf', {}, { timeout: 5000 });
      const startMs = new Date(response.ProcessStartTime).getTime();
      if (!Number.isNaN(startMs)) {
        if (sawDown) { restarted = true; break; }
        if (baselineMs !== null && startMs !== baselineMs) { restarted = true; break; }
        if (baselineMs === null) {
          // No baseline (deep-linked into Setup): a process that
          // started moments before we began waiting is the
          // restarted one; an older one becomes the baseline and
          // we wait for it to change or go down/up.
          if (firstStartMs === null && waitStarted - startMs < 30000) { restarted = true; break; }
          if (firstStartMs === null) firstStartMs = startMs;
          else if (startMs !== firstStartMs) { restarted = true; break; }
        }
      } else if (sawDown) {
        restarted = true;
        break;
      }
    } catch (err) {
      // An auth rejection still proves the server is answering:
      // after a down period that means the restart completed
      // (Setup's status check then shows the login form).
      if ((err.status === 401 || err.status === 403) && sawDown) { restarted = true; break; }
      if (err.status !== 401 && err.status !== 403) sawDown = true;
    }
    // eslint-disable-next-line no-await-in-loop
    await delay(1000);
  }

  if (!restarted) {
    throw new Error(Vue.i18n.translate('restart-failure'));
  }

  // Refresh version/start time/uptime from the new process.
  await store.dispatch('xrf/update');
}
