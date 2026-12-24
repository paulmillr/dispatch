// Dispatch's opt-in bridge for an existing interactive Pi session.
// Uses Pi's extension API; no model traffic or credentials pass through here.
import { createServer } from "node:net";
import { randomUUID } from "node:crypto";
import { performance } from "node:perf_hooks";
import { homedir } from "node:os";
import { join } from "node:path";
import {
  lstatSync,
  realpathSync,
  mkdirSync,
  chmodSync,
  writeFileSync,
  renameSync,
  unlinkSync,
} from "node:fs";
import { getSupportedThinkingLevels } from "@earendil-works/pi-ai";

const limit = 4 * 1024 * 1024;

// Variables of the terminals Dispatch can show: its own (a pane Dispatch
// created in tmux, a herdr pane or launch of Dispatch's helper, a shell of an
// SSH login Dispatch made, a tab of the Mac app) and any tmux or herdr pane,
// since Dispatch shows every session of a server it opens, those started
// outside it too. Anywhere else (a plain shell of another terminal app) the
// bridge stays inert: no socket, no session record, Pi's UI untouched.
// Dispatch could not attach there anyway.
const terminals = [
  "DISPATCH_TMUX_CREATION",
  "DISPATCH_HERDR_TAB",
  "DISPATCH_HELPER_ENDPOINT",
  "DISPATCH_SSH_SESSION",
  "DISPATCH_RENDERER_TAB",
  "TMUX",
  "HERDR_ENV",
];

