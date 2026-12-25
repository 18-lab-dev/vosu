"""Verify prepush.py/native-ci.ps1 cover every ci.yml check, and land.py's refusals."""

import contextlib
import functools
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile
import tomllib
import unittest
import unittest.mock


ROOT = Path(__file__).resolve().parent.parent
CI_YML = ROOT / ".github" / "workflows" / "ci.yml"

# Jobs whose `run:` steps are expected to run on an engineer's machine or in
# the vosu-windows-pro VM via scripts/prepush.py / scripts/native-ci.ps1.
GATED_JOBS = (
    "changes",
    "repository-checks",
    "lint",
    "windows-cross-lint",
    "validation",
    "dashboard",
    "windows-lint",
    "windows-native",
    "catalog-forge",
)

# Commands that only make sense on a hosted runner (classification needing
# GitHub event env, package installation, disk/cache bookkeeping, SDK cache
# priming consumed implicitly by the xwin clippy step itself) are not gate
# steps and are not expected to appear in prepush.py or native-ci.ps1.
RUNNER_ONLY = (
    re.compile(r"^python scripts/ci-changes\.py$"),
    re.compile(r"^sudo apt-get"),
    re.compile(r"^cargo xwin cache xwin$"),
    re.compile(r"^df -h"),
    # Runner provisioning for the dashboard job; locally prepush.py takes an
    # installed Playwright module through --playwright-module instead.
    re.compile(r"^npm install "),
    re.compile(r"^npx --yes playwright@\S+ install "),
    # Hosted lookup of whether this push's exact SHA already has a passing
    # "CI required" check run from its ci/<topic> landing; the local
    # prepush gate IS that verification, so there is nothing to replicate.
    re.compile(r"^python scripts/ci-check-verified\.py$"),
    # Shrinks the hosted dependency cache just before it is saved.
    re.compile(r"^cargo clean --workspace --locked(?: --target \S+)?$"),
    # Cache-warming rebuilds that run only on an already-verified main push
    # whose cache missed: they recompile without testing, as a `--no-run`
    # prefix of the full test command already covered just above.
    re.compile(r"^cargo test --workspace --lib --bins --tests --examples --all-features --locked(?: --target \S+)? --no-run$"),
    # WER LocalDumps bookkeeping around the native test step (not a check of
    # its own): scripts/windows-crash-dumps.ps1 runs with a different
    # -DumpFolder in scripts/native-ci.ps1 (a task-owned VM folder, in a
    # try/finally around the same nextest invocation already covered above),
    # so its hosted-runner-temp-path invocation here cannot textually match.
    re.compile(r"^scripts/windows-crash-dumps\.ps1 -Action (Enable|Report|Disable)"),
)

# Machine-specific arguments compared as placeholders on both sides.
PLACEHOLDERS = (
    (re.compile(r"--binary \S+"), "--binary <binary>"),
    (re.compile(r"--playwright-module \S+"), "--playwright-module <playwright>"),
    # ci.yml appends to $GITHUB_ENV (bash) or $env:GITHUB_ENV (pwsh); the
    # local gates use their own evidence file.
    (re.compile(r"--env-file \S+"), "--env-file <env-file>"),
)


def normalize(command):
    # Compare argv, not shell quoting: ci.yml quotes globs that prepush.py passes unquoted.
    command = " ".join(shlex.split(command))
    for pattern, replacement in PLACEHOLDERS:
        command = pattern.sub(replacement, command)
    return command


# ci.yml's windows-native job divides the native test command over two runners by
# kind of test target; the local gate runs it whole.
# test_windows_test_shards_cover_the_whole_command proves nothing falls between them.
WINDOWS_TESTS = "cargo nextest run --workspace --lib --bins --tests --examples --all-features --locked --target x86_64-pc-windows-msvc"
WINDOWS_TEST_SHARDS = (
    "cargo nextest run --workspace --lib --bins --examples --all-features --locked --target x86_64-pc-windows-msvc",
    "cargo nextest run --workspace --test '*' --all-features --locked --target x86_64-pc-windows-msvc",
)

# Commands that are a documented strict subset of a broader local/native gate
# command.
SUBSET_OF = {shard: WINDOWS_TESTS for shard in WINDOWS_TEST_SHARDS}


