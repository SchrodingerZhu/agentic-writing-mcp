# Three nodes over WireGuard: the server, a CPU worker, and a client host
# with the gateway. ASD-STE100 jobs are submitted through the gateway while
# the worker is paused; the pause must survive a reboot of the worker. Then
# every node is rebooted in shuffled order, twice (gracefully, then by power
# loss), while jobs are queued and running. Every job must complete exactly
# once.
self:
{ hostPkgs, lib, ... }:

let
  keys = import ./wireguard-keys.nix;
  stePdf = hostPkgs.callPackage ./ste-fixture.nix { };
  clusterToken = hostPkgs.writeText "cluster-token" "0123456789abcdef0123456789abcdef";

  serverIp = "10.42.0.1";
  serverPort = 7400;
  serverAddress = "${serverIp}:${toString serverPort}";
  wgIps = {
    server = serverIp;
    worker = "10.42.0.2";
    client = "10.42.0.3";
  };

  # The lease is short so that jobs of a lost worker are requeued quickly.
  leaseSecs = 10;

  # Texts for the jobs, each distinct so that no job is served from the cache
  # or shares the execution of another, and long enough to keep the worker
  # busy for a while.
  texts = hostPkgs.runCommand "ste-texts" { } ''
    mkdir $out
    for job in $(seq 1 10); do
      awk -v job=$job 'BEGIN {
        for (n = 1; n <= 2000; n++)
          printf "Flurb the zorch %d of set %d. The glim is bright.\n\n", n, job
      }' > $out/text-$job.txt
    done
  '';

  node =
    name: peers: extra:
    { nodes, ... }:
    {
      imports = [
        self.nixosModules.default
        extra
      ];
      virtualisation.memorySize = 2048;
      services.agentic-writing = {
        clusterTokenFile = clusterToken;
        adminUsers = [ "alice" ];
        wireguard = {
          enable = true;
          address = "${wgIps.${name}}/24";
          privateKeyFile = hostPkgs.writeText "wg-${name}.key" keys.${name}.privateKey;
          peers = map (peer: {
            name = peer;
            inherit (keys.${peer}) publicKey;
            endpoint = "${nodes.${peer}.networking.primaryIPAddress}:51871";
            allowedIPs = [ "${wgIps.${peer}}/32" ];
          }) peers;
        };
      };
      environment.systemPackages = with hostPkgs; [
        netcat
        socat
      ];
    };
