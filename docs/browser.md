# Render trusted pages with Blood Browser

Brisk can run [Context.dev's Blood Browser 0.1.12](https://github.com/context-dot-dev/blood-browser/releases/tag/v0.1.12). The [MIT-licensed engine](https://github.com/context-dot-dev/blood-browser/tree/v0.1.12) parses HTML, executes JavaScript, and paints pages in Blood. Brisk provides the Rust CLI and agent interface. Each request runs one page in a fresh process.

**Use trusted pages only.** The [upstream project](https://github.com/context-dot-dev/blood-browser#readme) warns that its engine has had no security audit. The Windows CLI is experimental and unsigned. Run it under an isolated, low-privilege account with no secrets. Restrict network access outside Brisk when required.

A page can run scripts, load subresources, follow redirects, and reach services available to that account. Inline HTML can make requests too. The workspace boundary and scratch directory do not sandbox the renderer. Disabling scripts still allows network access. Never put credentials or private content in a request. The engine receives the URL, HTML, and selectors in process arguments.

On Linux and Windows, the experimental [`--sandbox-web-tools` flag](sandbox-plan.md) restricts filesystem access for each page. It is off by default. In this mode Windows prevents the browser from starting helper processes and may block localhost and LAN pages.

## Check the bundled engine

Verify the Brisk archive and keep its `blood` directory outside writable projects. Keep the browser license and notices in `blood/upstream/blood-browser`. Check your CPU and C library before use.

| Host | Browser executable | Upstream requirement |
| --- | --- | --- |
| Windows x64 | `blood-browser.exe` | x86-64-v3 with AVX2 |
| Linux x86-64 | `blood-browser` | AVX2 and glibc 2.28 or newer |
| Linux ARM64 | `blood-browser` | Armv8.2 with dot-product instructions and glibc 2.28 or newer |
| Mac, Apple Silicon | `blood-browser` | macOS 15 or newer declared. Tested on macOS 27.2.1 |

If you obtain the engine separately, check the release's `SHA256SUMS` against the original download before decompressing the Linux binary. The [Windows instructions](https://github.com/context-dot-dev/blood-browser/blob/v0.1.12/docs/WINDOWS.md) document the native CLI restrictions. Brisk uses the page CLI on every host. It starts no browser service, driver, or listening port.

## Check a synthetic page

Run these examples from the unpacked Brisk directory. The RPC commands copy the examples into a temporary project so the browser stays outside the session's workspace.

```sh
./blood/blood-browser version
./brisk browse --html '<h1>Ready</h1>' --selector h1
project=$(mktemp -d) &&
  cp -R examples "$project/" &&
  ./brisk --root "$project" --allow-browser rpc < examples/page.jsonl
```

In Windows PowerShell, use the same page and stream.

```powershell
.\blood\blood-browser.exe version
.\brisk.exe browse --html '<h1>Ready</h1>' --selector h1
$project = New-Item -ItemType Directory -Path "$env:TEMP\brisk-$([guid]::NewGuid())"
Copy-Item -LiteralPath .\examples -Destination $project.FullName -Recurse
Get-Content -Encoding UTF8 examples/page.jsonl | .\brisk.exe --root $project.FullName --allow-browser rpc
```

From the unpacked directory, `./brisk --allow-browser rpc < examples/page.jsonl` and `Get-Content -Encoding UTF8 examples/page.jsonl | .\brisk.exe --allow-browser rpc` fail at startup. Keep the workspace separate even when it is read-only.

Expect version 0.1.12 and the heading `Ready`. The [sample stream](../examples/page.jsonl) returns the JavaScript result `Rendered 9`, the link `Guide`, and a matching log line. The last request runs after the browser exits.

## Connect an agent

Run `brisk setup --allow-browser` or add `--allow-browser` to the `mcp`, `rpc`, or `call` startup arguments. Use `--browser FILE` instead to select a trusted absolute path. Omit both to keep the browser off for agents. A session rejects a browser executable inside the workspace root unless `--trust-workspace-programs` is set, which cannot be combined with `--allow-write`. Direct `brisk browse` uses the bundled engine. For example, an MCP client can use the following entry.

```json
{
	"mcpServers": {
		"brisk": {
			"command": "/opt/brisk/brisk",
			"args": ["mcp", "--root", "/srv/project", "--allow-browser"]
		}
	}
}
```

Call `brisk_browse` with `{"html":"<h1>Ready</h1>","format":"markdown"}`. Expect `# Ready` in the returned content. Compact and full MCP expose the same name. Keep this open-world tool subject to client approvals. The general workspace tool `brisk_run` cannot invoke it.

With `call` or `rpc`, send `{"tool":"browse","args":{"html":"<h1>Ready</h1>"}}`. Use exactly one source per request.

| Argument | Meaning |
| --- | --- |
| `url` | Absolute `http://` or `https://` URL up to 4,096 UTF-8 bytes. Use an ASCII host or bracketed IPv6 address without user information. |
| `html` | Nonempty literal HTML up to 12,288 bytes. CLI users can pipe HTML with `--stdin`. |
| `format` | `text` by default. Also accepts `markdown`, `html`, `links`, `metadata`, and `screenshot`. |
| `selector` | Select an element for text, Markdown, or HTML. |
| `wait_for` | Wait for a CSS selector. Each selector can occupy up to 512 bytes on one line. |
| `no_js` | Set to `true` to disable JavaScript. |
| `timeout_ms` | Page timeout of 100 to 15,000 milliseconds. The default is 5,000. Brisk allows up to one extra second for process startup and exit. |
| `bytes` | Limit text, Markdown, or HTML to 1 through 131,072 bytes. Default 32,768. Truncation preserves UTF-8 boundaries. |

CLI option names use hyphens, such as `--no-js` and `--wait-for`. Use `--json` to include the title, URL, and HTTP status. Inline pages have status 0. HTTP error pages can still render successfully. Check the returned status.

Text formats return `data.content`. Structured formats return `data.data`. The CLI and JSON interfaces return PNG data as `data.base64` in JSON mode. MCP sends a text block with the metadata and an image block with the PNG. Screenshots use a 960 by 540 viewport and consume more temporary memory than text.

The engine response must fit in 1 MiB minus 4 KiB before any text truncation. Narrow the selection if a page exceeds that budget. Session responses also obey the [frame limit](commands.md#limits-and-exit-codes).

Brisk validates the request first. With `max_live` set to 1, it closes the current specialist. Higher limits leave specialists open. Brisk starts Blood Browser in a new temporary directory with a minimal environment. A page never shares a browser profile with another request. A timeout or failure ends the request without an automatic retry.

Both page and process timeouts set `error.outcome_unknown` to `true`. Any failure after the engine starts can follow a network request, even if this flag is absent. This includes missing selectors, oversized responses, and engine crashes. Check what happened before trying again.
