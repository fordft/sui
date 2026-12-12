# Changelog

## 0.20.0

### Persistent Missions

- Set a time budget of up to 24 hours and share a request limit across workers, reviews, retries and compaction. Run up to four independent workers concurrently.
- Start a background Mission from Desktop or `sui-mission --detach`. Check progress, stop a job or resume committed work with a fresh budget on the same host.
- Require your own tests, inspect the combined candidate and see the audit and final review. A rejected tree stays rejected until the work changes. Sui leaves your checkout untouched.

### Terminal and Desktop

- Type `/` for searchable commands. Track time, budget, roles, workers and checks beside the conversation. Open Changes to inspect the accepted diff.
- Use `sui settings` for guided setup or `sui settings --explain` to trace active preferences. Choose different models for each role using one account.
- In Desktop, use `⌘,` or `Ctrl+,` to change chat, permissions, appearance or companion settings. Pick a model and return to the same draft. Try the guided demo without credentials.
- Run less CPU work while laying out long transcripts and preparing growing request histories. See the [measurements](https://github.com/fordft/sui/blob/v0.20.0/docs/performance.md).

### MCP and distribution

- Connect local stdio or Streamable HTTP tools, grant access per server and inspect the catalog. Use `sui mcp serve` to provide read-only code search to another client.
- Download Desktop for Apple Silicon, Intel Mac, Debian/Ubuntu x64 or Linux x64 AppImage. Mac packages are ad-hoc signed and may need first-launch approval.

### Upgrading

Update Desktop and the Rust CLI together on each SSH host for Desktop protocol 7. The terminal uses saved profiles. Use `sui --profile NAME` to choose one for this launch. Endpoint flags and `--config` remain available for one-shot prompts. Existing projects and chats stay on their original devices.

[Getting started](https://github.com/fordft/sui/tree/v0.20.0#get-started) · [Mission guide](https://github.com/fordft/sui/blob/v0.20.0/docs/missions.md) · [Settings](https://github.com/fordft/sui/blob/v0.20.0/docs/settings.md) · [MCP](https://github.com/fordft/sui/blob/v0.20.0/docs/mcp.md) · [ภาษาไทย](https://github.com/fordft/sui/blob/v0.20.0/README.th.md)
