#!/usr/bin/env python3
"""Linux headless vosu cold-process / warm-filesystem lifecycle measurement."""

import argparse
import errno
import hashlib
import http.client
import json
import math
import os
import platform
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

LINUX_PATH = "/usr/bin:/bin"
EXPECTED = {
    "vosu.osu", "vosu.adapter.upstream", "vosu.adapter.gosumemory",
    "vosu.adapter.streamcompanion", "vosu.dashboard", "vosu.overlayhost",
    "vosu.toolhost",
}
READY = "Daemon startup complete initial_discovery_ok=true"
BACKENDS = {"eBPF", "CN_PROC", "polling"}
DEFAULT_PORTS = {24050, 24051}
MAX_RESPONSE = 1024 * 1024
MODE = "linux-headless/cold-process/warm-filesystem"
MANAGED_UPDATES = "vosu is managed by your package manager; update it there"


def require_no_game():
    result = subprocess.run(
        ["pgrep", "-f", "osu!"], env={"PATH": LINUX_PATH},
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=2,
    )
    if result.returncode == 0:
        raise RuntimeError("osu! process present; defer lifecycle timing")
    if result.returncode != 1:
        raise RuntimeError(f"pgrep failed: {result.stderr.strip()}")


def command_env(root):
    env = {"PATH": LINUX_PATH, "LANG": "C", "LC_ALL": "C", "TZ": "UTC",
           "VOSU_PROCESS_EVENTS": "auto"}
    for name, directory in {
        "HOME": "home", "XDG_CONFIG_HOME": "config", "XDG_DATA_HOME": "data",
        "XDG_CACHE_HOME": "cache", "XDG_STATE_HOME": "state", "XDG_RUNTIME_DIR": "runtime",
        "XDG_CONFIG_DIRS": "system-config", "XDG_DATA_DIRS": "system-data",
        "TMPDIR": "tmp",
    }.items():
        path = root / directory
        path.mkdir(mode=0o700)
        env[name] = str(path)
    return env


def seed_config(root):
    # The installed artifact's semver selects the release or prerelease root.
    # Both are private and have identical explicit bindings and startup policy.
    config = """DEBUG_LOG = false
ENABLE_AUTOUPDATE = false
ENABLE_DASHBOARD = true
OPEN_DASHBOARD_ON_STARTUP = false
START_AT_LOGIN = false
API_V1_SUBSCRIPTION_DEBOUNCE = 1.0
SERVER_IP = "127.0.0.1"
SERVER_PORT = 0.0
DASHBOARD_IP = "127.0.0.1"
DASHBOARD_PORT = 0.0
ALLOWED_IPS = "127.0.0.1,localhost,absolute"
DEV_TOOL_ORIGINS = []
MAX_PACKAGE_MIB = 512
"""
    for path in (root / "config/vosu", root / "config/vosu/prerelease"):
        path.mkdir()
        (path / "vosu.toml").write_text(config, encoding="utf-8")


def file_capabilities(binary):
    try:
        return os.getxattr(binary, "security.capability").hex()
    except OSError as exc:
        if exc.errno in (errno.ENODATA, errno.ENOTSUP):
            return None
        raise


def check_executable(binary):
    meta = binary.stat()
    if not binary.is_file() or not os.access(binary, os.X_OK) or meta.st_mode & 0o6000:
        raise ValueError("expected an executable regular file without setuid/setgid bits")
    return meta.st_size


def check_binary(binary):
    size = check_executable(binary)
    if os.path.lexists(binary.parent / ".vosu-update.json"):
        raise ValueError("artifact directory has an update transaction; use a preserved bundle")
    elf = subprocess.run(
        ["readelf", "-SW", str(binary)], env={"PATH": LINUX_PATH, "LC_ALL": "C"},
        capture_output=True, check=True, text=True, timeout=5,
    ).stdout
    if re.search(r"\s\.(?:symtab\s|[z]?debug_)", elf):
        raise ValueError("expected the stripped production release artifact, not a debug binary")
    with binary.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    return digest, size