def _load_module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _job_blocks(text):
    """Split a workflow file's top-level `jobs:` entries by 2-space-indented key."""
    job_line = re.compile(r"^  ([A-Za-z0-9_-]+):\s*$")
    blocks = {}
    current = None
    buf = []
    in_jobs = False
    for line in text.splitlines():
        if line.rstrip() == "jobs:":
            in_jobs = True
            continue
        if not in_jobs:
            continue
        match = job_line.match(line)
        if match:
            if current is not None:
                blocks[current] = buf
            current = match.group(1)
            buf = []
            continue
        if current is not None:
            buf.append(line)
    if current is not None:
        blocks[current] = buf
    return blocks


def _extract_run_commands(lines):
    commands = []
    i = 0
    while i < len(lines):
        line = lines[i]
        stripped = line.strip()
        if stripped == "run: |":
            indent = len(line) - len(line.lstrip(" "))
            i += 1
            while i < len(lines) and (lines[i].strip() == "" or len(lines[i]) - len(lines[i].lstrip(" ")) > indent):
                content = lines[i].strip()
                if content:
                    commands.append(content)
                i += 1
            continue
        match = re.match(r"^\s*run:\s*(.+)$", line)
        if match:
            commands.append(match.group(1).strip())
        i += 1
    return commands


def gated_commands(ci_yml_text):
    """All `run:` commands from GATED_JOBS, in document order."""
    blocks = _job_blocks(ci_yml_text)
    commands = []
    for job in GATED_JOBS:
        commands.extend(_extract_run_commands(blocks.get(job, [])))
    return commands


def uncovered_commands(ci_yml_text, covered):
    """Commands from GATED_JOBS that neither match `covered` nor are runner-only."""
    missing = []
    for command in gated_commands(ci_yml_text):
        if any(pattern.search(command) for pattern in RUNNER_ONLY):
            continue
        normalized = normalize(SUBSET_OF.get(command, command))
        if normalized in covered:
            continue
        missing.append(command)
    return missing


def covered_commands():
    prepush = _load_module("prepush_gate_tooling_test", ROOT / "scripts" / "prepush.py")
    native_ci_text = (ROOT / "scripts" / "native-ci.ps1").read_text(encoding="utf-8")
    covered = set(prepush.COMMAND_MANIFEST.values())
    # native-ci.ps1's own "Covered CI commands" header lists its literal
    # cargo invocations; cross-check those against the manifest too so the
    # PowerShell file cannot silently drift from scripts/prepush.py.
    for match in re.finditer(r"^#\s{3}(cargo .+)$", native_ci_text, re.MULTILINE):
        covered.add(match.group(1).strip())
    return covered


