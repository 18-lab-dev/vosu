//! Native Linux D-Bus StatusNotifierItem (`org.kde.StatusNotifierItem`) and
//! `com.canonical.dbusmenu` protocol loop.

use std::io;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

pub(super) use super::tray_dbus_wire::session_bus_address;
use super::tray_dbus_wire::{
    BusAddress, Decoder, Encoder, FLAG_NO_REPLY_EXPECTED, MSG_ERROR, MSG_METHOD_CALL, MSG_SIGNAL,
    Message, authenticate, build_error_reply, build_method_call, build_method_return, build_signal,
    connect, read_message,
};

const SNI_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const SNI_IFACE: &str = "org.kde.StatusNotifierItem";
const MENU_IFACE: &str = "com.canonical.dbusmenu";
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";
const INTROSPECT_IFACE: &str = "org.freedesktop.DBus.Introspectable";
const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";

const ROOT_INTROSPECT_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <node name="StatusNotifierItem"/>
  <node name="MenuBar"/>
</node>"#;

const SNI_INTROSPECT_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect"><arg name="xml" type="s" direction="out"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.Properties">
    <method name="Get"><arg name="interface" type="s" direction="in"/><arg name="property" type="s" direction="in"/><arg name="value" type="v" direction="out"/></method>
    <method name="GetAll"><arg name="interface" type="s" direction="in"/><arg name="props" type="a{sv}" direction="out"/></method>
    <method name="Set"><arg name="interface" type="s" direction="in"/><arg name="property" type="s" direction="in"/><arg name="value" type="v" direction="in"/></method>
  </interface>
  <interface name="org.kde.StatusNotifierItem">
    <method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
    <method name="Scroll"><arg name="delta" type="i" direction="in"/><arg name="orientation" type="s" direction="in"/></method>
    <property name="Category" type="s" access="read"/>
    <property name="Id" type="s" access="read"/>
    <property name="Title" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="WindowId" type="i" access="read"/>
    <property name="IconName" type="s" access="read"/>
    <property name="IconPixmap" type="a(iiay)" access="read"/>
    <property name="OverlayIconName" type="s" access="read"/>
    <property name="OverlayIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionIconName" type="s" access="read"/>
    <property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
    <property name="AttentionMovieName" type="s" access="read"/>
    <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
    <property name="ItemIsMenu" type="b" access="read"/>
    <property name="Menu" type="o" access="read"/>
    <property name="IconThemePath" type="s" access="read"/>
    <signal name="NewTitle"/>
    <signal name="NewToolTip"/>
  </interface>
</node>"#;

const MENU_INTROSPECT_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect"><arg name="xml" type="s" direction="out"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.Properties">
    <method name="Get"><arg name="interface" type="s" direction="in"/><arg name="property" type="s" direction="in"/><arg name="value" type="v" direction="out"/></method>
    <method name="GetAll"><arg name="interface" type="s" direction="in"/><arg name="props" type="a{sv}" direction="out"/></method>
  </interface>
  <interface name="com.canonical.dbusmenu">
    <method name="GetLayout"><arg name="parentId" type="i" direction="in"/><arg name="recursionDepth" type="i" direction="in"/><arg name="propertyNames" type="as" direction="in"/><arg name="revision" type="u" direction="out"/><arg name="layout" type="(ia{sv}av)" direction="out"/></method>
    <method name="GetGroupProperties"><arg name="ids" type="ai" direction="in"/><arg name="propertyNames" type="as" direction="in"/><arg name="properties" type="a(ia{sv})" direction="out"/></method>
    <method name="GetProperty"><arg name="id" type="i" direction="in"/><arg name="name" type="s" direction="in"/><arg name="value" type="v" direction="out"/></method>
    <method name="Event"><arg name="id" type="i" direction="in"/><arg name="eventId" type="s" direction="in"/><arg name="data" type="v" direction="in"/><arg name="timestamp" type="u" direction="in"/></method>
    <method name="EventGroup"><arg name="events" type="a(isvu)" direction="in"/><arg name="idErrors" type="ai" direction="out"/></method>
    <method name="AboutToShow"><arg name="id" type="i" direction="in"/><arg name="needUpdate" type="b" direction="out"/></method>
    <method name="AboutToShowGroup"><arg name="ids" type="ai" direction="in"/><arg name="updatesNeeded" type="ai" direction="out"/><arg name="idErrors" type="ai" direction="out"/></method>
    <property name="Version" type="u" access="read"/>
    <property name="TextDirection" type="s" access="read"/>
    <property name="Status" type="s" access="read"/>
    <property name="IconThemePath" type="as" access="read"/>
  </interface>