@contextmanager
def readonly_artifact(binary, external_prime):
    # `--no-update` disables installation but still requests release metadata
    # on writable installs. The real package-managed path skips that request.
    if not os.access(binary.parent, os.W_OK):
        yield binary
        return
    if external_prime or file_capabilities(binary) is not None:
        raise ValueError("put the preserved artifact in a non-writable directory before priming or measuring")
    with tempfile.TemporaryDirectory(prefix="vosu-lifecycle-program-", dir="/tmp") as temporary:
        directory = Path(temporary) / "program"
        directory.mkdir()
        staged = directory / "vosu"
        shutil.copyfile(binary, staged)
        staged.chmod(0o500)
        directory.chmod(0o500)
        try:
            if os.access(directory, os.W_OK):
                raise RuntimeError("cannot enforce a non-writable executable directory")
            yield staged
        finally:
            directory.chmod(0o700)


def check_output(output):
    if output is None:
        return
    if os.path.lexists(output):
        raise ValueError("--output must not already exist")
    home = Path.home()
    destination = output.resolve()
    for variable, default in [
        ("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share"),
        ("XDG_CACHE_HOME", ".cache"), ("XDG_STATE_HOME", ".local/state"),
    ]:
        for root in (home / default, Path(os.environ.get(variable) or home / default)):
            if destination.is_relative_to((root / "vosu").resolve()):
                raise ValueError("--output may not write into live vosu roots")


def daemon_accounting(pid):
    stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    if stat[0] in {"Z", "X"}:
        raise RuntimeError("daemon exited before accounting sample")
    # PID and comm are omitted, so fields 14--17 and 24 have indices 11--14 and 21.
    reaped_ticks = sum(int(value) for value in stat[13:15])
    total_ticks = sum(int(value) for value in stat[11:13]) + reaped_ticks
    return total_ticks, reaped_ticks, int(stat[21]) * os.sysconf("SC_PAGE_SIZE")


def process_caps(pid):
    fields = ("Uid", "CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb", "NoNewPrivs")
    status = Path(f"/proc/{pid}/status").read_text()
    values = dict(line.split(":", 1) for line in status.splitlines() if ":" in line)
    return {field: values[field].strip() for field in fields}


def log_port(log, label):
    values = re.findall(rf"{re.escape(label)}: http://127\.0\.0\.1:(\d+)/", log)
    if len(values) != 1:
        raise RuntimeError(f"expected one private {label} address")
    port = int(values[0])
    if not 0 < port < 65536 or port in DEFAULT_PORTS:
        raise RuntimeError(f"unsafe {label} port {port}; refusing to connect")
    return port


def get_json(port, path, deadline, *, identity=False):
    remaining = deadline - time.monotonic()
    if port in DEFAULT_PORTS or remaining <= 0:
        raise RuntimeError("unsafe readiness address or expired readiness deadline")
    # Raw loopback HTTP, no proxy, no redirect and no inherited session state.
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=min(remaining, 1))
    try:
        connection.request("GET", path)
        response = connection.getresponse()
        if response.status != 200 or (identity and response.getheader("X-Vosu-Identity") != "vosu"):
            raise RuntimeError(f"readiness probe {path}: HTTP {response.status} or wrong identity")
        body = response.read(MAX_RESPONSE + 1)
        if len(body) > MAX_RESPONSE or time.monotonic() > deadline:
            raise RuntimeError(f"readiness probe {path} exceeded its bound")
        return json.loads(body)
    finally:
        connection.close()


