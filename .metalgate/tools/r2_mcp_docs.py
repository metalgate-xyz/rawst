"""Official radare2 MCP documentation, fetched from the upstream project.

Load this file (or read it) before issuing any radare2 MCP command.
Contents are verbatim from github.com/radareorg/radare2-mcp (the official
radare2 MCP server, C, installed via "r2pm -Uci r2mcp").

Server name: "radare2". All commands are invoked as
lazy-mcp_invoke_command with server="radare2" and command_name + parameters.
The tool parameter names come from each tool's JSON schema; when unsure,
call lazy-mcp_describe_commands first instead of guessing.
"""


def r2_mcp_docs() -> str:
    """Return the official radare2 MCP documentation."""
    return R2MCP_OFFICIAL_DOCS


R2MCP_OFFICIAL_DOCS = """
=== README.md (github.com/radareorg/radare2-mcp, main) ===

# Radare2 MCP Server

An MCP server to use **radare2** with AI agents such as OpenCode, Mai, VSCode,
Claude, CLION, ...

## Features

This implementation provides:

- Fully written in C using the native r2 APIs
- Works from the CLI, as an r2 plugin and as an MCP server
- Seamless binary analysis with radare2
- Connect to any local or remote r2/iaito session via r2pipe
- Supports readonly mode, sandbox lock and restrict tools
- Fine grained tools configuration
- Direct stdin/stdout communication model
- HTTP MCP server mode with optional X-Session-ID multiplexing
- Optional raw access to run r2 commands or r2js scripts

## Installation

Requires radare2 6.2.6 or newer.

### Using r2pm

The simplest way to install the package is by using `r2pm`:

    r2pm -Uci r2mcp

The `r2mcp` executable will be copied into r2pm's bindir in your home
directory. However, this binary is not supposed to be executed directly from
the shell; it will only work when launched by the MCP service handler of your
language model of choice.

    r2pm -r r2mcp

That's the common mcpServer JSON configuration file:

    {
    "mcpServers": {
    "radare2": {
      "command": "r2pm",
      "args": ["-r", "r2mcp"]
    }
    }
    }

### Codex

To install the codex plugin just run the following command:

    make codex-plugin-install

This will create a personal marketplace in your home and copy the files from
dist/codex-plugin inside.

### Using Docker

Alternatively, you can build the Docker image:

    docker build -t r2mcp .

Update your MCP client configuration file to use the Docker image:

    "command": "docker"
    "args": ["run", "--rm", "-i", "-v", "/tmp/data:/data", "r2mcp"]

## Configuration

### File paths and sandbox permissions

`open_file` accepts existing regular files using absolute local paths. A
`file://` prefix is treated as a local path and receives the same checks.
`list_files` and `run_script` also require absolute local paths. Network
shares and device paths are rejected; Windows paths must use a local drive.

Explicit `open_file` targets may include hidden files, hidden directories,
and `.` path components. They use the same validated local-file exception as
other binary targets, including with `-g none`. With `-s`, the resolved path
must still remain inside the allowed directory.

Commands and scripts retain radare2's native sandbox checks. The `hidden`
grain permits hidden path components where filesystem permissions and r2's
path policy allow access; it does not grant general filesystem access.

Other URI schemes run with the configured radare2 sandbox active, including
on the first open. Use `-g` to grant the permissions their plugins need:
`socket` permits localhost connections, `network` permits remote connections,
and `exec` permits process operations. Frida requires both `exec` and
`network` because it uses its own process and network APIs. `-g all` disables
the radare2 sandbox. With `-s`, URI schemes other than local `file://` paths
are rejected so they cannot bypass the configured directory restriction.

### HTTP Server Mode

Run `r2mcp -H [address:]port` to run r2mcp as an HTTP MCP server instead of
using stdin/stdout. A bare port binds only to `127.0.0.1`; use `0.0.0.0:port`
explicitly to make the server reachable from the network:

    r2mcp -H 8765

Per-session HTTP state is enabled with `-X max[:idle_seconds]` and routed by
the `X-Session-ID` request header:

    r2mcp -H 8765 -X 8:600

HTTP bearer authentication is enabled with `-a <token>`. Clients must send
`Authorization: Bearer <token>` on every `GET` and `POST` request:

    r2mcp -H 8765 -a my-secret-token

Use `-A` or `-a random` to generate a random token at startup. The generated
token is printed once on stderr:

    r2mcp -H 8765 -A

The same token setting can be supplied with `R2MCP_AUTH_TOKEN`; set it to
`random` to generate one.

`-X` requires radare2 ABI 91 or newer because older radare2 headers do not
expose the HTTP request header API. With older ABIs, `-H` still works as a
single shared HTTP server, but `-X` is ignored. Bearer authentication also
requires this header API.

### r2 Core Plugin Mode

The r2 core plugin exposes the `r2mcp` command inside an existing radare2
session. Starting HTTP mode from r2 reuses the current `RCore`, so MCP tools
operate on the file and analysis state already loaded in that session:

    r2 -e r2mcp.port=8765 -c 'r2mcp start' /bin/ls

Useful subcommands:

- `r2mcp start` or `r2mcp http` starts the HTTP MCP server in the background.
- `r2mcp stop`, `r2mcp restart`, and `r2mcp status` manage the background
  server.
- `r2mcp logs on|off` and `r2mcp logs file <path>` control plugin debug logs.
- `r2mcp approve on|off` and `r2mcp approve url <url>` control supervisor
  approvals.
- `r2mcp yolo on|off` disables approvals and exposes dangerous run tools.
- `r2mcp config` lists the `r2mcp.*` eval keys.

The plugin registers eval keys for the same server options exposed by the
CLI: `r2mcp.port`, `r2mcp.log`, `r2mcp.logfile`, `r2mcp.auth`,
`r2mcp.approve`, `r2mcp.svc`, `r2mcp.yolo`, `r2mcp.mini`,
`r2mcp.permissive`, `r2mcp.run`, `r2mcp.readonly`,
`r2mcp.ignore_analysis`, `r2mcp.prompts`, `r2mcp.prompts.dir`,
`r2mcp.sandbox`, `r2mcp.sandbox.grain`, `r2mcp.content`,
`r2mcp.enabled`, `r2mcp.disabled`, `r2mcp.session_tools`,
`r2mcp.sessions`, `r2mcp.sessions.max`, `r2mcp.sessions.timeout`,
`r2mcp.decompiler`, and `r2mcp.baseurl`.

When loading the plugin manually with `-i`, set these keys after the plugin
is loaded, for example with `-c 'e r2mcp.port=8765'`, because radare2
processes early `-e` options before ad hoc plugin initialization.

### SQL through r2xsql

Install the r2xsql core plugin for the same radare2 build that r2mcp uses.
The `sql` tool is available without `-r` in local mode. Call `open_file`,
`analyze`, and `sql` with arguments such as:

    {"query": "SELECT name, size FROM funcs WHERE size > 100 ORDER BY size DESC LIMIT 10"}

The `sql` tool passes one statement directly to the loaded SQL core plugin,
preserving SQL operators and quoted text. Results are the plugin's text
output. It supports SQL writes, so it is excluded from read-only mode (`-R`).

Use it with a local r2mcp server or r2mcp's core plugin; remote r2 HTTP
client mode (`-u`) does not expose this tool.

An installed plugin loads automatically. To load a build explicitly, add
`-c 'L /absolute/path/core_r2xsql.so'` to the r2mcp command. Startup commands
run in order before MCP requests or `-T` tests, and their output is discarded
to keep stdout valid for MCP. On macOS/Windows use the actual plugin filename.

### Claude Desktop Integration

In the Claude Desktop app, press `CMD + ,` to open the Developer settings.
Edit the configuration file and restart the client after editing the JSON as
explained below:

1. Locate your Claude Desktop configuration file:
   - macOS: `~/Library/Application Support/Claude/claude_desktop_config.json`
   - Windows: `%APPDATA%\Claude\claude_desktop_config.json`
2. Add the following to your configuration file:

    {
    "mcpServers": {
    "radare2": {
      "command": "r2pm",
      "args": ["-r", "r2mcp"]
    }
    }
    }

### VS Code Integration

Use r2mcp with GitHub Copilot Chat in Visual Studio Code by adding it to your
user configuration (see the VS Code MCP docs for the exact path):

    {
    "servers": {
    "radare2": {
      "type": "stdio",
      "command": "r2pm",
      "args": ["-r", "r2mcp"]
    }
    },
    "inputs": []
    }

### Zed Integration

You can use r2mcp with Zed as well by adding it to your configuration:

    {
    "context_servers": {
    "r2-mcp-server": {
      "source": "custom",
      "command": "r2pm",
      "args": ["-r", "r2mcp"],
      "env": {}
    }
    }
    }

Note: you will need another LLM agent, such as Claude, Gemini or else to be
able to use it.

## For Developers

### Build from Source

To test the server locally, you can build and install it with make:

    make install

This will compile the server and place the `r2mcp` binary in
`/usr/local/bin` on macOS.

### Tests

Run `make test-r2r` to build and run the offline CLI and core plugin tests in
`test/db`. These use handcrafted `hex://` files and need only radare2, r2r,
and a POSIX shell in addition to the build dependencies. `make test` also
runs the existing shell and Python tests.

=== doc/sessions.md ===

# HTTP sessions

`r2mcp` can serve multiple agents in parallel from a single HTTP process by
keying each request on the `X-Session-ID` header. Every distinct session id
gets its own independent `RadareState` (its own `RCore`, its own loaded file,
its own analysis level), so agents don't trample each other's open files,
flags, or analysis state.

## Starting the server

The HTTP server is enabled with `-H [address:]port`. A bare port binds to
`127.0.0.1`; use `-H 0.0.0.0:port` only when remote access is required. By
itself, `-H` runs a single shared `RadareState` for every request, like
before. To enable per-client state isolation, add `-X`.

`-X` requires radare2 ABI 91 or newer. Older radare2 headers do not expose
the HTTP request header API needed to read `X-Session-ID`, so builds against
older ABIs keep `-H` working but ignore `-X`/`R2MCP_SESSIONS`.

    # Single shared state (legacy behavior)
    r2mcp -H 8765
    # Require HTTP Bearer auth
    r2mcp -H 8765 -a my-secret-token
    # Generate a random Bearer auth token and print it once on stderr
    r2mcp -H 8765 -A
    # Per-session state, defaults: max=8 sessions, idle_timeout=600s
    r2mcp -H 8765 -X 8
    # Custom limits: up to 16 sessions, evict after 5 minutes idle
    r2mcp -H 8765 -X 16:300

`-a <token>` requires clients to send `Authorization: Bearer <token>` on
every `GET` and `POST` request. `-A` and `-a random` generate a random token.
`-X` accepts `max[:idle_seconds]`. Bare numbers fall back to the defaults for
the unspecified field. Both knobs can also be supplied via the
`R2MCP_SESSIONS` environment variable using the same syntax (the `-X` flag
takes precedence when both are set).

    R2MCP_SESSIONS=16:300 r2mcp -H 8765 -X 1

## Identifying a session

Clients pick an opaque session id and pass it on every request as
`X-Session-ID`. The string is treated as a key; there is no required format.
Reuse the same id across requests to reuse the same `RadareState`.

    curl -X POST http://localhost:8765/ \\
    -H 'Content-Type: application/json' \\
    -H 'X-Session-ID: agent-alice' \\
    --data '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"alice","version":"0.1"}}}'

Requests without `X-Session-ID` are routed to the default state (the same
single state used when `-X` is not enabled). This keeps existing clients
working without changes.

## End-to-end example

Open a different binary in two parallel sessions and confirm they don't
collide:

    # Start the server with sessions enabled
    r2mcp -H 8765 -X 4:600 &
    # alice: open /bin/ls
    curl -s -X POST http://localhost:8765/ \\
    -H 'X-Session-ID: alice' \\
    -H 'Content-Type: application/json' \\
    --data '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"alice"}}}'
    curl -s -X POST http://localhost:8765/ \\
    -H 'X-Session-ID: alice' \\
    -H 'Content-Type: application/json' \\
    --data '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"open_file","arguments":{"file_path":"/bin/ls"}}}'
    # bob: open /bin/cat in a different session
    curl -s -X POST http://localhost:8765/ \\
    -H 'X-Session-ID: bob' \\
    -H 'Content-Type: application/json' \\
    --data '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"bob"}}}'
    curl -s -X POST http://localhost:8765/ \\
    -H 'X-Session-ID: bob' \\
    -H 'Content-Type: application/json' \\
    --data '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"open_file","arguments":{"file_path":"/bin/cat"}}}'
    # alice's view still points at /bin/ls
    curl -s -X POST http://localhost:8765/ \\
    -H 'X-Session-ID: alice' \\
    -H 'Content-Type: application/json' \\
    --data '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"show_info","arguments":{}}}'
    # bob's view still points at /bin/cat
    curl -s -X POST http://localhost:8765/ \\
    -H 'X-Session-ID: bob' \\
    -H 'Content-Type: application/json' \\
    --data '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"show_info","arguments":{}}}'

## How sessions are managed

The registry is a bounded LRU list. Two policies decide when a session goes
away:

1. Idle timeout: before each accept, every session whose `last_used`
   timestamp is older than `idle_timeout` seconds is evicted and its `RCore`
   freed. Set `idle_timeout` to `0` (only via `R2MCP_SESSIONS=N:0`) to
   disable this sweep.
2. Capacity cap: when a request arrives with a new `X-Session-ID` and the
   registry already holds `max` sessions, the least-recently-used session is
   evicted to make room. Every successful request promotes its session to
   most-recently-used.

There is no explicit "close session" call; clients simply stop using an id
and the timeout / cap will reclaim it. If you want predictable eviction, keep
agents under the cap and make sure long-lived agents send periodic requests
(anything routed through their session id resets its idle timer).

The HTTP server is single-threaded, so requests for the same session id are
serialised naturally. Concurrent requests across different session ids are
also serialised today (one accept loop), but each request is independent
state-wise.

## Server logs

Session lifecycle events are logged via `R_LOG_INFO`:

    INFO: r2mcp: created session 'alice'
    INFO: r2mcp: created session 'bob'
    INFO: r2mcp: evicting LRU session 'alice' (cap=2)
    INFO: r2mcp: evicting idle session 'bob'

Use `-l <file>` to capture them to disk if running detached.

## When not to use sessions

If you only have one agent talking to the server, leave `-X` off; there is no
benefit and a small per-request lookup cost. Sessions are intended for
deployments where two or more independent agents share one `r2mcp` process
and must not see each other's state.

=== doc/r2mcp.1 (man page) ===

NAME
    r2mcp - Model Context Protocol server for radare2

SYNOPSIS
    r2mcp [options]

DESCRIPTION
    r2mcp serves radare2 tools over standard input/output or HTTP.

OPTIONS
    -H [address:]port
        Start the HTTP MCP server. A bare port binds to 127.0.0.1 only. To
        expose the server on all IPv4 interfaces, explicitly use
        -H 0.0.0.0:port. Public listeners should use -a or -A to require
        Bearer authentication.

    -a token
        Require HTTP Bearer authentication using token.

    -A
        Generate and require a random HTTP Bearer authentication token.

    -S url
        Send tool calls to the supervisor control service at url.

    -h
        Show command help.

    -v
        Show the version.

EXAMPLES
    Start a local-only server:

        r2mcp -H 8765

    Start a publicly reachable server with a generated token:

        r2mcp -H 0.0.0.0:8765 -A

SEE ALSO
    r2(1)
"""
