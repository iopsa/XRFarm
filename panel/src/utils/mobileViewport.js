import { formatCompactDuration } from './humanizeDuration';

// Reactive <=700px viewport flag for the compact duration form
// (desktop "1Day 2Hour 3Min", mobile "1D 2H 3M", never seconds).
// formatCompactDuration reads matchMedia at call time, but a
// computed property does not re-evaluate when the window crosses
// the breakpoint (resize / rotate), so the long form stuck on a
// phone-width window and vice versa. Components using this mixin
// re-render on the media-query change instead.
export default {
  data() {
    return {
      isMobileViewport: typeof window !== 'undefined' && !!window.matchMedia
        && window.matchMedia('(max-width: 700px)').matches,
    };
  },
  created() {
    if (typeof window === 'undefined' || !window.matchMedia) return;
    this._mobileViewportQuery = window.matchMedia('(max-width: 700px)');
    this._mobileViewportChange = event => {
      this.isMobileViewport = event.matches;
    };
    if (this._mobileViewportQuery.addEventListener) {
      this._mobileViewportQuery.addEventListener('change', this._mobileViewportChange);
    } else if (this._mobileViewportQuery.addListener) {
      this._mobileViewportQuery.addListener(this._mobileViewportChange);
    }
  },
  beforeDestroy() {
    if (!this._mobileViewportQuery || !this._mobileViewportChange) return;
    if (this._mobileViewportQuery.removeEventListener) {
      this._mobileViewportQuery.removeEventListener('change', this._mobileViewportChange);
    } else if (this._mobileViewportQuery.removeListener) {
      this._mobileViewportQuery.removeListener(this._mobileViewportChange);
    }
    this._mobileViewportQuery = null;
    this._mobileViewportChange = null;
  },
  methods: {
    formatCompactDurationReactive(seconds) {
      return formatCompactDuration(seconds, !this.isMobileViewport);
    },
  },
};