def readiness(child, log_path, deadline):
    with log_path.open("rb") as stream:
        captured = bytearray()
        while time.monotonic() < deadline:
            if child.poll() is not None:
                raise RuntimeError(f"daemon exited before readiness ({child.returncode})")
            captured.extend(stream.read(8192))
            if len(captured) > MAX_RESPONSE:
                raise RuntimeError("daemon startup log exceeded its bound")
            if READY.encode() in captured:
                log = captured.decode("utf-8", errors="replace")
                break
            if "Daemon startup complete initial_discovery_ok=false".encode() in captured:
                raise RuntimeError("initial production discovery failed")
            time.sleep(0.001)
        else:
            raise RuntimeError("timed out waiting for mandatory startup completion")

    if MANAGED_UPDATES not in log:
        raise RuntimeError("package-managed update suppression was not observed")
    overlay = log_port(log, "Overlays and API")
    dashboard = log_port(log, "Dashboard")
    if overlay == dashboard:
        raise RuntimeError("the dashboard and overlay must use distinct listeners")
    backends = re.findall(r"Process events backend: ([^\r\n]+)", log)
    if len(backends) != 1 or backends[0] not in BACKENDS:
        raise RuntimeError(f"unexpected production discovery backend: {backends}")
    sessions = get_json(overlay, "/api/v1/sessions", deadline, identity=True)
    if sessions["sessions"] != []:
        raise RuntimeError("unexpected game session in isolated lifecycle sample")
    roster = get_json(dashboard, "/api/plugins", deadline)["plugins"]
    if len(roster) != len(EXPECTED) or {row["id"] for row in roster} != EXPECTED:
        raise RuntimeError("bundled roster changed or executable includes test-harness plugins")
    if any(row["trust"] != "bundled" or row["state"] != "running" for row in roster):
        raise RuntimeError("not all expected bundled plugins are running")
    return backends[0]


