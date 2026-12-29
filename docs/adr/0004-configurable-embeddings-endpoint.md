# ADR 0004: Configurable embeddings endpoint and model

## Context
The deployment requirement is a configurable OpenAI-compatible chat endpoint
(shown as the placeholder `https://llm.example.com/v1/` in examples) without
hardcoding it in source, plus the ability to choose a separate endpoint for
embeddings. The upstream settings schema only described chat providers.

## Decision
Add optional provider settings:
- `embeddingsBaseUrl` (fallback: `QWEN_EMBEDDINGS_BASE_URL`, then `baseUrl`)
- `embeddingsModel` (fallback: `QWEN_EMBEDDINGS_MODEL`)
- `embeddingsApiKey` (fallback: `QWEN_EMBEDDINGS_API_KEY`, then provider API key;
  redacted in Debug/config show)

`ResolvedProvider` carries the resolved chat and embeddings endpoints.
`LlmClient` validates both URLs with the same HTTPS/ssrf/loopback policy and
exposes `embed()` posting to `<embeddingsBaseUrl>/embeddings` with bounded
response size, timeouts, retries only before a response is accepted, and secret
redaction. `config/settings.example.json` and the Helm values document the
placeholder example; deployments override it with their own endpoint.

## Alternatives
- Embed the endpoint as a compile-time constant: rejected (deployment-specific
  and violates configurable endpoint requirement).
- Require a second full provider entry for embeddings: workable, but duplicates
  chat provider credentials/model selection; provider-level override is simpler.

## Security impact
Both endpoints are untrusted URL input: credentials in URLs, non-HTTPS schemes,
metadata/link-local/private destinations, and DNS rebinding are checked by the
existing client policy. Embeddings API keys are never logged or serialized in
`qwen config show`. The API key template is selected independently from the chat
key only when explicitly configured.

## Parity impact
This is an additive settings extension; unknown fields were already ignored by
the TS-compatible parser, and chat behavior is unchanged when the embeddings
fields are absent. Generated Rust JSON Schema includes the new fields. Document
in `docs/parity.md`.

## Migration/cutover
Deployments can set `embeddingsBaseUrl` to the same or a distinct
OpenAI-compatible endpoint. No data migration is required.