in
{
  name = "agentic-writing-cluster";

  nodes = {
    server = node "server" [ "worker" "client" ] {
      services.agentic-writing.server = {
        enable = true;
        listen = serverAddress;
        steSpecFile = stePdf;
        settings = {
          jobs = {
            lease_secs = leaseSecs;
            heartbeat_secs = 2;
          };
          result_cache = {
            memory = "32MiB";
            disk = "128MiB";
          };
        };
      };
    };

    worker = node "worker" [ "server" ] {
      services.agentic-writing.worker.cpu = {
        enable = true;
        inherit serverAddress;
        nodeName = "worker";
        # One job at a time, so that some jobs wait while another runs.
        slots.ste = 1;
        settings.max_backoff_secs = 5;
      };
    };

    client = node "client" [ "server" ] {
      services.agentic-writing = {
        gateway = {
          enable = true;
          inherit serverAddress;
        };
        # Codex only, which is registered even though it is not installed;
        # registering with Claude Code needs its CLI.
        mcp = {
          users = [ "alice" ];
          client = "codex";
        };
      };
      users.users = {
        alice.isNormalUser = true;
        bob.isNormalUser = true;
      };
    };
  };

  testScript = ''
    import json
    import random
    import time

    units = {
        server: "agentic-writing-server.service",
        worker: "agentic-writing-worker-cpu.service",
        client: "agentic-writing-gateway.service",
    }
    sockets = {
        server: "/run/agentic-writing/client.sock",
        worker: "/run/agentic-writing/worker-cpu.sock",
        client: "/run/agentic-writing/client.sock",
    }
    control_socket = sockets[worker]


    def wait_up(machine):
        machine.wait_for_unit("multi-user.target")
        machine.wait_for_unit(units[machine])
        machine.wait_until_succeeds(f"test -S {sockets[machine]}", timeout=60)


    def control(request):
        """Sends one request to the worker's control socket."""
        out = worker.succeed(
            f"echo '{json.dumps(request)}' | socat -t 10 - UNIX-CONNECT:{control_socket}"
        )
        response = json.loads(out)
        assert "status" in response, response
        return response["status"]


    def worker_status():
        return control({"request": "status"})


    def awm(args):
        return client.succeed(f"runuser -u alice -- awm {args}")


    def submit(job):
        return json.loads(awm(f"submit ste ${texts}/text-{job}.txt --json"))["id"]


    def show(job_id):
        return json.loads(awm(f"job show {job_id} --json"))


    def states(ids):
        return {job_id: show(job_id)["state"]["status"] for job_id in ids}


    def wait_connected():
        retry(lambda _: worker_status()["connected"], timeout_seconds=120)
        # The gateway reaches the server again.
        retry(lambda _: client.execute("runuser -u alice -- awm jobs --json")[0] == 0, timeout_seconds=120)


    def reboot(machine, power_loss):
        if power_loss:
            machine.crash()
        else:
            machine.shutdown()
        machine.start()
        wait_up(machine)


    def shuffled_reboots(rng, power_loss):
        order = [server, worker, client]
        rng.shuffle(order)
        for machine in order:
            with subtest(f"reboot {machine.name} ({'power loss' if power_loss else 'graceful'})"):
                reboot(machine, power_loss)
        wait_connected()


    start_all()
    for machine in units:
        wait_up(machine)

    with subtest("WireGuard and firewall"):
        server_lan = server.succeed("ip -4 -o addr show dev eth1 | awk '{print $4}' | cut -d/ -f1").strip()
        for machine in (worker, client):
            machine.wait_until_succeeds("ping -c 1 -W 1 ${serverIp}", timeout=60)
            # The server port is open on the WireGuard interface only.
            machine.succeed("nc -z -w 5 ${serverIp} ${toString serverPort}")
            machine.fail(f"nc -z -w 5 {server_lan} ${toString serverPort}")

    with subtest("directories, credentials and sockets"):
        client.succeed("[ $(stat -c %a /run/agentic-writing/client.sock) = 666 ]")
        server.succeed("[ $(stat -c %U:%a /run/agentic-writing/ste-spec.pdf) = agentic-writing:400 ]")
        server.succeed("grep -q '^Signature: 8a477f597d28d172789f06886806bc55$' /var/cache/agentic-writing/CACHEDIR.TAG")
        worker.succeed("[ $(stat -c %U:%a /var/lib/agentic-writing) = agentic-writing:750 ]")

    with subtest("the worker connects"):
        wait_connected()

    rng = random.Random(1)
    ids = []

    with subtest("a pause survives a reboot of the worker"):
        status = control({"request": "apply", "action": {"action": "pause", "until": None, "now": False}})
        assert status["state"] == {"state": "paused", "until": None}, status
        ids += [submit(job) for job in range(1, 7)]
        reboot(worker, power_loss=False)
        wait_connected()
        assert worker_status()["state"] == {"state": "paused", "until": None}
        # Several heartbeats pass, and the paused worker receives no job.
        time.sleep(3 * ${toString leaseSecs})
        assert set(states(ids).values()) == {"queued"}, states(ids)

    with subtest("reboots while jobs are queued and running"):
        status = control({"request": "apply", "action": {"action": "resume"}})
        assert status["state"] == {"state": "online"}, status
        retry(lambda _: "running" in states(ids).values() or "completed" in states(ids).values(), timeout_seconds=120)
        shuffled_reboots(rng, power_loss=False)
        ids += [submit(job) for job in range(7, 11)]
        shuffled_reboots(rng, power_loss=True)

    with subtest("every job completes exactly once"):
        def all_completed(_):
            current = states(ids)
            assert not set(current.values()) & {"failed", "cancelled"}, current
            return set(current.values()) == {"completed"}

        retry(all_completed, timeout_seconds=900)
        final = {job_id: show(job_id) for job_id in ids}
        for job_id, job in final.items():
            assert job["state"] == {"status": "completed", "cached": False}, job
            assert job["result"]["kind"] == "ste", job
        listed = [job["id"] for job in json.loads(awm("jobs --json"))]
        assert sorted(listed) == sorted(ids), listed
        # A requeued attempt that still runs somewhere would change a job
        # again within a lease.
        time.sleep(2 * ${toString leaseSecs})
        assert {job_id: show(job_id) for job_id in ids} == final
        assert worker_status()["state"] == {"state": "online"}

    with subtest("MCP registration at login, for listed users only"):
        client.succeed("loginctl enable-linger alice bob")
        client.wait_until_succeeds("test -e /home/alice/.codex/config.toml", timeout=60)
        client.succeed(
            "grep -qx 'command = \"/run/current-system/sw/bin/awm\"' /home/alice/.codex/config.toml"
        )
        client.succeed(
            "runuser -u alice -- awm mcp install --client codex"
            " --command /run/current-system/sw/bin/awm --check"
        )
        client.wait_until_succeeds(
            "systemctl --user -M bob@ show -P ConditionResult agentic-writing-mcp-install.service | grep -qx no",
            timeout=60,
        )
        client.fail("test -e /home/bob/.codex/config.toml")
  '';
}
