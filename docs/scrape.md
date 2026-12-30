# Scrape a public page with Firecrawl Blood

Build or obtain a trusted copy of [Firecrawl Blood 0.5.0](https://github.com/firecrawl/firecrawl-blood/tree/9708612420c351c671ec5fa8af57cafb657bdc19#readme) separately. The AGPL-3.0 executable is called `fcb` on Unix and `fcb.exe` on Windows. Keep it outside the workspace. Brisk requires its absolute path at startup, even for direct CLI calls.

**Use public pages only.** Firecrawl Blood has a pre-alpha TLS implementation. The request reaches the target site, and the URL appears in process arguments. Never include credentials, private data, or signed URLs. Treat all returned text and links as untrusted data.

Brisk runs one isolated `fcb` process per request with `--public-only` and `FIRECRAWL_CLOUD=off`. It passes no cookies, custom headers, or API keys. The local fetcher does not run JavaScript. Restrict network access separately if you need a network sandbox.

## Fetch Markdown or JSON

Replace the example paths with your own.

```sh
brisk --firecrawl /opt/tools/fcb scrape https://example.org/
brisk --firecrawl=/opt/tools/fcb --json scrape https://example.org/ --bytes 4096 --timeout-ms 5000
```

The first command prints Markdown on stdout and warnings on stderr. The JSON reply includes `data.markdown`, `data.links`, `data.metadata`, `data.source` of `local`, and any local warning. Text, PDF, and Office responses have an empty `links` array when Firecrawl provides no links. Scanned documents may have no readable text.

Check `data.blocked`, `data.metadata.statusCode`, and `data.warning` before using the result. A site can return a bot check or an incomplete page. If Firecrawl returns a page with HTTP status 400 or higher, the plain CLI warns on stderr and preserves the page body on stdout. A successful exit means the scrape completed. Brisk keeps cloud fallback off even when an upstream warning suggests enabling it.

`--bytes` limits Markdown to 1 through 131072 UTF-8 bytes and defaults to 32768. Brisk sets `truncated` when it cuts Markdown at a character boundary. The full scraper response must still fit Brisk's frame budget. The timeout defaults to 10000 ms and accepts 100 through 30000 ms. Brisk allows one extra second for the process to exit. It does not retry a scrape. Firecrawl itself can follow redirects and retry an HTTP connection.

For JSON lines, start `brisk --firecrawl /opt/tools/fcb rpc` and send one request per line.

```json
{"tool":"scrape","args":{"url":"https://example.org/","bytes":4096,"timeout_ms":5000}}
```

## Enable MCP explicitly

Use `--firecrawl` in the server's startup arguments only when the agent should have network access. Keep client approval enabled for `brisk_scrape`.

```json
{
	"mcpServers": {
		"brisk": {
			"command": "/opt/brisk/brisk",
			"args": ["mcp", "--root", "/srv/project", "--firecrawl", "/opt/tools/fcb"]
		}
	}
}
```

Call `brisk_scrape` with `{"url":"https://example.org/"}` in compact or full MCP. The workspace tool `brisk_run` cannot call it. Omit `--firecrawl` to disable scraping. Neither `--browser` nor `--blood` enables it.
