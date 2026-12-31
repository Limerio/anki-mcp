<div align="center">

# anki-mcp

**Tell your AI assistant to make the flashcard. It lands in Anki, synced.**

A small, locked-down [MCP](https://modelcontextprotocol.io) server for
[Anki](https://apps.ankiweb.net), written in Rust, with Japanese sentence mining built in.

[![CI](https://github.com/Limerio/anki-mcp/actions/workflows/image.yaml/badge.svg)](https://github.com/Limerio/anki-mcp/actions/workflows/image.yaml)
[![Release](https://img.shields.io/github/v/release/Limerio/anki-mcp)](https://github.com/Limerio/anki-mcp/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)

</div>

> "Add 凛と to my mining deck with the sentence I just read."

The assistant looks up your decks, checks the card isn't already there, adds it
and syncs to AnkiWeb, so it is on your phone for the next review.

```mermaid
flowchart LR
    A[AI client] -- "MCP over HTTP<br/>OAuth 2.1 or bearer" --> B[anki-mcp]
    B -- AnkiConnect --> C[Anki desktop]
    C -- sync --> D[(AnkiWeb)]
    B -. "sign-in only" .-> E[Your OIDC provider]
```

## Why this one

- **No destructive tools.** No delete, admin, GUI or media actions, and the
  AnkiConnect client refuses any action outside its allowlist.
- **Safe to retry.** An exact duplicate returns the existing note.
- **Honest about sync.** Adds and updates report success only after AnkiWeb has them.
- **Remote-ready.** Built-in OAuth 2.1 server (PKCE, dynamic client registration,
  consent screen) that delegates sign-in to any OpenID Connect provider.
- **Tiny.** Static binaries in a `scratch` image.

## Tools

| Tool | What it does |
| --- | --- |
| `list_decks` | List deck names |
| `list_note_types` | List note types |
| `get_note_type_fields` | Show the fields of a note type |
| `find_notes` | Search with Anki's search syntax |
| `add_note` | Add a note, skipping exact duplicates |
| `add_japanese_mining_note` | Add a vocabulary card with reading, meaning and example |
| `update_note` | Change fields or tags |
| `sync` | Sync with AnkiWeb |

## Quick start

You need Anki desktop running with the
[AnkiConnect](https://ankiweb.net/shared/info/2055492159) add-on, signed in to
AnkiWeb, and Rust 1.89+.

```bash
git clone https://github.com/Limerio/anki-mcp && cd anki-mcp

export MCP_PUBLIC_URL=http://127.0.0.1:3141
export MCP_BEARER_TOKEN=$(openssl rand -hex 32)

cargo run --release
```

Then connect a client. With Claude Code, in a shell that has the same token:

```bash
claude mcp add --transport http anki http://127.0.0.1:3141/mcp \
  --header "Authorization: Bearer $MCP_BEARER_TOKEN"
```

### Docker

```bash
docker build -t anki-mcp .
docker run --rm -p 127.0.0.1:3141:3141 \
  -e HOST=0.0.0.0 \
  -e MCP_PUBLIC_URL=http://127.0.0.1:3141 \
  -e MCP_BEARER_TOKEN \
  -e ANKI_CONNECT_URL=http://host.docker.internal:8765 \
  anki-mcp
```

AnkiConnect listens on loopback by default, so a container may need its
`webBindAddress` changed. Set an AnkiConnect `apiKey` if you do that, and never
expose port 8765 to the internet.

## Japanese mining

`add_japanese_mining_note` takes `expression`, `meaning` and `deck`, plus
optional `reading`, `example`, `example_translation`, `notes` and `tags`.

It writes to the note type `Japanese Manga - Kaishi`, or the one named in
`ANKI_JAPANESE_NOTE_TYPE`. Create it first with these fields: `Expression`,
`Reading`, `Meaning`, `Example`, `Example Meaning`, `Notes`. The same word with
a different reading gets its own card.

## Remote access with OAuth

To use the server from a hosted assistant, put it behind HTTPS and register a
confidential client in your OpenID Connect provider (Authentik, Keycloak and the
like) with the redirect URI `$MCP_PUBLIC_URL/oauth/callback`.

```bash
export MCP_PUBLIC_URL=https://anki-mcp.example.com
export MCP_OIDC_CLIENT_ID=...
export MCP_OIDC_CLIENT_SECRET=...
export MCP_OIDC_AUTH_URL=https://id.example.com/authorize
export MCP_OIDC_TOKEN_URL=https://id.example.com/token
export MCP_OIDC_USERINFO_URL=https://id.example.com/userinfo
export MCP_OIDC_ALLOWED_SUBJECTS=your-sub-claim
```

> [!IMPORTANT]
> Everyone who can sign in reaches the same Anki collection. Set
> `MCP_OIDC_ALLOWED_SUBJECTS`, or restrict the application in your provider.
> A refused sign-in logs the `sub` value to add.

The provider only identifies the person. Clients receive opaque tokens issued by
this server, and only after you press **Allow** on the consent screen.

## Configuration

See [`.env.example`](.env.example) for a starting point.

| Variable | Default | Purpose |
| --- | --- | --- |
| `MCP_PUBLIC_URL` | required | Canonical server URL |
| `MCP_BEARER_TOKEN` | unset | Static token. Required if OAuth is not configured |
| `HOST` / `PORT` | `127.0.0.1` / `3141` | Listen address |
| `MCP_BIND_EXTRA` | unset | Extra listen hosts, comma-separated |
| `ANKI_CONNECT_URL` | `http://127.0.0.1:8765` | AnkiConnect address |
| `ANKI_CONNECT_API_KEY` | unset | AnkiConnect `apiKey` |
| `ANKI_CONNECT_VERSION` | `6` | AnkiConnect API version |
| `ANKI_CONNECT_TIMEOUT` | `8` | Seconds below 100, otherwise milliseconds |
| `ANKI_SYNC_RETRIES` / `ANKI_SYNC_RETRY_DELAY` | `3` / `1` | Sync attempts and backoff in seconds |
| `ANKI_JAPANESE_NOTE_TYPE` | `Japanese Manga - Kaishi` | Mining note type |
| `MCP_OIDC_CLIENT_ID` / `_SECRET` | unset | OIDC client credentials |
| `MCP_OIDC_AUTH_URL` / `_TOKEN_URL` / `_USERINFO_URL` | unset | OIDC endpoints |
| `MCP_OIDC_REDIRECT_URL` | `$MCP_PUBLIC_URL/oauth/callback` | Callback URL |
| `MCP_OIDC_ALLOWED_SUBJECTS` | unset (anyone) | Allowed `sub` claims, comma-separated |
| `MCP_OIDC_SCOPES` | `openid profile email` | Requested scopes |
| `MCP_OIDC_TIMEOUT` | `10` | Provider timeout in seconds |
| `MCP_OAUTH_STORE_PATH` | unset (memory) | Keep clients and tokens across restarts |
| `MCP_OAUTH_ISSUER` | `$MCP_PUBLIC_URL` | OAuth issuer |
| `MCP_OAUTH_ACCESS_TTL` / `_REFRESH_TTL` | `3600` / `2592000` | Token lifetimes in seconds |
| `MCP_OAUTH_DCR_LIMIT` | `500` | Maximum registered clients |
| `RUST_LOG` | `info` | Log filter |

### Health checks

`anki-mcp-health` is an optional unauthenticated probe server. Keep it private.

| Variable | Default | Purpose |
| --- | --- | --- |
| `HEALTH_HOST` / `HEALTH_PORT` | `127.0.0.1` / `3142` | Listen address |
| `HEALTH_PROBE_TIMEOUT` | `2` | Seconds |
| `MCP_HOST` | `127.0.0.1` | Where it probes the MCP server |

It serves `/health` (MCP process is up) and `/ready` (AnkiConnect answers too).

## Development

With [rustup](https://rustup.rs/) and [just](https://just.systems):

```bash
just setup   # pinned toolchain and dependencies
just check   # format, lint, test
just build   # optimized binaries
```

Commits follow [Conventional Commits](https://www.conventionalcommits.org), and
[Release Please](https://github.com/googleapis/release-please-action) cuts
releases from them. Pushes to `main` publish
`ghcr.io/limerio/anki-mcp`.

## Project history

This project started in a private repository. For security reasons, its commit
history was reset before publication, so the public history begins at the
initial release. Earlier changes are summarized in the [changelog](CHANGELOG.md).

## License

[MIT](LICENSE). Not affiliated with Anki or AnkiWeb.
