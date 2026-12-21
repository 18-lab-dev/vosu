//! Native command-line entry point; deliberately independent of daemon startup.
//! `vosux <plugin-id|tool-id> <action> [json] [--detach] [--session <id>]` and
//! `vosu x …` invoke one CLI-enabled action of a plugin or of a tool's private
//! backend through API v1. It never runs a tool binary: the 1.x tool form and
//! its options were removed with the tool CLI (A7.2).
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use vosu_plugin_api::manifest::{BACKEND_NAMESPACE, backend_id};

mod actions;

const USAGE: &str = "usage: vosux <plugin-id|tool-id> <action> [json-args] [--detach] [--session <id>]\n       vosux --list";

pub fn arguments(args: impl IntoIterator<Item = OsString>) -> Option<Vec<OsString>> {
    let mut args = args.into_iter();
    let executable = args.next()?;
    let stem = Path::new(&executable).file_stem()?.to_str()?;
    let alias = if cfg!(windows) {
        stem.eq_ignore_ascii_case("vosux")
    } else {
        stem == "vosux"
    };
    if alias || args.next().is_some_and(|a| a == "x") {
        Some(args.collect())
    } else {
        None
    }
}
#[derive(Debug, PartialEq)]
enum Invocation {
    Help,
    List,
    Action(actions::Invocation),
}
fn parse(args: Vec<OsString>) -> Result<Invocation, String> {
    let mut args = args.into_iter();
    match args.next().as_ref().map(|arg| arg.to_str()) {
        Some(Some("-h" | "--help")) if args.next().is_none() => Ok(Invocation::Help),
        Some(Some("--list")) if args.next().is_none() => Ok(Invocation::List),
        Some(Some(id)) if !id.is_empty() && !id.starts_with('-') => {
            // A plugin id always contains a dot and a tool id never does.
            let provider = if id.contains('.') {
                id.to_owned()
            } else {
                backend_id(id)
            };
            actions::parse(&provider, args.collect()).map(Invocation::Action)
        }
        _ => Err(USAGE.into()),
    }
}
type Failure = (i32, String);
fn broker_read_error(error: std::io::Error) -> Failure {
    if error.kind() == std::io::ErrorKind::NotFound {
        (69, "vosu is not running; start vosu first".into())
    } else {
        (69, format!("could not read broker file: {error}"))
    }
}
fn transport_error(origin: &str, error: reqwest::Error) -> Failure {
    if error.is_connect() {
        (
            69,
            format!("could not connect to vosu at {origin}: {error}"),
        )
    } else if error.is_timeout() {
        (69, format!("request to vosu timed out: {error}"))
    } else {
        (69, format!("daemon request failed: {error}"))
    }
}
fn broker_path() -> std::io::Result<PathBuf> {
    vosu_sys::platform::Paths::system(
        vosu_sys::platform::BuildChannel::from_version(env!("CARGO_PKG_VERSION"))
            .map_err(std::io::Error::other)?,
    )?
    .broker_path()
}
#[derive(Deserialize)]
struct Broker {
    origin: String,
    token: String,
    #[serde(default)]
    actions: std::collections::BTreeMap<String, vosu_plugin_api::ActionSessionMode>,
}
struct Connection {
    broker: Broker,
    client: reqwest::Client,
}
impl Connection {
    async fn request_url(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        let reply = self
            .client
            .request(method, format!("{}{path}", self.broker.origin))
            .bearer_auth(&self.broker.token)
            .json(body)
            .send()
            .await
            .map_err(|error| transport_error(&self.broker.origin, error))?;
        let status = reply.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err((
                69,
                "broker token rejected (stale credentials); restart vosu".into(),
            ));
        }
        let value = reply
            .json::<Value>()
            .await
            .map_err(|e| (1, e.to_string()))?;
        if !status.is_success() {
            let code = match status.as_u16() {
                404 => 127,
                403 => 77,
                409 => 2,
                _ => 1,
            };
            return Err((
                code,
                value["error"]["message"]
                    .as_str()
                    .or_else(|| value["error"].as_str())
                    .unwrap_or("daemon request failed")
                    .into(),
            ));
        }
        Ok(value)
    }
}
#[cold]
#[inline(never)]
pub fn run(args: Vec<OsString>) -> i32 {
    let result = (|| {
        let invocation = parse(args).map_err(|e| (2, e))?;
        if invocation == Invocation::Help {
            println!(
                "Usage: vosux <plugin-id|tool-id> <action> [json-args] [--detach] [--session <id>]\n       vosux --list\n       vosu x <plugin-id|tool-id> <action> [json-args] [--detach] [--session <id>]\n       vosu x --list\nInvokes one CLI-enabled plugin or tool action through the running vosu daemon.\nUse --list to print available CLI actions from the local broker.\nCatalog sources and installation are managed in the dashboard (install plans need review)."
            );
            return Ok(0);
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| (1, e.to_string()))?;
        runtime.block_on(execute(invocation))
    })();
    match result {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("vosux: {message}");
            code
        }
    }
}
async fn execute(invocation: Invocation) -> Result<i32, Failure> {
    let path = broker_path().map_err(broker_read_error)?;
    execute_from_broker(invocation, &path).await
}

