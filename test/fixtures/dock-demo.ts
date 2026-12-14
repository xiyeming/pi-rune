// Fixture extension: the triggers the client's dock and dialog paths need.
//
// NOT installed. Load it for a session with:
//
//   PI_CLIENT_PI_ARGS="-e test/fixtures/dock-demo.ts" ./target/debug/pi-client
//
// Why a fixture and not a global extension: four slash commands in every project's `/` menu, a
// tool the model may choose on its own, and an `rm -rf` gate that blocks destructive commands are
// all changes to normal agent behaviour. A test harness should be opt-in per session.
//
//   /dock-confirm  → confirm (permission-style dock)
//   /dock-select   → select  (question-style dock, a list of rows)
//   /dock-input    → input   (modal card)
//   /dock-editor   → editor  (modal card, multi-line)
//   ask_user       → the model asks a single-choice question
//   ask_user_multi → the model asks about several items (one confirm each: pi's RPC UI has no
//                    multi-select)
//
// The client's own stills cover the same UI without pi at all:
//   cargo run -p pi-client-desktop -- --snap /tmp/d.png --scene dock-select

// Demo triggers for the client's dock and dialog faces.
//
//   /dock-confirm  → confirm (permission-style dock)
//   /dock-select   → select  (question-style dock)
//   /dock-input    → input   (modal card)
//   /dock-editor   → editor  (modal card, multi-line)
//
// It also gates destructive bash commands behind a confirm, so asking the agent to run one shows
// what a real permission prompt looks like. Delete this file to remove all of it.

import { type ExtensionAPI, isToolCallEventType } from "@earendil-works/pi-coding-agent";

export default function (pi: ExtensionAPI) {
  pi.registerCommand("dock-confirm", {
    description: "Ask a confirm question (permission-style dock)",
    handler: async (_args, ctx) => {
      const ok = await ctx.ui.confirm(
        "Allow running `cargo test`?",
        "This runs the whole workspace suite and may take a minute.",
      );
      ctx.ui.notify(ok ? "Allowed" : "Denied", ok ? "info" : "warning");
    },
  });

  pi.registerCommand("dock-select", {
    description: "Ask a select question (question-style dock)",
    handler: async (_args, ctx) => {
      const choice = await ctx.ui.select("Which branch?", [
        "main",
        "feat/dock",
        "fix/reconnect-jitter",
      ]);
      ctx.ui.notify(choice ? `Picked ${choice}` : "Cancelled", "info");
    },
  });

  // The fire-and-forget half of `ctx.ui`: a status chip in the header, a widget above or below
  // the composer, a notice, and a window title. Each command toggles, so one session can show all
  // of them at once.
  pi.registerCommand("ui-status", {
    description: "Toggle a header status chip",
    handler: async (_args, ctx) => {
      const next = ctx.ui.getStatus?.("demo") ? undefined : "demo: working";
      ctx.ui.setStatus("demo", next);
    },
  });

  pi.registerCommand("ui-widget", {
    description: "Toggle a widget above the composer",
    handler: async (_args, ctx) => {
      ctx.ui.setWidget("demo", ["── demo widget ──", "line one", "line two"]);
    },
  });

  pi.registerCommand("ui-widget-below", {
    description: "Toggle a widget below the composer",
    handler: async (_args, ctx) => {
      ctx.ui.setWidget("demo-below", ["below the editor"], { placement: "belowEditor" });
    },
  });

  pi.registerCommand("ui-notify", {
    description: "Show a notice (info, then warning, then error)",
    handler: async (_args, ctx) => {
      ctx.ui.notify("Tests are green", "info");
      ctx.ui.notify("This one is a warning", "warning");
      ctx.ui.notify("This one is an error", "error");
    },
  });

  pi.registerCommand("ui-title", {
    description: "Set the window title from the extension",
    handler: async (_args, ctx) => {
      ctx.ui.setTitle("pi - named by an extension");
      ctx.ui.notify("Title set", "info");
    },
  });

  pi.registerCommand("ui-clear", {
    description: "Clear the status chip and both widgets",
    handler: async (_args, ctx) => {
      ctx.ui.setStatus("demo", undefined);
      ctx.ui.setWidget("demo", undefined);
      ctx.ui.setWidget("demo-below", undefined);
      ctx.ui.setTitle("");
    },
  });

  pi.registerCommand("dock-input", {
    description: "Ask for a line of text (modal card)",
    handler: async (_args, ctx) => {
      const name = await ctx.ui.input("Name this worktree", "feat/dock");
      ctx.ui.notify(name ? `Named ${name}` : "Cancelled", "info");
    },
  });

  pi.registerCommand("dock-editor", {
    description: "Ask for several lines (modal card)",
    handler: async (_args, ctx) => {
      const text = await ctx.ui.editor("Edit notes", "line 1\nline 2");
      ctx.ui.notify(text ? `${text.split("\n").length} lines` : "Cancelled", "info");
    },
  });

  askTools(pi);

  // A permission gate: destructive shell commands ask first, and a refusal blocks the tool.
  pi.on("tool_call", async (event, ctx) => {
    if (!isToolCallEventType("bash", event)) return;
    const command = String(event.input?.command ?? "");
    if (!/\brm\s+-(rf|fr)\b/.test(command)) return;
    const ok = await ctx.ui.confirm("Dangerous command", `Allow this to run?\n\n${command}`);
    if (!ok) return { block: true, reason: "Blocked by the user" };
  });
}

