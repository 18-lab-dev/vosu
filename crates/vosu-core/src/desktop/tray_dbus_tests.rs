use super::super::tray_dbus_wire::{MSG_METHOD_RETURN, parse_bus_address};
use super::*;
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

struct TestBackend {
    // An activation changes the properties once, like a backend whose status is updated.
    activated: Vec<(i32, i32)>,
    clicked: Vec<usize>,
    items: Vec<MenuEntry>,
    pixmaps: Vec<Pixmap>,
}

impl StatusNotifierBackend for TestBackend {
    fn id(&self) -> String {
        "vosu".into()
    }
    fn title(&self) -> String {
        if self.activated.is_empty() {
            "vosu"
        } else {
            "vosu (active)"
        }
        .into()
    }
    fn icon_name(&self) -> String {
        "vosu".into()
    }
    fn icon_pixmap(&self) -> &[Pixmap] {
        &self.pixmaps
    }
    fn tool_tip(&self) -> (String, String) {
        (self.title(), "vosu — http://127.0.0.1:24051".into())
    }
    fn activate(&mut self, x: i32, y: i32) {
        self.activated.push((x, y));
    }
    fn refresh_menu(&mut self) -> Vec<MenuEntry> {
        self.items.clone()
    }
    fn activate_menu_item(&mut self, index: usize) {
        self.clicked.push(index);
    }
}

#[test]
fn parses_unix_path_and_abstract_bus_addresses() {
    assert_eq!(
        parse_bus_address("unix:path=/run/user/1000/bus"),
        Some(BusAddress::UnixPath(PathBuf::from("/run/user/1000/bus")))
    );
    assert_eq!(
        parse_bus_address("unix:path=/tmp/a%20b/bus,guid=1234"),
        Some(BusAddress::UnixPath(PathBuf::from("/tmp/a b/bus")))
    );
    assert_eq!(
        parse_bus_address("tcp:host=127.0.0.1;unix:abstract=/tmp/dbus-abc"),
        Some(BusAddress::UnixAbstract(b"/tmp/dbus-abc".to_vec()))
    );
    assert_eq!(parse_bus_address("tcp:host=127.0.0.1"), None);
}

#[tokio::test]
async fn dbus_wire_framing_roundtrips_method_call_and_menu_dispatch() {
    let mut backend = TestBackend {
        activated: Vec::new(),
        clicked: Vec::new(),
        items: vec![
            MenuEntry {
                label: "Open dashboard".into(),
                enabled: true,
            },
            MenuEntry {
                label: "Quit".into(),
                enabled: true,
            },
        ],
        pixmaps: vec![Pixmap {
            width: 1,
            height: 1,
            data: vec![255, 1, 2, 3],
        }],
    };
    let mut menu = MenuState::default();

    let mut act_body = Encoder::new();
    act_body.write_i32(10);
    act_body.write_i32(20);
    let raw = build_method_call(
        7,
        0,
        "org.kde.StatusNotifierItem-1-1",
        SNI_PATH,
        SNI_IFACE,
        "Activate",
        "ii",
        &act_body.buf,
    );
    let decoded = read_message(&mut BufReader::new(raw.as_slice()))
        .await
        .unwrap();
    assert_eq!(decoded.serial, 7);
    assert_eq!(decoded.path.as_deref(), Some(SNI_PATH));
    assert_eq!(decoded.member.as_deref(), Some("Activate"));
    let (sig, body) = dispatch_method_call(&decoded, &mut backend, &mut menu).unwrap();
    assert_eq!(sig, "");
    assert!(body.is_empty());
    assert_eq!(backend.activated, [(10, 20)]);

    let mut get_body = Encoder::new();
    get_body.write_string(SNI_IFACE);
    get_body.write_string("IconPixmap");
    let get_msg = Message {
        msg_type: MSG_METHOD_CALL,
        flags: 0,
        serial: 8,
        path: Some(SNI_PATH.into()),
        interface: Some(PROPS_IFACE.into()),
        member: Some("Get".into()),
        error_name: None,
        reply_serial: None,
        sender: Some(":1.1".into()),
        body: get_body.buf,
        little_endian: true,
    };
    let (sig, pix_body) = dispatch_method_call(&get_msg, &mut backend, &mut menu).unwrap();
    assert_eq!(sig, "v");
    let mut dec = Decoder::new(&pix_body, true);
    assert_eq!(dec.read_signature().unwrap(), "a(iiay)");

    let mut layout_body = Encoder::new();
    layout_body.write_i32(0);
    layout_body.write_i32(-1);
    layout_body.write_array(4, |_| {});
    let layout_msg = Message {
        msg_type: MSG_METHOD_CALL,
        flags: 0,
        serial: 9,
        path: Some(MENU_PATH.into()),
        interface: Some(MENU_IFACE.into()),
        member: Some("GetLayout".into()),
        error_name: None,
        reply_serial: None,
        sender: Some(":1.1".into()),
        body: layout_body.buf,
        little_endian: true,
    };
    let (sig, out_layout) = dispatch_method_call(&layout_msg, &mut backend, &mut menu).unwrap();
    assert_eq!(sig, "u(ia{sv}av)");
    let mut dec = Decoder::new(&out_layout, true);
    assert_eq!(dec.read_u32().unwrap(), 1);

    let mut evt_body = Encoder::new();
    evt_body.write_i32(2);
    evt_body.write_string("clicked");
    evt_body.write_variant("s", |v| v.write_string(""));
    evt_body.write_u32(0);
    let evt_msg = Message {
        msg_type: MSG_METHOD_CALL,
        flags: 0,
        serial: 10,
        path: Some(MENU_PATH.into()),
        interface: Some(MENU_IFACE.into()),
        member: Some("Event".into()),
        error_name: None,
        reply_serial: None,
        sender: Some(":1.1".into()),
        body: evt_body.buf,
        little_endian: true,
    };
    dispatch_method_call(&evt_msg, &mut backend, &mut menu).unwrap();
    assert_eq!(backend.clicked, [1]);
}

