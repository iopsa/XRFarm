export default function botExists(bots, name) {
  return bots.some(bot => bot.name.toLowerCase() === `${name}`.toLowerCase());
}
