//! Optional desktop affordance; failures never prevent the daemon from serving.
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::tray_logs as logs;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OpenRequest {
    Dashboard,
    OverlaysFolder,
    ConfigFolder,
    Logs,
}

/// Called on each activation, so listener reloads do not leave a stale URL.
pub type DashboardUrl = Arc<dyn Fn() -> String + Send + Sync>;

/// Called on each folder activation, so live overlay-root changes stay current.
pub type FolderPath = Arc<dyn Fn() -> PathBuf + Send + Sync>;

/// Non-blocking status/tooltip text provider (must not perform I/O or lock across awaits).
pub type StatusLine = Arc<dyn Fn() -> String + Send + Sync>;

/// Dynamic targets opened from the system tray.
pub struct TrayTargets {
    pub dashboard_url: Option<DashboardUrl>,
    pub overlays_dir: FolderPath,
    pub config_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub status_line: StatusLine,
    #[cfg(windows)]
    pub startup_notice: Option<String>,
}

pub const SETUP_NEEDED_STATUS: &str = "vosu — setup needed (run vosu --setup)";

/// Builds the tray tooltip/status text without blocking.
pub fn format_status_line(address: Option<&str>, capability_warning: bool) -> String {
    if capability_warning {
        SETUP_NEEDED_STATUS.to_owned()
    } else if let Some(address) = address.filter(|value| !value.is_empty()) {
        format!("vosu — {address}")
    } else {
        "vosu".to_owned()
    }
}

#[derive(Clone)]
struct Actions {
    open: mpsc::Sender<OpenRequest>,
    quit: CancellationToken,
    /// False when the dashboard is off (A7.3): the menu has no **Open
    /// dashboard** and activating the icon opens nothing.
    dashboard: bool,
}

impl Actions {
    fn open(&self) {
        // Coalesce repeated clicks while a browser launch is pending.
        if self.dashboard {
            let _ = self.open.try_send(OpenRequest::Dashboard);
        }
    }

    fn overlays_folder(&self) {
        let _ = self.open.try_send(OpenRequest::OverlaysFolder);
    }

    fn config_folder(&self) {
        let _ = self.open.try_send(OpenRequest::ConfigFolder);
    }

    fn logs(&self) {
        let _ = self.open.try_send(OpenRequest::Logs);
    }

    fn quit(&self) {
        self.quit.cancel();
    }
}

/// Owned by the ordinary daemon role. Drop requests teardown without blocking.
pub struct TrayHandle {
    stop: CancellationToken,
    service: Option<JoinHandle<()>>,
    opener: Option<JoinHandle<()>>,
}