#[test]
fn get_group_properties_ignores_minimum_id() {
    let mut backend = TestBackend {
        activated: Vec::new(),
        clicked: Vec::new(),
        items: Vec::new(),
        pixmaps: Vec::new(),
    };
    let mut menu = MenuState::default();
    let mut body = Encoder::new();
    body.write_array(4, |ids| ids.write_i32(i32::MIN));
    body.write_array(4, |_| {});
    let (sig, result) = dispatch_menu(
        MENU_IFACE,
        "GetGroupProperties",
        &body.buf,
        true,
        &mut backend,
        &mut menu,
    )
    .unwrap();
    assert_eq!(sig, "a(ia{sv})");
    assert_eq!(Decoder::new(&result, true).read_u32().unwrap(), 0);
}

#[tokio::test]
async fn unix_socket_handshake_registers_and_stops_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("bus");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let stop = CancellationToken::new();
    let task_stop = stop.clone();

    let backend = TestBackend {
        activated: Vec::new(),
        clicked: Vec::new(),
        items: vec![MenuEntry {
            label: "Quit".into(),
            enabled: true,
        }],
        pixmaps: Vec::new(),
    };
    let client = tokio::spawn(run(BusAddress::UnixPath(sock), backend, task_stop));

    let (stream, _) = vosu_proptest::bounded!(listener.accept()).unwrap();
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut nul = [0_u8; 1];
    vosu_proptest::bounded!(reader.read_exact(&mut nul)).unwrap();
    assert_eq!(nul[0], 0);
    let mut auth_line = String::new();
    vosu_proptest::bounded!(reader.read_line(&mut auth_line)).unwrap();
    assert!(auth_line.starts_with("AUTH EXTERNAL "));
    vosu_proptest::bounded!(write_half.write_all(b"OK 0123456789abcdef\r\n")).unwrap();
    let mut begin_line = String::new();
    vosu_proptest::bounded!(reader.read_line(&mut begin_line)).unwrap();
    assert_eq!(begin_line, "BEGIN\r\n");

    let hello = vosu_proptest::bounded!(read_message(&mut reader)).unwrap();
    assert_eq!(hello.member.as_deref(), Some("Hello"));
    let mut hello_reply_body = Encoder::new();
    hello_reply_body.write_string(":1.42");
    let hello_reply =
        build_method_return(1, hello.serial, Some(":1.42"), "s", &hello_reply_body.buf);
    vosu_proptest::bounded!(write_half.write_all(&hello_reply)).unwrap();

    let req = vosu_proptest::bounded!(read_message(&mut reader)).unwrap();
    assert_eq!(req.member.as_deref(), Some("RequestName"));
    let mut req_reply_body = Encoder::new();
    req_reply_body.write_u32(1);
    let req_reply = build_method_return(2, req.serial, Some(":1.42"), "u", &req_reply_body.buf);
    vosu_proptest::bounded!(write_half.write_all(&req_reply)).unwrap();

    let add_match = vosu_proptest::bounded!(read_message(&mut reader)).unwrap();
    assert_eq!(add_match.member.as_deref(), Some("AddMatch"));
    let reg = vosu_proptest::bounded!(read_message(&mut reader)).unwrap();
    assert_eq!(reg.member.as_deref(), Some("RegisterStatusNotifierItem"));

    let introspect = build_method_call(
        99,
        0,
        ":1.42",
        SNI_PATH,
        INTROSPECT_IFACE,
        "Introspect",
        "",
        &[],
    );
    vosu_proptest::bounded!(write_half.write_all(&introspect)).unwrap();
    let reply = vosu_proptest::bounded!(read_message(&mut reader)).unwrap();
    assert_eq!(reply.msg_type, MSG_METHOD_RETURN);
    assert_eq!(reply.reply_serial, Some(99));
    let mut dec = Decoder::new(&reply.body, reply.little_endian);
    let xml = dec.read_string().unwrap();
    assert!(xml.contains("org.kde.StatusNotifierItem"));

    let mut coords = Encoder::new();
    coords.write_i32(0);
    coords.write_i32(0);
    for serial in [100, 101] {
        let activate = build_method_call(
            serial,
            0,
            ":1.42",
            SNI_PATH,
            SNI_IFACE,
            "Activate",
            "ii",
            &coords.buf,
        );
        vosu_proptest::bounded!(write_half.write_all(&activate)).unwrap();
        let reply = vosu_proptest::bounded!(read_message(&mut reader)).unwrap();
        assert_eq!(reply.reply_serial, Some(serial));
        if serial == 100 {
            for member in ["NewTitle", "NewToolTip"] {
                let signal = vosu_proptest::bounded!(read_message(&mut reader)).unwrap();
                assert_eq!(signal.msg_type, MSG_SIGNAL);
                assert_eq!(signal.path.as_deref(), Some(SNI_PATH));
                assert_eq!(signal.interface.as_deref(), Some(SNI_IFACE));
                assert_eq!(signal.member.as_deref(), Some(member));
                assert!(signal.body.is_empty());
            }
        }
    }
    vosu_proptest::bounded!(write_half.write_all(&introspect)).unwrap();
    let reply = vosu_proptest::bounded!(read_message(&mut reader)).unwrap();
    assert_eq!(
        reply.reply_serial,
        Some(99),
        "unchanged properties must not emit signals"
    );

    stop.cancel();
    vosu_proptest::bounded!(client).unwrap().unwrap();
}