const MAX_BROKER_BYTES: u64 = 1024 * 1024;

async fn read_broker(path: &Path) -> Result<Broker, Failure> {
    use tokio::io::AsyncReadExt;

    // `broker.json` is republished with `atomic_replace` on every listener
    // stage change (`runtime/worker.rs`), a cross-process write this
    // separate `vosux` process can race; goes through the retrying open helper
    // to absorb the measured transient Windows missing-name window while
    // enforcing a strict size bound before buffering bytes.
    let file = vosu_sys::platform::open_published_async(path)
        .await
        .map_err(broker_read_error)?;
    let metadata = file.metadata().await.map_err(broker_read_error)?;
    if metadata.len() > MAX_BROKER_BYTES {
        return Err((69, "broker file exceeds 1 MiB limit".into()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BROKER_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(broker_read_error)?;
    if bytes.len() as u64 > MAX_BROKER_BYTES {
        return Err((69, "broker file exceeds 1 MiB limit".into()));
    }
    serde_json::from_slice(&bytes).map_err(|error| (69, format!("malformed broker file: {error}")))
}

/// Splits a full action id into what `vosux` takes: a tool id has no dot, so a
/// backend's dotted action names stay whole.
fn command_form(full_id: &str) -> Option<(&str, &str)> {
    full_id
        .strip_prefix(BACKEND_NAMESPACE)
        .and_then(|rest| rest.strip_prefix('.'))
        .map_or_else(|| full_id.rsplit_once('.'), |rest| rest.split_once('.'))
}

fn format_action_list(
    actions: &std::collections::BTreeMap<String, vosu_plugin_api::ActionSessionMode>,
) -> String {
    if actions.is_empty() {
        return "No CLI actions available.".into();
    }
    actions
        .keys()
        .map(|full_id| match command_form(full_id) {
            Some((provider, action)) => format!("{provider} {action}"),
            None => full_id.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn execute_from_broker(invocation: Invocation, path: &Path) -> Result<i32, Failure> {
    let broker = read_broker(path).await?;
    if invocation == Invocation::List {
        println!("{}", format_action_list(&broker.actions));
        return Ok(0);
    }
    let origin = url::Url::parse(&broker.origin)
        .map_err(|error| (69, format!("invalid broker origin: {error}")))?;
    if origin.scheme() != "http"
        || !origin
            .host_str()
            .and_then(|s| s.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback())
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
    {
        return Err((69, "invalid broker origin".into()));
    }
    let connection = Connection {
        broker,
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| (1, e.to_string()))?,
    };
    match invocation {
        Invocation::Help | Invocation::List => unreachable!(),
        Invocation::Action(invocation) => actions::execute(&connection, invocation).await,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }
    #[test]
    fn dispatch() {
        assert_eq!(
            arguments(args(&["/bin/vosux", "demo"])),
            Some(args(&["demo"]))
        );
        assert_eq!(
            arguments(args(&["vosu", "x", "demo"])),
            Some(args(&["demo"]))
        );
        assert_eq!(arguments(args(&["vosu", "--tool", "x"])), None);
    }
    #[test]
    fn only_the_action_form_remains() {
        assert_eq!(parse(args(&["--help"])).unwrap(), Invocation::Help);
        assert_eq!(parse(args(&["-h"])).unwrap(), Invocation::Help);
        assert_eq!(parse(args(&["--list"])).unwrap(), Invocation::List);
        assert!(matches!(
            parse(args(&["fixture.game", "echo", "{}"])).unwrap(),
            Invocation::Action(_)
        ));
        // A dotless id is a tool's; its private backend owns the action.
        let Invocation::Action(tool) = parse(args(&["downloader-v2", "queue.add"])).unwrap() else {
            panic!("an action");
        };
        assert_eq!(tool.action(), "tool.downloader-v2.queue.add");
        // Counterexample: the removed 1.x tool form names no action, so it
        // and every removed tool option are usage errors (exit 2).
        for values in [
            vec![],
            vec!["demo"],
            vec!["demo", "--help"],
            vec!["server-pp", "--", "arg"],
            vec!["--list", "--json"],
            vec!["--json"],
            vec!["--open", "server-pp"],
            vec!["--autostart", "server-pp", "on"],
            vec!["--unknown"],
        ] {
            assert_eq!(parse(args(&values)).unwrap_err(), USAGE, "{values:?}");
            assert_eq!(run(args(&values)), 2, "{values:?}");
        }
    }

    #[tokio::test]
    async fn list_and_distinct_broker_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-broker.json");
        let (code, message) = execute_from_broker(Invocation::List, &missing)
            .await
            .unwrap_err();
        assert_eq!(code, 69);
        assert!(message.contains("vosu is not running"), "{message}");

        let malformed = dir.path().join("malformed-broker.json");
        std::fs::write(&malformed, b"{not json").unwrap();
        let (code, message) = execute_from_broker(Invocation::List, &malformed)
            .await
            .unwrap_err();
        assert_eq!(code, 69);
        assert!(message.contains("malformed broker file"), "{message}");

        let oversized = dir.path().join("oversized-broker.json");
        std::fs::write(&oversized, vec![b' '; (MAX_BROKER_BYTES + 1) as usize]).unwrap();
        let (code, message) = execute_from_broker(Invocation::List, &oversized)
            .await
            .unwrap_err();
        assert_eq!(code, 69);
        assert!(message.contains("1 MiB"), "{message}");

        let valid = dir.path().join("broker.json");
        std::fs::write(
            &valid,
            serde_json::to_vec(&serde_json::json!({
                "origin": "http://127.0.0.1:24050",
                "token": "tok",
                "actions": {
                    "fixture.game.echo": "none",
                    "tool.downloader-v2.queue.add": "none",
                    "vosu.tools.downloader.fetch": "optional"
                }
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            execute_from_broker(Invocation::List, &valid).await.unwrap(),
            0
        );
        let broker = read_broker(&valid).await.unwrap();
        assert_eq!(
            format_action_list(&broker.actions),
            "fixture.game echo\ndownloader-v2 queue.add\nvosu.tools.downloader fetch"
        );
        // Every listed line is a command that names the same action again.
        for (line, id) in format_action_list(&broker.actions)
            .lines()
            .zip(broker.actions.keys())
        {
            let Invocation::Action(parsed) =
                parse(args(&line.split(' ').collect::<Vec<_>>())).unwrap()
            else {
                panic!("{line}");
            };
            assert_eq!(parsed.action(), id);
        }
        assert_eq!(
            format_action_list(&std::collections::BTreeMap::new()),
            "No CLI actions available."
        );
    }
    #[test]
    fn removed_catalog_options_never_install_without_a_reviewed_plan() {
        // Catalog installation is a dashboard install plan with one reviewed
        // confirmation; the CLI has no immediate install/update/uninstall.
        for values in [
            vec!["--sources"],
            vec!["--install", "practice"],
            vec!["--update", "practice"],
            vec!["--uninstall", "practice", "--keep-data"],
            vec!["--uninstall", "practice", "--remove-data"],
        ] {
            assert!(parse(args(&values)).is_err(), "{values:?}");
        }
    }
}
