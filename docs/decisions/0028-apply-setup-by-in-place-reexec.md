# Apply Linux setup to a running vosu by an in-place re-exec

- Status: Accepted (vosu 2.0)
- Date: 2026-12-20

## Context

`vosu --setup` grants the executable Linux file capabilities
(`CAP_SYS_PTRACE`, plus `CAP_BPF`, `CAP_PERFMON` and `CAP_SYS_RESOURCE` where
eBPF works). The kernel applies file capabilities only at `execve`, so a
daemon that is already running keeps an empty effective set: memory reads
fail and the dashboard shows **Memory reading permission needed** until the
user quits and restarts vosu. Linux cannot raise another process's, or a
running process's own, permitted set: `capset` adds nothing beyond the
permitted set, and changing another process's set is not possible.

Options considered:

1. **Re-exec in place.** After setup, the daemon performs its ordinary
   orderly shutdown, keeping its listening sockets open, then `execve`s
   `/proc/self/exe` with its original arguments.
2. **A privileged memory helper.** The running daemon starts the newly
   capable executable as a helper and reads game memory through it over a
   pipe. Every read on the capture path (the stable and lazer readers chase
   tens of pointers per tick, the precise feed every few milliseconds) would
   pay a context-switch round trip, the helper would also have to own the
   eBPF backend, and in-process plugins read memory through `vosu-sys`
   directly, so the hop would have to sit under that boundary. This
   restructures the hot path to avoid a one-time restart.
3. **Pass `/proc/<pid>/mem` descriptors.** A capable helper opens the game's
   memory file and passes the descriptor to the daemon. The access check is
   made at open, so this works for reads, but it replaces the
   `process_vm_readv` backend with page-bounced `pread`, needs a helper run
   per discovered process, and does nothing for eBPF.
4. **Reuse the updater's handoff.** The updater replaces the binary through a
   transaction record and a helper, then starts a *new* process that must
   bind the ports the old one released. Setup changes only an extended
   attribute: there is nothing to swap or roll back, and a new process would
   change the process ID and leave a window in which connections are refused.

## Decision

Re-exec in place (option 1).

- **Decision.** The daemon reads its own state: `CapEff`, `CapBnd` and
  `NoNewPrivs` from `/proc/self/status`, the executable's
  `security.capability`, and whether the executable's mount is `nosuid`. It
  restarts only when the exec would add capabilities and include
  `CAP_SYS_PTRACE`; it reports `no_new_privs`, `nosuid` and a bounding set
  without `CAP_SYS_PTRACE` as blockers instead, because no restart could gain
  the grant. A restart is claimed at most once and never while the daemon is
  already stopping (quit or an update).
- **Hand-off.** Before the shutdown begins, the daemon duplicates every bound
  HTTP listener. The kernel keeps completing connections into those
  backlogs while the next image starts, so a client connecting during the
  restart waits instead of being refused. `VOSU_REEXEC=<pid>;<n>;<fd>@<addr>,…`
  names the descriptors; the process ID binds it to this exact process (a
  child inherits the variable and ignores it). The next image adopts each
  descriptor once, checks that it is a listening socket bound to the named
  address, restores close-on-exec, and lets the bind for that exact address
  claim it; an unclaimed one is closed. The duplicates are close-on-exec
  until the moment of the exec, so no child spawned during the shutdown
  inherits them.
- **What restarts.** Everything the orderly shutdown stops: plugins (which
  the next image starts again), the tray, the WebSocket hubs (clients get a
  `1001` close and reconnect), discovery. Persistent state is already on
  disk. The process ID, its service manager's main-PID tracking, stdio and
  the listening sockets survive. The restarted image skips the second-launch
  probe and does not open the dashboard again.
- **Triggers.** Setup changes the executable in several `setcap` steps
  (maximum set, probe, narrowed set), so the daemon never reacts to the
  attribute change itself; it is told after setup finished:
  - `vosu --setup`, run by the user, asks the running daemon over
    `control.sock`, a Unix socket beside `broker.json` in the user's private
    runtime directory. It accepts one bounded line from the same user ID
    (`SO_PEERCRED`), `status` or `apply-capabilities`, and answers one JSON
    line. The CLI then waits for the same process ID to report the next
    generation and prints the result.
  - The dashboard banner's **Grant permission** posts
    `POST /api/setup/capabilities` (dashboard listener, CSRF). The daemon runs
    the same setup transaction with its output captured (polkit shows the
    graphical prompt), answers, and begins the restart only after the answer
    is delivered. The page polls until the restarted daemon reports no
    warning, then reloads for the new page context.
- **Failure.** If the exec itself fails after the shutdown, vosu exits with
  an error naming the cause; a service manager's `Restart=on-failure`
  restarts it, otherwise the user starts it again.

Windows is unchanged: it has no file capabilities, no control socket and no
setup route.

## Consequences

Granting permission no longer needs a manual restart, from the terminal or
the dashboard. The restart is still a restart inside one process: plugins
are recreated, overlays reconnect within the restart time (a debug build on
a development machine completes the round trip in well under a second in
`daemon_smoke`), and dashboard pages reload. Setup's narrowing policy holds
because the daemon only execs after setup finished. The control socket is a
second local endpoint, limited to the user's runtime directory, the same
user ID, and two fixed requests. The capability decision is injectable, so
the re-exec and hand-off are tested against the real executable with a fake
grant (`VOSU_TEST_CAPABILITIES`, debug test-harness builds only), since CI
cannot grant capabilities.