</node>"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pixmap {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MenuEntry {
    pub(super) label: String,
    pub(super) enabled: bool,
}

pub(super) trait StatusNotifierBackend: Send {
    fn id(&self) -> String;
    fn title(&self) -> String;
    fn icon_name(&self) -> String;
    fn icon_pixmap(&self) -> &[Pixmap];
    fn tool_tip(&self) -> (String, String);
    fn activate(&mut self, x: i32, y: i32);
    fn refresh_menu(&mut self) -> Vec<MenuEntry>;
    fn activate_menu_item(&mut self, index: usize);
}

pub(super) async fn run<B: StatusNotifierBackend>(
    address: BusAddress,
    mut backend: B,
    stop: CancellationToken,
) -> io::Result<()> {
    let stream = tokio::select! {
        biased;
        _ = stop.cancelled() => return Ok(()),
        result = connect(&address) => result?,
    };
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    authenticate(
        &mut reader,
        &mut write_half,
        vosu_sys::platform::effective_user_id(),
    )
    .await?;

    let mut serial = 1_u32;
    let hello_serial = next_serial(&mut serial);
    let hello = build_method_call(
        hello_serial,
        0,
        DBUS_SERVICE,
        DBUS_PATH,
        DBUS_SERVICE,
        "Hello",
        "",
        &[],
    );
    write_half.write_all(&hello).await?;
    write_half.flush().await?;

    let mut pending_incoming = Vec::new();
    wait_for_reply(&mut reader, hello_serial, &stop, &mut pending_incoming).await?;

    let service_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let req_serial = next_serial(&mut serial);
    let mut req_body = Encoder::new();
    req_body.write_string(&service_name);
    req_body.write_u32(4); // DBUS_NAME_FLAG_DO_NOT_QUEUE
    let req = build_method_call(
        req_serial,
        0,
        DBUS_SERVICE,
        DBUS_PATH,
        DBUS_SERVICE,
        "RequestName",
        "su",
        &req_body.buf,
    );
    write_half.write_all(&req).await?;
    write_half.flush().await?;
    wait_for_reply(&mut reader, req_serial, &stop, &mut pending_incoming).await?;

    let match_rule = format!(
        "type='signal',sender='{DBUS_SERVICE}',interface='{DBUS_SERVICE}',member='NameOwnerChanged',arg0='{WATCHER_SERVICE}'"
    );
    let mut match_body = Encoder::new();
    match_body.write_string(&match_rule);
    let add_match = build_method_call(
        next_serial(&mut serial),
        FLAG_NO_REPLY_EXPECTED,
        DBUS_SERVICE,
        DBUS_PATH,
        DBUS_SERVICE,
        "AddMatch",
        "s",
        &match_body.buf,
    );
    write_half.write_all(&add_match).await?;
    let mut state = TrayState {
        menu: MenuState::default(),
        title: backend.title(),
        tool_tip: backend.tool_tip(),
    };
    register_with_watcher(&mut write_half, &mut serial, &service_name).await?;
    write_half.flush().await?;

    for msg in pending_incoming {
        handle_message(
            msg,
            &mut backend,
            &mut state,
            &mut write_half,
            &mut serial,
            &service_name,
        )
        .await?;
    }

    loop {
        let msg = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            result = read_message(&mut reader) => result?,
        };
        handle_message(
            msg,
            &mut backend,
            &mut state,
            &mut write_half,
            &mut serial,
            &service_name,
        )
        .await?;
    }
    Ok(())
}

