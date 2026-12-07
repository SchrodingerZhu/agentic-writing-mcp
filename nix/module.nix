# NixOS module of agentic-writing-mcp. `self` is this flake.
self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  inherit (lib)
    literalExpression
    mkEnableOption
    mkIf
    mkMerge
    mkOption
    optional
    optionalAttrs
    optionals
    types
    ;

  cfg = config.services.agentic-writing;
  tomlFormat = pkgs.formats.toml { };
  flakePackages = self.packages.${pkgs.stdenv.hostPlatform.system};

  user = "agentic-writing";
  group = "agentic-writing";
  stateDir = "/var/lib/agentic-writing";
  cacheDir = "/var/cache/agentic-writing";
  runtimeDir = "/run/agentic-writing";
  clientSocket = "${runtimeDir}/client.sock";

  unitNames = {
    server = "agentic-writing-server";
    gateway = "agentic-writing-gateway";
    worker-cpu = "agentic-writing-worker-cpu";
    worker-gpu = "agentic-writing-worker-gpu";
  };

  # Where systemd places the credential `name` of `unit`.
  credential = unit: name: "/run/credentials/${unit}.service/${name}";

  # The URL that workers and gateways connect to.
  serverUrl = address: "http://${address}";

  # Keys without a value are left out, so that the programs use their defaults.
  renderConfig =
    name: base: settings:
    tomlFormat.generate name (
      lib.recursiveUpdate (lib.filterAttrsRecursive (_: v: v != null) base) settings
    );

  serverPort = lib.toInt (lib.last (lib.splitString ":" cfg.server.listen));

  # The specification PDF exceeds the size limit of systemd credentials, so the
  # server unit copies it to a file that only the service user can read.
  steSpecCopy = "${runtimeDir}/ste-spec.pdf";

  serverConfig = renderConfig "server.toml" {
    inherit (cfg.server) listen;
    client_socket = clientSocket;
    state_dir = stateDir;
    cache_dir = cacheDir;
    cluster_token_file = credential unitNames.server "cluster-token";
    admins = cfg.adminUsers;
    artifacts = optionalAttrs (cfg.server.steSpecFile != null) { ste_dictionary = steSpecCopy; };
  } cfg.server.settings;

  gatewayConfig = renderConfig "gateway.toml" {
    server = serverUrl cfg.gateway.serverAddress;
    client_socket = clientSocket;
    cluster_token_file = credential unitNames.gateway "cluster-token";
  } cfg.gateway.settings;

  workerBase = unit: worker: {
    server = serverUrl worker.serverAddress;
    cluster_token_file = credential unit "cluster-token";
    node = worker.nodeName;
    state_dir = stateDir;
    cache_dir = cacheDir;
  };

  cpuWorkerConfig = renderConfig "worker-cpu.toml" (
    workerBase unitNames.worker-cpu cfg.worker.cpu
    // {
      slots = {
        inherit (cfg.worker.cpu.slots) slop;
      }
      // optionalAttrs (cfg.worker.cpu.slots.ste != null) { inherit (cfg.worker.cpu.slots) ste; };
    }
  ) cfg.worker.cpu.settings;

  gpuWorkerConfig = renderConfig "worker-gpu.toml" (
    workerBase unitNames.worker-gpu cfg.worker.gpu
    // {
      gpu = {
        inherit (cfg.worker.gpu) backend;
        memory_budget = cfg.worker.gpu.memoryBudget;
        hf_token_file =
          if cfg.worker.gpu.hfTokenFile != null then credential unitNames.worker-gpu "hf-token" else null;
      };
    }
  ) cfg.worker.gpu.settings;

  wireguardTarget = "wireguard-${cfg.wireguard.interface}.target";

  # Sandboxing shared by every unit. The units share the state, cache and
  # runtime directories, so the runtime directory survives the stop of any
  # one of them.
  commonUnit = {
    wants = [ "network-online.target" ];
    after = [
      "network-online.target"
    ]
    ++ optional (cfg.wireguard.enable && !config.networking.wireguard.useNetworkd) wireguardTarget;
    wantedBy = [ "multi-user.target" ];
    startLimitIntervalSec = 0;
    serviceConfig = {
      User = user;
      Group = group;
      Restart = "always";
      RestartSec = 2;

      StateDirectory = "agentic-writing";
      StateDirectoryMode = "0750";
      CacheDirectory = "agentic-writing";
      CacheDirectoryMode = "0750";
      RuntimeDirectory = "agentic-writing";
      RuntimeDirectoryMode = "0755";
      RuntimeDirectoryPreserve = true;
      UMask = "0027";

      CapabilityBoundingSet = "";
      LockPersonality = true;
      NoNewPrivileges = true;
      PrivateDevices = true;
      PrivateTmp = true;
      ProtectClock = true;
      ProtectControlGroups = true;
      ProtectHome = true;
      ProtectHostname = true;
      ProtectKernelLogs = true;
      ProtectKernelModules = true;
      ProtectKernelTunables = true;
      ProtectProc = "invisible";
      ProtectSystem = "strict";
      RestrictAddressFamilies = [
        "AF_UNIX"
        "AF_INET"
        "AF_INET6"
        "AF_NETLINK"
      ];
      RestrictNamespaces = true;
      RestrictRealtime = true;
      RestrictSUIDSGID = true;
      SystemCallArchitectures = "native";
      SystemCallErrorNumber = "EPERM";
      SystemCallFilter = [
        "@system-service"
        "~@privileged"
      ];
    };
  };

  # Secret files are passed as strings, so that they never enter the store.
  tokenCredential = "cluster-token:${toString cfg.clusterTokenFile}";

  workerUnit =
    role: configFile:
    lib.recursiveUpdate commonUnit {
      description = "agentic-writing ${role} worker";
      serviceConfig = {
        ExecStart = "${lib.getExe' cfg.workerPackage "awm-worker"} --role ${role} --config ${configFile}";
        LoadCredential = [ tokenCredential ];
      };
    };

  # Device access of the GPU worker per backend.
  gpuDevices = {
    rocm = [
      "/dev/kfd rw"
      "char-drm rw"
    ];
    vulkan = [ "char-drm rw" ];
    cuda = [
      "char-drm rw"
      "char-nvidia-frontend rw"
      "char-nvidia-uvm rw"
      "char-nvidia-caps rw"
    ];
  };

  # Admins of this host need the service group to reach the workers' control
  # sockets.
  localAdmins = lib.filter (
    entry:
    let
      parts = lib.splitString "@" entry;
    in
    lib.length parts == 1 || lib.last parts == config.networking.hostName
  ) cfg.adminUsers;

  mcpInstall = pkgs.writeShellScript "agentic-writing-mcp-install" ''
    # User services start with a fixed PATH and without $SHELL. Search the
    # system and per-user profiles, then whatever the login shell adds, so
    # that the coding agents installed for this user are found.
    PATH="/run/wrappers/bin:/etc/profiles/per-user/$USER/bin:$HOME/.nix-profile/bin:/run/current-system/sw/bin:$PATH"
    shell=$(${pkgs.getent}/bin/getent passwd "$USER" | cut -d: -f7)
    if [ -n "$shell" ] && login_path=$("$shell" -l -c 'printf %s "$PATH"' 2>/dev/null); then
      PATH="$login_path:$PATH"
    fi
    # Register the wrapper on the system path, which stays valid across
    # upgrades and puts the programs that `awm` needs on its PATH.
    exec ${lib.getExe cfg.package} mcp install --client ${cfg.mcp.client} \
      --command /run/current-system/sw/bin/awm
  '';

  settingsOption =
    file:
    mkOption {
      type = tomlFormat.type;
      default = { };
      description = ''
        Settings merged into {file}`${file}`; see the configuration structs
        in `awm-core` for the keys. Values here override the ones that the
        module sets.
      '';
    };

  serverAddressOption = mkOption {
    type = types.nullOr types.str;
    default = if cfg.server.enable then cfg.server.listen else null;
    defaultText = literalExpression "if server.enable then server.listen else null";
    example = "10.0.0.1:7400";
    description = "Address and port of the server.";
  };

  nodeNameOption = mkOption {
    type = types.nullOr types.str;
    default = null;
    description = "Node name reported to the server; the host name when null.";
  };

  anyEnabled =
    cfg.server.enable
    || cfg.gateway.enable
    || cfg.worker.cpu.enable
    || cfg.worker.gpu.enable
    || cfg.mcp.users != [ ];
  anyService =
    cfg.server.enable || cfg.gateway.enable || cfg.worker.cpu.enable || cfg.worker.gpu.enable;
