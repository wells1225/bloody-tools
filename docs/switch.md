# One-step switching

## What it does

`bloody-tools switch` reads the tool server settings of Claude Code and Codex, shows which servers can move into Bloody Tools and which stay, asks one question, and moves the ones that can move. `bloody-tools switch --undo` puts everything back.

```sh
bloody-tools switch
bloody-tools switch --undo
```

It handles Claude Code and Codex only.

## Choose the project folder

Bloody Tools includes Claude Code's project servers only when the selected folder matches the one Claude Code saved.
In a Git subfolder or linked worktree, Claude Code can save them under the main checkout.
Run `bloody-tools switch` there, or use `bloody-tools --root DIR switch` with that folder as `DIR`.
Choose a folder you trust. Bloody Tools uses it to start servers that have no working directory of their own.

## What you will see

1. Bloody Tools reads the settings of Claude Code and Codex. It briefly locks each settings file and creates and removes a temporary file beside it to check that it can save changes. It starts no servers.
2. It shows two lists: servers that can move, and servers that stay with one plain reason each.
3. It asks one question. Enter means no.

   ```
   Move these 4 servers into Bloody Tools? Bloody Tools starts each one in this folder, with its keys, to read its list of tools. Say yes only if you trust this folder. [y/N]
   ```

   Some programs load files from the folder they start in. Do not run this in a folder you downloaded and have not looked at. `--yes` does not ask, so the same holds there.

4. After you answer yes, Bloody Tools starts each server and reads its list of tools. A server that fails here stays where it is, with the reason. The others go on.
5. It tests the exact new Bloody Tools entry before touching any settings.
6. It saves a private copy, changes the settings, and reads them back.
7. It prints what moved, what stayed, `Restart` for the clients that changed, the undo command, and where the private copy is, with the warning that the copy contains keys.

Bloody Tools never uses a server's tools during this. For each moved server, Bloody Tools has started it and listed its tools, nothing more. Moved servers allow calls up to 300 seconds and close after 60 seconds without a call.

Servers used everywhere go into an entry named `bloody-tools` in Claude Code and in Codex. Servers from Claude Code for this project only go into an entry named `bloody-tools-project`; Claude Code saves there by default, and a project entry named `bloody-tools` would hide the main one. In a project that has both Claude entries, two Bloody Tools processes run and Bloody Tools' few built-in tools are listed twice. `.mcp.json` and files given with `--from` are never edited, because a team shares them.

## Options

- `--keep NAME` leaves that server alone. Repeat it for more servers. A name that no server has is an error.
- `--only claude` or `--only codex` handles one client only.
- `--yes` answers yes without asking, for scripts.
- `--json` prints the plan and result as JSON.
- `--out DIR` keeps Bloody Tools' lists and the private copy in that folder. Use the same `--out DIR` with `--undo`. The undo command that Bloody Tools prints includes it. If the workspace is your home folder, choose an output folder outside it; sessions refuse a catalog inside the workspace.

Use `--root DIR` to choose the project. The switch command rejects `--catalog`, `--blood`, `--browser`, `--full`, `--trust-workspace-programs` and the `--allow-*` flags. It does not grant extra permissions to the new entry.

The exit code is 0 when everything you agreed to worked, even if some servers stay. It is 2 when a step after your yes failed.

With no terminal and no `--yes`, Bloody Tools shows the plan and changes nothing. The command exists only on the command line, never for an agent through MCP or JSON lines.

## What stays where it is

A server either moves exactly as it is, or stays where it is and keeps working as before. Nothing is half moved. `bloody-tools switch` never replaces a server with Bloody Tools' own version; `bloody-tools setup` offers that.

| Reason it stays | What you can do |
| --- | --- |
| It is a server on the web, not a program on this computer, or it is turned off. | Keep it connected directly, or turn it on in the client first. |
| It is named in `disabledMcpServers` of any project. | Enable it in that project, or leave it there. |
| Its entry has a setting Bloody Tools does not know. Claude Code may use `type` (stdio), `command`, `args`, and `env`. Codex may use `command`, `args`, `env`, `env_vars`, `cwd`, and `enabled = true`. | Remove the extra setting from the entry. |
| A value in `env` is not plain text, or contains `${`. | Set the value as plain text in `env`, or leave it there. |
| It sets a name every program shares, such as `PATH` or `HOME`. | Remove that name from the server's `env`. |
| Another moved server uses the same key name with a different value. The first moves, the second stays. | Use `--keep` on the first server if you want the second one to move instead. |
| A server already in Bloody Tools uses a key that the Bloody Tools entry does not list. Adding a value or forwarding the key could change what that server receives. | Leave it where it is. |
| It offers prompts or resources Bloody Tools cannot pass on: a name or address Bloody Tools cannot use, or an address another moved server also claims. | Leave it where it is. |
| Its arguments look like they contain a key. `bloody-tools setup` refuses those too. | Leave it where it is. |
| One of its tools has a name Bloody Tools cannot use, or its new full name is over 128 characters. Claude Code drops longer names. | Leave it where it is. |
| It is `@playwright/mcp` or `chrome-devtools-mcp`. They keep a page open, and Bloody Tools closes idle servers. | Keep it connected directly. |
| A permission rule or hook gives a different answer for the new tool name than for the old one. The tool lists and hooks at the top of your agent, skill and command files count too. This stops a "never do this" rule from quietly no longer applying. | Leave it where it is. |
| A deny or ask rule, a hook, or one of your agent, skill, command, rule, `CLAUDE.md` or `AGENTS.md` files names the server. | Leave it where it is. |
| Another project, `.mcp.json` or a project's Codex settings have a server with the same name. | Leave it where it is. |
| Bloody Tools' list is full: 16 servers, 128 tools, or 512 KiB. | Leave it where it is. |
| You passed `--keep` for it. | Run `bloody-tools switch` without `--keep` for that server. |
| It did not start, or its list of tools could not be read, when Bloody Tools tried. | Check the server's command and run `bloody-tools switch` again. |
| Its program, compile cache, working directory, or any argument points into the workspace. Sessions refuse or disable such servers unless started with `--trust-workspace-programs`. | Move the program and scripts outside the workspace, or start the session with `--trust-workspace-programs`. |
| It started but has no tools. | Leave it where it is. |