async fn wait_for_reply<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    expected_serial: u32,
    stop: &CancellationToken,
    buffered: &mut Vec<Message>,
) -> io::Result<Message> {
    loop {
        let msg = tokio::select! {
            biased;
            _ = stop.cancelled() => return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled")),
            result = read_message(reader) => result?,
        };
        if msg.reply_serial == Some(expected_serial) {
            if msg.msg_type == MSG_ERROR {
                return Err(io::Error::other(format!(
                    "D-Bus error: {}",
                    msg.error_name.as_deref().unwrap_or("unknown")
                )));
            }
            return Ok(msg);
        }
        buffered.push(msg);
    }
}

async fn register_with_watcher<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    serial: &mut u32,
    service_name: &str,
) -> io::Result<()> {
    let mut body = Encoder::new();
    body.write_string(service_name);
    let msg = build_method_call(
        next_serial(serial),
        FLAG_NO_REPLY_EXPECTED,
        WATCHER_SERVICE,
        WATCHER_PATH,
        WATCHER_SERVICE,
        "RegisterStatusNotifierItem",
        "s",
        &body.buf,
    );
    writer.write_all(&msg).await
}

fn next_serial(serial: &mut u32) -> u32 {
    let current = *serial;
    *serial = current.wrapping_add(1).max(1);
    current
}

struct TrayState {
    menu: MenuState,
    title: String,
    tool_tip: (String, String),
}

impl TrayState {
    async fn update_properties<B: StatusNotifierBackend, W: tokio::io::AsyncWrite + Unpin>(
        &mut self,
        backend: &B,
        writer: &mut W,
        serial: &mut u32,
    ) -> io::Result<()> {
        let title = backend.title();
        if self.title != title {
            self.title = title;
            writer
                .write_all(&build_signal(
                    next_serial(serial),
                    SNI_PATH,
                    SNI_IFACE,
                    "NewTitle",
                ))
                .await?;
        }
        let tool_tip = backend.tool_tip();
        if self.tool_tip != tool_tip {
            self.tool_tip = tool_tip;
            writer
                .write_all(&build_signal(
                    next_serial(serial),
                    SNI_PATH,
                    SNI_IFACE,
                    "NewToolTip",
                ))
                .await?;
        }
        Ok(())
    }
}

fn updates_properties(msg: &Message) -> bool {
    matches!(
        (
            msg.path.as_deref(),
            msg.interface.as_deref(),
            msg.member.as_deref()
        ),
        (
            Some(SNI_PATH),
            None | Some("" | SNI_IFACE),
            Some("Activate" | "SecondaryActivate" | "Scroll")
        ) | (
            Some(MENU_PATH),
            None | Some("" | MENU_IFACE),
            Some("Event" | "EventGroup")
        )
    )
}

#[derive(Default)]
struct MenuState {
    revision: u32,
    items: Vec<MenuEntry>,
}

impl MenuState {
    fn sync<B: StatusNotifierBackend>(&mut self, backend: &mut B) -> bool {
        let updated = backend.refresh_menu();
        if updated != self.items || self.revision == 0 {
            self.items = updated;
            self.revision = self.revision.wrapping_add(1).max(1);
            true
        } else {
            false
        }
    }
}

async fn handle_message<B: StatusNotifierBackend, W: tokio::io::AsyncWrite + Unpin>(
    msg: Message,
    backend: &mut B,
    state: &mut TrayState,
    writer: &mut W,
    serial: &mut u32,
    service_name: &str,
) -> io::Result<()> {
    match msg.msg_type {
        MSG_SIGNAL => {
            if msg.interface.as_deref() == Some(DBUS_SERVICE)
                && msg.member.as_deref() == Some("NameOwnerChanged")
            {
                let mut dec = Decoder::new(&msg.body, msg.little_endian);
                if let (Ok(name), Ok(_old_owner), Ok(new_owner)) =
                    (dec.read_string(), dec.read_string(), dec.read_string())
                    && name == WATCHER_SERVICE
                    && !new_owner.is_empty()
                {
                    register_with_watcher(writer, serial, service_name).await?;
                    writer.flush().await?;
                }
            }
        }
        MSG_METHOD_CALL => {
            let reply = dispatch_method_call(&msg, backend, &mut state.menu);
            let update_properties = reply.is_ok() && updates_properties(&msg);
            if msg.flags & FLAG_NO_REPLY_EXPECTED == 0 {
                let bytes = match reply {
                    Ok((sig, body)) => build_method_return(
                        next_serial(serial),
                        msg.serial,
                        msg.sender.as_deref(),
                        sig,
                        &body,
                    ),
                    Err((error_name, detail)) => build_error_reply(
                        next_serial(serial),
                        msg.serial,
                        msg.sender.as_deref(),
                        error_name,
                        &detail,
                    ),
                };
                writer.write_all(&bytes).await?;
            }
            if update_properties {
                state.update_properties(backend, writer, serial).await?;
            }
            writer.flush().await?;
        }
        _ => {}
    }
    Ok(())
}

