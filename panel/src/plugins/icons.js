import { library } from '@fortawesome/fontawesome-svg-core';

import {
  faWrench, faPowerOff, faPause, faClock, faTimes, faMoon, faSun,
  faPlay, faRocket, faHand, faSpinner, faKey, faTrash, faAngleDown,
  faGamepad, faClone, faHourglassEnd, faHourglassHalf,
  faHourglassStart, faClipboard, faUndoAlt, faEye, faEyeSlash,
  faChevronLeft, faChevronRight,
} from '@fortawesome/free-solid-svg-icons';

import { FontAwesomeIcon, FontAwesomeLayers } from '@fortawesome/vue-fontawesome';

// Only icons actually referenced by a template are registered;
// the old list carried ~25 dead icons (and the whole brands set
// for a GitHub icon nothing renders) into the main bundle.
library.add(
  faWrench,
  faPowerOff,
  faPause,
  faClock,
  faTimes,
  faMoon,
  faSun,
  faPlay,
  faRocket,
  faHand,
  faSpinner,
  faKey,
  faTrash,
  faAngleDown,
  faGamepad,
  faClone,
  faHourglassEnd,
  faHourglassHalf,
  faHourglassStart,
  faClipboard,
  faUndoAlt,
  faEye,
  faEyeSlash,
  faChevronLeft,
  faChevronRight,
);

export default {
  install(Vue) {
    Vue.component('FontAwesomeIcon', FontAwesomeIcon);
    Vue.component('FontAwesomeLayers', FontAwesomeLayers);
  },
};
