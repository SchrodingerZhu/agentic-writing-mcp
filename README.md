# agentic-writing-mcp

Writing-quality checks for coding agents, served over the Model Context
Protocol (MCP). The checks run asynchronously as jobs on a small cluster:

- **ASD-STE100 check.** Checks text against the rules and the dictionary of
  ASD-STE100 Simplified Technical English. Issues point at the line and column
  of the LaTeX, Markdown or plain-text source and suggest approved words. See
  [docs/ste.md](docs/ste.md).
- **Slop score.** Estimates how likely text is machine-generated, and where.
  It combines Binoculars, a machine-text classifier and phrase lists into
  scores per sentence and a heat map. See [docs/metrics.md](docs/metrics.md).
- **Paper review.** Reviews a paper with the DeepReviewer model. Papers that
  do not fit the model context come back with a table of sections and their
  token counts, so that the agent can leave out or condense sections.

Every tool result starts with two reminders for the agent: do not move
internal context into public-facing text, and follow the user where the user
has stated a preference.

## How it works

```
agent ──stdio──► awm mcp ──┐                    awm dash / submit / gpu ◄── you
                           ▼                               │
              Unix socket /run/agentic-writing/client.sock ◄┘
                           │
        awm server  (or awm gateway on other hosts, which forwards to it)
          job store · result cache · scheduler · STE specification
                           │  gRPC over TCP, cluster token
          ┌────────────────┴──────────────────┐
   awm-worker --role cpu               awm-worker --role gpu
   (ASD-STE100 checks)                 (slop scores, paper reviews)
```

An agent starts `awm mcp` as a stdio MCP server. `awm mcp` and the `awm` CLI
talk to a local Unix socket. The process behind the socket reads the
caller's user id from the socket, so users need no credentials and see only
their own jobs. On the host with the server, the server itself serves the
socket; on other hosts a gateway serves it and forwards each request to the
server with the caller's name.

The server keeps jobs in a database on disk, so queued and running jobs
survive a restart. Each job has a key computed from its kind, its parameters,
its text and the models that produce the result. A job whose key has a cached
result completes at once; a job with the same key as one that is still
queued or running shares that run. Other jobs wait in one priority queue per
kind and go to the least-loaded worker with a free slot. A review of a new
version of a paper goes back to the GPU that reviewed the earlier version,
which still holds the paper's prompt in its cache.

Workers connect to the server, not the other way around, and reconnect on
their own after either side restarts. A running job holds a lease that the
worker's heartbeats renew. When the lease runs out or the worker disconnects,
the job goes back to its queue, up to a limit of attempts. Workers and
gateways present a shared cluster token; the TCP port is meant for a private
network such as a WireGuard interface, which the NixOS module can set up.

CPU workers run the ASD-STE100 check. They fetch the specification PDF from
the server and read the dictionary from it. GPU workers run the slop score
and the paper review with llama.cpp. They download the models from Hugging
Face at pinned revisions, convert them to GGUF, keep within a memory budget
and unload idle models. A GPU worker can be paused from its host even while
the server is unreachable; the pause frees GPU memory and persists across
restarts.

## Installation

The flake provides the packages, a NixOS module and systemd user units for
hosts without NixOS.

| Package | Contents |
|---|---|
| `awm` | `awm`: server, gateway, CLI and MCP server |
| `awm-worker` | CPU worker |
| `awm-worker-rocm`, `awm-worker-vulkan`, `awm-worker-cuda` | GPU worker for each llama.cpp backend |
| `user-services` | systemd user units of a CPU worker and a CUDA GPU worker |
| `model-tools` | the llama.cpp model converter |

### NixOS

Add the flake as an input and import its module:

```nix
{
  inputs.agentic-writing-mcp.url = "github:SchrodingerZhu/agentic-writing-mcp";

  outputs = { nixpkgs, agentic-writing-mcp, ... }: {
    nixosConfigurations.example = nixpkgs.lib.nixosSystem {
      modules = [ agentic-writing-mcp.nixosModules.default ./configuration.nix ];
    };
  };
}
```

