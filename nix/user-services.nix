# systemd user units of the workers, for hosts without NixOS. Install the
# package into a profile and enable the units from
# `~/.nix-profile/share/systemd/user`; each reads its configuration from
# `~/.config/agentic-writing/worker-<role>.toml`.
{
  runCommand,
  cpuWorker,
  gpuWorker,
}:

let
  unit =
    {
      role,
      description,
      worker,
    }:
    ''
      [Unit]
      Description=${description}
      StartLimitIntervalSec=0

      [Service]
      ExecStart=${worker}/bin/awm-worker --role ${role} --config %h/.config/agentic-writing/worker-${role}.toml
      Restart=always
      RestartSec=2
      StateDirectory=agentic-writing
      CacheDirectory=agentic-writing
      RuntimeDirectory=agentic-writing
      # Both workers share the runtime directory.
      RuntimeDirectoryPreserve=yes

      [Install]
      WantedBy=default.target
    '';
in
runCommand "agentic-writing-user-services"
  {
    cpu = unit {
      role = "cpu";
      description = "agentic-writing-mcp worker for STE checks";
      worker = cpuWorker;
    };
    gpu = unit {
      role = "gpu";
      description = "agentic-writing-mcp worker for slop scoring and paper reviews";
      worker = gpuWorker;
    };
    passAsFile = [
      "cpu"
      "gpu"
    ];
  }
  ''
    units=$out/share/systemd/user
    mkdir -p $units
    cp $cpuPath $units/agentic-writing-worker-cpu.service
    cp $gpuPath $units/agentic-writing-worker-gpu.service
  ''