type DispatchResult = Result<(&'static str, Vec<u8>), (&'static str, String)>;

fn dispatch_method_call<B: StatusNotifierBackend>(
    msg: &Message,
    backend: &mut B,
    menu: &mut MenuState,
) -> DispatchResult {
    let path = msg.path.as_deref().unwrap_or("");
    let iface = msg.interface.as_deref().unwrap_or("");
    let member = msg.member.as_deref().unwrap_or("");

    if (iface.is_empty() || iface == INTROSPECT_IFACE) && member == "Introspect" {
        let xml = match path {
            "/" => ROOT_INTROSPECT_XML,
            SNI_PATH => SNI_INTROSPECT_XML,
            MENU_PATH => MENU_INTROSPECT_XML,
            _ => {
                return Err((
                    "org.freedesktop.DBus.Error.UnknownObject",
                    format!("Unknown object {path}"),
                ));
            }
        };
        let mut enc = Encoder::new();
        enc.write_string(xml);
        return Ok(("s", enc.buf));
    }

    match path {
        SNI_PATH => dispatch_sni(iface, member, &msg.body, msg.little_endian, backend),
        MENU_PATH => dispatch_menu(iface, member, &msg.body, msg.little_endian, backend, menu),
        _ => Err((
            "org.freedesktop.DBus.Error.UnknownObject",
            format!("Unknown object {path}"),
        )),
    }
}

fn dispatch_sni<B: StatusNotifierBackend>(
    iface: &str,
    member: &str,
    body: &[u8],
    little_endian: bool,
    backend: &mut B,
) -> DispatchResult {
    let mut dec = Decoder::new(body, little_endian);
    if iface == PROPS_IFACE {
        match member {
            "Get" => {
                let target_iface = dec.read_string().map_err(invalid_args)?;
                let prop = dec.read_string().map_err(invalid_args)?;
                if !target_iface.is_empty() && target_iface != SNI_IFACE {
                    return Err((
                        "org.freedesktop.DBus.Error.UnknownInterface",
                        format!("Unknown interface {target_iface}"),
                    ));
                }
                let mut enc = Encoder::new();
                write_sni_property(&mut enc, backend, &prop)?;
                return Ok(("v", enc.buf));
            }
            "GetAll" => {
                let target_iface = dec.read_string().map_err(invalid_args)?;
                if !target_iface.is_empty() && target_iface != SNI_IFACE {
                    return Err((
                        "org.freedesktop.DBus.Error.UnknownInterface",
                        format!("Unknown interface {target_iface}"),
                    ));
                }
                let mut enc = Encoder::new();
                write_all_sni_properties(&mut enc, backend);
                return Ok(("a{sv}", enc.buf));
            }
            "Set" => {
                return Err((
                    "org.freedesktop.DBus.Error.PropertyReadOnly",
                    "StatusNotifierItem properties are read-only".into(),
                ));
            }
            _ => {}
        }
    }

    if iface.is_empty() || iface == SNI_IFACE {
        match member {
            "Activate" => {
                let x = dec.read_i32().map_err(invalid_args)?;
                let y = dec.read_i32().map_err(invalid_args)?;
                backend.activate(x, y);
                return Ok(("", Vec::new()));
            }
            "SecondaryActivate" | "ContextMenu" | "Scroll" => return Ok(("", Vec::new())),
            _ => {}
        }
    }

    Err((
        "org.freedesktop.DBus.Error.UnknownMethod",
        format!("Unknown method {iface}.{member}"),
    ))
}