A whole client stays as it is, shown before the question while the other client can still move, when:

| Reason the client stays | What you can do |
| --- | --- |
| Its settings cannot be read or changed safely. | Bloody Tools prints the setup steps instead. |
| Company-managed settings are present, or your own settings limit which servers may run. | Leave the client as it is. |
| Bloody Tools is turned off there: its entry in Codex, or `bloody-tools` in `disabledMcpServers` of a project. | Turn it on first. |
| Its Bloody Tools entry uses a flag other than `--catalog`, such as `--root`, `--allow-write` or `--full`. | Leave the client as it is if you need that flag. |
| Its Bloody Tools entry has any extra setting, such as automatic approval. | Remove the extra setting, or leave the client as it is. |
| Its Bloody Tools entry uses a catalog that `bloody-tools setup` or `bloody-tools switch` did not write. | Point the entry at a catalog that one of them wrote, or leave it as it is. |
| Some project has its own entry named `bloody-tools`, in Claude Code's settings, its `.mcp.json` or its Codex settings. One would hide the other there. | Remove that project's `bloody-tools` entry if you want the all-projects servers to move. |
| A listed project folder or one of its settings files cannot be read. Bloody Tools cannot tell what it forbids. | Reconnect an offline drive or repair the unreadable file. Bloody Tools skips missing local folders. |
| On Windows, another listed project has a network or device path, such as a WSL share. | Bloody Tools leaves shared servers in place because it cannot check that project's rules without opening the path. Servers used only in the selected local project can still move. |

"Always allow" rules work the other way round:

- A rule that allowed the old tool name only does not block a move. The client asks again, and the result says so.
- A rule that allows everything from Bloody Tools, such as `mcp__bloody-tools`, would let moved tools run without asking. The server stays where it is.

## Your keys

- Bloody Tools never puts a key in a program argument, in output, in `--json`, in an error, or in a log.
- Keys go from the old entry to the new Bloody Tools entry in the same settings file, which already holds them. Each server still gets only the key names it had before, not its neighbours'.
- The only other copy it keeps is the private one for undo, readable by your account only. It is a folder named `switch-N` in Bloody Tools' output folder: the trusted directory outside the workspace you can choose with `--out DIR`. By default that is `%LOCALAPPDATA%\Bloody Tools` on Windows. Elsewhere Bloody Tools uses `$XDG_CONFIG_HOME/bloody-tools` or `~/.config/bloody-tools`. On Unix, new directories and files are private to your user.

The private copy contains keys. To delete it, remove the `switch-N` folder. Undo no longer works after that.

If the computer stops while Bloody Tools writes, a file whose name starts with `.bloody-tools-` can stay next to your settings file. It can contain keys. Delete it once your settings are fine.

Anyone who can write to the output folder can change which programs Bloody Tools starts and what undo puts back. With `--out`, choose a folder that only you can write to.

## Undo

Run `bloody-tools switch --undo`.

- If a settings file is still exactly what Bloody Tools wrote, undo restores the old file byte for byte.
- Otherwise undo puts back only the entries Bloody Tools moved and keeps everything else that changed since. Claude Code rewrites its settings file often, so this is the normal case.
- If you added a server again with other settings, or edited the Bloody Tools entry, undo leaves that alone and says so.
- Running undo again goes one switch further back.
- If a switch was interrupted or could not put a file back, the next run finds it and offers to undo it first. With `--yes` it stops with exit code 2 and prints the undo command.

Undo changes nothing else in your settings files. It only touches the settings Claude Code and Codex use now. If you had set `CLAUDE_CONFIG_DIR` or `CODEX_HOME` for the switch, set it for undo too.

## Add a server later

Add it to Claude Code or Codex the normal way, then run `bloody-tools switch` again. Servers moved earlier are kept as they are and are not started again.

## What this does not solve

- A server that keeps things in memory between calls loses them after a minute without one. Use `--keep`.
- A server that reads a key from the shell and does not list it in the client's settings will not get it. Use `--undo` or name the key.
- Written instructions a server sends to the agent are not passed on, nor are roots, sampling or questions to the user.
- Prompts get a longer name: `/mcp__git__summarize` becomes `/mcp__bloody-tools__git__summarize`. The lists of tools, prompts and resources are the ones from the day of the switch. To refresh them, run `bloody-tools switch --undo` and then `bloody-tools switch` again.
- Calls to different servers run one after another.
- Company rules sent by a server at sign-in, hooks inside plugins, a `.codex` folder deeper inside a project, and hook scripts outside your `hooks` folders cannot be seen from here. If such a script checks for a tool's old name, use `--keep` for that server.
