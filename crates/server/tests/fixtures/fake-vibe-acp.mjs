// A stand-in for Mistral Vibe's ACP server for the own_limit_stop differential: every prompt
// fails with Vibe's rate limit error, which upstream reads as a usage limit, a second after it
// arrives, so a message can queue behind it. No model runs.
import * as Readline from "node:readline";

const RATE_LIMITED = -31001;
let created = 0;

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);

function handle(message) {
  switch (message.method) {
    case "initialize":
      return {
        result: {
          protocolVersion: 2,
          info: { name: "vibe-acp", version: "2.25.5" },
          capabilities: { session: {} },
          authMethods: [],
        },
      };
    case "session/new":
      created += 1;
      return { result: { sessionId: `vibe-session-${created}` } };
    case "session/prompt":
      return { error: { code: RATE_LIMITED, message: "Rate limit reached for this plan." } };
    default:
      return { result: {} };
  }
}

const input = Readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
input.on("line", (line) => {
  if (line.trim().length === 0) return;
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (message.method === undefined || message.id === undefined || message.id === null) return;
  const delay = message.method === "session/prompt" ? 1000 : 15;
  setTimeout(() => send({ id: message.id, ...handle(message) }), delay);
});
