// The packed bridge's entry. Upstream's code starts helpers by running its
// own entry again with a subcommand (the Cursor SDK worker, document text,
// the ACP agents' MCP stdio bridge, Codex's managed token), as upstream's
// `apps/server/src/binMain.ts` dispatches them. `__check-settings` is
// tern-server's (`settingsCheck.ts`); anything else runs the bridge.

const command = process.argv[2];
const { extendConnectionAttemptTimeout, ignoreMacosTypeOfServiceEinval } = await import(
  "#upstream/apps/server/src/outboundHttp.ts"
);
ignoreMacosTypeOfServiceEinval();
extendConnectionAttemptTimeout();

if (command === "__document-text") {
  const { extractDocumentText } = await import("#upstream/apps/server/src/provider/documentTextWorker.ts");
  try {
    process.stdout.write(await extractDocumentText(process.argv[3]!, process.argv[4]!));
  } catch (error) {
    if (error instanceof Error && "code" in error && /^E[A-Z0-9]+$/.test(String(error.code))) {
      throw error;
    }
    // Exit 2 marks a document the worker refused; upstream retries other failures.
    process.exitCode = 2;
  }
} else if (command === "__managed-chatgpt-token") {
  const { runManagedChatGptTokenCli } = await import("#upstream/apps/server/src/cli/managedChatGptToken.ts");
  await runManagedChatGptTokenCli(process.argv.slice(3));
} else if (command === "acp-mcp-bridge" || command === "acp-mcp-call") {
  const { runAcpMcpCliFastPath } = await import("#upstream/apps/server/src/mcp/AcpMcpStdioBridge.ts");
  await runAcpMcpCliFastPath(command, process.argv.slice(3));
} else if (command === "__cursor-sdk-worker") {
  const [NodeServices, { runCursorSdkWorker }] = await Promise.all([
    import("@effect/platform-node/NodeServices"),
    import("@t3tools/provider-cursor/server/worker"),
  ]);
  await runCursorSdkWorker(NodeServices.layer);
} else if (command === "__check-settings") {
  const { checkSettings } = await import("./settingsCheck.ts");
  await checkSettings(process.argv[3]!);
} else {
  await import("./main.ts");
}