class CiDriftTest(unittest.TestCase):
    def test_every_gated_ci_command_is_covered(self):
        text = CI_YML.read_text(encoding="utf-8")
        missing = uncovered_commands(text, covered_commands())
        self.assertEqual(
            missing,
            [],
            "ci.yml has run: command(s) not covered by scripts/prepush.py or "
            "scripts/native-ci.ps1 (update one of them, or add a RUNNER_ONLY/"
            "SUBSET_OF entry here with justification): " + "; ".join(missing),
        )

    def test_native_crash_dumps_are_captured_and_never_uploaded(self):
        job = _job_blocks(CI_YML.read_text(encoding="utf-8"))["windows-native"]
        text = "\n".join(job)
        # A dump holds process memory, and anyone can download a public repository's artifacts.
        self.assertNotIn("upload-artifact", text)
        # Enable only affects processes started from its own shell. In a separate step it
        # looked right and captured nothing.
        steps = re.split(r"^      - ", text, flags=re.MULTILINE)
        tests = [step for step in steps if "cargo nextest run --workspace" in step]
        self.assertTrue(tests)
        for step in tests:
            self.assertRegex(step, r"windows-crash-dumps\.ps1 -Action Enable [^\n]*\n\s+cargo nextest run --workspace")

    def test_required_check_covers_every_job(self):
        # Branch protection only sees "CI required", so a job it does not
        # wait for, or whose result it does not test, could fail unnoticed.
        blocks = _job_blocks(CI_YML.read_text(encoding="utf-8"))
        required = "\n".join(blocks.pop("required"))
        self.assertEqual(set(blocks), set(GATED_JOBS))
        needs = re.search(r"^    needs: \[(.+)\]$", required, re.MULTILINE).group(1)
        self.assertEqual(set(needs.split(", ")), set(blocks))
        for job in blocks:
            variable = re.search(rf"^ +(\w+): \$\{{\{{ needs\.{job}\.result \}}\}}$", required, re.MULTILINE)
            self.assertIsNotNone(variable, f"{job}'s result is not read by the required job")
            self.assertIn(f'test "${variable.group(1)}" = success', required)

    def test_windows_test_shards_cover_the_whole_command(self):
        commands = _extract_run_commands(_job_blocks(CI_YML.read_text(encoding="utf-8"))["windows-native"])
        self.assertEqual([c for c in commands if c.startswith("cargo nextest")], list(WINDOWS_TEST_SHARDS))
        # --tests is every target with `test = true`: libraries, binaries, integration
        # tests, and any example or benchmark that opts in. The shards name all of those
        # except benchmarks, so none may opt in.
        for manifest in subprocess.run(
            ["git", "ls-files", "*Cargo.toml"], cwd=ROOT, capture_output=True, text=True, check=True
        ).stdout.split():
            benches = tomllib.loads((ROOT / manifest).read_text(encoding="utf-8")).get("bench", [])
            self.assertFalse([b["name"] for b in benches if b.get("test")], f"{manifest}: no shard runs this benchmark's tests")

    def test_drift_test_catches_an_added_fake_step(self):
        text = CI_YML.read_text(encoding="utf-8")
        tampered = text.replace(
            "      - name: Check formatting before native setup\n"
            "        if: needs.changes.outputs.verified != 'true'\n"
            "        run: cargo fmt --all -- --check\n",
            "      - name: Check formatting before native setup\n"
            "        if: needs.changes.outputs.verified != 'true'\n"
            "        run: cargo fmt --all -- --check\n"
            "      - name: Fake uncovered step\n        run: cargo foo --not-a-real-check\n",
            1,
        )
        self.assertNotEqual(tampered, text, "fixture replacement did not match ci.yml; update the anchor line")
        missing = uncovered_commands(tampered, covered_commands())
        self.assertIn("cargo foo --not-a-real-check", missing)

    def test_sdk_package_step_runs_only_for_sdk_changes_and_records_failure(self):
        prepush = _load_module("prepush_sdk_package_test", ROOT / "scripts/prepush.py")
        self.assertTrue(prepush.sdk_changed(None))
        self.assertTrue(prepush.sdk_changed(["crates/vosu-plugin-api/src/lib.rs"]))
        self.assertFalse(prepush.sdk_changed(["crates/vosu-core/src/lib.rs"]))
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with unittest.mock.patch.object(prepush, "run") as run:
                result = prepush.run_sdk_package(root, False)
            run.assert_not_called()
            self.assertEqual((result.status, result.required), ("not_applicable", False))
            with unittest.mock.patch.object(prepush, "run", return_value=(1, "", "rejected", 1.0)) as run:
                result = prepush.run_sdk_package(root, True)
            self.assertEqual(run.call_args.args[0], prepush.SDK_PACKAGE_CMD)
            self.assertEqual((result.status, result.required), ("failed", True))
        land = _load_module("land_sdk_package_test", ROOT / "scripts/land.py")
        self.assertIn("sdk-package", land.EXPECTED_STEPS)

    def test_tool_host_requires_browser_module_and_gate_passes_it(self):
        prepush = _load_module("prepush_x0_test", ROOT / "scripts/prepush.py")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            module = root / "index.mjs"
            module.write_text("// fixture")
            with unittest.mock.patch.object(prepush, "run", return_value=(0, "", "", 0.0)) as run, \
                    unittest.mock.patch.object(prepush, "prepare_plugin_host_fixtures",
                                               return_value=(0, "fixtures", {"VOSU_M7_TARGET": "fixture"})):
                result = prepush.run_dashboard(root, True, str(module))
            self.assertEqual(result.status, "passed")
            tool_commands = [call.args[0] for call in run.call_args_list
                             if "tests/tool_host_smoke.py" in call.args[0]]
            self.assertEqual(len(tool_commands), 1)
            self.assertEqual(tool_commands[0][-2:], ["--playwright-module", str(module)])
            self.assertEqual([call.args[0][1] for call in run.call_args_list[1:]],
                             [*(f"tests/{name}_smoke.py" for name in ("tool_host", "dashboard", "tool_catalog", "catalog_art")),
                              "build", "tests/tool_backend_smoke.py"])
            self.assertTrue(all(call.kwargs["env_overrides"] == {**prepush.LINUX_ENV, "VOSU_M7_TARGET": "fixture"}
                                for call in run.call_args_list[1:]))
            with unittest.mock.patch.object(prepush, "run") as run:
                result = prepush.run_dashboard(root, True, str(root / "missing.mjs"))
            self.assertEqual(result.status, "failed")
            run.assert_not_called()

        environment = dict(os.environ)
        environment.pop("VOSU_PLAYWRIGHT_MODULE", None)
        missing = subprocess.run(
            [sys.executable, str(ROOT / "tests/tool_host_smoke.py"), "--binary", sys.executable],
            env=environment, text=True, capture_output=True, timeout=10)
        self.assertNotEqual(missing.returncode, 0)
        self.assertIn("required browser phase needs", missing.stderr)