fn write_sni_property<B: StatusNotifierBackend>(
    enc: &mut Encoder,
    backend: &B,
    prop: &str,
) -> Result<(), (&'static str, String)> {
    match prop {
        "Category" => enc.write_variant("s", |e| e.write_string("ApplicationStatus")),
        "Id" => enc.write_variant("s", |e| e.write_string(&backend.id())),
        "Title" => enc.write_variant("s", |e| e.write_string(&backend.title())),
        "Status" => enc.write_variant("s", |e| e.write_string("Active")),
        "WindowId" => enc.write_variant("i", |e| e.write_i32(0)),
        "IconName" => enc.write_variant("s", |e| e.write_string(&backend.icon_name())),
        "IconPixmap" => enc.write_variant("a(iiay)", |e| write_pixmaps(e, backend.icon_pixmap())),
        "OverlayIconName" | "AttentionIconName" | "AttentionMovieName" | "IconThemePath" => {
            enc.write_variant("s", |e| e.write_string(""))
        }
        "OverlayIconPixmap" | "AttentionIconPixmap" => {
            enc.write_variant("a(iiay)", |e| write_pixmaps(e, &[]))
        }
        "ToolTip" => {
            let (icon_name, title) = backend.tool_tip();
            enc.write_variant("(sa(iiay)ss)", |e| {
                e.write_struct(|s| {
                    s.write_string(&icon_name);
                    write_pixmaps(s, &[]);
                    s.write_string(&title);
                    s.write_string("");
                });
            });
        }
        "ItemIsMenu" => enc.write_variant("b", |e| e.write_bool(false)),
        "Menu" => enc.write_variant("o", |e| e.write_object_path(MENU_PATH)),
        _ => {
            return Err((
                "org.freedesktop.DBus.Error.UnknownProperty",
                format!("Unknown property {prop}"),
            ));
        }
    }
    Ok(())
}

fn write_all_sni_properties<B: StatusNotifierBackend>(enc: &mut Encoder, backend: &B) {
    const NAMES: [&str; 16] = [
        "Category",
        "Id",
        "Title",
        "Status",
        "WindowId",
        "IconName",
        "IconPixmap",
        "OverlayIconName",
        "OverlayIconPixmap",
        "AttentionIconName",
        "AttentionIconPixmap",
        "AttentionMovieName",
        "ToolTip",
        "ItemIsMenu",
        "Menu",
        "IconThemePath",
    ];
    enc.write_array(8, |arr| {
        for name in NAMES {
            arr.write_dict_entry(|entry| {
                entry.write_string(name);
                let _ = write_sni_property(entry, backend, name);
            });
        }
    });
}

fn write_pixmaps(enc: &mut Encoder, pixmaps: &[Pixmap]) {
    enc.write_array(8, |arr| {
        for icon in pixmaps {
            arr.write_struct(|s| {
                s.write_i32(icon.width);
                s.write_i32(icon.height);
                s.write_array(1, |bytes| bytes.buf.extend_from_slice(&icon.data));
            });
        }
    });
}