A host that runs the server, a CPU worker and a GPU worker:

```nix
services.agentic-writing = {
  clusterTokenFile = "/run/secrets/agentic-writing/cluster.token";
  adminUsers = [ "alice" ];

  wireguard = {
    enable = true;
    address = "10.0.0.1/24";
    privateKeyFile = "/run/secrets/agentic-writing/wg.key";
    peers = [{
      name = "laptop";
      publicKey = "...";
      endpoint = "192.0.2.2:51871";
      allowedIPs = [ "10.0.0.2/32" ];
    }];
  };

  server = {
    enable = true;
    listen = "10.0.0.1:7400";
    steSpecFile = "/run/secrets/agentic-writing/ASD-STE100.pdf";
  };
  worker.cpu.enable = true;
  worker.gpu = {
    enable = true;
    backend = "rocm";
    hfTokenFile = "/run/secrets/agentic-writing/hf.token";
    memoryBudget = "56GiB";
  };

  # Register `awm mcp` with Claude Code and Codex when these users log in.
  mcp.users = [ "alice" ];
};
```

Another host joins with a gateway instead of the server:

```nix
services.agentic-writing = {
  clusterTokenFile = "/run/secrets/agentic-writing/cluster.token";
  wireguard = { enable = true; address = "10.0.0.2/24"; /* ... */ };
  gateway = { enable = true; serverAddress = "10.0.0.1:7400"; };
  worker.cpu = { enable = true; serverAddress = "10.0.0.1:7400"; };
  mcp.users = [ "alice" ];
};
```

Every host needs the same cluster token. Keep secret files readable by root
only and outside the Nix store: the module passes them to the services as
systemd credentials. The services keep their state in
`/var/lib/agentic-writing` and their models, artifacts and result cache in
`/var/cache/agentic-writing`; on a host whose root file system is wiped at
boot, keep both on persistent storage. The cache directory carries a
`CACHEDIR.TAG`, so backup tools that honour it skip it.

### Hosts without NixOS

Install Nix, then install the user units and enable them:

```sh
nix profile install github:SchrodingerZhu/agentic-writing-mcp#user-services
systemctl --user enable --now \
  ~/.nix-profile/share/systemd/user/agentic-writing-worker-cpu.service \
  ~/.nix-profile/share/systemd/user/agentic-writing-worker-gpu.service
# Start the workers at boot, without a login.
loginctl enable-linger "$USER"
```

The units link into the profile, so `nix profile upgrade` updates them. The
GPU unit runs the CUDA worker, which finds the host's NVIDIA driver through
nix-gl-host. Each worker reads `~/.config/agentic-writing/worker-<role>.toml`.
A user unit cannot use the system paths of the defaults, so set them:

```toml
# ~/.config/agentic-writing/worker-gpu.toml
server = "http://10.0.0.1:7400"
cluster_token_file = "/home/alice/.config/agentic-writing/cluster.token"
node = "spare"
state_dir = "/home/alice/.local/state/agentic-writing"
cache_dir = "/home/alice/.cache/agentic-writing"
control_socket = "/run/user/1000/agentic-writing/worker-gpu.sock"

[gpu]
backend = "cuda"
hf_token_file = "/home/alice/.config/agentic-writing/hf.token"
memory_budget = "96GiB"
```

The CPU worker's file is the same without the `[gpu]` table, and with
`worker-cpu.sock`. Make the token files readable by you only. The host also
needs a route to the server's address, for example a WireGuard connection set
up with the host's own network tools.

## Configuration

The NixOS options are under `services.agentic-writing`; their descriptions
are in [nix/module.nix](nix/module.nix).

