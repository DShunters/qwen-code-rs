# ADR 0002: MCP stdio transport only in this milestone

## Context
The contract includes MCP over stdio, SSE, streamable HTTP, OAuth, and
elicitation. Remote transports and OAuth require additional SSRF, redirect,
token-storage, and callback handling that must not be approximated.

## Decision
`qwen-mcp` implements a bounded JSON-RPC 2.0 stdio client (initialize, tool
list/call, schema sanitization, output size limits, trust gating). Any server
configured with `url` or `headers` is rejected with an explicit configuration
error before spawning or connecting. Unsupported remote transports fail closed.

## Alternatives
- Treat remote MCP URLs as generic HTTP with no OAuth/flows: rejected as an
  unsafe parity shortcut.
- Ignore remote entries silently: rejected because it would silently drop a
  configured capability.

## Security impact
No unvalidated remote connection is attempted. Stdio child environments are
explicitly configured, request/response lines and JSON depth/size are bounded,
and untrusted tool schemas/outputs are sanitized before reaching the model.

## Parity impact
SSE/streamable HTTP transports, OAuth token storage/PKCE flows, and elicitation
are deferred and listed in `docs/parity.md`. CLI `qwen mcp list` labels remote
entries as unsupported in this build.

## Migration/cutover
Remote transports must reuse `qwen-client` URL/SSRF validation, bounded
redirect policy, `secrecy`/`zeroize` token storage, and add integration tests
against loopback mock servers before replacing the fail-closed error.