fn dispatch_menu<B: StatusNotifierBackend>(
    iface: &str,
    member: &str,
    body: &[u8],
    little_endian: bool,
    backend: &mut B,
    menu: &mut MenuState,
) -> DispatchResult {
    let mut dec = Decoder::new(body, little_endian);
    if iface == PROPS_IFACE {
        match member {
            "Get" => {
                let target_iface = dec.read_string().map_err(invalid_args)?;
                let prop = dec.read_string().map_err(invalid_args)?;
                if !target_iface.is_empty() && target_iface != MENU_IFACE {
                    return Err((
                        "org.freedesktop.DBus.Error.UnknownInterface",
                        format!("Unknown interface {target_iface}"),
                    ));
                }
                let mut enc = Encoder::new();
                write_menu_property(&mut enc, &prop)?;
                return Ok(("v", enc.buf));
            }
            "GetAll" => {
                let target_iface = dec.read_string().map_err(invalid_args)?;
                if !target_iface.is_empty() && target_iface != MENU_IFACE {
                    return Err((
                        "org.freedesktop.DBus.Error.UnknownInterface",
                        format!("Unknown interface {target_iface}"),
                    ));
                }
                let mut enc = Encoder::new();
                enc.write_array(8, |arr| {
                    for prop in ["Version", "TextDirection", "Status", "IconThemePath"] {
                        arr.write_dict_entry(|entry| {
                            entry.write_string(prop);
                            let _ = write_menu_property(entry, prop);
                        });
                    }
                });
                return Ok(("a{sv}", enc.buf));
            }
            _ => {}
        }
    }

    if iface.is_empty() || iface == MENU_IFACE {
        match member {
            "GetLayout" => {
                let parent_id = dec.read_i32().map_err(invalid_args)?;
                let recursion_depth = dec.read_i32().map_err(invalid_args)?;
                menu.sync(backend);
                let mut enc = Encoder::new();
                enc.write_u32(menu.revision);
                write_menu_layout(&mut enc, parent_id, recursion_depth, &menu.items);
                return Ok(("u(ia{sv}av)", enc.buf));
            }
            "GetGroupProperties" => {
                let ids = dec.read_i32_array().map_err(invalid_args)?;
                if menu.revision == 0 {
                    menu.sync(backend);
                }
                let mut enc = Encoder::new();
                enc.write_array(8, |arr| {
                    for id in ids {
                        if id == 0 {
                            arr.write_struct(|s| {
                                s.write_i32(0);
                                write_root_menu_props(s);
                            });
                        } else if let Some(item) = id
                            .checked_sub(1)
                            .and_then(|i| usize::try_from(i).ok())
                            .and_then(|i| menu.items.get(i))
                        {
                            arr.write_struct(|s| {
                                s.write_i32(id);
                                write_item_menu_props(s, item);
                            });
                        }
                    }
                });
                return Ok(("a(ia{sv})", enc.buf));
            }
            "GetProperty" => {
                let id = dec.read_i32().map_err(invalid_args)?;
                let name = dec.read_string().map_err(invalid_args)?;
                if menu.revision == 0 {
                    menu.sync(backend);
                }
                let mut enc = Encoder::new();
                if id == 0 && name == "children-display" {
                    enc.write_variant("s", |e| e.write_string("submenu"));
                    return Ok(("v", enc.buf));
                }
                if let Some(item) = id
                    .checked_sub(1)
                    .and_then(|idx| usize::try_from(idx).ok())
                    .and_then(|idx| menu.items.get(idx))
                {
                    match name.as_str() {
                        "label" => enc.write_variant("s", |e| e.write_string(&item.label)),
                        "enabled" => enc.write_variant("b", |e| e.write_bool(item.enabled)),
                        "visible" => enc.write_variant("b", |e| e.write_bool(true)),
                        "type" => enc.write_variant("s", |e| e.write_string("standard")),
                        _ => {
                            return Err((
                                "org.freedesktop.DBus.Error.InvalidArgs",
                                format!("Unknown menu property {name}"),
                            ));
                        }
                    }
                    return Ok(("v", enc.buf));
                }
                return Err((
                    "org.freedesktop.DBus.Error.InvalidArgs",
                    format!("Unknown menu item {id}"),
                ));
            }
            "Event" => {
                let id = dec.read_i32().map_err(invalid_args)?;
                let event_id = dec.read_string().map_err(invalid_args)?;
                if event_id == "clicked"
                    && let Some(index) = id.checked_sub(1).and_then(|i| usize::try_from(i).ok())
                {
                    backend.activate_menu_item(index);
                }
                return Ok(("", Vec::new()));
            }
            "EventGroup" => {
                let byte_len = dec.read_u32().map_err(invalid_args)? as usize;
                dec.pad(8).map_err(invalid_args)?;
                let end = dec
                    .pos
                    .checked_add(byte_len)
                    .ok_or_else(|| invalid_args("overflow"))?;
                if end > dec.data.len() {
                    return Err(invalid_args("truncated EventGroup"));
                }
                let mut id_errors = Vec::new();
                while dec.pos < end {
                    dec.pad(8).map_err(invalid_args)?;
                    let id = dec.read_i32().map_err(invalid_args)?;
                    let event_id = dec.read_string().map_err(invalid_args)?;
                    dec.skip_variant().map_err(invalid_args)?;
                    let _timestamp = dec.read_u32().map_err(invalid_args)?;
                    if event_id == "clicked" {
                        if let Some(index) = id.checked_sub(1).and_then(|i| usize::try_from(i).ok())
                            && index < menu.items.len()
                        {
                            backend.activate_menu_item(index);
                        } else {
                            id_errors.push(id);
                        }
                    }
                }
                let mut enc = Encoder::new();
                enc.write_array(4, |arr| {
                    for id in id_errors {
                        arr.write_i32(id);
                    }
                });
                return Ok(("ai", enc.buf));
            }
            "AboutToShow" => {
                let _id = dec.read_i32().map_err(invalid_args)?;
                let changed = menu.sync(backend);
                let mut enc = Encoder::new();
                enc.write_bool(changed);
                return Ok(("b", enc.buf));
            }
            "AboutToShowGroup" => {
                let ids = dec.read_i32_array().map_err(invalid_args)?;
                let changed = menu.sync(backend);
                let mut enc = Encoder::new();
                enc.write_array(4, |arr| {
                    if changed {
                        for &id in &ids {
                            if id == 0 {
                                arr.write_i32(0);
                            }
                        }
                    }
                });
                enc.write_array(4, |_| {});
                return Ok(("aiai", enc.buf));
            }
            _ => {}
        }
    }

    Err((
        "org.freedesktop.DBus.Error.UnknownMethod",
        format!("Unknown method {iface}.{member}"),
    ))
}