def shutdown(child, timeout):
    if child.poll() is None:
        child.send_signal(signal.SIGINT)
    try:
        code = child.wait(timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        os.killpg(child.pid, signal.SIGKILL)
        child.wait(timeout=2)
        raise RuntimeError("daemon needed SIGKILL instead of clean shutdown") from exc
    if code != 0:
        raise RuntimeError(f"daemon exited with status {code}")


def launch(binary, args, *, prime):
    with tempfile.TemporaryDirectory(prefix="vosu-lifecycle-", dir="/tmp") as root:
        root = Path(root)
        env = command_env(root)
        seed_config(root)
        require_no_game()
        log_path = root / "startup.log"
        with log_path.open("wb") as output:
            child = subprocess.Popen(
                [str(binary), "--no-update"], cwd=root, env=env, stdin=subprocess.DEVNULL,
                stdout=output, stderr=subprocess.STDOUT, start_new_session=True,
            )
            start = time.monotonic_ns()  # successful exec handshake, not Python setup
        try:
            signal.setitimer(signal.ITIMER_REAL, args.timeout_seconds)
            try:
                backend = readiness(child, log_path, start / 1e9 + args.timeout_seconds)
            finally:
                signal.setitimer(signal.ITIMER_REAL, 0)
            ready = time.monotonic_ns()
            # Ready can arrive before the first /proc accounting tick. Linux's
            # process-wide CPUCLOCK_SCHED (2) uses the complemented PID above
            # the three clock bits and counts all threads at ns precision.
            ready_cpu_ns = time.clock_gettime_ns((~child.pid << 3) | 2)
            ready_ticks, ready_reaped_ticks, _ = daemon_accounting(child.pid)
            affinity = sorted(os.sched_getaffinity(child.pid))
            if affinity != sorted(os.sched_getaffinity(0)):
                raise RuntimeError("daemon CPU affinity differs from the measurement process")
            identity = {
                "mode": MODE,
                "install_mode": "package-managed",
                "process_event_mode": env["VOSU_PROCESS_EVENTS"],
                "process_event_backend": backend,
                "capabilities": {"file_xattr": file_capabilities(binary), **process_caps(child.pid)},
                "kernel": platform.release(),
                "cpu_affinity": affinity,
                "cpu_ticks_per_second": os.sysconf("SC_CLK_TCK"),
            }
            sample = None
            if not prime:
                until = ready / 1e9 + args.idle_seconds
                time.sleep(max(0, until - time.monotonic()))
                idle_ticks, _, rss = daemon_accounting(child.pid)
                if time.monotonic() > until + 0.05:
                    raise RuntimeError("idle sample missed the fixed accounting window")
                hz = identity["cpu_ticks_per_second"]
                sample = {
                    "startup_ready_ns": ready - start,
                    "startup_cpu_ns": ready_cpu_ns + ready_reaped_ticks * 10**9 // hz,
                    "idle_cpu_ns": (idle_ticks - ready_ticks) * 10**9 // hz,
                    "idle_rss_bytes": rss,
                }
                if sample["idle_cpu_ns"] < 0 or rss <= 0:
                    raise RuntimeError(f"invalid daemon accounting: {sample}")
            require_no_game()
        except BaseException:
            with log_path.open("rb") as failure_log:
                tail = failure_log.read(MAX_RESPONSE).decode(errors="replace").splitlines()[-12:]
            print("\n".join(tail), file=sys.stderr)
            raise
        finally:
            shutdown(child, args.timeout_seconds)
        return identity, sample


def handle_signal(signum, _frame):
    raise InterruptedError(f"lifecycle controller interrupted by signal {signum}")


def handle_deadline(_signum, _frame):
    raise TimeoutError("mandatory startup readiness timed out")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True, help="preserved stripped production executable")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--idle-seconds", type=float, default=5)
    parser.add_argument("--timeout-seconds", type=float, default=15)
    parser.add_argument("--output", type=Path, help="fresh JSON result file")
    prime = parser.add_mutually_exclusive_group()
    prime.add_argument("--prime-only", action="store_true", help="launch once without collecting scores")
    prime.add_argument("--already-primed", action="store_true", help="controller already primed this artifact")
    args = parser.parse_args()
    if sys.platform != "linux" or os.geteuid() == 0:
        parser.error("requires native Linux and an unprivileged user")
    if not args.prime_only and args.output is None:
        parser.error("--output is required when scoring")
    if args.runs < 1 or not all(math.isfinite(x) and x > 0 for x in (args.idle_seconds, args.timeout_seconds)):
        parser.error("runs and time bounds must be positive and finite")
    require_no_game()
    check_output(args.output)
    signal.signal(signal.SIGTERM, handle_signal)
    signal.signal(signal.SIGINT, handle_signal)
    signal.signal(signal.SIGALRM, handle_deadline)
    binary = args.binary.resolve(strict=True)
    check_executable(binary)
    identity = None
    samples = []
    with readonly_artifact(binary, args.prime_only or args.already_primed) as executable:
        sha256, binary_bytes = check_binary(executable)
        if not args.already_primed:
            identity, _ = launch(executable, args, prime=True)
        if not args.prime_only:
            for _ in range(args.runs):
                current, sample = launch(executable, args, prime=False)
                if identity is not None and identity != current:
                    raise RuntimeError("process-event backend, capabilities or environment changed between launches")
                identity = current
                samples.append(sample)
    identity["binary_sha256"] = sha256
    metrics = None
    if samples:
        metrics = {name: statistics.median(sample[name] for sample in samples) for name in samples[0]}
        metrics["release_binary_bytes"] = binary_bytes
    if args.output is not None:
        with args.output.open("x", encoding="utf-8") as result:
            json.dump({"identity": identity, "samples": samples, "metrics": metrics}, result, indent=2)
            result.write("\n")
    for key, value in identity.items():
        print(f"INFO {key}={json.dumps(value, separators=(',', ':'))}")
    if metrics:
        for key, value in metrics.items():
            print(f"METRIC {key}={value}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
        sys.exit(f"lifecycle: {error}")