class NightlyWorkflowTest(unittest.TestCase):
    def test_lazer_canary_job_runs_the_canary_and_checks_its_output(self):
        # An edit once left this job with only its checkout, and it kept passing.
        text = (ROOT / ".github" / "workflows" / "nightly.yml").read_text(encoding="utf-8")
        job = _job_blocks(text)["lazer-offset-canary"]
        canary, check = _extract_run_commands(job)
        self.assertTrue(canary.startswith("python scripts/lazer-offset-canary.py | tee "), canary)
        self.assertIn("Generated offsets for", check)
        self.assertIn("shell: bash", [line.strip() for line in job])
        self.assertIn('print(f"Generated offsets for {tag}:', (ROOT / "scripts" / "lazer-offset-canary.py").read_text(encoding="utf-8"))


class FakeCompleted:
    def __init__(self, returncode=0, stdout="", stderr=""):
        self.returncode = returncode
        self.stdout = stdout
        self.stderr = stderr


class LandRefusalTest(unittest.TestCase):
    def setUp(self):
        self.land = _load_module("land_gate_tooling_test", ROOT / "scripts" / "land.py")
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = Path(self.tmp.name)
        self._git("init", "-q", "-b", "main")
        self._git("config", "user.email", "test@example.com")
        self._git("config", "user.name", "Test")
        (self.repo / ".gitignore").write_text("/target/\n", encoding="utf-8")
        (self.repo / "README.md").write_text("hello\n", encoding="utf-8")
        self._git("add", "README.md", ".gitignore")
        self._git("commit", "-q", "-m", "init")
        self.sha = self._git("rev-parse", "HEAD")
        # Simulate origin/main pointing at the same commit via a bare remote.
        self.remote = Path(self.tmp.name + "-remote")
        subprocess.run(["git", "init", "-q", "--bare", str(self.remote)], check=True)
        self._git("remote", "add", "origin", str(self.remote))
        self._git("push", "-q", "origin", "main")
        self.evidence_dir = self.repo / "target" / "prepush"
        self.evidence_dir.mkdir(parents=True)

    def tearDown(self):
        self.tmp.cleanup()
        subprocess.run(["rm", "-rf", str(self.remote)], check=False)

    def _git(self, *args):
        completed = subprocess.run(["git", *args], cwd=self.repo, capture_output=True, text=True)
        self.assertEqual(completed.returncode, 0, completed.stderr)
        return completed.stdout.strip()

    def _write_evidence(self, sha, steps, file_sha=None):
        full_steps = []
        for name in self.land.EXPECTED_STEPS:
            full_steps.append(steps.get(name, {"name": name, "required": True, "status": "passed"}))
        (self.evidence_dir / f"{file_sha or sha}.json").write_text(
            json.dumps({"sha": sha, "steps": full_steps}), encoding="utf-8"
        )

    def test_stale_evidence_sha_is_refused(self):
        self._write_evidence("deadbeef" * 5, {}, file_sha=self.sha)
        with self.assertRaisesRegex(self.land.GateRefused, "does not match HEAD"):
            self.land.plan(None, cwd=self.repo, evidence_dir=self.evidence_dir)

    def test_skipped_required_step_is_refused(self):
        self._write_evidence(self.sha, {"fmt": {"name": "fmt", "required": True, "status": "skipped"}})
        with self.assertRaisesRegex(self.land.GateRefused, "not passed in evidence"):
            self.land.plan(None, cwd=self.repo, evidence_dir=self.evidence_dir)

    def test_missing_step_is_refused(self):
        full_steps = [
            {"name": name, "required": True, "status": "passed"}
            for name in sorted(self.land.EXPECTED_STEPS)
            if name != "fmt"
        ]
        (self.evidence_dir / f"{self.sha}.json").write_text(
            json.dumps({"sha": self.sha, "steps": full_steps}), encoding="utf-8"
        )
        with self.assertRaisesRegex(self.land.GateRefused, "missing step"):
            self.land.plan(None, cwd=self.repo, evidence_dir=self.evidence_dir)

    def test_not_applicable_optional_step_is_accepted(self):
        self._write_evidence(self.sha, {"actionlint": {"name": "actionlint", "required": False, "status": "not_applicable"}})
        sha, main_sha, branch = self.land.plan(None, cwd=self.repo, evidence_dir=self.evidence_dir)
        self.assertEqual(sha, self.sha)
        self.assertEqual(main_sha, self.sha)
        self.assertEqual(branch, "ci/" + self.sha[:12])

    def test_non_fast_forward_of_main_is_refused(self):
        self._write_evidence(self.sha, {})
        # Advance origin/main past HEAD from a second clone so this repo's
        # HEAD is no longer a fast-forward ancestor.
        other = self.repo.parent / (self.repo.name + "-other")
        subprocess.run(["git", "clone", "-q", str(self.remote), str(other)], check=True)
        subprocess.run(["git", "checkout", "-q", "-B", "main", "origin/main"], cwd=other, check=True)
        (other / "two.txt").write_text("two\n", encoding="utf-8")
        subprocess.run(["git", "add", "two.txt"], cwd=other, check=True)
        subprocess.run(["git", "-c", "user.email=t@e.com", "-c", "user.name=T", "commit", "-q", "-m", "two"], cwd=other, check=True)
        subprocess.run(["git", "push", "-q", "origin", "main"], cwd=other, check=True)
        with self.assertRaisesRegex(self.land.GateRefused, "not a fast-forward"):
            self.land.plan(None, cwd=self.repo, evidence_dir=self.evidence_dir)

    def test_custom_base_is_checked_instead_of_main(self):
        self._write_evidence(self.sha, {})
        # Push a second branch at the same commit and advance origin/main past
        # it, so only the custom base still fast-forwards to HEAD.
        self._git("push", "-q", "origin", f"{self.sha}:refs/heads/release")
        other = self.repo.parent / (self.repo.name + "-other")
        subprocess.run(["git", "clone", "-q", str(self.remote), str(other)], check=True)
        subprocess.run(["git", "checkout", "-q", "-B", "main", "origin/main"], cwd=other, check=True)
        (other / "two.txt").write_text("two\n", encoding="utf-8")
        subprocess.run(["git", "add", "two.txt"], cwd=other, check=True)
        subprocess.run(["git", "-c", "user.email=t@e.com", "-c", "user.name=T", "commit", "-q", "-m", "two"], cwd=other, check=True)
        subprocess.run(["git", "push", "-q", "origin", "main"], cwd=other, check=True)

        with self.assertRaisesRegex(self.land.GateRefused, "not a fast-forward of origin/main"):
            self.land.plan(None, cwd=self.repo, evidence_dir=self.evidence_dir)

        sha, base_sha, branch = self.land.plan(None, "release", cwd=self.repo, evidence_dir=self.evidence_dir)
        self.assertEqual(sha, self.sha)
        self.assertEqual(base_sha, self.sha)

    def test_dry_run_reports_the_custom_base(self):
        self._write_evidence(self.sha, {})
        self._git("push", "-q", "origin", f"{self.sha}:refs/heads/release")
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            code = self.land.main(["--dry-run", "--base", "release"], cwd=self.repo, evidence_dir=self.evidence_dir)
        self.assertEqual(code, 0)
        self.assertIn("origin/release", output.getvalue())

    def test_dry_run_does_not_push_or_call_gh(self):
        self._write_evidence(self.sha, {})
        calls = []
        original = self.land.RUN

        def fake_run(cmd, *args, **kwargs):
            calls.append(cmd)
            return original(cmd, *args, **kwargs)

        self.land.RUN = fake_run
        try:
            code = self.land.main(["--dry-run"], cwd=self.repo, evidence_dir=self.evidence_dir)
        finally:
            self.land.RUN = original
        self.assertEqual(code, 0)
        for cmd in calls:
            args_text = " ".join(cmd) if isinstance(cmd, list) else str(cmd)
            self.assertNotIn(" push ", " " + args_text + " ")
            self.assertNotRegex(args_text, r"\bgh\b")

    def _fake_gh(self, gh_result):
        calls = []
        original = self.land.RUN

        def fake_run(cmd, *args, **kwargs):
            if cmd[0] == "gh":
                calls.append(cmd)
                return gh_result
            return original(cmd, *args, **kwargs)

        self.land.RUN = fake_run
        self.addCleanup(setattr, self.land, "RUN", original)
        return calls

    def test_ci_run_is_read_from_origin_even_with_an_upstream_remote(self):
        self._git("remote", "set-url", "origin", "https://github.com/acme/real.git")
        self._git("remote", "add", "upstream", "https://github.com/someone/fork.git")
        calls = self._fake_gh(FakeCompleted(stdout=f'[{{"databaseId": 7, "status": "queued", "conclusion": "", "headSha": "{self.sha}"}}]'))
        self.assertEqual(self.land.find_ci_run(self.sha, timeout=0, interval=0, cwd=self.repo), 7)
        self.assertIn(["-R", "acme/real"], [cmd[3:5] for cmd in calls])

    def test_ci_run_on_the_ci_branch_must_match_the_exact_head(self):
        self._git("remote", "set-url", "origin", "https://github.com/acme/real.git")
        stale = '{"databaseId": 5, "status": "completed", "conclusion": "success", "headSha": "0000000000000000000000000000000000000000"}'
        exact = f'{{"databaseId": 9, "status": "queued", "conclusion": "", "headSha": "{self.sha}"}}'
        calls = self._fake_gh(FakeCompleted(stdout=f"[{stale}, {exact}]"))
        self.assertEqual(self.land.find_ci_run(self.sha, timeout=0, interval=0, cwd=self.repo, branch="ci/topic"), 9)
        self.assertIn("--branch", calls[0])
        self.assertNotIn("--commit", calls[0])

    def test_gh_failure_is_refused_immediately_instead_of_polling(self):
        self._git("remote", "set-url", "origin", "https://github.com/acme/real.git")
        calls = self._fake_gh(FakeCompleted(returncode=1, stderr="HTTP 404: Not Found"))
        with self.assertRaisesRegex(self.land.GateRefused, "404"):
            self.land.find_ci_run(self.sha, timeout=3600, interval=3600, cwd=self.repo)
        self.assertEqual(len(calls), 1)