in
{
  options.services.agentic-writing = {
    package = mkOption {
      type = types.package;
      default = flakePackages.awm;
      defaultText = literalExpression "agentic-writing-mcp.packages.\${system}.awm";
      description = "Package with `awm`: the server, gateway, CLI and MCP server.";
    };

    workerPackage = mkOption {
      type = types.package;
      default =
        if cfg.worker.gpu.enable then
          flakePackages."awm-worker-${cfg.worker.gpu.backend}"
        else
          flakePackages.awm-worker;
      defaultText = literalExpression ''
        if worker.gpu.enable
        then agentic-writing-mcp.packages.''${system}."awm-worker-''${worker.gpu.backend}"
        else agentic-writing-mcp.packages.''${system}.awm-worker
      '';
      description = "Package with `awm-worker`, used by both workers.";
    };

    clusterTokenFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = "/run/secrets/agentic-writing/cluster.token";
      description = ''
        File with the token that workers and gateways present to the server.
        The services read it as a systemd credential; it should be readable
        by root only.
      '';
    };

    adminUsers = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [
        "alice"
        "bob@laptop"
      ];
      description = ''
        Users allowed to pause, resume and drain workers, and to see and
        cancel every user's jobs: `user` for that user on any host, or
        `user@host`. Admins of this host join the `agentic-writing` group,
        which gives access to the local workers' control sockets.
      '';
    };

    wireguard = {
      enable = mkEnableOption "the WireGuard network between the nodes";

      interface = mkOption {
        type = types.str;
        default = "wg-awm";
        description = "Name of the WireGuard interface.";
      };

      address = mkOption {
        type = types.str;
        example = "10.0.0.1/24";
        description = "Address of this node on the WireGuard network, with prefix length.";
      };

      listenPort = mkOption {
        type = types.port;
        default = 51871;
        description = "UDP port of the WireGuard interface.";
      };

      privateKeyFile = mkOption {
        type = types.path;
        description = "File with the WireGuard private key of this node.";
      };

      peers = mkOption {
        default = [ ];
        description = "The other nodes.";
        type = types.listOf (
          types.submodule {
            options = {
              name = mkOption {
                type = types.str;
                description = "Name of the peer, used in the names of its systemd units.";
              };
              publicKey = mkOption {
                type = types.str;
                description = "WireGuard public key of the peer.";
              };
              endpoint = mkOption {
                type = types.nullOr types.str;
                default = null;
                example = "192.0.2.1:51871";
                description = "Address and port at which the peer is reached.";
              };
              allowedIPs = mkOption {
                type = types.listOf types.str;
                example = [ "10.0.0.2/32" ];
                description = "Addresses that the peer may use on the WireGuard network.";
              };
              persistentKeepalive = mkOption {
                type = types.nullOr types.ints.positive;
                default = 25;
                description = "Seconds between keepalive packets; null disables them.";
              };
            };
          }
        );
      };

      openFirewall = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Open the WireGuard port on every interface and, when the server is
          enabled, its TCP port on the WireGuard interface only.
        '';
      };
    };

    server = {
      enable = mkEnableOption "the job server";

      listen = mkOption {
        type = types.str;
        example = "10.0.0.1:7400";
        description = ''
          Address and port on which the server accepts workers and gateways.
          The address need not exist when the server starts.
        '';
      };

      steSpecFile = mkOption {
        type = types.nullOr types.path;
        default = null;
        description = ''
          Your copy of the ASD-STE100 specification (PDF). The server reads
          the dictionary and the rules from it and sends it to the workers.
        '';
      };

      settings = settingsOption "server.toml";
    };

    gateway = {
      enable = mkEnableOption "the gateway, which serves the client socket on a host without the server";
      serverAddress = serverAddressOption;
      settings = settingsOption "gateway.toml";
    };

    worker.cpu = {
      enable = mkEnableOption "the CPU worker, which runs ASD-STE100 checks and slop scores";
      serverAddress = serverAddressOption;
      nodeName = nodeNameOption;
      slots = {
        ste = mkOption {
          type = types.nullOr types.ints.positive;
          default = null;
          description = "Concurrent ASD-STE100 checks; the program default when null.";
        };
        slop = mkOption {
          type = types.ints.positive;
          default = 1;
          description = "Concurrent slop scores.";
        };
      };
      settings = settingsOption "worker-cpu.toml";
    };

    worker.gpu = {
      enable = mkEnableOption "the GPU worker, which runs paper reviews";
      backend = mkOption {
        type = types.enum [
          "rocm"
          "vulkan"
          "cuda"
        ];
        description = "The llama.cpp backend; it selects the default worker package.";
      };
      serverAddress = serverAddressOption;
      nodeName = nodeNameOption;
      hfTokenFile = mkOption {
        type = types.nullOr types.path;
        default = null;
        description = "File with a Hugging Face token, for downloading gated models.";
      };
      memoryBudget = mkOption {
        type = types.nullOr (types.either types.ints.unsigned types.str);
        default = null;
        example = "56GiB";
        description = ''
          Memory that loaded models may use, in bytes or with a unit such as
          `GiB`; what the device reports when null.
        '';
      };
      settings = settingsOption "worker-gpu.toml";
    };

    mcp = {
      users = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = ''
          Users for whom `awm mcp install` runs at login, which registers the
          MCP server with their coding agents.
        '';
      };
      client = mkOption {
        type = types.enum [
          "antigravity"
          "claude"
          "codex"
          "all"
        ];
        default = "all";
        description = ''
          Coding agents to register the MCP server with. `all` registers
          with each agent that the user has installed. A single agent is
          always registered: Antigravity and Codex even before they are
          installed, and Claude Code fails the login service when `claude`
          is not on the user's PATH.
        '';
      };
    };
  };

  config = mkMerge [
    (mkIf anyEnabled {
      environment.systemPackages = [ cfg.package ];
    })

    (mkIf anyService {
      assertions = [
        {
          assertion = cfg.clusterTokenFile != null;
          message = "services.agentic-writing.clusterTokenFile must be set.";
        }
        {
          assertion = !(cfg.server.enable && cfg.gateway.enable);
          message = "services.agentic-writing: the server and the gateway both serve the client socket; enable only one.";
        }
      ]
      ++
        map
          (path: {
            assertion =
              let
                component = lib.getAttrFromPath path cfg;
              in
              component.enable -> component.serverAddress != null;
            message = "services.agentic-writing.${lib.concatStringsSep "." path}.serverAddress must be set.";
          })
          [
            [ "gateway" ]
            [
              "worker"
              "cpu"
            ]
            [
              "worker"
              "gpu"
            ]
          ];

      users.users.${user} = {
        isSystemUser = true;
        inherit group;
        home = stateDir;
      };
      users.groups.${group}.members = localAdmins;

      systemd.tmpfiles.settings."10-agentic-writing" = {
        ${cacheDir}.d = {
          inherit user group;
          mode = "0750";
        };
        "${cacheDir}/CACHEDIR.TAG".f = {
          inherit user group;
          mode = "0444";
          argument = "Signature: 8a477f597d28d172789f06886806bc55\n# This directory holds downloaded models and cached results of agentic-writing-mcp.\n";
        };
      };
    })

    (mkIf cfg.server.enable {
      systemd.services.${unitNames.server} = lib.recursiveUpdate commonUnit {
        description = "agentic-writing job server";
        environment.RUST_LOG = lib.mkDefault "info";
        serviceConfig = {
          ExecStartPre = optionals (cfg.server.steSpecFile != null) [
            "+${pkgs.coreutils}/bin/install -m 0400 -o ${user} -g ${group} ${toString cfg.server.steSpecFile} ${steSpecCopy}"
          ];
          ExecStart = "${lib.getExe cfg.package} server --config ${serverConfig}";
          LoadCredential = [ tokenCredential ];
        };
      };
    })

    (mkIf cfg.gateway.enable {
      systemd.services.${unitNames.gateway} = lib.recursiveUpdate commonUnit {
        description = "agentic-writing gateway";
        environment.RUST_LOG = lib.mkDefault "info";
        serviceConfig = {
          ExecStart = "${lib.getExe cfg.package} gateway --config ${gatewayConfig}";
          LoadCredential = [ tokenCredential ];
          MemoryDenyWriteExecute = true;
        };
      };
    })

    (mkIf cfg.worker.cpu.enable {
      systemd.services.${unitNames.worker-cpu} = lib.recursiveUpdate (workerUnit "cpu" cpuWorkerConfig) {
        serviceConfig.MemoryDenyWriteExecute = true;
      };
    })

    (mkIf cfg.worker.gpu.enable {
      systemd.services.${unitNames.worker-gpu} = lib.recursiveUpdate (workerUnit "gpu" gpuWorkerConfig) {
        serviceConfig = {
          LoadCredential = [
            tokenCredential
          ]
          ++ optional (cfg.worker.gpu.hfTokenFile != null) "hf-token:${toString cfg.worker.gpu.hfTokenFile}";
          PrivateDevices = false;
          DevicePolicy = "closed";
          DeviceAllow = gpuDevices.${cfg.worker.gpu.backend};
          SupplementaryGroups = [
            "video"
            "render"
          ];
        };
      };
    })

    (mkIf cfg.wireguard.enable {
      networking.wireguard.interfaces.${cfg.wireguard.interface} = {
        ips = [ cfg.wireguard.address ];
        inherit (cfg.wireguard) listenPort;
        privateKeyFile = toString cfg.wireguard.privateKeyFile;
        peers = map (peer: {
          inherit (peer)
            name
            publicKey
            endpoint
            allowedIPs
            persistentKeepalive
            ;
        }) cfg.wireguard.peers;
      };

      networking.firewall = mkIf cfg.wireguard.openFirewall {
        allowedUDPPorts = [ cfg.wireguard.listenPort ];
        interfaces.${cfg.wireguard.interface}.allowedTCPPorts = optional cfg.server.enable serverPort;
      };
    })

    (mkIf (cfg.mcp.users != [ ]) {
      systemd.user.services.agentic-writing-mcp-install = {
        description = "Register the agentic-writing MCP server with coding agents";
        wantedBy = [ "default.target" ];
        unitConfig.ConditionUser = map (name: "|${name}") cfg.mcp.users;
        serviceConfig = {
          Type = "oneshot";
          ExecStart = mcpInstall;
        };
      };
    })
  ];
}
