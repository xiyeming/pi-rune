// pi-rune built-in runtime reload command.
//
// pi's built-in TUI `/reload` is not exposed to RPC prompts (sending `/reload` there reaches the
// model instead). This extension registers the hidden `/pi-rune-reload` command, which runs the
// same `ctx.reload()` flow: keybindings, extensions, skills, prompt templates and context files
// are reloaded for the active session without losing the conversation.

export default function (pi) {
  pi.registerCommand("pi-rune-reload", {
    description: "Reload pi resources",
    handler: async (_args, ctx) => {
      await ctx.reload();
      return;
    },
  });
}