class PrepushChangedPathsTest(unittest.TestCase):
    def setUp(self):
        self.prepush = _load_module("prepush_changed_paths_test", ROOT / "scripts" / "prepush.py")
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = Path(self.tmp.name)
        self._git("init", "-q", "-b", "release")
        self._git("config", "user.email", "test@example.com")
        self._git("config", "user.name", "Test")
        (self.repo / "README.md").write_text("hello\n", encoding="utf-8")
        self._git("add", "README.md")
        self._git("commit", "-q", "-m", "init")
        self.remote = Path(self.tmp.name + "-remote")
        subprocess.run(["git", "init", "-q", "--bare", str(self.remote)], check=True)
        self._git("remote", "add", "origin", str(self.remote))
        self._git("push", "-q", "origin", "release")
        (self.repo / "CHANGED.md").write_text("new\n", encoding="utf-8")
        self._git("add", "CHANGED.md")
        self._git("commit", "-q", "-m", "add file")
        self.addCleanup(self.tmp.cleanup)
        self.addCleanup(subprocess.run, ["rm", "-rf", str(self.remote)], check=False)

    def _git(self, *args):
        completed = subprocess.run(["git", *args], cwd=self.repo, capture_output=True, text=True)
        self.assertEqual(completed.returncode, 0, completed.stderr)
        return completed.stdout.strip()

    def test_default_base_diffs_against_main(self):
        # No origin/main exists in this fixture, so the fetch fails and the
        # function fails safe by returning None rather than guessing.
        original_git = self.prepush.git
        with unittest.mock.patch.object(self.prepush, "git", functools.partial(original_git, cwd=self.repo)):
            self.assertIsNone(self.prepush.changed_paths())

    def test_custom_base_diffs_against_that_branch(self):
        original_git = self.prepush.git
        with unittest.mock.patch.object(self.prepush, "git", functools.partial(original_git, cwd=self.repo)):
            paths = self.prepush.changed_paths("release")
        self.assertEqual(paths, ["CHANGED.md"])