export default function dispatchChat(pi) {
  const owned = process.env.DISPATCH_PI_OWNED === "1";
  const dispatched = owned || terminals.some((name) => !!process.env[name]);
  let context, server, registrationPath, socketPath, token, partial, uiPrompt;
  let session;
  let generation = 0;
  let restoreUI = () => {};
  const clients = new Set();
  const subscribers = new Set();
  const tools = new Set();
  const prompts = new Set();
  if (owned)
    pi.registerCommand("dispatch-side-initialize", {
      handler: async (_args, ctx) => {
        if (process.env.DISPATCH_PI_LEAF)
          await ctx.navigateTree(process.env.DISPATCH_PI_LEAF, {
            summarize: false,
          });
        ctx.ui.notify("dispatch-side-ready", "info");
      },
    });

  // Text as it streams, `wait` ms of it told together: a token told alone wakes the helper for each one. Everything
  // else is told at once, after the text held. state() has that text too, so it tells it first: a delta after a state
  // that has it would show twice.
  const wait = 33;
  let held, holding;
  function flush() {
    clearTimeout(holding);
    const value = held;
    held = holding = undefined;
    if (value) tell("message_update", value);
  }
  function broadcast(event, value) {
    const change = event === "message_update" ? value.change : undefined;
    if (change?.type !== "text_delta" && change?.type !== "thinking_delta") {
      flush();
      tell(event, value);
      return;
    }
    if (!subscribers.size) return;
    if (
      held?.id === value.id &&
      held.change.type === change.type &&
      held.change.contentIndex === change.contentIndex
    ) {
      held.change.delta += change.delta;
      return;
    }
    flush();
    held = { ...value, change: { ...change } };
    holding = setTimeout(() => {
      try {
        flush();
      } catch {
        shutdown();
      }
    }, wait);
  }
  function tell(event, value) {
    if (!context || !subscribers.size) return;
    let output =
      JSON.stringify({
        event,
        sessionId: context.sessionManager.getSessionId(),
        value,
      }) + "\n";
    if (Buffer.byteLength(output) > limit)
      output =
        JSON.stringify({
          event: "resync",
          sessionId: context.sessionManager.getSessionId(),
        }) + "\n";
    for (const client of subscribers) {
      if (!client.write(output)) client.destroy();
    }
  }

  function privateDirectory(path) {
    mkdirSync(path, { recursive: true, mode: 0o700 });
    const info = lstatSync(path);
    if (
      !info.isDirectory() ||
      info.isSymbolicLink() ||
      info.uid !== process.getuid()
    )
      throw new Error(
        "Dispatch Pi bridge directory has an unexpected owner or type",
      );
    chmodSync(path, 0o700);
  }
  function model(value) {
    if (!value) return null;
    return {
      provider: value.provider,
      id: value.id,
      name: value.name,
      reasoning: !!value.reasoning,
      thinkingLevels: getSupportedThinkingLevels(value),
    };
  }
  // The session's tokens and cost as Pi's footer adds them up (every entry, every branch, compactions
  // included), summed again only when the session or its entries change.
  let totalsCache;
  function totals() {
    try {
      return sumTotals();
    } catch {
      return null;
    }
  }
  function sumTotals() {
    const manager = context.sessionManager;
    const entries = manager.getEntries();
    const key = manager.getSessionId() + "\0" + entries.length + "\0" + manager.getLeafId();
    if (totalsCache?.key !== key) {
      const sum = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, cost: 0 };
      const add = (usage) => {
        if (!usage || typeof usage !== "object") return;
        for (const field of ["input", "output", "cacheRead", "cacheWrite"])
          if (Number.isFinite(usage[field]) && usage[field] > 0) sum[field] += usage[field];
        const cost = usage.cost?.total;
        if (Number.isFinite(cost) && cost > 0) sum.cost += cost;
      };
      for (const entry of entries) {
        if (entry.type === "usage") add(entry.usage);
        else if (entry.type === "message" && ["assistant", "toolResult"].includes(entry.message?.role))
          add(entry.message.usage);
        else if (entry.type === "branch_summary" || entry.type === "compaction") add(entry.usage);
      }
      totalsCache = { key, sum };
    }
    let subscription = false;
    try {
      subscription = !!context.model && !!context.modelRegistry?.isUsingOAuth?.(context.model);
    } catch {}
    return { ...totalsCache.sum, subscription };
  }
  // The turn a branch ends in, named by the message that started it. A message sent while Pi works joins
  // the running turn: only one after a turn's last reply starts another (pi.rs `Turn` reads the same).
  function turnOf(branch) {
    let turn, open;
    for (const entry of branch) {
      if (entry.type !== "message") continue;
      if (entry.message.role === "user") {
        if (!open) turn = entry.id;
        open = true;
      } else if (entry.message.role === "assistant")
        open =
          !!turn &&
          !["stop", "length", "error", "aborted"].includes(
            entry.message.stopReason,
          );
    }
    return turn;
  }
  function state() {
    flush();
    return {
      sessionId: context.sessionManager.getSessionId(),
      context: session,
      name: context.sessionManager.getSessionName() ?? null,
      transcriptPath: context.sessionManager.getSessionFile() ?? null,
      leafId: context.sessionManager.getLeafId() ?? null,
      busy: !context.isIdle() || !!uiPrompt,
      pending: context.hasPendingMessages(),
      editor: context.ui.getEditorText(),
      uiPrompt: uiPrompt ?? null,
      uiPrompts: [...prompts],
      model: model(context.model),
      effort: pi.getThinkingLevel(),
      commands: pi.getCommands(),
      usage: context.getContextUsage() ?? null,
      totals: totals(),
      partial: partial ?? null,
    };
  }
  function register() {
    if (!registrationPath || !context) return;
    const current = state();
    const record = {
      protocol: 1,
      pid: process.pid,
      startedAt: performance.timeOrigin,
      sessionId: current.sessionId,
      transcriptPath: current.transcriptPath,
      socket: socketPath,
      token,
      version: "extension-v2",
      busy: current.busy,
      cli: process.argv[1]
        ? process.versions.bun
          ? process.argv[1]
          : realpathSync(process.argv[1])
        : null,
      activity: uiPrompt ? "waiting" : current.busy ? "working" : "idle",
      leafId: current.leafId,
    };
    const temporary = registrationPath + "." + token;
    writeFileSync(temporary, JSON.stringify(record) + "\n", {
      mode: 0o600,
      flag: "wx",
    });
    renameSync(temporary, registrationPath);
    broadcast("state", current);
  }
  function shutdown() {
    generation += 1;
    clearTimeout(holding);
    held = holding = undefined;
    restoreUI();
    restoreUI = () => {};
    for (const client of clients) client.destroy();
    clients.clear();
    subscribers.clear();
    tools.clear();
    prompts.clear();
    server?.close();
    server = undefined;
    for (const path of [registrationPath, socketPath]) {
      if (path) {
        try {
          unlinkSync(path);
        } catch {}
      }
    }
    registrationPath = socketPath = token = partial = uiPrompt = undefined;
    context = undefined;
  }

  async function request(value, epoch) {
    if (
      epoch !== generation ||
      !context ||
      value.token !== token ||
      value.sessionId !== context.sessionManager.getSessionId()
    )
      throw new Error("The Pi session changed. Reopen Chat before sending.");
    if (value.method === "state") return { state: state() };
    if (value.method === "subscribe") return { state: state() };
    if (value.method === "commands") return { commands: pi.getCommands() };
    if (value.method === "usage")
      return { usage: context.getContextUsage() ?? null };
    if (value.method === "models") {
      const scoped = context.scopedModels ?? [];
      const available = scoped.length
        ? scoped.map((item) => item.model)
        : context.modelRegistry.getAvailable();
      return { state: state(), models: available.slice(0, 4096).map(model) };
    }
    if (value.method === "answer") {
      const prompt = [...prompts].find((item) => item.id === value.interaction);
      const answer = value.answers?.find((item) => item.id === prompt?.id);
      if (!prompt || !answer || !prompt.answer)
        throw new Error(
          "This Pi question must be answered in Terminal or is no longer active.",
        );
      let result = answer.value;
      if (prompt.kind === "select")
        result = result === null ? undefined : prompt.options[result?.[0]];
      else if (prompt.kind === "confirm")
        result = result !== null && result?.[0] === 0;
      else if (result === null) result = undefined;
      else if (typeof result !== "string")
        throw new Error("Unsupported Pi answer");
      prompt.answer(result);
      return { state: state() };
    }
    if (uiPrompt)
      throw new Error(
        "Pi needs an answer in Terminal. Your Chat draft is preserved.",
      );
    if (value.method === "abort") {
      // An idle abort must never become a native Escape/rewind action.
      if (!context.isIdle()) await context.abort();
      const deadline = Date.now() + 2000;
      while (epoch === generation && !context.isIdle() && Date.now() < deadline)
        await new Promise((resolve) => setTimeout(resolve, 10));
      if (epoch !== generation || !context.isIdle())
        throw new Error(
          "Pi has not confirmed Stop. Check Terminal before trying again.",
        );
      return { state: state() };
    }
    if (
      (!context.isIdle() && !["steer", "follow_up"].includes(value.method)) ||
      context.ui.getEditorText().length
    )
      throw new Error(
        "Pi is busy or has input in Terminal. Your Chat draft is preserved.",
      );
    if (["prompt", "steer", "follow_up"].includes(value.method)) {
      if (
        typeof value.text !== "string" ||
        !value.text.trim() ||
        Buffer.byteLength(value.text) > 1_048_576 ||
        /[\x00-\x08\x0b-\x1f\x7f]/.test(value.text)
      )
        throw new Error("Unsupported Pi message");
      // Pi owns delivery and its normal extension/tool permission flow. This
      // acknowledgment means accepted, never that the response has finished.
      pi.sendUserMessage(value.text, {
        expandPromptTemplates: false,
        ...(value.method === "steer"
          ? { deliverAs: "steer" }
          : value.method === "follow_up"
            ? { deliverAs: "followUp" }
            : {}),
      });
      return { state: state() };
    }
    if (value.method === "configure") {
      const available = context.modelRegistry.getAvailable();
      const next = available.find(
        (item) => item.provider === value.provider && item.id === value.model,
      );
      const scoped = context.scopedModels ?? [];
      if (
        !next ||
        (scoped.length &&
          !scoped.some(
            (item) =>
              item.model.provider === next.provider &&
              item.model.id === next.id,
          ))
      )
        throw new Error("This model is not available in the Pi session");
      if (!getSupportedThinkingLevels(next).includes(value.effort))
        throw new Error(
          "This thinking level is not supported by the selected model",
        );
      if (
        context.model?.provider !== next.provider ||
        context.model?.id !== next.id
      ) {
        if (!(await pi.setModel(next)))
          throw new Error("Pi could not select this model");
      }
      if (epoch !== generation)
        throw new Error("The Pi session changed while selecting a model");
      pi.setThinkingLevel(value.effort);
      return { state: state() };
    }
    throw new Error("Unsupported Dispatch Pi operation");
  }

  pi.on("session_start", async (event, ctx) => {
    shutdown();
    // RPC/print sessions already have a controlling client. Only the visible
    // interactive CLI exposes a bridge, including terminals hosted by SSH.
    if (
      !dispatched ||
      !ctx.hasUI ||
      (!owned && (!process.stdin.isTTY || !process.stdout.isTTY)) ||
      !process.getuid
    )
      return;
    context = ctx;
    session = event;
    try {
      const configured = process.env.PI_CODING_AGENT_DIR;
      const home =
        configured === "~"
          ? homedir()
          : configured?.startsWith("~/")
            ? join(homedir(), configured.slice(2))
            : configured || join(homedir(), ".pi", "agent");
      const directory = join(home, "dispatch", "sessions");
      const sockets = `/tmp/dispatch-pi-${process.getuid()}`;
      privateDirectory(directory);
      privateDirectory(sockets);
      token = randomUUID();
      socketPath = join(sockets, `${process.pid}-${token}.sock`);
      registrationPath = join(directory, `${process.pid}.json`);
      const epoch = generation;
      server = createServer((client) => {
        if (clients.size >= 8) {
          client.destroy();
          return;
        }
        clients.add(client);
        client.on("close", () => {
          clients.delete(client);
          subscribers.delete(client);
        });
        client.on("error", () => {});
        client.setTimeout(5000, () => client.destroy());
        let pending = Buffer.alloc(0),
          handled = false;
        client.on("data", async (bytes) => {
          if (handled) {
            client.destroy();
            return;
          }
          pending = Buffer.concat([pending, bytes]);
          if (pending.length > limit) {
            client.destroy();
            return;
          }
          const end = pending.indexOf(10);
          if (end < 0) return;
          handled = true;
          let value, response;
          try {
            if (end !== pending.length - 1)
              throw new Error("One request per connection is required");
            value = JSON.parse(pending.subarray(0, end).toString("utf8"));
            if (typeof value.id !== "string" || value.id.length > 128)
              throw new Error("Invalid request ID");
            const result = await request(value, epoch);
            if (epoch !== generation)
              throw new Error("The Pi session changed during this operation");
            response = {
              id: value.id,
              sessionId: value.sessionId,
              ok: true,
              ...result,
            };
          } catch (error) {
            response = {
              id: value?.id ?? "",
              ok: false,
              error: String(error.message ?? error),
            };
          }
          const output = JSON.stringify(response) + "\n";
          if (Buffer.byteLength(output) > limit) {
            client.destroy();
            return;
          }
          if (response.ok && value.method === "subscribe") {
            client.setTimeout(0);
            client.write(output);
            subscribers.add(client);
          } else client.end(output);
        });
      });
      await new Promise((resolve, reject) => {
        server.once("error", reject);
        server.listen(socketPath, resolve);
      });
      chmodSync(socketPath, 0o600);
      // Published Pi shares this UI object across extension contexts, but does
      // not emit modal lifecycle events. Observe the public call's lifetime.
      const ui = ctx.ui,
        installed = [];
      restoreUI = () => {
        for (const [method, original, wrapped] of installed) {
          if (ui[method] === wrapped) ui[method] = original;
        }
      };
      for (const method of ["select", "confirm", "input", "editor", "custom"]) {
        const original = ui[method];
        if (typeof original !== "function") continue;
        const wrapped = function (...args) {
          if (epoch !== generation) return Reflect.apply(original, this, args);
          const prompt = {
            id: randomUUID(),
            kind: method,
            turnId: turnOf(context.sessionManager.getBranch()),
            toolCallId:
              tools.size === 1 ? tools.values().next().value : undefined,
            ...(typeof args[0] === "string"
              ? { title: args[0].slice(0, 4096) }
              : {}),
            ...(method === "select"
              ? { options: args[1] }
              : method === "confirm"
                ? { message: args[1] }
                : {}),
          };
          let remote;
          if (["select", "confirm", "input"].includes(method)) {
            const controller = new AbortController(),
              options = args[2];
            args[2] = {
              ...options,
              signal: options?.signal
                ? AbortSignal.any([options.signal, controller.signal])
                : controller.signal,
            };
            remote = new Promise((resolve) => {
              prompt.answer = (value) => {
                resolve(value);
                controller.abort();
              };
            });
          }
          prompts.add(prompt);
          uiPrompt = prompt;
          try {
            register();
          } catch {
            shutdown();
            return Reflect.apply(original, this, args);
          }
          const finish = () => {
            if (epoch !== generation) return;
            prompts.delete(prompt);
            uiPrompt = [...prompts].at(-1);
            try {
              register();
            } catch {
              shutdown();
            }
          };
          try {
            const local = Promise.resolve(Reflect.apply(original, this, args));
            return (remote ? Promise.race([local, remote]) : local).finally(
              finish,
            );
          } catch (error) {
            finish();
            throw error;
          }
        };
        ui[method] = wrapped;
        installed.push([method, original, wrapped]);
      }
      register();
    } catch (error) {
      shutdown();
      ctx.ui.notify(
        "Dispatch Chat: " + String(error.message ?? error),
        "error",
      );
    }
  });
  pi.on("session_shutdown", shutdown);
  // Pi emits session_tree and session_compact while its branch-summary or compaction controller
  // is still set (isIdle() is false), and nothing when that clears: publish the settled state
  // once Pi is idle, or Chat keeps showing it busy.
  function settle(epoch, deadline = Date.now() + 5000) {
    setTimeout(() => {
      if (epoch !== generation || !server) return;
      if (!context.isIdle() && Date.now() < deadline) return settle(epoch, deadline);
      try {
        register();
      } catch {
        shutdown();
      }
    }, 10);
  }
  for (const event of [
    "agent_start",
    "agent_settled",
    "session_tree",
    "model_select",
    "thinking_level_select",
    "session_compact",
  ]) {
    pi.on(event, (value, ctx) => {
      if (server) {
        context = ctx;
        register();
        if (event === "session_tree" && value.newLeafId !== value.oldLeafId)
          broadcast(event, value);
        if ((event === "session_tree" || event === "session_compact") && !context.isIdle())
          settle(generation);
      }
    });
  }
  for (const event of ["message_start", "message_update", "message_end"]) {
    pi.on(event, (value, ctx) => {
      if (!server) return;
      context = ctx;
      if (value.message.role === "assistant") {
        if (event === "message_end") partial = undefined;
        else {
          const id = `pi-live-${value.message.timestamp}`;
          let turnId = partial?.id === id ? partial.turnId : undefined;
          let user = partial?.id === id ? partial.user : undefined;
          if (!turnId) {
            const branch = ctx.sessionManager.getBranch();
            turnId = turnOf(branch);
            user = branch.findLast(
              (entry) =>
                entry.type === "message" && entry.message.role === "user",
            );
          }
          partial = {
            turnId: turnId ?? "history",
            id,
            message: value.message,
            user: user ?? null,
          };
        }
      }
      // Persist only the small identity/activity registration. Streamed text is
      // served from memory; Pi's own JSONL remains the conversation history.
      if (event === "message_start") register();
      if (event === "message_update" && partial) {
        const { partial: ignored, ...change } = value.assistantMessageEvent;
        broadcast(event, {
          id: partial.id,
          turnId: partial.turnId,
          timestamp: value.message.timestamp,
          change,
          ...(change.type.startsWith("toolcall_")
            ? { block: value.message.content[change.contentIndex] }
            : {}),
        });
      } else {
        const epoch = generation;
        const session = ctx.sessionManager.getSessionId();
        const publish = () => {
          if (
            !server ||
            epoch !== generation ||
            context.sessionManager.getSessionId() !== session
          )
            return;
          if (event === "message_end") register();
          const branch = ctx.sessionManager.getBranch();
          const entry =
            event === "message_end"
              ? branch.findLast(
                  (entry) =>
                    entry.type === "message" &&
                    entry.message.role === value.message.role &&
                    entry.message.timestamp === value.message.timestamp,
                )
              : undefined;
          const preceding = entry
            ? branch.slice(0, branch.indexOf(entry) + 1)
            : branch;
          broadcast(event, {
            ...value,
            entry,
            turnId: turnOf(preceding) ?? "history",
          });
        };
        // Pi emits extension events before appending the native session entry.
        if (event === "message_end") setImmediate(publish);
        else publish();
      }
    });
  }
  for (const event of [
    "tool_execution_start",
    "tool_execution_update",
    "tool_execution_end",
  ]) {
    pi.on(event, (value, ctx) => {
      if (!server) return;
      context = ctx;
      if (event === "tool_execution_start") tools.add(value.toolCallId);
      else if (event === "tool_execution_end") tools.delete(value.toolCallId);
      else broadcast(event, value);
    });
  }
}