// ---------------------------------------------------------------------------------------------
// AI-triggered questions.
//
// The model cannot open UI itself: it calls a *tool*, and the tool's `execute` waits on
// `ctx.ui.*`. So this tool is what "the agent asks a single-choice question" means in pi.
//
// Multi-choice is the same shape: pi's RPC UI contract has only `select`, `confirm`, `input` and
// `editor` — no multi-select — so `ask_user_multi` walks the options one confirm at a time, which
// the client renders as a sequence of the same dock.
// ---------------------------------------------------------------------------------------------

import { Type } from "typebox";

export function askTools(pi: ExtensionAPI) {
  pi.registerTool({
    name: "ask_user",
    label: "Ask user",
    description:
      "Ask the user a question before continuing. Use when the answer changes what you do and you cannot infer it.",
    promptSnippet: "Ask the user a single or multiple-choice question, optionally with free text",
    promptGuidelines: [
      "Prefer deciding yourself. Call ask_user only when the answer changes the plan.",
      "Write each option as `label — description` when it needs one; the client shows both halves.",
      "kind: single picks one, multi picks any number, text asks only for prose.",
      "allow_input: true also offers a free-text answer beside the list.",
    ],
    parameters: Type.Object({
      question: Type.String({ description: "The question to ask" }),
      kind: Type.String({ description: "single | multi | text" }),
      options: Type.Optional(
        Type.Array(Type.String(), { description: "2-8 options; omit for kind=text" }),
      ),
      note: Type.Optional(Type.String({ description: "A hint under the question" })),
      allow_input: Type.Optional(
        Type.Boolean({
          description:
            "Offer a free-text answer beside the list (default true: a question you cannot add a note to is rarely what you want)",
        }),
      ),
      input_label: Type.Optional(Type.String({ description: "Label for that field" })),
    }),
    async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
      // pi's RPC UI has no multi-select and no "choose or type", so the question travels as JSON
      // in an `editor`'s prefill under the `pi:ui:v1` title. The client answers with JSON too.
      const payload = {
        kind: params.kind,
        question: params.question,
        note: params.note ?? "",
        options: params.options ?? [],
        // Default ON: a single/multi question almost always benefits from "or tell me in your own
        // words". Pass allow_input: false explicitly to hide the field. (kind: "text" renders the
        // field regardless — it is the whole question.)
        allow_input: params.allow_input !== false,
        input_label: params.input_label ?? "补充说明",
      };
      const raw = await ctx.ui.editor("pi:ui:v1", JSON.stringify(payload));
      if (raw === undefined) {
        return { content: [{ type: "text", text: "The user cancelled." }], details: { cancelled: true } };
      }
      let answer: { kind?: string; selected?: string[]; text?: string } = {};
      try {
        answer = JSON.parse(raw);
      } catch {
        answer = { text: raw };
      }
      const parts = [
        answer.selected?.length ? `chose: ${answer.selected.join(", ")}` : "",
        answer.text ? `said: ${answer.text}` : "",
      ].filter(Boolean);
      return {
        content: [{ type: "text", text: parts.length ? `The user ${parts.join("; ")}` : "The user answered nothing." }],
        details: answer,
      };
    },
  });

  pi.registerTool({
    name: "ask_user_multi",
    label: "Ask user (several)",
    description:
      "Ask the user which of several items to include. pi has no multi-select, so each option is one yes/no dock in turn.",
    parameters: Type.Object({
      question: Type.String({ description: "What is being chosen" }),
      options: Type.Array(Type.String(), { description: "Items to include or leave out" }),
    }),
    async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
      const picked: string[] = [];
      for (const option of params.options) {
        const include = await ctx.ui.confirm(params.question, `Include: ${option}`);
        if (include) picked.push(option);
      }
      return {
        content: [
          { type: "text", text: picked.length ? `Included: ${picked.join(", ")}` : "Nothing included." },
        ],
        details: { picked },
      };
    },
  });
}
