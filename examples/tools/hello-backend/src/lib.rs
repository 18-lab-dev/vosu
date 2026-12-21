//! The backend of the Hello backend tool: one action, which only this tool's
//! own page can call.

use serde::Deserialize;
use vosu_plugin_api::{
    ActionResult, ActionStatus, CborValue, HostServices, Init, Message, Plugin, PluginError,
    VtableHostServices, export_plugin, vosu_status,
};

struct Hello {
    host: VtableHostServices,
}

/// The arguments of `greet`. vosu has already checked them against
/// `greet.args.json`.
#[derive(Deserialize)]
struct Greet {
    name: String,
}

impl Plugin for Hello {
    fn create(host: VtableHostServices, _: Init) -> Result<Self, PluginError> {
        Ok(Self { host })
    }

    fn on_message(&mut self, message: Message, _: u64) -> Result<(), PluginError> {
        if let Message::ActionInvoke(action) = message
            && action.action == "tool.hello-backend.greet"
        {
            let Greet { name } = action
                .arguments()
                .map_err(|_| vosu_status::VOSU_ERR_INVALID_ARGUMENT)?;
            let answer = format!(
                "Hello, {name}! This is native code in process {}.",
                std::process::id()
            );
            let status = self.host.send(
                &Message::ActionResult(ActionResult {
                    invocation: action.invocation,
                    status: ActionStatus::Ok,
                    value: Some(CborValue::Text(answer)),
                    code: None,
                    message: None,
                }),
                0,
            );
            if status != vosu_status::VOSU_OK {
                return Err(status.into());
            }
        }
        Ok(())
    }
}

export_plugin!(Hello);
