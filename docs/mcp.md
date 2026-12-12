# Connect MCP tools

[Overview](../README.md) · [Permissions](settings.md#permissions) · [Configuration reference](../sui.example.toml)

The Model Context Protocol lets a tool server offer operations to an AI client. Sui can use tools from a local program or an HTTP service. It can also give another client read-only access to code search in one folder.

## Try it locally

Use the installed `sui` binary and a folder you are comfortable sharing with an MCP client. These commands register Sui's own server, inspect its tools and remove the registration. They make no model requests.

```sh
sui mcp add source --command "$(command -v sui)" \
  --tool inventory,code_context -- mcp serve --workspace "$PWD"
sui mcp list
sui mcp tools source
```

You should see `inventory` and `code_context`. Start a new Sui session and ask “Using the source MCP server, find the project's entry point.” Review the request before allowing it. To remove the server, run

```sh
sui mcp remove source
```

`sui mcp list` reads local configuration. `sui mcp tools NAME` explicitly launches or contacts that server to fetch its catalog. A large catalog returns `next_offset`. Pass its value with `--offset` to see the next page. Aliases are unique. Edit an existing entry in your own settings, or remove and re-add it.

**Configuration is per user on the project host.** An alias with a fixed workspace points to that folder from every project, including other Missions. For one-shot work scoped to one project, use a separate trusted file with `sui --config /absolute/path/to/config.toml mcp list` or `sui --config /absolute/path/to/config.toml --profile NAME "your task"`. A project's `sui.toml` cannot register servers.

## Choose what Sui can do

| Access | Behavior |
| --- | --- |
| `ask` | Default. The agent needs approval to contact the server for discovery and to invoke a tool. A list of tool names limits available calls. |
| `off` | Connections and calls are denied. |
| `auto` | Only explicitly listed tool names can run automatically. A nonempty allowlist is required. |

Local command approval and YOLO never grant MCP access. A background job cannot answer a prompt for you. An automatic tool may still have side effects. Start with `ask` and restrict access to the tools you understand.

In Desktop, open **MCP servers** to check the host, names, timeouts and permissions. Pausing closes the connection and clears its grants for that session. An already detached run keeps its launch settings. In the terminal use `/mcp`. After editing the registry start a new session. Saved sessions check the registry fingerprint when they reopen.

![MCP permissions with only code search tools allowed](images/mcp.png)

## Add an HTTP service

Use your service's actual URL and tool names. Provide the token through its named environment variable on the host before launching Sui. A GUI or SSH login may inherit a different environment from your terminal.

```sh
sui mcp add docs --url https://tools.example.org/mcp \
  --bearer-env DOCS_MCP_TOKEN --access ask --tool search,lookup
```

The equivalent entry in `~/.config/sui/config.toml` or `$SUI_HOME/config.toml` is

```toml
[mcp.docs]
url = "https://tools.example.org/mcp"
bearer_env = "DOCS_MCP_TOKEN"
access = "ask"
tools = ["search", "lookup"]
timeout_seconds = 30
```

HTTPS is required except on loopback. URLs with embedded credentials, query strings or fragments are rejected. Sui refuses redirects. The client supports Streamable HTTP with JSON and event streams. It does not perform an OAuth flow for MCP servers. If a tool times out, inspect its effects before trying again. Sui does not automatically replay an ambiguous tool call.

## Use Sui from another client

Configure a stdio server using the absolute path from `command -v sui`, with each argument separate. Substitute the two paths. Client configuration formats vary.

```json
{
  "mcpServers": {
    "source": {
      "command": "/absolute/path/to/sui",
      "args": ["mcp", "serve", "--workspace", "/absolute/path/to/project"]
    }
  }
}
```

The server exposes `inventory` for file and symbol discovery and `code_context` for excerpts, line numbers and content hashes. It accepts relative paths under the selected root, skips symlinks and applies Sui's code search filters. It exposes no command, editing, model or Git mutation tool. Even read-only code search can disclose proprietary information. Choose the smallest appropriate root.

## Compatibility and limits

- Each session uses stable `mcp_list`, `mcp_tools` and `mcp_call` schemas. Catalogs and results arrive as untrusted data. Server descriptions cannot authorize actions.
- Sui prefers [MCP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) discovery, with an initialization fallback for 2025-11-25. Add `--legacy` or `legacy = true` for a server that requires initialization from the start.
- Use one absolute `command` with optional `args`, or one `url`. Sui launches a local command directly with a filtered environment and the workspace as its working directory. It still runs as your OS user and can access your files. Never put credentials in arguments.
- The registry supports up to 32 aliases, 128 allowed tool names per alias and timeouts of 1–300 seconds. Catalog responses cover up to 12 entries per view and 16 server pages. Messages are bounded at 2 MiB and Sui's text view at 32 KiB. Non-text blocks are omitted explicitly.
- The integration supports synchronous tool results. Server-driven sampling, elicitation, deferred tasks, prompts and resources are outside the current client interface.
