// Accent-as-text colors with guaranteed contrast. The old
// color-mix percentages (68% toward black / 72% toward white)
// only worked for mid-tone accents: a pale yellow/white custom
// accent stayed unreadable on light surfaces and a near-black
// one vanished on dark surfaces. These helpers walk the accent
// toward black (for light surfaces) or white (for dark) until
// it clears WCAG AA 4.5:1 against the panel surfaces, keeping
// as much of the chosen hue as possible.

export function parseHexColor(value) {
  if (typeof value !== 'string') return null;
  const match = /^#([0-9a-fA-F]{6})$/.exec(value.trim());
  if (!match) return null;
  return [0, 2, 4].map(offset => parseInt(match[1].slice(offset, offset + 2), 16));
}

function toHex(rgb) {
  return `#${rgb.map(channel => Math.round(channel).toString(16).padStart(2, '0')).join('')}`;
}

function luminance(rgb) {
  const linear = rgb.map(channel => {
    const value = channel / 255;
    return (value <= 0.03928) ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
}

export function contrastRatio(foreground, background) {
  const first = luminance(foreground);
  const second = luminance(background);
  const lighter = Math.max(first, second);
  const darker = Math.min(first, second);
  return (lighter + 0.05) / (darker + 0.05);
}

function adjustForContrast(rgb, backgrounds, target) {
  // 4.55, not 4.5: rounding the result to hex channels can
  // shave the last hundredth off the ratio. Every background
  // must clear it: checking only the card surface left accent
  // text at ~4.04:1 on the page/input surfaces it also sits on.
  const clears = candidate => backgrounds.every(
    background => contrastRatio(candidate, background) >= 4.55,
  );
  if (clears(rgb)) return rgb;
  // Binary-search the smallest mix toward the target pole that
  // clears AA everywhere; the pole itself (black on light,
  // white on dark) always does.
  let low = 0;
  let high = 1;
  for (let step = 0; step < 24; step += 1) {
    const mid = (low + high) / 2;
    const mixed = rgb.map((channel, index) => channel + (target[index] - channel) * mid);
    if (clears(mixed)) high = mid;
    else low = mid;
  }
  return rgb.map((channel, index) => channel + (target[index] - channel) * high);
}

function blend(foreground, background, alpha) {
  return foreground.map(
    (channel, index) => channel * alpha + background[index] * (1 - alpha),
  );
}

// Panel surfaces accent text sits on (App.vue variables):
// card, page, and input in each mode, plus the accent-tinted
// surfaces (rgba(accent, .08-.14) over card/page).
const LIGHT_CARD = [0xff, 0xfd, 0xf8];
const LIGHT_PAGE = [0xf4, 0xef, 0xe6];
const LIGHT_INPUT = [0xef, 0xe9, 0xdb];
const DARK_CARD = [0x2e, 0x2e, 0x2e];
const DARK_PAGE = [0x24, 0x24, 0x24];
const DARK_INPUT = [0x38, 0x38, 0x38];

export function accentTextColors(value) {
  const rgb = parseHexColor(value) || [0xe8, 0x6a, 0x2c];
  return {
    rgb: rgb.join(', '),
    hex: toHex(rgb),
    light: toHex(adjustForContrast(rgb, [
      LIGHT_CARD, LIGHT_PAGE, LIGHT_INPUT,
      blend(rgb, LIGHT_CARD, 0.14), blend(rgb, LIGHT_PAGE, 0.08),
    ], [0, 0, 0])),
    dark: toHex(adjustForContrast(rgb, [
      DARK_CARD, DARK_PAGE, DARK_INPUT,
      blend(rgb, DARK_CARD, 0.14), blend(rgb, DARK_PAGE, 0.08),
    ], [255, 255, 255])),
  };
}
