# agentic-writing-mcp

Writing-quality checks for coding agents, served over the Model Context
Protocol (MCP). The checks run asynchronously as jobs on a small cluster:

- **ASD-STE100 check.** Checks text against the rules and the dictionary of
  ASD-STE100 Simplified Technical English. Issues point at the line and column
  of the LaTeX, Markdown or plain-text source and suggest approved words.
- **Slop score.** Estimates how likely text is machine-generated, and where.
  It combines Binoculars, a machine-text classifier and phrase lists into
  scores per sentence and a heat map.
- **Paper review.** Reviews a paper with the DeepReviewer model. Papers that
  do not fit the model context come back with a table of sections and their
  token counts, so that the agent can leave out or condense sections.

Every tool result starts with two reminders for the agent: do not move
internal context into public-facing text, and follow the user where the user
has stated a preference.

## Components

| Program | Role |
|---|---|
| `awm server` | Stores jobs, schedules them on workers and caches results. |
| `awm gateway` | Serves the local client socket on hosts without the server. |
| `awm-worker --role cpu` | Runs ASD-STE100 checks. |
| `awm-worker --role gpu` | Runs slop scoring and paper reviews with llama.cpp. |
| `awm mcp` | The MCP server that agents start; `awm mcp install` registers it with Claude Code and Codex. |
| `awm` | Command-line interface: submit checks, list jobs, pause GPU workers, and `awm dash` for a terminal dashboard. |

Local programs reach the server or gateway through a Unix socket, which
identifies the calling user. Workers and gateways reach the server over TCP
with a shared cluster token.

## Requirements

- **ASD-STE100.** The specification is not included. Supply your own copy of
  the specification PDF; the dictionary and the rule titles are read from it.
- **DeepReviewer.** The model weights are gated on Hugging Face. Request
  access and accept the model license before you enable paper reviews. The
  license allows non-commercial research use only and requires that output is
  labelled as AI-generated; every review result carries that label.

## Building

The flake builds every component with Nix:

```sh
nix build .#awm          # server, gateway, CLI and MCP server
nix build .#awm-worker   # CPU worker
nix flake check          # formatting, clippy and tests
```

For development, `nix develop` provides the Rust toolchain, `protoc`,
llama.cpp and pandoc:

```sh
nix develop -c cargo build --workspace
nix develop -c cargo test --workspace
```

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or
the [MIT License](LICENSE-MIT), at your option. See [NOTICE](NOTICE) for
attributions.