impl TrayHandle {
    /// Best-effort removal, with a hard bound even if the desktop is unresponsive.
    pub async fn shutdown(&mut self) {
        self.stop.cancel();
        if let Some(opener) = self.opener.take() {
            opener.abort();
        }
        if let Some(mut task) = self.service.take()
            && tokio::time::timeout(Duration::from_secs(1), &mut task)
                .await
                .is_err()
        {
            task.abort();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(opener) = self.opener.take() {
            opener.abort();
        }
        // Do not abort the service here: it owns the icon and must remove it.
        // Its cancellation path is independently bounded on Linux.
    }
}

/// Start inside a Tokio runtime, after the listener is ready. No desktop is required.
///
/// `targets.dashboard_url` is `None` when the dashboard is off: the tray then
/// omits **Open dashboard** and keeps folder shortcuts, **Show logs**, and
/// **Quit**.
pub fn start(targets: TrayTargets, shutdown: CancellationToken) -> TrayHandle {
    #[cfg(target_os = "linux")]
    let Some(bus_address) = super::tray_dbus::session_bus_address() else {
        tracing::debug!("Desktop tray unavailable: no D-Bus session bus");
        return TrayHandle {
            stop: CancellationToken::new(),
            service: None,
            opener: None,
        };
    };
    #[cfg(windows)]
    let startup_notice = targets.startup_notice;
    let TrayTargets {
        dashboard_url,
        overlays_dir,
        config_dir,
        logs_dir,
        status_line,
        ..
    } = targets;
    let dashboard = dashboard_url.is_some();
    let config_dir: Arc<std::path::Path> = config_dir.into();
    let logs_dir: Arc<std::path::Path> = logs_dir.into();
    let stop = CancellationToken::new();
    let (open, mut requests) = mpsc::channel(1);
    let opener_stop = stop.clone();
    let opener = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = opener_stop.cancelled() => break,
                request = requests.recv() => {
                    let Some(request) = request else { break; };
                    enum Action {
                        Url(String),
                        Folder(PathBuf, &'static str),
                        Logs(Arc<std::path::Path>),
                    }
                    let action = match (request, &dashboard_url) {
                        (OpenRequest::Dashboard, Some(dashboard_url)) => {
                            Action::Url(dashboard_url())
                        }
                        (OpenRequest::Dashboard, None) => continue,
                        (OpenRequest::OverlaysFolder, _) => {
                            Action::Folder(overlays_dir(), "overlays")
                        }
                        (OpenRequest::ConfigFolder, _) => {
                            Action::Folder(config_dir.to_path_buf(), "config")
                        }
                        (OpenRequest::Logs, _) => Action::Logs(Arc::clone(&logs_dir)),
                    };
                    // OS launch may block; never run it on a runtime/UI thread.
                    let _ = tokio::task::spawn_blocking(move || match action {
                        Action::Url(url) => {
                            if let Err(error) = vosu_sys::process_spawn::open_detached(url) {
                                tracing::debug!(%error, "Tray dashboard launch unavailable");
                            }
                        }
                        Action::Folder(path, label) => {
                            if let Err(error) = vosu_sys::process_spawn::open_detached(&path) {
                                tracing::warn!(
                                    %error,
                                    folder = label,
                                    path = %path.display(),
                                    "Tray folder launch unavailable"
                                );
                            }
                        }
                        Action::Logs(logs_dir) => {
                            if let Err(error) = logs::show_logs(&logs_dir) {
                                tracing::warn!(%error, "Tray log launch unavailable");
                            }
                        }
                    })
                    .await;
                }
            }
        }
    });
    let actions = Actions {
        open,
        quit: shutdown,
        dashboard,
    };
    #[cfg(windows)]
    let service = platform::start(actions, status_line, stop.clone(), startup_notice);
    #[cfg(target_os = "linux")]
    let service = platform::start(bus_address, actions, status_line, stop.clone());
    #[cfg(not(any(target_os = "linux", windows)))]
    let service = platform::start(actions, status_line, stop.clone());
    TrayHandle {
        stop,
        service: Some(service),
        opener: Some(opener),
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::super::tray_dbus::{self, MenuEntry, Pixmap, StatusNotifierBackend};
    use super::super::tray_png::decode_rgba_png;
    use super::*;
    use std::sync::LazyLock;

    static EMBEDDED_ICONS: LazyLock<Vec<Pixmap>> = LazyLock::new(|| match embedded_icons() {
        Ok(icons) => icons,
        Err(error) => {
            tracing::debug!(%error, "Tray pixmap unavailable; using theme icon");
            Vec::new()
        }
    });

    struct ToolTip {
        icon_name: String,
        title: String,
    }

    struct StandardItem<T> {
        label: String,
        enabled: bool,
        activate: Box<dyn Fn(&mut T) + Send + Sync>,
    }

    enum MenuItem<T> {
        Standard(StandardItem<T>),
    }

    impl<T> From<StandardItem<T>> for MenuItem<T> {
        fn from(item: StandardItem<T>) -> Self {
            Self::Standard(item)
        }
    }

    struct LinuxTray {
        actions: Actions,
        status: StatusLine,
        icon: Vec<Pixmap>,
    }

    impl LinuxTray {
        fn id(&self) -> String {
            "vosu".into()
        }
        fn title(&self) -> String {
            "vosu".into()
        }
        fn icon_name(&self) -> String {
            "vosu".into()
        }
        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                icon_name: "vosu".into(),
                title: (self.status)(),
            }
        }
        fn activate(&mut self, _: i32, _: i32) {
            self.actions.open();
        }
        fn menu(&self) -> Vec<MenuItem<Self>> {
            let mut menu = Vec::with_capacity(6);
            let status = (self.status)();
            if status == SETUP_NEEDED_STATUS {
                menu.push(
                    StandardItem {
                        label: status,
                        enabled: false,
                        activate: Box::new(|_: &mut Self| {}),
                    }
                    .into(),
                );
            }
            if self.actions.dashboard {
                menu.push(
                    StandardItem {
                        label: "Open dashboard".into(),
                        enabled: true,
                        activate: Box::new(|tray: &mut Self| tray.actions.open()),
                    }
                    .into(),
                );
            }
            menu.push(
                StandardItem {
                    label: "Open overlays folder".into(),
                    enabled: true,
                    activate: Box::new(|tray: &mut Self| tray.actions.overlays_folder()),
                }
                .into(),
            );
            menu.push(
                StandardItem {
                    label: "Open config folder".into(),
                    enabled: true,
                    activate: Box::new(|tray: &mut Self| tray.actions.config_folder()),
                }
                .into(),
            );
            menu.push(
                StandardItem {
                    label: "Show logs".into(),
                    enabled: true,
                    activate: Box::new(|tray: &mut Self| tray.actions.logs()),
                }
                .into(),
            );
            menu.push(
                StandardItem {
                    label: "Quit".into(),
                    enabled: true,
                    activate: Box::new(|tray: &mut Self| tray.actions.quit()),
                }
                .into(),
            );
            menu
        }
    }

    struct TrayRunner {
        tray: LinuxTray,
        menu_snapshot: Vec<MenuItem<LinuxTray>>,
    }

    impl StatusNotifierBackend for TrayRunner {
        fn id(&self) -> String {
            self.tray.id()
        }
        fn title(&self) -> String {
            self.tray.title()
        }
        fn icon_name(&self) -> String {
            self.tray.icon_name()
        }
        fn icon_pixmap(&self) -> &[Pixmap] {
            if !self.tray.icon.is_empty() {
                return &self.tray.icon;
            }
            &EMBEDDED_ICONS
        }
        fn tool_tip(&self) -> (String, String) {
            let tip = self.tray.tool_tip();
            (tip.icon_name, tip.title)
        }
        fn activate(&mut self, x: i32, y: i32) {
            self.tray.activate(x, y);
        }
        fn refresh_menu(&mut self) -> Vec<MenuEntry> {
            self.menu_snapshot = self.tray.menu();
            self.menu_snapshot
                .iter()
                .map(|MenuItem::Standard(item)| MenuEntry {
                    label: item.label.clone(),
                    enabled: item.enabled,
                })
                .collect()
        }
        fn activate_menu_item(&mut self, index: usize) {
            let snapshot = std::mem::take(&mut self.menu_snapshot);
            if let Some(MenuItem::Standard(item)) = snapshot.get(index)
                && item.enabled
            {
                (item.activate)(&mut self.tray);
            }
            self.menu_snapshot = snapshot;
        }
    }

    #[cold]
    #[inline(never)]
    pub(super) fn start(
        address: crate::desktop::tray_dbus_wire::BusAddress,
        actions: Actions,
        status: StatusLine,
        stop: CancellationToken,
    ) -> JoinHandle<()> {
        tokio::spawn(async move {
            let runner = TrayRunner {
                tray: LinuxTray {
                    actions,
                    status,
                    icon: Vec::new(),
                },
                menu_snapshot: Vec::new(),
            };
            if let Err(error) = tray_dbus::run(address, runner, stop).await {
                tracing::debug!(%error, "Desktop tray unavailable");
            }
        })
    }

    /// Pre-rendered tray sizes (scripts/render-brand.py); the host picks the closest, so
    /// panels at 16–24 px get the pixel-fitted art instead of a scaled-down master.
    const ICONS: [&[u8]; 6] = [
        include_bytes!("../../../../assets/branding/icons/vosu-16.png"),
        include_bytes!("../../../../assets/branding/icons/vosu-22.png"),
        include_bytes!("../../../../assets/branding/icons/vosu-24.png"),
        include_bytes!("../../../../assets/branding/icons/vosu-32.png"),
        include_bytes!("../../../../assets/branding/icons/vosu-48.png"),
        include_bytes!("../../../../assets/branding/icons/vosu-64.png"),
    ];

    fn embedded_icons() -> Result<Vec<Pixmap>, Box<dyn std::error::Error>> {
        ICONS.into_iter().map(decode_icon).collect()
    }

    fn decode_icon(png: &[u8]) -> Result<Pixmap, Box<dyn std::error::Error>> {
        let decoded = decode_rgba_png(png)?;
        Ok(Pixmap {
            width: i32::try_from(decoded.width)?,
            height: i32::try_from(decoded.height)?,
            data: rgba_to_argb(&decoded.rgba),
        })
    }

    // StatusNotifierItem uses network byte order ARGB, not native-endian u32s.
    fn rgba_to_argb(rgba: &[u8]) -> Vec<u8> {
        rgba.chunks_exact(4)
            .flat_map(|pixel| [pixel[3], pixel[0], pixel[1], pixel[2]])
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sha2::{Digest, Sha256};

        #[test]
        fn embedded_pixmaps_have_sni_shape() {
            let icons = embedded_icons().unwrap();
            let sizes: Vec<_> = icons.iter().map(|icon| (icon.width, icon.height)).collect();
            assert_eq!(
                sizes,
                [(16, 16), (22, 22), (24, 24), (32, 32), (48, 48), (64, 64)]
            );
            for icon in &icons {
                assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
            }
            const EXPECTED_SHA256: [&str; 6] = [
                "17fb8dddd1e227fbe02c205ba480885507df744dea6d23b2c688287063b0286c",
                "676a0d1ba44046637bb9f07e6634e22f5876458cb3656d20a8b3ec67037bd878",
                "63ab9f2b46fd26a5b629c4ae113241c74b9415e7748ec1b3b7e7905c2a42091b",
                "d1f8da455122b5c803879143ae854c0b2bce2e554e5445aef9fee18b634e4431",
                "74f2143a67a49d0198ce59769da822dd7fa250218796fc8fdd64a04a58ed9f4a",
                "0344042d141a52c5da70186da3a72f77ada2288f795476d8d8681575408e4897",
            ];
            for (icon, expected) in icons.iter().zip(EXPECTED_SHA256) {
                let digest = Sha256::digest(&icon.data);
                let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!(hex, expected);
            }
        }
        #[test]
        fn rgba_is_network_order_argb() {
            assert_eq!(rgba_to_argb(&[10, 20, 30, 40]), [40, 10, 20, 30]);
        }
        #[test]
        fn menu_actions_are_bounded_and_cancel() {
            let (open, mut receiver) = mpsc::channel(1);
            let quit = CancellationToken::new();
            let mut tray = LinuxTray {
                actions: Actions {
                    open,
                    quit: quit.clone(),
                    dashboard: true,
                },
                status: Arc::new(|| "vosu — http://127.0.0.1:24051".into()),
                icon: vec![],
            };
            assert_eq!(tray.tool_tip().title, "vosu — http://127.0.0.1:24051");
            let menu = tray.menu();
            let MenuItem::Standard(item) = &menu[0];
            assert_eq!(item.label, "Open dashboard");
            (item.activate)(&mut tray);
            (item.activate)(&mut tray);
            assert_eq!(receiver.try_recv().unwrap(), OpenRequest::Dashboard);
            assert!(receiver.try_recv().is_err());
            let MenuItem::Standard(item) = &menu[1];
            assert_eq!(item.label, "Open overlays folder");
            (item.activate)(&mut tray);
            (item.activate)(&mut tray);
            assert_eq!(receiver.try_recv().unwrap(), OpenRequest::OverlaysFolder);
            assert!(receiver.try_recv().is_err());
            let MenuItem::Standard(item) = &menu[2];
            assert_eq!(item.label, "Open config folder");
            (item.activate)(&mut tray);
            (item.activate)(&mut tray);
            assert_eq!(receiver.try_recv().unwrap(), OpenRequest::ConfigFolder);
            assert!(receiver.try_recv().is_err());
            let MenuItem::Standard(item) = &menu[3];
            assert_eq!(item.label, "Show logs");
            (item.activate)(&mut tray);
            (item.activate)(&mut tray);
            assert_eq!(receiver.try_recv().unwrap(), OpenRequest::Logs);
            assert!(receiver.try_recv().is_err());
            let MenuItem::Standard(item) = &menu[4];
            assert_eq!(item.label, "Quit");
            (item.activate)(&mut tray);
            assert!(quit.is_cancelled());
        }
        #[test]
        fn dashboard_off_menu_never_opens_a_dead_dashboard() {
            let (open, mut receiver) = mpsc::channel(1);
            let quit = CancellationToken::new();
            let mut tray = LinuxTray {
                actions: Actions {
                    open,
                    quit: quit.clone(),
                    dashboard: false,
                },
                status: Arc::new(|| "vosu — http://127.0.0.1:24050".into()),
                icon: vec![],
            };
            let menu = tray.menu();
            let labels: Vec<_> = menu
                .iter()
                .map(|MenuItem::Standard(item)| item.label.as_str())
                .collect();
            assert_eq!(
                labels,
                [
                    "Open overlays folder",
                    "Open config folder",
                    "Show logs",
                    "Quit"
                ]
            );
            // Clicking the icon itself opens nothing either.
            tray.activate(0, 0);
            assert!(receiver.try_recv().is_err());
            let MenuItem::Standard(item) = &menu[0];
            (item.activate)(&mut tray);
            assert_eq!(receiver.try_recv().unwrap(), OpenRequest::OverlaysFolder);
            let MenuItem::Standard(item) = &menu[1];
            (item.activate)(&mut tray);
            assert_eq!(receiver.try_recv().unwrap(), OpenRequest::ConfigFolder);
            let MenuItem::Standard(item) = &menu[2];
            (item.activate)(&mut tray);
            assert_eq!(receiver.try_recv().unwrap(), OpenRequest::Logs);
            let MenuItem::Standard(item) = &menu[3];
            (item.activate)(&mut tray);
            assert!(quit.is_cancelled());
        }
        #[test]
        fn capability_warning_surfaces_in_tooltip_and_disabled_menu_header() {
            let (open, _) = mpsc::channel(1);
            let tray = LinuxTray {
                actions: Actions {
                    open,
                    quit: CancellationToken::new(),
                    dashboard: true,
                },
                status: Arc::new(|| format_status_line(Some("http://127.0.0.1:24051"), true)),
                icon: vec![],
            };
            assert_eq!(tray.tool_tip().title, SETUP_NEEDED_STATUS);
            let menu = tray.menu();
            let MenuItem::Standard(item) = &menu[0];
            assert_eq!(item.label, SETUP_NEEDED_STATUS);
            assert!(!item.enabled);
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        ffi::c_void,
        mem::size_of,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    };

    const CALLBACK: u32 = WM_APP + 1;
    const OPEN: usize = 1;
    const QUIT: usize = 2;
    const LOGS: usize = 3;
    const OVERLAYS: usize = 4;
    const CONFIG: usize = 5;
    const MENU: [(usize, &str); 5] = [
        (OPEN, "Open dashboard"),
        (OVERLAYS, "Open overlays folder"),
        (CONFIG, "Open config folder"),
        (LOGS, "Show logs"),
        (QUIT, "Quit"),
    ];
    /// The popup's items; without the dashboard (A7.3) there is no `OPEN`.
    fn menu_items(dashboard: bool) -> impl Iterator<Item = (usize, &'static str)> {
        MENU.into_iter()
            .filter(move |(id, _)| dashboard || *id != OPEN)
    }

    fn write_tip(dst: &mut [u16], text: &str) {
        dst.fill(0);
        let limit = dst.len() - 1;
        let mut len = 0;
        for ch in text.chars() {
            let mut buf = [0_u16; 2];
            let encoded = ch.encode_utf16(&mut buf);
            if len + encoded.len() > limit {
                break;
            }
            dst[len..len + encoded.len()].copy_from_slice(encoded);
            len += encoded.len();
        }
    }

    struct State {
        actions: Actions,
        status: StatusLine,
        last_tip: String,
        stop: CancellationToken,
        taskbar_created: u32,
        icon: NOTIFYICONDATAW,
    }

    pub(super) fn start(
        actions: Actions,
        status: StatusLine,
        stop: CancellationToken,
        startup_notice: Option<String>,
    ) -> JoinHandle<()> {
        let (done, finished) = tokio::sync::oneshot::channel();
        let result = std::thread::Builder::new()
            .name("vosu-tray".into())
            .spawn(move || {
                // SAFETY: `run` is `unsafe fn` only because it owns Win32
                // handles for its lifetime; those handles are used only on
                // this dedicated thread, and window state outlives the
                // window and is reclaimed after `DestroyWindow` returns.
                unsafe {
                    run(actions, status, stop, startup_notice);
                }
                let _ = done.send(());
            });
        if let Err(error) = result {
            tracing::debug!(%error, "Desktop tray thread unavailable");
        }
        tokio::spawn(async move {
            let _ = finished.await;
        })
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    unsafe fn run(
        actions: Actions,
        status: StatusLine,
        stop: CancellationToken,
        startup_notice: Option<String>,
    ) {
        // SAFETY: Win32 handles are used only on their owning thread; window state
        // outlives the window and is reclaimed after DestroyWindow returns.
        unsafe {
            let instance = GetModuleHandleW(null());
            let class_name = wide("vosu-tray");
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class_name.as_ptr(),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return;
            }
            let initial_tip = (status)();
            let mut state = Box::new(State {
                actions,
                status,
                last_tip: initial_tip.clone(),
                stop,
                taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                icon: NOTIFYICONDATAW::default(),
            });
            // An invisible top-level window (not HWND_MESSAGE) receives Explorer restart broadcasts.
            let window = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                (&mut *state as *mut State).cast::<c_void>(),
            );
            if window.is_null() {
                UnregisterClassW(class_name.as_ptr(), instance);
                return;
            }
            // Extract the first embedded executable icon; debug binaries may lack it.
            let mut icon = null_mut();
            let mut executable = vec![0_u16; 32768];
            let length = windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW(
                instance,
                executable.as_mut_ptr(),
                executable.len() as u32,
            );
            if length > 0 && (length as usize) < executable.len() {
                ExtractIconExW(executable.as_ptr(), 0, null_mut(), &mut icon, 1);
            }
            let owned_icon = !icon.is_null();
            if icon.is_null() {
                icon = LoadIconW(null_mut(), IDI_APPLICATION);
            }
            state.icon.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            state.icon.hWnd = window;
            state.icon.uID = 1;
            state.icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
            state.icon.uCallbackMessage = CALLBACK;
            state.icon.hIcon = icon;
            write_tip(&mut state.icon.szTip, &initial_tip);
            if let Some(notice) = startup_notice {
                state.icon.uFlags |= NIF_INFO;
                state.icon.dwInfoFlags = NIIF_INFO;
                write_tip(&mut state.icon.szInfoTitle, "vosu storage location");
                write_tip(&mut state.icon.szInfo, &notice);
            }
            let registered = Shell_NotifyIconW(NIM_ADD, &state.icon) != 0;
            // Explorer restarts and status updates must not repeat the notice.
            state.icon.uFlags &= !NIF_INFO;
            if registered && SetTimer(window, 1, 100, None) != 0 {
                let mut message = MSG::default();
                while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            Shell_NotifyIconW(NIM_DELETE, &state.icon);
            KillTimer(window, 1);
            DestroyWindow(window);
            if owned_icon {
                DestroyIcon(icon);
            }
            UnregisterClassW(class_name.as_ptr(), instance);
        }
    }

    unsafe extern "system" fn window_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: GWLP_USERDATA points to run's Box until after DestroyWindow;
        // callbacks are serial on this thread. No pointer escapes this module.
        unsafe {
            if message == WM_NCCREATE {
                let create = &*(lparam as *const CREATESTRUCTW);
                SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            let pointer = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut State;
            if !pointer.is_null() {
                let state = &mut *pointer;
                if message == WM_TIMER {
                    if state.stop.is_cancelled() {
                        EndMenu();
                        PostQuitMessage(0);
                        return 0;
                    }
                    let tip = (state.status)();
                    if tip != state.last_tip {
                        write_tip(&mut state.icon.szTip, &tip);
                        state.last_tip = tip;
                        Shell_NotifyIconW(NIM_MODIFY, &state.icon);
                    }
                }
                if state.taskbar_created != 0 && message == state.taskbar_created {
                    Shell_NotifyIconW(NIM_ADD, &state.icon);
                    return 0;
                }
                if message == CALLBACK {
                    match lparam as u32 {
                        WM_LBUTTONUP => state.actions.open(),
                        WM_RBUTTONUP | WM_CONTEXTMENU => {
                            let menu = CreatePopupMenu();
                            if !menu.is_null() {
                                for (id, label) in menu_items(state.actions.dashboard) {
                                    AppendMenuW(menu, MF_STRING, id, wide(label).as_ptr());
                                }
                                let mut point = POINT::default();
                                GetCursorPos(&mut point);
                                SetForegroundWindow(window);
                                let command = TrackPopupMenu(
                                    menu,
                                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                                    point.x,
                                    point.y,
                                    0,
                                    window,
                                    null(),
                                );
                                DestroyMenu(menu);
                                PostMessageW(window, WM_NULL, 0, 0);
                                match command as usize {
                                    OPEN => state.actions.open(),
                                    OVERLAYS => state.actions.overlays_folder(),
                                    CONFIG => state.actions.config_folder(),
                                    LOGS => state.actions.logs(),
                                    QUIT => state.actions.quit(),
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                    return 0;
                }
            }
            DefWindowProcW(window, message, wparam, lparam)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn windows_strings_are_terminated() {
            assert_eq!(wide("vosu"), vec![118, 111, 115, 117, 0]);
        }

        #[test]
        fn write_tip_truncates_and_nul_terminates() {
            let mut tip = [1_u16; 128];
            write_tip(&mut tip, "vosu — http://127.0.0.1:24051");
            let end = tip.iter().position(|&unit| unit == 0).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&tip[..end]),
                "vosu — http://127.0.0.1:24051"
            );
            let long = "a".repeat(200);
            write_tip(&mut tip, &long);
            assert_eq!(tip[127], 0);
            assert_eq!(tip.iter().position(|&unit| unit == 0), Some(127));
        }

        #[test]
        fn menu_includes_log_viewer_and_folders() {
            assert_eq!(
                MENU,
                [
                    (OPEN, "Open dashboard"),
                    (OVERLAYS, "Open overlays folder"),
                    (CONFIG, "Open config folder"),
                    (LOGS, "Show logs"),
                    (QUIT, "Quit")
                ]
            );
            assert_ne!(LOGS, OPEN);
            assert_ne!(LOGS, QUIT);
            assert_ne!(OVERLAYS, CONFIG);
        }

        #[test]
        fn dashboard_off_menu_has_no_open_dashboard() {
            assert_eq!(menu_items(true).collect::<Vec<_>>(), MENU);
            assert_eq!(
                menu_items(false).collect::<Vec<_>>(),
                [
                    (OVERLAYS, "Open overlays folder"),
                    (CONFIG, "Open config folder"),
                    (LOGS, "Show logs"),
                    (QUIT, "Quit")
                ]
            );
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::*;
    pub(super) fn start(_: Actions, _: StatusLine, _: CancellationToken) -> JoinHandle<()> {
        tokio::spawn(async {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_coalesce_and_cancel_without_a_desktop() {
        let (open, mut requests) = mpsc::channel(1);
        let quit = CancellationToken::new();
        let actions = Actions {
            open,
            quit: quit.clone(),
            dashboard: true,
        };
        actions.open();
        actions.open();
        assert_eq!(requests.try_recv().unwrap(), OpenRequest::Dashboard);
        assert!(requests.try_recv().is_err());
        actions.logs();
        actions.logs();
        assert_eq!(requests.try_recv().unwrap(), OpenRequest::Logs);
        assert!(requests.try_recv().is_err());
        actions.quit();
        assert!(quit.is_cancelled());
    }

    #[test]
    fn dashboard_off_actions_never_request_the_dashboard() {
        let (open, mut requests) = mpsc::channel(1);
        let actions = Actions {
            open,
            quit: CancellationToken::new(),
            dashboard: false,
        };
        actions.open();
        assert!(requests.try_recv().is_err());
        actions.logs();
        assert_eq!(requests.try_recv().unwrap(), OpenRequest::Logs);
        actions.overlays_folder();
        assert_eq!(requests.try_recv().unwrap(), OpenRequest::OverlaysFolder);
        actions.config_folder();
        assert_eq!(requests.try_recv().unwrap(), OpenRequest::ConfigFolder);
    }

    #[test]
    fn status_line_prioritizes_capability_warning_then_address_then_brand() {
        assert_eq!(
            format_status_line(Some("http://127.0.0.1:24051"), true),
            SETUP_NEEDED_STATUS
        );
        assert_eq!(
            format_status_line(Some("http://127.0.0.1:24051"), false),
            "vosu — http://127.0.0.1:24051"
        );
        assert_eq!(format_status_line(Some(""), false), "vosu");
        assert_eq!(format_status_line(None, false), "vosu");
    }

    #[tokio::test]
    async fn owner_shutdown_signals_and_waits_for_teardown() {
        let stop = CancellationToken::new();
        let service_stop = stop.clone();
        let removed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let service_removed = removed.clone();
        let service = tokio::spawn(async move {
            vosu_proptest::bounded!(service_stop.cancelled());
            service_removed.store(true, std::sync::atomic::Ordering::Release);
        });
        let opener = tokio::spawn(std::future::pending());
        let mut handle = TrayHandle {
            stop,
            service: Some(service),
            opener: Some(opener),
        };
        vosu_proptest::bounded!(handle.shutdown());
        assert!(removed.load(std::sync::atomic::Ordering::Acquire));
        assert!(handle.service.is_none());
        vosu_proptest::bounded!(handle.shutdown());
    }
}