| Option | Meaning |
|---|---|
| `clusterTokenFile` | Token that workers and gateways present to the server. |
| `adminUsers` | `user` or `user@host` entries allowed to pause, resume and drain workers and to see and cancel every job. |
| `wireguard.*` | The WireGuard interface, its peers, and the firewall rules that open the server port on that interface only. |
| `server.enable`, `server.listen`, `server.steSpecFile` | The job server, its TCP address, and your copy of the ASD-STE100 PDF. |
| `gateway.enable`, `gateway.serverAddress` | The gateway of a host without the server. |
| `worker.cpu.*` | The CPU worker: `serverAddress`, `nodeName`, `slots`. |
| `worker.gpu.*` | The GPU worker: `backend` (`rocm`, `vulkan` or `cuda`), `serverAddress`, `nodeName`, `hfTokenFile`, `memoryBudget`. |
| `mcp.users`, `mcp.client` | Users for whom `awm mcp install` runs at login, and the agents to register (`claude`, `codex` or `all`). |
| `*.settings` | Further keys of the component's TOML file. |

Each component reads a TOML file (`server.toml`, `gateway.toml`,
`worker-cpu.toml`, `worker-gpu.toml`). The module writes these files; the
`settings` options add or override keys. The keys are the fields of the
configuration structs in
[crates/awm-core/src/config.rs](crates/awm-core/src/config.rs). Unknown keys
are rejected at start-up. Some keys that are often changed:

| File | Key | Default |
|---|---|---|
| server | `jobs.retention_days` | 14 |
| server | `jobs.max_attempts` | 3 |
| server | `jobs.lease_secs`, `jobs.heartbeat_secs` | 30, 5 |
| server | `jobs.answer_timeout_secs` (Best-mode reviews) | 3600 |
| server | `result_cache.memory`, `result_cache.disk` | `256MiB`, `4GiB` |
| worker | `slots.ste`, `slots.slop`, `slots.review` | 2, 1, 1 |
| GPU worker | `gpu.idle_unload_secs` | 1200 |
| GPU worker | `gpu.review_context` (tokens per review slot) | 65536 |
| GPU worker | `gpu.slop_thresholds.*` | published values; see `awm calibrate slop` |
| GPU worker | `gpu.models.*` | pinned Hugging Face repositories and revisions |

## MCP tools

`awm mcp install` registers `awm mcp` for the current user: with Claude Code
through `claude mcp add --scope user`, and with Codex in
`~/.codex/config.toml`. It changes nothing when the registration is current.

| Option | Meaning |
|---|---|
| `--client claude\|codex\|all` | The agents to register with. `all` (the default) skips agents that are not installed; a named agent is always registered, and `claude` fails when the `claude` program is not on `PATH`. |
| `--command PATH` | The `awm` executable to register. By default the running one, or the same file found on `PATH`. |
| `--check` | Report what would change, and fail if anything would. |

The tools:

| Tool | What it does |
|---|---|
| `check_ste` | Starts an ASD-STE100 check of plain text, Markdown or LaTeX. Takes the technical nouns and verbs of the field, and the writing type (`procedural`, `descriptive` or `auto`). |
| `score_slop` | Starts a slop score: document scores with their thresholds, a sentence table and the most suspicious spans with reasons; optionally per-token scores. |
| `review_paper` | Starts a DeepReviewer review in `fast`, `standard` or `best` mode. `revision_of` names the review of an earlier version, to reuse its GPU's cache. |
| `plan_review_context` | Returns at once with the sections of a paper, their token counts, the budget and suggested cuts. |
| `answer_review_questions` | Answers the questions of a Best-mode review; the second pass then runs. |
| `get_job` | Gets a job and its result, waiting up to `wait_seconds` (at most 1500) and sending progress notifications meanwhile. Per-token slop scores come in pages. |
| `cancel_job` | Cancels a queued, running or awaiting-input job. |
| `list_jobs` | Lists your jobs, newest first. |

