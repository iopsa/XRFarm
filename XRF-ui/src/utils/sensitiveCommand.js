// Commands whose arguments are secrets (Guard codes, passwords,
// game keys): never kept in terminal history, and masked in the
// terminal echo. Every redeem form, aliases included: r and r^
// leaked the key into the echo and the history while
// redeem/redeem^ were masked. encrypt/hash take a plaintext
// password as their argument; the server implements them even
// though they are deliberately unlisted on the Commands page,
// and they leaked the same way.
const sensitiveCommands = ['input', 'redeem', 'redeem^', 'r', 'r^', 'encrypt', 'hash'];

export function isSensitiveCommand(command) {
  // A leading '!' is the chat-style command prefix; it must not
  // smuggle a secret past the mask.
  const name = command.trim().replace(/^!/, '').split(/\s+/)[0].toLowerCase();
  return sensitiveCommands.includes(name);
}

export function maskCommand(command) {
  if (!isSensitiveCommand(command)) return command;
  const parts = command.trim().split(/\s+/);
  return `${parts[0]} ••••••`;
}
