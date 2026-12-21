import * as http from '../plugins/http';
import * as storage from './storage';

export const STATUS = {
  NOT_CONNECTED: 'NOT_CONNECTED',
  UNAUTHORIZED: 'UNAUTHORIZED',
  AUTHENTICATED: 'AUTHENTICATED',
  RATE_LIMITED: 'RATE_LIMITED',
  FORBIDDEN: 'FORBIDDEN',
  GATEWAY_TIMEOUT: 'GATEWAY_TIMEOUT',
  NETWORK_ERROR: 'NETWORK_ERROR',
  NO_IPC_PASSWORD: 'NO_IPC_PASSWORD',
};

export async function getStatus() {
  // Always probe the server. The old cache:authentication-required
  // flag short-circuited this check forever once set, so removing
  // or changing the IPC password server-side locked the panel out
  // until localStorage was cleared by hand. Clear the legacy flag
  // (and the legacy persisted password) wherever they still exist.
  storage.remove('cache:authentication-required');
  storage.remove('ipc-password');

  return http.get('xrf')
    .then(() => STATUS.AUTHENTICATED)
    .catch(err => {
      // Map what the server actually sends (see require_authentication
      // in xrf-ipc): 401 = wrong/missing password, a banned IP, or
      // open mode refusing a non-loopback caller because no IPC
      // password is set (that one carries an explanatory Message);
      // 403 = cross-origin request rejected; 429 = a proxy rate
      // limit. The old mapping waited for a Result.Permanent flag
      // the server never sends (dead NO_IPC_PASSWORD branch) and
      // reported every 403 as "rate limited, try in an hour".
      const status = err.status
        || Number((/^HTTP Error (\d+)$/.exec(err.message || '') || [])[1])
        || null;
      const serverMessage = (err.result && err.result.Message) || err.message || '';

      if (status === 401) {
        if (/no IPC password is set/i.test(serverMessage)) return STATUS.NO_IPC_PASSWORD;
        return STATUS.UNAUTHORIZED;
      }
      if (status === 403) return STATUS.FORBIDDEN;
      if (status === 429) return STATUS.RATE_LIMITED;
      if (status === 504) return STATUS.GATEWAY_TIMEOUT;
      if (err.message === 'Network Error' || err.code === 'ECONNABORTED') return STATUS.NETWORK_ERROR;
      return STATUS.NOT_CONNECTED;
    });
}
