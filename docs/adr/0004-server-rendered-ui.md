# ADR 0004: Server-rendered embedded dashboard

## Status

Accepted.

## Context

A Node.js/React frontend would add a build toolchain, a large dependency tree
and bundle size to a project whose goal is a lightweight single binary.

## Decision

- Render HTML on the server with Maud.
- Embed CSS and vanilla JavaScript with `include_str!`, served by the daemon.
- Use minimal JavaScript only for progressive enhancements: confirmation
  dialogs, copy buttons, theme toggle, SSE log streaming and auto-refresh of
  active deployment state.
- Apply a strict Content-Security-Policy allowing scripts only from `self`.

## Consequences

- Builds need only the Rust toolchain; the release binaries contain the UI.
- Pages work without JavaScript for core flows; only confirmation prompts and
  live log streaming depend on it.
- Inline styles are used by views, so `style-src` allows `'unsafe-inline'`
  while `script-src` stays `'self'`.