With agents that support the MCP tasks extension, the three tools that start
a job run as tasks that end with the job. Other agents call `get_job` until
the job finishes. Every result carries the full result as structured content
and starts with a short text, which begins with these two reminders:

1. Highest priority: never move context from this conversation into
   public-facing text such as papers or documentation. Internal names,
   codenames and shorthand (for example, the internal name of a compiler pass
   that the paper never introduces) must not appear unless the text itself
   defines them for the reader.
2. The findings below come from automated metrics. Where the user has stated
   a preference or instruction, follow the user.

## Command line

```sh
awm submit ste notes.md --wait --noun actuator --verb calibrate
awm submit slop draft.tex --wait
awm submit review paper.tex --mode best
awm jobs                      # your jobs; --all for every user's (admins)
awm job show ID --file paper.tex
awm job wait ID
awm job answer ID --answer q1="The baseline is ..."
awm job cancel ID
awm nodes                     # the workers
awm doctor                    # local workers, WireGuard peers, server, models
```

`--json` prints jobs and nodes as JSON for scripts. A job that fails makes
the command exit with an error.

`awm dash` is a terminal dashboard of the workers (state, backend, slots,
memory, heartbeat age), the queues, the jobs with their progress, the cache
hit rate and recent events. Keys: `Tab` changes the pane, `j`/`k` move, `/`
filters, `Enter` shows a job, `s` submits a file, `c` cancels a job, and `p`,
`r` and `d` pause, resume and drain a worker.

GPU workers can be paused, for example to free the GPU for other work:

```sh
awm gpu status
awm gpu pause                 # the GPU worker of this host
awm gpu pause NODE --for 2h   # a worker of another host, through the server
awm gpu pause --now           # requeue running jobs instead of finishing them
awm gpu resume [NODE]
```

A pause unloads the models, stops the inference processes and lasts until
you resume the worker or the `--for` time ends, across restarts. Pausing the
local worker goes through its control socket and works while the server is
unreachable.

The published slop thresholds come from text written before recent models,
which detectors catch less often. `awm calibrate slop DIR` scores the
human-written documents (`.txt`, `.md`, `.tex`) under `DIR` and prints
thresholds that flag at most 1 % of them (`--fpr` sets another rate), as a
`[gpu.slop_thresholds]` table for the GPU worker configuration. It needs at
least 100 documents for 1 %. See [docs/metrics.md](docs/metrics.md).

## Building

```sh
nix build .#awm          # server, gateway, CLI and MCP server
nix build .#awm-worker   # CPU worker
nix flake check          # formatting, clippy, tests and, on x86_64, a VM test
```

The VM test starts three virtual machines over WireGuard, submits jobs while
the worker is paused, reboots the machines in shuffled order and by power
loss, and checks that every job completes exactly once.

For development, `nix develop` provides the Rust toolchain, `protoc`,
llama.cpp and pandoc:

```sh
nix develop -c cargo build --workspace
nix develop -c cargo test --workspace --features awm-worker/link
```

## Licensing

The code is licensed under either of the
[Apache License, Version 2.0](LICENSE-APACHE) or the
[MIT License](LICENSE-MIT), at your option. [NOTICE](NOTICE) credits the
third-party code and data that the project ports or includes.

Some inputs are not part of this project and come with their own terms:

- **ASD-STE100.** The specification is not included. Supply your own copy of
  the specification PDF; the dictionary and the rule titles are read from it
  at run time.
- **DeepReviewer.** The model weights are gated on Hugging Face; request
  access and accept the model license before you enable paper reviews. The
  license allows non-commercial research use only and requires that output is
  labelled as AI-generated, so every review result carries that label. The
  reviewer prompts are not included either: the GPU worker downloads them from
  the upstream repository at a pinned commit and checks their hash.
- **Other models.** Binoculars uses Falcon-7B and Falcon-7B-Instruct, and the
  classifier is desklib's AI text detector. The GPU worker downloads them from
  Hugging Face at pinned revisions; their licenses apply.
