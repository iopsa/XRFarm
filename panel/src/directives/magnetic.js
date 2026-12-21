// Magnetic hover (user-approved preview 2026-12-13): primary buttons
// shift a few px toward the cursor and spring back on leave.
// Fine-pointer large layouts only.
//
// The media query is watched, not just sampled at bind time:
// starting narrow/touch and resizing (or rotating) into a large
// fine-pointer layout used to leave the effect permanently off,
// and shrinking a desktop window left it transforming buttons on
// a layout it was never meant for.
const QUERY = '(hover: hover) and (pointer: fine) and (min-width: 701px)';

function teardown(el) {
  if (el._magneticMove) el.removeEventListener('pointermove', el._magneticMove);
  if (el._magneticLeave) el.removeEventListener('pointerleave', el._magneticLeave);
  if (el._magneticTimer) clearTimeout(el._magneticTimer);
  el._magneticMove = null;
  el._magneticLeave = null;
  el._magneticTimer = null;
  el.style.transform = el._magneticBase || '';
  el.style.transition = '';
}

function setup(el) {
  if (el._magneticMove) return;
  el._magneticMove = e => {
    if (el._magneticTimer) {
      clearTimeout(el._magneticTimer);
      el._magneticTimer = null;
    }
    el.style.transition = '';
    const r = el.getBoundingClientRect();
    const dx = (e.clientX - r.left - r.width / 2) / r.width;
    const dy = (e.clientY - r.top - r.height / 2) / r.height;
    el.style.transform = `${el._magneticBase || ''} translate(${dx * 7}px, ${dy * 5}px)`;
  };
  el._magneticLeave = () => {
    el.style.transition = 'transform 0.45s cubic-bezier(0.34, 1.56, 0.64, 1)';
    el.style.transform = el._magneticBase || '';
    if (el._magneticTimer) clearTimeout(el._magneticTimer);
    el._magneticTimer = setTimeout(() => {
      el._magneticTimer = null;
      el.style.transition = '';
    }, 460);
  };
  el.addEventListener('pointermove', el._magneticMove);
  el.addEventListener('pointerleave', el._magneticLeave);
}

export default {
  bind(el, binding) {
    el._magneticBase = binding.value || '';
    if (!window.matchMedia) return;
    el._magneticQuery = window.matchMedia(QUERY);
    el._magneticQueryChange = event => {
      if (event.matches) setup(el);
      else teardown(el);
    };
    if (el._magneticQuery.addEventListener) {
      el._magneticQuery.addEventListener('change', el._magneticQueryChange);
    } else if (el._magneticQuery.addListener) {
      el._magneticQuery.addListener(el._magneticQueryChange);
    }
    if (el._magneticQuery.matches) setup(el);
  },
  update(el, binding) {
    el._magneticBase = binding.value || '';
  },
  unbind(el) {
    teardown(el);
    if (el._magneticQuery && el._magneticQueryChange) {
      if (el._magneticQuery.removeEventListener) {
        el._magneticQuery.removeEventListener('change', el._magneticQueryChange);
      } else if (el._magneticQuery.removeListener) {
        el._magneticQuery.removeListener(el._magneticQueryChange);
      }
    }
    el._magneticQuery = null;
    el._magneticQueryChange = null;
  },
};
