#!/usr/bin/env node
// Upstream's dev Replay agent (`apps/server/scripts/dev-replay-agent.ts`, the first argument),
// with turns that hold still until the client cancels them, as a Stop or a steer does.
//
// A prompt whose text holds `[hold after the plan]` plays until its first plan and waits there;
// one that holds `[hold from the start]` waits before its first frame. A harness sends its Stop
// or steer into such a turn, so what the interrupted turn stored does not depend on how fast
// either server, or the runner, is: the Replay agent's next frame comes 250 ms after the last,
// which a busy runner does not always beat.
//
// It sits between the client and the agent and passes every line through. Where a turn holds, it
// cancels the agent's turn itself, drops what the agent still sends for it, and keeps the
// prompt's answer (`cancelled`) back until the client's own cancel arrives.

import { spawn } from "node:child_process";
import * as NodeReadline from "node:readline";

const HOLD_AFTER_PLAN = "[hold after the plan]";
const HOLD_FROM_START = "[hold from the start]";

const agent = spawn(process.execPath, [process.argv[2]], {
  stdio: ["pipe", "pipe", "inherit"],
});
agent.on("exit", (code) => process.exit(code ?? 1));
process.on("SIGTERM", () => {
  agent.kill();
  process.exit(0);
});
process.stdin.on("end", () => agent.stdin.end());

const toAgent = (line) => agent.stdin.write(`${line}\n`);
const toClient = (line) => process.stdout.write(`${line}\n`);
const parse = (line) => {
  try {
    return JSON.parse(line);
  } catch {
    return undefined;
  }
};

// The turns that hold, by session: the prompt's id, where it holds, whether it holds yet, the
// answer kept back, and whether the client cancelled it.
const turns = new Map();

const hold = (sessionId, turn) => {
  turn.holding = true;
  toAgent(JSON.stringify({ jsonrpc: "2.0", method: "session/cancel", params: { sessionId } }));
};

NodeReadline.createInterface({ input: process.stdin, crlfDelay: Infinity }).on("line", (line) => {
  const message = parse(line);
  const sessionId = String(message?.params?.sessionId);
  if (message?.method === "session/prompt") {
    const text = JSON.stringify(message.params?.prompt ?? []);
    const at = text.includes(HOLD_FROM_START)
      ? "start"
      : text.includes(HOLD_AFTER_PLAN)
        ? "plan"
        : undefined;
    toAgent(line);
    if (at !== undefined) {
      const turn = { promptId: message.id, at, holding: false, answer: undefined, cancelled: false };
      turns.set(sessionId, turn);
      if (at === "start") hold(sessionId, turn);
    }
    return;
  }
  if (message?.method === "session/cancel" || message?.method === "session/close") {
    const turn = turns.get(sessionId);
    if (turn !== undefined) {
      turn.cancelled = true;
      if (turn.answer !== undefined) {
        turns.delete(sessionId);
        toClient(turn.answer);
      }
    }
  }
  toAgent(line);
});

NodeReadline.createInterface({ input: agent.stdout, crlfDelay: Infinity }).on("line", (line) => {
  const message = parse(line);
  if (message === undefined) return toClient(line);
  if (message.method === undefined) {
    // An answer: a held prompt's waits for the client's cancel.
    const entry = [...turns].find(([, turn]) => turn.promptId === message.id);
    if (entry !== undefined) {
      const [sessionId, turn] = entry;
      if (turn.holding && !turn.cancelled) {
        turn.answer = line;
        return;
      }
      turns.delete(sessionId);
    }
    return toClient(line);
  }
  const sessionId = String(message.params?.sessionId);
  const turn = turns.get(sessionId);
  if (turn?.holding) return;
  toClient(line);
  if (turn?.at === "plan" && message.params?.update?.sessionUpdate === "plan") {
    hold(sessionId, turn);
  }
});