class Day0ReleaseGateTest(unittest.TestCase):
    """Verify M8-G01/G02/G03 invariants across release.yml, sign-release.py and check-day0.py."""

    def test_release_workflow_wires_day0_gate_without_continue_on_error(self):
        workflow_path = ROOT / ".github" / "workflows" / "release.yml"
        text = workflow_path.read_text(encoding="utf-8")
        blocks = _job_blocks(text)
        self.assertIn("day0-gate", blocks)
        self.assertIn("publish", blocks)

        day0_block = "\n".join(blocks["day0-gate"])
        publish_block = "\n".join(blocks["publish"])

        self.assertIn("python scripts/check-day0.py", day0_block)
        self.assertIn("--require-evidence", day0_block)
        self.assertNotIn("continue-on-error: true", day0_block)

        # publish must depend on day0-gate AND run a fresh check-day0.py before draft creation.
        self.assertRegex(publish_block, r"(?m)^\s*-\s*day0-gate\s*$")
        self.assertIn("python scripts/check-day0.py", publish_block)
        self.assertIn("--require-evidence", publish_block)
        self.assertNotIn("continue-on-error: true", publish_block)
        self.assertLess(
            publish_block.index("python scripts/check-day0.py"),
            publish_block.index("Create draft GitHub release"),
        )
        self.assertIn("target_commitish: ${{ github.sha }}", publish_block)

    def test_day0_script_ledger_partial_repo_failure_and_prerelease_gating(self):
        day0 = _load_module("check_day0_gate_tooling_test", ROOT / "scripts" / "check-day0.py")
        # Committed permanent ledger passes (M8-G02).
        ledger = day0.validate_ledger_file(day0.DEFAULT_LEDGER)
        self.assertTrue(ledger.passed, ledger.errors)
        self.assertGreater(len(ledger.rows), 0)
        self.assertEqual(ledger.counts["temporary"], 0)

        # One failing repository among four fails closed (M8-G01).
        def three_ok_one_404(url, *, headers, timeout, max_bytes):
            if "vosulay" in url:
                return day0.HttpResponse(status=404, body=b'{"message":"Not Found"}')
            if "quickstart" in url:
                payload = {"id": 4, "tag_name": "v2.0.0", "draft": False, "prerelease": False, "assets": []}
            else:
                payload = {
                    "id": 1,
                    "tag_name": "v1.0.0",
                    "draft": False,
                    "prerelease": False,
                    "assets": [{"name": "catalog-v2.json"}],
                }
            return day0.HttpResponse(status=200, body=json.dumps(payload).encode("utf-8"))

        failed = day0.run_day0_gate(fetcher=three_ok_one_404)
        self.assertFalse(failed.passed)

        # Prerelease bootstrap tags skip the day-0 gate without touching the network (M8-G03).
        skipped = day0.run_day0_gate(
            tag="v2.0.0-alpha.2",
            require_evidence=True,
            fetcher=lambda *a, **kw: (_ for _ in ()).throw(AssertionError("unexpected fetch")),
        )
        self.assertTrue(skipped.passed)
        self.assertTrue(skipped.skipped)

    def test_sign_release_refuses_stable_v2_publish_without_evidence(self):
        sign_release = _load_module("sign_release_gate_tooling_test", ROOT / "scripts" / "sign-release.py")
        with unittest.mock.patch.object(sign_release, "find_release", side_effect=AssertionError("must refuse first")), \
             unittest.mock.patch.object(sign_release, "run", side_effect=AssertionError("must refuse first")), \
             self.assertRaisesRegex(SystemExit, "--evidence"):
            sign_release.main(["--tag", "v2.0.0", "--publish"])


if __name__ == "__main__":
    unittest.main()
