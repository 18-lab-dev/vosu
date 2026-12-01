use vosu_plugin_api::{
    ActionResult, ActionStatus, CborValue, HostServices, Init, Message, Plugin, PluginError,
    VtableHostServices, export_plugin, vosu_status,
};

struct Hello {
    host: VtableHostServices,
    greeting: String,
}

fn greeting(settings: CborValue) -> String {
    if let CborValue::Map(entries) = settings {
        for (key, value) in entries {
            if key.as_text() == Some("greeting")
                && let CborValue::Text(text) = value
            {
                return text;
            }
        }
    }
    "Hello from vosu!".into()
}

impl Plugin for Hello {
    fn create(host: VtableHostServices, init: Init) -> Result<Self, PluginError> {
        Ok(Self {
            host,
            greeting: greeting(init.settings),
        })
    }

    fn on_message(&mut self, message: Message, _: u64) -> Result<(), PluginError> {
        match message {
            Message::SettingsChanged(settings) => self.greeting = greeting(settings.values),
            Message::ActionInvoke(action) if action.action == "example.hello.greet" => {
                let status = self.host.send(
                    &Message::ActionResult(ActionResult {
                        invocation: action.invocation,
                        status: ActionStatus::Ok,
                        value: Some(CborValue::Text(self.greeting.clone())),
                        code: None,
                        message: None,
                    }),
                    0,
                );
                if status != vosu_status::VOSU_OK {
                    return Err(status.into());
                }
            }
            _ => {}
        }
        Ok(())
    }
}

export_plugin!(Hello);
