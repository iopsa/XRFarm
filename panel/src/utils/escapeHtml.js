// Escape a value that is about to be interpolated into HTML
// (v-html). Steam persona names and game names are attacker-
// controlled text, never markup.
export default function escapeHtml(value) {
  return String(value ?? '').replace(/[&<>"']/g, char => ({
    '&': '&amp;',
    '<': '&lt;',
    '>': '&gt;',
    '"': '&quot;',
    "'": '&#39;',
  }[char]));
}
