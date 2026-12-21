//! The two ways to run setup's transaction: `vosu --setup` in a terminal,
//! and the daemon's dashboard action with the elevated setup's output
//! collected instead of inherited.

use super::*;

/// `vosu --setup`: reports to the terminal.
pub(in crate::platform) fn install(executable: &Path) -> io::Result<crate::platform::SetupRun> {
    ensure_executable(executable)?;
    let mut runner = NativeCommandRunner;
    let privilege = effective_user_id();
    match install_with_privilege(
        executable,
        privilege,
        &mut NativeToolProvider,
        &mut runner,
        &mut io::stderr(),
    )? {
        Some(report) => {
            report.write_to(&mut io::stdout().lock(), executable)?;
            Ok(crate::platform::SetupRun::Configured)
        }
        None => Ok(crate::platform::SetupRun::Elevated),
    }
}

/// [`install`] for a caller without a terminal (the daemon): the elevated
/// setup's output is returned instead of inherited.
pub(in crate::platform) fn install_captured(executable: &Path) -> io::Result<String> {
    ensure_executable(executable)?;
    let mut runner = CapturingRunner(Vec::new());
    let mut transcript = Vec::new();
    let privilege = effective_user_id();
    let result = install_with_privilege(
        executable,
        privilege,
        &mut NativeToolProvider,
        &mut runner,
        &mut transcript,
    );
    transcript.extend(runner.0);
    match result {
        Ok(Some(report)) => report.write_to(&mut transcript, executable)?,
        Ok(None) => {}
        Err(error) => {
            let detail = String::from_utf8_lossy(&transcript);
            let detail = detail.trim();
            return Err(match detail.is_empty() {
                true => error,
                false => io::Error::new(error.kind(), format!("{error}\n{detail}")),
            });
        }
    }
    Ok(String::from_utf8_lossy(&transcript).into_owned())
}

/// Runs the elevated setup with its output collected rather than inherited.
struct CapturingRunner(Vec<u8>);

impl CommandRunner for CapturingRunner {
    fn output(&mut self, program: &Path, arguments: &[&OsStr]) -> io::Result<Output> {
        NativeCommandRunner.output(program, arguments)
    }

    fn status(&mut self, program: &Path, arguments: &[&OsStr]) -> io::Result<ExitStatus> {
        let output = self.output(program, arguments)?;
        self.0.extend(output.stdout);
        self.0.extend(output.stderr);
        Ok(output.status)
    }
}
