// @ts-nocheck -- Pi extension types live in Pi's runtime npm tree, not this Nix source tree.
import type {
  ExtensionAPI,
  ExtensionCommandContext,
} from "@earendil-works/pi-coding-agent";

const CONTINUE_COMMAND_DESCRIPTION =
  "Resume the agentic loop without sending a prompt the LLM can read";
const INVISIBLE_CONTINUE_CUSTOM_TYPE = "pi-invisible-continue:resume";
const INCOMPLETE_ASSISTANT_STOP_REASONS = new Set(["error", "aborted"]);

function isInvisibleContinueMarker(message: unknown): boolean {
  if (!message || typeof message !== "object") return false;
  const candidate = message as { role?: unknown; customType?: unknown };
  return (
    candidate.role === "custom" &&
    candidate.customType === INVISIBLE_CONTINUE_CUSTOM_TYPE
  );
}

function isIncompleteAssistantMessage(message: unknown): boolean {
  if (!message || typeof message !== "object") return false;
  const candidate = message as { role?: unknown; stopReason?: unknown };
  return (
    candidate.role === "assistant" &&
    typeof candidate.stopReason === "string" &&
    INCOMPLETE_ASSISTANT_STOP_REASONS.has(candidate.stopReason)
  );
}

function hasToolCallBlocks(message: unknown): boolean {
  if (!message || typeof message !== "object") return false;
  const content = (message as { content?: unknown }).content;
  return (
    Array.isArray(content) &&
    content.some(
      (block) =>
        !!block &&
        typeof block === "object" &&
        (block as { type?: unknown }).type === "toolCall",
    )
  );
}

export function stripInvisibleContinueContext<T>(
  messages: ReadonlyArray<T>,
): T[] | undefined {
  const hasMarker = messages.some((message) =>
    isInvisibleContinueMarker(message),
  );
  const filtered = messages.filter(
    (message) => !isInvisibleContinueMarker(message),
  );
  const next = hasMarker ? [...filtered] : filtered;
  if (hasMarker) {
    while (
      next.length > 1 &&
      isIncompleteAssistantMessage(next[next.length - 1]) &&
      !hasToolCallBlocks(next[next.length - 1])
    ) {
      next.pop();
    }
  }
  return next.length !== messages.length ? next : undefined;
}

function getLastAssistantMessageText(
  entries: ReadonlyArray<{
    type: string;
    message?: { role?: string; content?: unknown };
  }>,
): string | undefined {
  for (let i = entries.length - 1; i >= 0; i--) {
    const entry = entries[i];
    if (
      entry.type === "message" &&
      entry.message?.role === "assistant" &&
      entry.message.content
    ) {
      const content = entry.message.content;
      if (typeof content === "string") return content;
      if (Array.isArray(content)) {
        const textBlocks = content.filter(
          (block: unknown): block is { type: "text"; text: string } =>
            !!block &&
            typeof block === "object" &&
            (block as { type?: unknown }).type === "text" &&
            typeof (block as { text?: unknown }).text === "string",
        );
        if (textBlocks.length === 0) return undefined;
        return textBlocks.map((block) => block.text).join("\n");
      }
    }
  }
  return undefined;
}

function runContinueCommand(
  pi: ExtensionAPI,
  ctx: ExtensionCommandContext,
  args: string,
): void {
  const subcommand = args.trim().toLowerCase();

  if (subcommand === "status") {
    const last = getLastAssistantMessageText(ctx.sessionManager.getEntries());
    ctx.ui.notify(
      [
        "invisible-continue status:",
        `  Agent idle: ${ctx.isIdle() ? "yes" : "no"}`,
        `  Last assistant: ${last ?? "(none)"}`.slice(0, 120),
      ].join("\n"),
      "info",
    );
    return;
  }

  if (subcommand === "help") {
    ctx.ui.notify(
      [
        "/continue         Resume loop invisibly",
        "/continue status  Show diagnostics",
        "/continue help    Show this message",
      ].join("\n"),
      "info",
    );
    return;
  }

  pi.sendMessage(
    {
      customType: INVISIBLE_CONTINUE_CUSTOM_TYPE,
      content: [],
      display: false,
      details: undefined,
    },
    {
      triggerTurn: true,
      deliverAs: "followUp",
    },
  );
}

export default function invisibleContinueExtension(pi: ExtensionAPI) {
  pi.on("context", (event) => {
    const next = stripInvisibleContinueContext(event.messages);
    if (next) return { messages: next };
  });

  pi.registerCommand("continue", {
    description: CONTINUE_COMMAND_DESCRIPTION,
    handler: async (args, ctx) => {
      runContinueCommand(pi, ctx, args);
    },
  });
}