fn write_menu_property(enc: &mut Encoder, prop: &str) -> Result<(), (&'static str, String)> {
    match prop {
        "Version" => enc.write_variant("u", |e| e.write_u32(3)),
        "TextDirection" => enc.write_variant("s", |e| e.write_string("ltr")),
        "Status" => enc.write_variant("s", |e| e.write_string("normal")),
        "IconThemePath" => enc.write_variant("as", |e| e.write_array(4, |_| {})),
        _ => {
            return Err((
                "org.freedesktop.DBus.Error.UnknownProperty",
                format!("Unknown property {prop}"),
            ));
        }
    }
    Ok(())
}

fn write_menu_layout(enc: &mut Encoder, parent_id: i32, recursion_depth: i32, items: &[MenuEntry]) {
    enc.write_struct(|root| {
        if parent_id == 0 {
            root.write_i32(0);
            write_root_menu_props(root);
            root.write_array(1, |children| {
                if recursion_depth != 0 {
                    for (index, item) in items.iter().enumerate() {
                        children.write_variant("(ia{sv}av)", |child| {
                            child.write_struct(|node| {
                                node.write_i32((index + 1) as i32);
                                write_item_menu_props(node, item);
                                node.write_array(1, |_| {});
                            });
                        });
                    }
                }
            });
        } else if let Some(item) = parent_id
            .checked_sub(1)
            .and_then(|idx| usize::try_from(idx).ok())
            .and_then(|idx| items.get(idx))
        {
            root.write_i32(parent_id);
            write_item_menu_props(root, item);
            root.write_array(1, |_| {});
        } else {
            root.write_i32(parent_id);
            root.write_array(8, |_| {});
            root.write_array(1, |_| {});
        }
    });
}

fn write_root_menu_props(enc: &mut Encoder) {
    enc.write_array(8, |arr| {
        arr.write_dict_entry(|entry| {
            entry.write_string("children-display");
            entry.write_variant("s", |v| v.write_string("submenu"));
        });
    });
}

fn write_item_menu_props(enc: &mut Encoder, item: &MenuEntry) {
    enc.write_array(8, |arr| {
        arr.write_dict_entry(|entry| {
            entry.write_string("label");
            entry.write_variant("s", |v| v.write_string(&item.label));
        });
        arr.write_dict_entry(|entry| {
            entry.write_string("enabled");
            entry.write_variant("b", |v| v.write_bool(item.enabled));
        });
        arr.write_dict_entry(|entry| {
            entry.write_string("visible");
            entry.write_variant("b", |v| v.write_bool(true));
        });
        arr.write_dict_entry(|entry| {
            entry.write_string("type");
            entry.write_variant("s", |v| v.write_string("standard"));
        });
    });
}

fn invalid_args(detail: impl Into<String>) -> (&'static str, String) {
    ("org.freedesktop.DBus.Error.InvalidArgs", detail.into())
}

#[cfg(test)]
#[path = "tray_dbus_tests.rs"]
mod tests;
