use std::{
    error::Error,
    fmt,
    sync::{atomic::AtomicBool, Arc, Mutex},
};

use crate::config;
use crate::config::OverlayConfig;
use telemetry_engine::{RingBuffer, TelemetrySnapshot};

/// Telemetry state owned by the overlay host and read by every surface.
/// Acquisition writes a sample exactly once; surfaces only consume it.
#[derive(Clone)]
pub struct SharedRuntimeView {
    pub latest: Arc<Mutex<Option<TelemetrySnapshot>>>,
    pub history: Arc<Mutex<RingBuffer<TelemetrySnapshot>>>,
    pub host_stats: Arc<Mutex<HostRuntimeStats>>,
    pub host_running: Arc<AtomicBool>,
    pub surface_running: Arc<AtomicBool>,
    pub visible: Arc<AtomicBool>,
    pub edit_mode: Arc<AtomicBool>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct HostRuntimeStats {
    pub telemetry_hz: u64,
    pub acquisition_ms: f64,
    pub skipped_samples: u64,
    samples_since_refresh: u64,
    acquisition_micros_since_refresh: u64,
}

impl HostRuntimeStats {
    pub fn record_sample(&mut self, elapsed: std::time::Duration) {
        self.samples_since_refresh += 1;
        self.acquisition_micros_since_refresh += elapsed.as_micros() as u64;
    }

    pub fn record_skipped_sample(&mut self) {
        self.record_skipped_samples(1);
    }

    pub fn record_skipped_samples(&mut self, count: u64) {
        self.skipped_samples = self.skipped_samples.saturating_add(count);
    }

    pub fn refresh(&mut self) {
        self.telemetry_hz = self.samples_since_refresh;
        self.acquisition_ms = if self.samples_since_refresh == 0 {
            0.0
        } else {
            self.acquisition_micros_since_refresh as f64
                / self.samples_since_refresh as f64
                / 1_000.0
        };
        self.samples_since_refresh = 0;
        self.acquisition_micros_since_refresh = 0;
    }
}

#[cfg(test)]
mod shared_runtime_tests {
    use super::*;

    #[test]
    fn host_stats_count_acquisition_once_per_sample() {
        let mut stats = HostRuntimeStats::default();
        stats.record_sample(std::time::Duration::from_micros(200));
        stats.record_sample(std::time::Duration::from_micros(400));
        stats.record_skipped_samples(3);
        stats.refresh();

        assert_eq!(stats.telemetry_hz, 2);
        assert_eq!(stats.acquisition_ms, 0.3);
        assert_eq!(stats.skipped_samples, 3);
    }
}

#[cfg(windows)]
#[allow(dead_code)]
#[path = "d2d_backend.rs"]
mod d2d_backend;

#[derive(Debug)]
pub enum OverlayError {
    UnsupportedPlatform,
    WindowCreationFailed,
    Config(config::ConfigError),
}

impl fmt::Display for OverlayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                f.write_str("overlay rendering is only supported on Windows")
            }
            Self::WindowCreationFailed => {
                f.write_str("could not create the telemetry overlay window")
            }
            Self::Config(error) => write!(f, "{error}"),
        }
    }
}

impl Error for OverlayError {}

impl From<config::ConfigError> for OverlayError {
    fn from(error: config::ConfigError) -> Self {
        Self::Config(error)
    }
}

#[cfg(windows)]
mod windows_overlay {
    use std::{
        cell::{Cell, RefCell},
        ffi::c_void,
        fs,
        mem::zeroed,
        path::PathBuf,
        ptr,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        },
        thread,
        time::{Duration, Instant, SystemTime},
    };

    use telemetry_engine::{relative_neighbors, RingBuffer, TelemetrySnapshot};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
            CreateSolidBrush, DeleteDC, DeleteObject, EndPaint, FillRect, GetStockObject,
            InvalidateRect, LineTo, MoveToEx, Rectangle, RoundRect, ScreenToClient, SelectObject,
            SetBkMode, SetTextColor, TextOutW, HDC, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY,
            TRANSPARENT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::SetProcessDpiAwarenessContext,
            Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
                GetWindowRect, PostQuitMessage, RegisterClassW, SetLayeredWindowAttributes,
                ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GWL_EXSTYLE,
                HTBOTTOM, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTRIGHT, HWND_TOPMOST, LWA_ALPHA,
                LWA_COLORKEY, MSG, SWP_NOACTIVATE, SW_HIDE, SW_SHOW, WM_DESTROY, WM_DPICHANGED,
                WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP,
                WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_SIZE, WNDCLASSW, WS_EX_LAYERED,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    };

    use super::d2d_backend;
    use crate::config::{WidgetLayout, WidgetOptions, WidgetStyleConfig};

    use super::{
        config::parse_color, HostRuntimeStats, OverlayConfig, OverlayError, SharedRuntimeView,
    };

    const CLASS_NAME: &[u16] = &[
        'H' as u16, 'a' as u16, 's' as u16, 'h' as u16, 'O' as u16, 'v' as u16, 'e' as u16,
        'r' as u16, 'l' as u16, 'a' as u16, 'y' as u16, 0,
    ];
    const COLOR_KEY: u32 = 0x000000;
    const HOTKEY_TOGGLE_OVERLAY: i32 = 1;
    const HOTKEY_EDIT_MODE: i32 = 2;
    const HOTKEY_TOGGLE_COACHING: i32 = 3;
    const HOTKEY_CYCLE_PRESET: i32 = 4;
    const EDIT_HIT_MARGIN: i32 = 16;

    thread_local! {
        static WIDGET_RENDER_STATE: Cell<(f64, u32)> = const { Cell::new((1.0, COLOR_KEY)) };
        static TEXT_RENDER_STATE: Cell<(i32, i32)> = const { Cell::new((14, 500)) };
        static NATIVE_TEXT_ENABLED: Cell<bool> = const { Cell::new(false) };
        static NATIVE_SHAPE_COMMANDS: RefCell<Vec<d2d_backend::ShapeCommand>> = const { RefCell::new(Vec::new()) };
        static NATIVE_TEXT_COMMANDS: RefCell<Vec<d2d_backend::TextCommand>> = const { RefCell::new(Vec::new()) };
    }

    struct WidgetOpacityScope {
        previous: (f64, u32),
    }

    struct WidgetFontScope {
        previous: (i32, i32),
    }

    impl WidgetFontScope {
        fn new(config: &OverlayConfig, style: Option<&WidgetStyleConfig>) -> Self {
            let previous = TEXT_RENDER_STATE.with(|state| {
                let previous = state.get();
                let widget_scale = style.map_or(1.0, |value| value.font_scale);
                let height = text_font_height_with_scale(config, widget_scale);
                state.set((height, config.style.font_weight));
                previous
            });
            Self { previous }
        }
    }

    impl Drop for WidgetFontScope {
        fn drop(&mut self) {
            TEXT_RENDER_STATE.with(|state| state.set(self.previous));
        }
    }

    impl WidgetOpacityScope {
        fn new(opacity: f64) -> Self {
            let previous = WIDGET_RENDER_STATE.with(|state| {
                let previous = state.get();
                state.set((opacity.clamp(0.1, 1.0), previous.1));
                previous
            });
            Self { previous }
        }
    }

    impl Drop for WidgetOpacityScope {
        fn drop(&mut self) {
            WIDGET_RENDER_STATE.with(|state| state.set(self.previous));
        }
    }

    fn set_render_background(color: u32) {
        WIDGET_RENDER_STATE.with(|state| {
            let (opacity, _) = state.get();
            state.set((opacity, color));
        });
    }

    fn widget_color(color: u32) -> u32 {
        WIDGET_RENDER_STATE.with(|state| {
            let (opacity, background) = state.get();
            blend_color(color, background, opacity)
        })
    }

    fn blend_color(color: u32, background: u32, opacity: f64) -> u32 {
        let opacity = opacity.clamp(0.0, 1.0);
        let channel = |shift: u32| {
            let foreground = ((color >> shift) & 0xff) as f64;
            let background = ((background >> shift) & 0xff) as f64;
            (foreground * opacity + background * (1.0 - opacity)).round() as u32
        };
        channel(0) | (channel(8) << 8) | (channel(16) << 16)
    }

    fn begin_native_text(enabled: bool) {
        NATIVE_TEXT_ENABLED.with(|state| state.set(enabled));
        NATIVE_SHAPE_COMMANDS.with(|commands| commands.borrow_mut().clear());
        NATIVE_TEXT_COMMANDS.with(|commands| commands.borrow_mut().clear());
    }

    fn queue_shape(command: d2d_backend::ShapeCommand) {
        NATIVE_SHAPE_COMMANDS.with(|commands| commands.borrow_mut().push(command));
    }

    #[allow(dead_code)]
    fn take_native_shape_commands() -> Vec<d2d_backend::ShapeCommand> {
        NATIVE_SHAPE_COMMANDS.with(|commands| std::mem::take(&mut *commands.borrow_mut()))
    }

    #[allow(dead_code)]
    fn take_native_text_commands() -> Vec<d2d_backend::TextCommand> {
        NATIVE_TEXT_ENABLED.with(|state| state.set(false));
        NATIVE_TEXT_COMMANDS.with(|commands| std::mem::take(&mut *commands.borrow_mut()))
    }

    #[derive(Clone, Copy)]
    struct Area {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    }

    impl Area {
        fn right(self) -> i32 {
            self.x + self.width
        }

        fn bottom(self) -> i32 {
            self.y + self.height
        }

        fn contains(self, x: i32, y: i32) -> bool {
            x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum WidgetId {
        Telemetry,
        Inputs,
        LapTiming,
        Timing,
        Sectors,
        MiniSectors,
        Coaching,
        Performance,
        Extra(&'static str),
    }

    const EXTRA_WIDGET_IDS: &[&str] = &[
        "speed",
        "rpm",
        "lap_history",
        "position",
        "relative",
        "standings",
        "flags",
        "fuel",
        "tyres",
        "brakes",
        "electronics",
        "energy",
        "engine",
        "damage",
        "weather",
        "track_map",
    ];

    #[derive(Clone, Copy)]
    struct DragState {
        widget: WidgetId,
        start_mouse_x: i32,
        start_mouse_y: i32,
        start_x: i32,
        start_y: i32,
        start_width: i32,
        start_height: i32,
        resize: bool,
    }

    #[derive(Clone, Copy)]
    struct BarStyle {
        fill: u32,
        label: u32,
        reference: u32,
        line_width: i32,
    }

    #[derive(Clone)]
    struct SharedState {
        latest: Arc<Mutex<Option<TelemetrySnapshot>>>,
        history: Arc<Mutex<RingBuffer<TelemetrySnapshot>>>,
        running: Arc<AtomicBool>,
        visible: Arc<AtomicBool>,
        edit_mode: Arc<AtomicBool>,
        stats: Arc<Mutex<PerfStats>>,
        config: Arc<Mutex<OverlayConfig>>,
        config_path: Option<Arc<PathBuf>>,
        overlay_layer: Option<Arc<String>>,
        shared_runtime: Option<SharedRuntimeView>,
        applied_shared_window_state: Arc<Mutex<Option<(bool, bool)>>>,
        selected_widget: Arc<Mutex<Option<WidgetId>>>,
        drag: Arc<Mutex<Option<DragState>>>,
        d2d: Option<Arc<d2d_backend::D2dBackend>>,
        surface_ready: Option<std::sync::mpsc::SyncSender<Result<(), String>>>,
    }

    #[derive(Debug, Default)]
    struct PerfStats {
        telemetry_samples: u64,
        render_frames: u64,
        telemetry_hz: u64,
        render_fps: u64,
        acquisition_micros: u64,
        render_micros: u64,
        acquisition_ms: f64,
        render_ms: f64,
        skipped_samples: u64,
        dropped_frames: u64,
    }

    impl PerfStats {
        fn refresh(&mut self) {
            self.telemetry_hz = self.telemetry_samples;
            self.render_fps = self.render_frames;
            self.acquisition_ms = if self.telemetry_samples == 0 {
                0.0
            } else {
                self.acquisition_micros as f64 / self.telemetry_samples as f64 / 1_000.0
            };
            self.render_ms = if self.render_frames == 0 {
                0.0
            } else {
                self.render_micros as f64 / self.render_frames as f64 / 1_000.0
            };
            self.telemetry_samples = 0;
            self.render_frames = 0;
            self.acquisition_micros = 0;
            self.render_micros = 0;
        }
    }

    pub struct TelemetryOverlay {
        state: SharedState,
    }

    // A surface is moved into its dedicated UI thread before its Direct2D
    // target is created. No surface instance is shared between threads; this
    // marker documents that ownership boundary for the host coordinator.
    unsafe impl Send for TelemetryOverlay {}

    impl TelemetryOverlay {
        pub fn new() -> Result<Self, OverlayError> {
            Self::with_config(OverlayConfig::default())
        }

        pub fn with_config(config: OverlayConfig) -> Result<Self, OverlayError> {
            Self::with_config_source(config, None)
        }

        pub fn with_config_path(
            config: OverlayConfig,
            config_path: impl Into<PathBuf>,
        ) -> Result<Self, OverlayError> {
            Self::with_config_source(config, Some(config_path.into()))
        }

        fn with_config_source(
            config: OverlayConfig,
            config_path: Option<PathBuf>,
        ) -> Result<Self, OverlayError> {
            Self::with_config_source_and_layer(config, config_path, None)
        }

        pub fn with_config_path_and_layer(
            config: OverlayConfig,
            config_path: impl Into<PathBuf>,
            overlay_layer: Option<String>,
        ) -> Result<Self, OverlayError> {
            Self::with_config_source_and_layer(config, Some(config_path.into()), overlay_layer)
        }

        fn with_config_source_and_layer(
            config: OverlayConfig,
            config_path: Option<PathBuf>,
            overlay_layer: Option<String>,
        ) -> Result<Self, OverlayError> {
            let history_samples = config.window.history_samples;
            Ok(Self {
                state: SharedState {
                    latest: Arc::new(Mutex::new(None)),
                    history: Arc::new(Mutex::new(RingBuffer::new(history_samples))),
                    running: Arc::new(AtomicBool::new(true)),
                    visible: Arc::new(AtomicBool::new(true)),
                    edit_mode: Arc::new(AtomicBool::new(false)),
                    stats: Arc::new(Mutex::new(PerfStats::default())),
                    config: Arc::new(Mutex::new(config)),
                    config_path: config_path.map(Arc::new),
                    overlay_layer: overlay_layer.map(Arc::new),
                    shared_runtime: None,
                    applied_shared_window_state: Arc::new(Mutex::new(None)),
                    selected_widget: Arc::new(Mutex::new(None)),
                    drag: Arc::new(Mutex::new(None)),
                    d2d: None,
                    surface_ready: None,
                },
            })
        }

        pub fn run<F>(mut self, mut next_snapshot: F) -> Result<(), OverlayError>
        where
            F: FnMut() -> Option<TelemetrySnapshot> + Send + 'static,
        {
            let hwnd = match create_window(self.state.clone()) {
                Ok(hwnd) => hwnd,
                Err(error) => {
                    if let Some(ready) = self.state.surface_ready.take() {
                        let _ = ready.send(Err(error.to_string()));
                    }
                    return Err(error);
                }
            };
            if let Some(ready) = self.state.surface_ready.take() {
                let _ = ready.send(Ok(()));
            }
            let telemetry_state = self.state.clone();
            let telemetry_worker = self.state.shared_runtime.is_none().then(|| {
                thread::spawn(move || {
                    let mut next_sample = Instant::now();
                    while telemetry_state.running.load(Ordering::Relaxed) {
                        let sample_interval = telemetry_state
                            .config
                            .lock()
                            .ok()
                            .map(|config| Duration::from_millis(config.window.sample_ms))
                            .unwrap_or_else(|| Duration::from_millis(10));

                        let now = Instant::now();
                        if now < next_sample {
                            thread::sleep(next_sample - now);
                            continue;
                        }

                        let acquisition_started = Instant::now();
                        if let Some(snapshot) = next_snapshot() {
                            if let Ok(mut latest) = telemetry_state.latest.lock() {
                                *latest = Some(snapshot.clone());
                            }
                            if let Ok(mut history) = telemetry_state.history.lock() {
                                history.push(snapshot);
                            }
                            if let Ok(mut stats) = telemetry_state.stats.lock() {
                                stats.telemetry_samples += 1;
                                stats.acquisition_micros +=
                                    acquisition_started.elapsed().as_micros() as u64;
                            }
                        }
                        next_sample += sample_interval;
                        if next_sample < Instant::now() {
                            if let Ok(mut stats) = telemetry_state.stats.lock() {
                                stats.skipped_samples += 1;
                            }
                            next_sample = Instant::now() + sample_interval;
                        }
                    }
                })
            });

            let repaint_running = self.state.running.clone();
            let repaint_config = self.state.config.clone();
            let repaint_visible = self.state.visible.clone();
            let repaint_edit_mode = self.state.edit_mode.clone();
            let repaint_runtime = self.state.shared_runtime.clone();
            let repaint_hwnd = hwnd as isize;

            let repaint_stats = self.state.stats.clone();
            let repaint_worker = thread::spawn(move || {
                let hwnd = repaint_hwnd as HWND;
                let mut next_frame = Instant::now();
                while repaint_running.load(Ordering::Relaxed)
                    && repaint_runtime.as_ref().is_none_or(|runtime| {
                        runtime.host_running.load(Ordering::Relaxed)
                            && runtime.surface_running.load(Ordering::Relaxed)
                    })
                {
                    if !repaint_visible.load(Ordering::Relaxed)
                        && !repaint_edit_mode.load(Ordering::Relaxed)
                    {
                        thread::sleep(Duration::from_millis(200));
                        next_frame = Instant::now();
                        continue;
                    }
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    let refresh_hz = repaint_config
                        .lock()
                        .ok()
                        .map(|config| config.window.refresh_hz)
                        .unwrap_or(60);
                    let frame_duration =
                        Duration::from_micros((1_000_000 / refresh_hz.max(1)).max(1));
                    next_frame += frame_duration;
                    let now = Instant::now();
                    if now < next_frame {
                        thread::sleep(next_frame - now);
                    } else {
                        if let Ok(mut stats) = repaint_stats.lock() {
                            stats.dropped_frames += 1;
                        }
                        next_frame = now + frame_duration;
                    }
                }
            });

            let mut last_stats = Instant::now();
            let mut last_config_check = Instant::now();
            let mut config_mtime = self
                .state
                .config_path
                .as_ref()
                .and_then(|path| modified_time(path.as_ref()));
            let mut message: MSG = unsafe { zeroed() };

            'message_loop: loop {
                if self.state.shared_runtime.as_ref().is_some_and(|runtime| {
                    !runtime.host_running.load(Ordering::Relaxed)
                        || !runtime.surface_running.load(Ordering::Relaxed)
                }) {
                    unsafe { DestroyWindow(hwnd) };
                    break 'message_loop;
                }
                unsafe {
                    while windows_sys::Win32::UI::WindowsAndMessaging::PeekMessageW(
                        &mut message,
                        ptr::null_mut(),
                        0,
                        0,
                        windows_sys::Win32::UI::WindowsAndMessaging::PM_REMOVE,
                    ) != 0
                    {
                        if message.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT {
                            self.state.running.store(false, Ordering::Relaxed);
                            break 'message_loop;
                        }
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }

                if last_stats.elapsed() >= Duration::from_secs(1) {
                    if let Ok(mut stats) = self.state.stats.lock() {
                        stats.refresh();
                    }
                    last_stats = Instant::now();
                }

                if last_config_check.elapsed() >= Duration::from_millis(500) {
                    reload_runtime_config(hwnd, &self.state, &mut config_mtime);
                    last_config_check = Instant::now();
                }

                apply_shared_runtime_window_state(hwnd, &self.state);

                thread::sleep(Duration::from_millis(1));
            }

            self.state.running.store(false, Ordering::Relaxed);
            if let Some(telemetry_worker) = telemetry_worker {
                let _ = telemetry_worker.join();
            }
            let _ = repaint_worker.join();
            Ok(())
        }

        /// Run this surface from a host-owned immutable snapshot stream. The
        /// surface renders and reloads its own configuration, but never reads
        /// LMU memory or owns analysis/storage workers.
        pub fn run_shared(
            mut self,
            runtime: SharedRuntimeView,
            ready: Option<std::sync::mpsc::SyncSender<Result<(), String>>>,
        ) -> Result<(), OverlayError> {
            self.state.latest = runtime.latest.clone();
            self.state.history = runtime.history.clone();
            self.state.visible = runtime.visible.clone();
            self.state.edit_mode = runtime.edit_mode.clone();
            self.state.shared_runtime = Some(runtime);
            self.state.surface_ready = ready;
            self.run(|| None)
        }
    }

    fn modified_time(path: &PathBuf) -> Option<SystemTime> {
        fs::metadata(path).ok()?.modified().ok()
    }

    fn apply_shared_runtime_window_state(hwnd: HWND, state: &SharedState) {
        let Some(runtime) = &state.shared_runtime else {
            return;
        };
        let visible =
            runtime.visible.load(Ordering::Relaxed) || runtime.edit_mode.load(Ordering::Relaxed);
        let edit_mode = runtime.edit_mode.load(Ordering::Relaxed);
        let changed = state
            .applied_shared_window_state
            .lock()
            .ok()
            .is_some_and(|mut applied| {
                if *applied == Some((visible, edit_mode)) {
                    false
                } else {
                    *applied = Some((visible, edit_mode));
                    true
                }
            });
        if !changed {
            return;
        }
        unsafe {
            ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
            set_click_through(hwnd, !edit_mode);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }

    fn reload_runtime_config(hwnd: HWND, state: &SharedState, last_mtime: &mut Option<SystemTime>) {
        if state.edit_mode.load(Ordering::Relaxed) {
            return;
        }
        let Some(path) = &state.config_path else {
            return;
        };
        let Some(current_mtime) = modified_time(path.as_ref()) else {
            return;
        };
        if last_mtime.is_some_and(|mtime| mtime >= current_mtime) {
            return;
        }

        match OverlayConfig::load(path.as_ref()) {
            Ok(config) => {
                let config = match config
                    .for_overlay_layer(state.overlay_layer.as_ref().map(|layer| layer.as_str()))
                {
                    Ok(config) => config,
                    Err(error) => {
                        log::warn!("Could not select overlay layer: {error}");
                        return;
                    }
                };
                apply_window_config(hwnd, &config);
                if let Some(backend) = state.d2d.as_ref() {
                    unsafe {
                        if let Err(error) =
                            backend.resize(config.window.width as u32, config.window.height as u32)
                        {
                            log::warn!("Could not resize Direct2D render target: {error}");
                        }
                    }
                }
                if state.shared_runtime.is_none() {
                    unsafe {
                        reload_hotkeys(hwnd, &config);
                    }
                    resize_history_if_needed(state, config.window.history_samples);
                }
                if let Ok(mut current) = state.config.lock() {
                    *current = config;
                }
                *last_mtime = Some(current_mtime);
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            Err(error) => log::warn!("Could not hot reload overlay config: {error}"),
        }
    }

    fn resize_history_if_needed(state: &SharedState, history_samples: usize) {
        if let Ok(mut history) = state.history.lock() {
            if history.capacity() != history_samples {
                *history = RingBuffer::new(history_samples);
            }
        }
    }

    fn apply_window_config(hwnd: HWND, config: &OverlayConfig) {
        unsafe {
            SetLayeredWindowAttributes(
                hwnd,
                COLOR_KEY,
                config.style.opacity,
                LWA_COLORKEY | LWA_ALPHA,
            );
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                config.window.x,
                config.window.y,
                config.window.width,
                config.window.height,
                SWP_NOACTIVATE,
            );
        }
    }

    unsafe fn reload_hotkeys(hwnd: HWND, config: &OverlayConfig) {
        UnregisterHotKey(hwnd, HOTKEY_TOGGLE_OVERLAY);
        UnregisterHotKey(hwnd, HOTKEY_EDIT_MODE);
        UnregisterHotKey(hwnd, HOTKEY_TOGGLE_COACHING);
        UnregisterHotKey(hwnd, HOTKEY_CYCLE_PRESET);
        register_runtime_hotkeys(hwnd, config);
    }

    unsafe fn register_runtime_hotkeys(hwnd: HWND, config: &OverlayConfig) {
        register_hotkey(
            hwnd,
            HOTKEY_TOGGLE_OVERLAY,
            "toggle overlay",
            &config.hotkeys.toggle_overlay,
        );
        register_hotkey(
            hwnd,
            HOTKEY_EDIT_MODE,
            "edit mode",
            &config.hotkeys.edit_mode,
        );
        register_hotkey(
            hwnd,
            HOTKEY_TOGGLE_COACHING,
            "toggle coaching",
            &config.hotkeys.toggle_coaching,
        );
        register_hotkey(
            hwnd,
            HOTKEY_CYCLE_PRESET,
            "cycle preset",
            &config.hotkeys.cycle_preset,
        );
    }

    unsafe fn register_hotkey(hwnd: HWND, id: i32, label: &str, value: &str) {
        let Some((modifiers, key)) = hotkey(value) else {
            log::warn!("Invalid {label} hotkey: {value}");
            return;
        };
        if RegisterHotKey(hwnd, id, modifiers, key) == 0 {
            log::warn!("Could not register {label} hotkey '{value}'; it may already be in use.");
        }
    }

    fn create_window(state: SharedState) -> Result<HWND, OverlayError> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(
                windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );

            let instance = GetModuleHandleW(ptr::null());
            let window_class = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: CLASS_NAME.as_ptr(),
                ..zeroed()
            };
            RegisterClassW(&window_class);

            let config = state
                .config
                .lock()
                .ok()
                .map(|config| config.clone())
                .unwrap_or_default();
            let x = config.window.x;
            let y = config.window.y;
            let width = config.window.width;
            let height = config.window.height;
            let opacity = config.style.opacity;
            let state_ptr = Box::into_raw(Box::new(state));
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                CLASS_NAME.as_ptr(),
                CLASS_NAME.as_ptr(),
                WS_POPUP,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                width,
                height,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                state_ptr.cast::<c_void>(),
            );

            if hwnd.is_null() {
                drop(Box::from_raw(state_ptr));
                return Err(OverlayError::WindowCreationFailed);
            }

            match d2d_backend::D2dBackend::new(
                windows::Win32::Foundation::HWND(hwnd),
                width as u32,
                height as u32,
            ) {
                Ok(backend) => {
                    // The D2D device is created and consumed on the overlay UI thread.
                    #[allow(clippy::arc_with_non_send_sync)]
                    {
                        (*state_ptr).d2d = Some(Arc::new(backend));
                    }
                }
                Err(error) => {
                    log::warn!("Direct2D initialization failed; using GDI fallback: {error}")
                }
            }

            SetLayeredWindowAttributes(hwnd, COLOR_KEY, opacity, LWA_COLORKEY | LWA_ALPHA);
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE,
            );
            ShowWindow(hwnd, SW_SHOW);
            if (*state_ptr).shared_runtime.is_none() {
                register_runtime_hotkeys(hwnd, &config);
            }

            Ok(hwnd)
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            windows_sys::Win32::UI::WindowsAndMessaging::WM_NCCREATE => {
                let create =
                    lparam as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
                let state = (*create).lpCreateParams;
                windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    hwnd,
                    windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    state as isize,
                );
                1
            }
            WM_PAINT => {
                paint(hwnd);
                0
            }
            WM_SIZE => {
                resize_d2d_target(hwnd, lparam);
                0
            }
            WM_DPICHANGED => {
                apply_dpi_change(hwnd, wparam, lparam);
                0
            }
            WM_ERASEBKGND => 1,
            WM_HOTKEY => {
                handle_hotkey(hwnd, wparam as i32);
                0
            }
            WM_LBUTTONDOWN => {
                handle_mouse_down(hwnd, lparam);
                0
            }
            WM_MOUSEMOVE => {
                handle_mouse_move(hwnd, lparam);
                0
            }
            WM_LBUTTONUP => {
                handle_mouse_up(hwnd);
                0
            }
            WM_EXITSIZEMOVE => {
                handle_window_move_end(hwnd);
                0
            }
            WM_NCHITTEST => edit_mode_hit_test(hwnd, lparam)
                .unwrap_or_else(|| DefWindowProcW(hwnd, message, wparam, lparam)),
            WM_DESTROY => {
                UnregisterHotKey(hwnd, HOTKEY_TOGGLE_OVERLAY);
                UnregisterHotKey(hwnd, HOTKEY_EDIT_MODE);
                UnregisterHotKey(hwnd, HOTKEY_TOGGLE_COACHING);
                UnregisterHotKey(hwnd, HOTKEY_CYCLE_PRESET);
                let state_ptr = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                    hwnd,
                    windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as *mut SharedState;
                if !state_ptr.is_null() {
                    (*state_ptr).running.store(false, Ordering::Relaxed);
                    drop(Box::from_raw(state_ptr));
                }
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }

    unsafe fn handle_hotkey(hwnd: HWND, id: i32) {
        let Some(state) = shared_state(hwnd) else {
            return;
        };

        match id {
            HOTKEY_TOGGLE_OVERLAY => {
                let visible = !state.visible.load(Ordering::Relaxed);
                state.visible.store(visible, Ordering::Relaxed);
                ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
            }
            HOTKEY_EDIT_MODE => {
                let edit_mode = !state.edit_mode.load(Ordering::Relaxed);
                state.edit_mode.store(edit_mode, Ordering::Relaxed);
                state.visible.store(true, Ordering::Relaxed);
                ShowWindow(hwnd, SW_SHOW);
                set_click_through(hwnd, !edit_mode);
            }
            HOTKEY_TOGGLE_COACHING => {
                if let Ok(mut config) = state.config.lock() {
                    config.widgets.coaching = !config.widgets.coaching;
                    config.coaching.mode = if config.widgets.coaching {
                        "practice".to_string()
                    } else {
                        "off".to_string()
                    };
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                save_runtime_preferences(state);
            }
            HOTKEY_CYCLE_PRESET => {
                if let Ok(mut config) = state.config.lock() {
                    cycle_runtime_preset(&mut config);
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                save_runtime_preferences(state);
            }
            _ => {}
        }
    }

    unsafe fn resize_d2d_target(hwnd: HWND, lparam: LPARAM) {
        let Some(state) = shared_state(hwnd) else {
            return;
        };
        let width = lparam as u32 & 0xffff;
        let height = (lparam as u32 >> 16) & 0xffff;
        if width == 0 || height == 0 {
            return;
        }
        if let Some(backend) = state.d2d.as_ref() {
            if let Err(error) = backend.resize(width, height) {
                log::warn!("Could not resize Direct2D render target: {error}");
            }
        }
    }

    unsafe fn apply_dpi_change(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
        let Some(state) = shared_state(hwnd) else {
            return;
        };
        let dpi = wparam as u32 & 0xffff;
        let suggested = lparam as *const RECT;
        if !suggested.is_null() {
            let rect = *suggested;
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                (rect.right - rect.left).max(1),
                (rect.bottom - rect.top).max(1),
                SWP_NOACTIVATE,
            );
        }
        if let Some(backend) = state.d2d.as_ref() {
            backend.set_dpi(dpi);
        }
    }

    unsafe fn handle_mouse_down(hwnd: HWND, lparam: LPARAM) {
        let Some(state) = shared_state(hwnd) else {
            return;
        };
        if !state.edit_mode.load(Ordering::Relaxed) {
            return;
        }

        let mouse_x = loword_signed(lparam);
        let mouse_y = hiword_signed(lparam);
        let Some((widget, area)) = state
            .config
            .lock()
            .ok()
            .and_then(|config| hit_widget(&config, mouse_x, mouse_y))
        else {
            if let Ok(mut selected) = state.selected_widget.lock() {
                *selected = None;
            }
            return;
        };

        if let Ok(mut selected) = state.selected_widget.lock() {
            *selected = Some(widget);
        }
        let (start_width, start_height) = state
            .config
            .lock()
            .ok()
            .map(|config| {
                let layout = widget_layout(&config, widget);
                (layout.width, layout.height)
            })
            .unwrap_or((area.width, area.height));
        if let Ok(mut drag) = state.drag.lock() {
            *drag = Some(DragState {
                widget,
                start_mouse_x: mouse_x,
                start_mouse_y: mouse_y,
                start_x: area.x,
                start_y: area.y,
                start_width,
                start_height,
                resize: area.right() - mouse_x <= EDIT_HIT_MARGIN
                    && area.bottom() - mouse_y <= EDIT_HIT_MARGIN,
            });
        }
        InvalidateRect(hwnd, ptr::null(), 0);
    }

    unsafe fn handle_mouse_move(hwnd: HWND, lparam: LPARAM) {
        let Some(state) = shared_state(hwnd) else {
            return;
        };
        if !state.edit_mode.load(Ordering::Relaxed) {
            return;
        }

        let Some(drag) = state.drag.lock().ok().and_then(|value| *value) else {
            return;
        };

        let mouse_x = loword_signed(lparam);
        let mouse_y = hiword_signed(lparam);
        let delta_x = mouse_x - drag.start_mouse_x;
        let delta_y = mouse_y - drag.start_mouse_y;

        if let Ok(mut config) = state.config.lock() {
            let window_width = config.window.width;
            let window_height = config.window.height;
            let snap_to_edges = config.layout.snap_to_edges;
            let snap_to_grid = config.layout.snap_to_grid;
            let snap_to_widgets = config.layout.snap_to_widgets;
            let grid_size = config.layout.grid_size;
            let snap_distance = config.layout.snap_distance;
            let layout = widget_layout_mut(&mut config, drag.widget);
            if drag.resize {
                let scale = layout.scale.clamp(0.5, 2.0);
                let max_width = (f64::from(window_width) / scale).floor() as i32;
                let max_height = (f64::from(window_height) / scale).floor() as i32;
                layout.width = (drag.start_width + (f64::from(delta_x) / scale).round() as i32)
                    .clamp(48, max_width.max(48));
                layout.height = (drag.start_height + (f64::from(delta_y) / scale).round() as i32)
                    .clamp(20, max_height.max(20));
            } else {
                layout.x = drag.start_x + delta_x;
                layout.y = drag.start_y + delta_y;
            }
            if snap_to_grid {
                snap_widget_to_grid(layout, grid_size);
            }
            let scale = layout.scale.clamp(0.5, 2.0);
            layout.width = layout
                .width
                .clamp(48, (f64::from(window_width) / scale).floor() as i32);
            layout.height = layout
                .height
                .clamp(20, (f64::from(window_height) / scale).floor() as i32);
            if snap_to_edges {
                snap_widget_to_edges(layout, window_width, window_height, snap_distance);
            }
            config.normalize();
            if snap_to_widgets {
                snap_widget_to_widgets(&mut config, drag.widget);
            }
            constrain_widget_to_window(&mut config, drag.widget);
        }

        InvalidateRect(hwnd, ptr::null(), 0);
    }

    unsafe fn handle_mouse_up(hwnd: HWND) {
        let Some(state) = shared_state(hwnd) else {
            return;
        };
        let drag = state.drag.lock().ok().and_then(|mut value| value.take());
        if let Some(drag) = drag {
            save_runtime_config(state, Some(drag.widget));
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }

    unsafe fn handle_window_move_end(hwnd: HWND) {
        let Some(state) = shared_state(hwnd) else {
            return;
        };
        if !state.edit_mode.load(Ordering::Relaxed) {
            return;
        }

        let mut rect: RECT = zeroed();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return;
        }
        let width = (rect.right - rect.left).max(48);
        let height = (rect.bottom - rect.top).max(20);
        if let Ok(mut config) = state.config.lock() {
            config.window.x = rect.left;
            config.window.y = rect.top;
            config.window.width = width;
            config.window.height = height;
            if let Some(layer_id) = state.overlay_layer.as_ref() {
                if let Some(layer) = config
                    .overlays
                    .iter_mut()
                    .find(|layer| layer.id == layer_id.as_str())
                {
                    layer.window.x = rect.left;
                    layer.window.y = rect.top;
                    layer.window.width = width;
                    layer.window.height = height;
                }
            }
        }
        save_runtime_config(state, None);
    }

    fn save_runtime_config(state: &SharedState, widget: Option<WidgetId>) {
        let Some(path) = &state.config_path else {
            return;
        };
        let Ok(runtime_config) = state.config.lock().map(|config| config.clone()) else {
            return;
        };

        let mut result = Ok(());
        for attempt in 0..3 {
            let mut latest = match OverlayConfig::load(path.as_ref()) {
                Ok(config) => config,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            };
            let revision = match OverlayConfig::revision(path.as_ref()) {
                Ok(revision) => revision,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            };
            apply_runtime_layout_mutation(
                &mut latest,
                state.overlay_layer.as_ref().map(|layer| layer.as_str()),
                &runtime_config,
                widget,
            );
            match latest.save_if_revision(path.as_ref(), revision) {
                Ok(_) => {
                    result = Ok(());
                    break;
                }
                Err(crate::config::ConfigError::Conflict { .. }) if attempt < 2 => continue,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        if let Err(error) = result {
            log::warn!("Could not save overlay layout: {error}");
        }
    }

    fn save_runtime_preferences(state: &SharedState) {
        let Some(path) = &state.config_path else {
            return;
        };
        let Ok(runtime_config) = state.config.lock().map(|config| config.clone()) else {
            return;
        };
        let mut result = Ok(());
        for attempt in 0..3 {
            let mut latest = match OverlayConfig::load(path.as_ref()) {
                Ok(config) => config,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            };
            let revision = match OverlayConfig::revision(path.as_ref()) {
                Ok(revision) => revision,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            };
            latest.widgets.coaching = runtime_config.widgets.coaching;
            latest.coaching = runtime_config.coaching.clone();
            latest.timing = runtime_config.timing.clone();
            latest.performance = runtime_config.performance.clone();
            latest.style = runtime_config.style.clone();
            match latest.save_if_revision(path.as_ref(), revision) {
                Ok(_) => {
                    result = Ok(());
                    break;
                }
                Err(crate::config::ConfigError::Conflict { .. }) if attempt < 2 => continue,
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        if let Err(error) = result {
            log::warn!("Could not save overlay preferences: {error}");
        }
    }

    fn apply_runtime_layout_mutation(
        latest: &mut OverlayConfig,
        layer_id: Option<&str>,
        runtime_config: &OverlayConfig,
        widget: Option<WidgetId>,
    ) {
        if widget.is_none() {
            if let Some(layer_id) = layer_id {
                if let Some(layer) = latest
                    .overlays
                    .iter_mut()
                    .find(|layer| layer.id == layer_id)
                {
                    if let Some(runtime_layer) = runtime_config
                        .overlays
                        .iter()
                        .find(|layer| layer.id == layer_id)
                    {
                        layer.window.x = runtime_layer.window.x;
                        layer.window.y = runtime_layer.window.y;
                        layer.window.width = runtime_layer.window.width;
                        layer.window.height = runtime_layer.window.height;
                    }
                }
            } else {
                latest.window.x = runtime_config.window.x;
                latest.window.y = runtime_config.window.y;
                latest.window.width = runtime_config.window.width;
                latest.window.height = runtime_config.window.height;
            }
            return;
        }
        let Some(widget) = widget else {
            return;
        };
        let layout = widget_layout(runtime_config, widget).clone();
        if let Some(layer_id) = layer_id {
            if let Some(layer) = latest
                .overlays
                .iter_mut()
                .find(|layer| layer.id == layer_id)
            {
                if let Some(widget_id) = widget_overlay_id(widget) {
                    layer.layout_overrides.insert(widget_id.to_string(), layout);
                }
            }
        } else {
            *widget_layout_mut(latest, widget) = layout;
        }
    }

    fn cycle_runtime_preset(config: &mut OverlayConfig) {
        config.cycle_preset();
    }

    unsafe fn shared_state(hwnd: HWND) -> Option<&'static SharedState> {
        let state_ptr = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *mut SharedState;

        (!state_ptr.is_null()).then_some(&*state_ptr)
    }

    unsafe fn set_click_through(hwnd: HWND, enabled: bool) {
        let mut ex_style =
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if enabled {
            ex_style |= WS_EX_TRANSPARENT as isize;
        } else {
            ex_style &= !(WS_EX_TRANSPARENT as isize);
        }
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);
    }

    unsafe fn paint(hwnd: HWND) {
        let render_started = Instant::now();
        let mut paint: PAINTSTRUCT = zeroed();
        let state_ptr = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *mut SharedState;

        if state_ptr.is_null() {
            return;
        }

        let state = &*state_ptr;
        let paint_hdc = BeginPaint(hwnd, &mut paint);
        let mut rect: RECT = zeroed();
        GetClientRect(hwnd, &mut rect);
        let width = (rect.right - rect.left).max(1);
        let height = (rect.bottom - rect.top).max(1);
        let buffer_dc = CreateCompatibleDC(paint_hdc);
        let buffer_bitmap = CreateCompatibleBitmap(paint_hdc, width, height);
        let use_back_buffer = !buffer_dc.is_null() && !buffer_bitmap.is_null();
        let old_bitmap = if use_back_buffer {
            SelectObject(buffer_dc, buffer_bitmap)
        } else {
            ptr::null_mut()
        };
        let hdc = if use_back_buffer {
            buffer_dc
        } else {
            paint_hdc
        };
        begin_native_text(false);

        let black = CreateSolidBrush(COLOR_KEY);
        FillRect(hdc, &rect, black);
        DeleteObject(black);

        let config = state
            .config
            .lock()
            .ok()
            .map(|config| config.clone())
            .unwrap_or_default();
        set_render_background(colors(&config).background);
        TEXT_RENDER_STATE.with(|state| {
            state.set((text_font_height(&config), config.style.font_weight));
        });
        if let Ok(mut stats) = state.stats.lock() {
            stats.render_frames += 1;
        }
        let latest = state.latest.lock().ok().and_then(|value| value.clone());

        draw_panel(hdc, &config);

        if let Some(snapshot) = latest {
            draw_snapshot(hdc, snapshot, &config);
            if config.widgets.input_history {
                if let Ok(history) = state.history.lock() {
                    draw_history(hdc, &history, &config);
                }
            }
        } else {
            draw_text(
                hdc,
                22,
                24,
                colors(&config).primary_text,
                "Waiting for LMU telemetry...",
            );
        }

        if config.widgets.performance_monitor {
            draw_performance_monitor(hdc, state, &config);
        }

        if state.edit_mode.load(Ordering::Relaxed) {
            let selected = state.selected_widget.lock().ok().and_then(|value| *value);
            draw_edit_handles(hdc, &config, selected);
        }

        if let Ok(mut stats) = state.stats.lock() {
            stats.render_micros += render_started.elapsed().as_micros() as u64;
        }

        if use_back_buffer {
            BitBlt(paint_hdc, 0, 0, width, height, hdc, 0, 0, SRCCOPY);
            SelectObject(buffer_dc, old_bitmap);
            DeleteObject(buffer_bitmap);
            DeleteDC(buffer_dc);
        } else {
            if !buffer_bitmap.is_null() {
                DeleteObject(buffer_bitmap);
            }
            if !buffer_dc.is_null() {
                DeleteDC(buffer_dc);
            }
        }
        EndPaint(hwnd, &paint);
    }

    unsafe fn draw_panel(hdc: HDC, config: &OverlayConfig) {
        let colors = colors(config);
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            queue_shape(d2d_backend::ShapeCommand::Rectangle {
                left: 0.0,
                top: 0.0,
                right: config.window.width as f32,
                bottom: config.window.height as f32,
                fill: Some(colors.background),
                stroke: Some(colors.border),
                stroke_width: config.style.line_thickness.max(1) as f32,
                radius: config.style.border_radius.max(0) as f32,
            });
            return;
        }
        let bg = CreateSolidBrush(colors.background);
        let border = CreatePen(PS_SOLID, config.style.line_thickness, colors.border);
        let old_brush = SelectObject(hdc, bg);
        let old_pen = SelectObject(hdc, border);
        if config.style.border_radius > 0 {
            RoundRect(
                hdc,
                0,
                0,
                config.window.width,
                config.window.height,
                config.style.border_radius * 2,
                config.style.border_radius * 2,
            );
        } else {
            Rectangle(hdc, 0, 0, config.window.width, config.window.height);
        }
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(border);
        DeleteObject(bg);
    }

    unsafe fn draw_widget_panel(hdc: HDC, area: Area, config: &OverlayConfig) {
        let colors = colors(config);
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            queue_shape(d2d_backend::ShapeCommand::Rectangle {
                left: area.x as f32,
                top: area.y as f32,
                right: (area.x + area.width) as f32,
                bottom: (area.y + area.height) as f32,
                fill: None,
                stroke: Some(widget_color(colors.border)),
                stroke_width: config.style.line_thickness.max(1) as f32,
                radius: config.style.border_radius.max(0) as f32,
            });
            return;
        }
        let border = CreatePen(
            PS_SOLID,
            config.style.line_thickness.max(1),
            widget_color(colors.border),
        );
        let transparent_brush = GetStockObject(NULL_BRUSH);
        let old_brush = SelectObject(hdc, transparent_brush);
        let old_pen = SelectObject(hdc, border);
        if config.style.border_radius > 0 {
            RoundRect(
                hdc,
                area.x,
                area.y,
                area.x + area.width,
                area.y + area.height,
                config.style.border_radius * 2,
                config.style.border_radius * 2,
            );
        } else {
            Rectangle(
                hdc,
                area.x,
                area.y,
                area.x + area.width,
                area.y + area.height,
            );
        }
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(border);
    }

    unsafe fn draw_snapshot(hdc: HDC, snapshot: TelemetrySnapshot, config: &OverlayConfig) {
        for (widget, area) in widget_areas(config) {
            let _opacity = WidgetOpacityScope::new(widget_layout(config, widget).opacity);
            match widget {
                WidgetId::Telemetry if config.widgets.title || config.widgets.speed_gear_rpm => {
                    draw_widget_panel(hdc, area, config);
                    draw_telemetry_widget(hdc, snapshot.clone(), config, area);
                }
                WidgetId::LapTiming if config.widgets.lap_info || config.widgets.lap_timing => {
                    draw_widget_panel(hdc, area, config);
                    draw_lap_timing_widget(hdc, snapshot.clone(), config, area);
                }
                WidgetId::Inputs
                    if config.widgets.pedals
                        || config.widgets.steering
                        || config.widgets.input_history =>
                {
                    draw_widget_panel(hdc, area, config);
                    draw_input_widget(hdc, snapshot.clone(), config, area);
                }
                WidgetId::Timing if config.widgets.delta_timing => {
                    draw_widget_panel(hdc, area, config);
                    draw_delta_widget(hdc, snapshot.clone(), config, area);
                }
                WidgetId::Sectors if config.widgets.sectors => {
                    draw_widget_panel(hdc, area, config);
                    draw_sectors_widget(hdc, snapshot.clone(), config, area);
                }
                WidgetId::MiniSectors if config.widgets.mini_sector_widget => {
                    draw_widget_panel(hdc, area, config);
                    draw_mini_sectors_widget(hdc, snapshot.clone(), config, area);
                }
                WidgetId::Coaching if config.widgets.coaching && config.coaching.mode != "off" => {
                    draw_widget_panel(hdc, area, config);
                    draw_coaching_widget(hdc, snapshot.clone(), config, area);
                }
                WidgetId::Extra(id) => {
                    draw_extra_widget(hdc, snapshot.clone(), config, area, id);
                }
                _ => {}
            }
        }
    }

    unsafe fn draw_telemetry_widget(
        hdc: HDC,
        snapshot: TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
    ) {
        let colors = colors(config);
        if config.widgets.title {
            draw_text(
                hdc,
                area.x + scale_px(config, 10),
                area.y + scale_px(config, 6),
                colors.secondary_text,
                "Driving",
            );
        }
        if config.widgets.speed_gear_rpm {
            let x = area.x + scale_px(config, 10);
            let y = area.y + scale_px(config, if config.widgets.title { 26 } else { 6 });
            if area.width >= scale_px(config, 330) {
                draw_text(
                    hdc,
                    x,
                    y,
                    colors.primary_text,
                    &format!("Gear {}", snapshot.gear),
                );
                draw_text(
                    hdc,
                    area.x + area.width / 3,
                    y,
                    colors.primary_text,
                    &format!(
                        "{:.0} {}",
                        display_speed(snapshot.speed_kph, config),
                        speed_unit_label(config)
                    ),
                );
                draw_text(
                    hdc,
                    area.x + area.width * 2 / 3,
                    y,
                    colors.primary_text,
                    &format!("{:.0} rpm", snapshot.rpm),
                );
            } else {
                draw_text(
                    hdc,
                    x,
                    y,
                    colors.primary_text,
                    &format!(
                        "{}  {:.0} {}  {:.0} rpm",
                        snapshot.gear,
                        display_speed(snapshot.speed_kph, config),
                        speed_unit_label(config),
                        snapshot.rpm
                    ),
                );
            }
        }
    }

    unsafe fn draw_extra_widget(
        hdc: HDC,
        snapshot: TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
        id: &str,
    ) {
        let widget_style = config.extra_widgets.get(id).map(|widget| &widget.style);
        let widget_options = config.extra_widgets.get(id).map(|widget| &widget.options);
        let _font = WidgetFontScope::new(config, widget_style);
        let options = widget_options.cloned().unwrap_or_default();
        draw_extra_widget_panel(hdc, area, config, widget_style);
        let padding = widget_style.map_or(scale_px(config, 8), |style| style.padding);
        if id == "relative" {
            draw_relative_widget(
                hdc,
                &snapshot,
                config,
                area,
                padding,
                widget_style,
                widget_options,
            );
            return;
        }
        if id == "standings" {
            draw_standings_widget(
                hdc,
                &snapshot,
                config,
                area,
                padding,
                widget_style,
                widget_options,
            );
            return;
        }
        if id == "lap_history" {
            draw_lap_history_widget(
                hdc,
                &snapshot,
                config,
                area,
                padding,
                widget_style,
                widget_options,
            );
            return;
        }
        let value = match id {
            "speed" => format!(
                "{:.0} {}",
                display_speed(snapshot.speed_kph, config),
                speed_unit_label(config)
            ),
            "rpm" => snapshot.vehicle.max_rpm.map_or_else(
                || format!("{:.0} RPM", snapshot.rpm),
                |limit| {
                    format!(
                        "{:.0} RPM  {:.0}%",
                        snapshot.rpm,
                        snapshot.rpm / limit * 100.0
                    )
                },
            ),
            "position" => position_summary(&snapshot),
            "flags" => snapshot
                .session
                .flag
                .map_or_else(|| "FLAG --".to_string(), semantic_flag),
            "fuel" => match (
                snapshot
                    .fuel_current_liters
                    .filter(|value| value.is_finite() && *value >= 0.0),
                snapshot
                    .fuel_capacity_liters
                    .filter(|value| value.is_finite() && *value > 0.0),
            ) {
                (Some(fuel), Some(capacity)) if fuel <= capacity => {
                    format!(
                        "{}  {:.0}%",
                        display_fuel(fuel, config),
                        fuel / capacity * 100.0
                    )
                }
                (Some(fuel), _) => display_fuel(fuel, config),
                _ => "FUEL --".to_string(),
            },
            "tyres" => wheel_summary(
                "TYRES",
                [
                    display_pressure_value(snapshot.wheels.front_left.pressure_kpa, config),
                    display_pressure_value(snapshot.wheels.front_right.pressure_kpa, config),
                    display_pressure_value(snapshot.wheels.rear_left.pressure_kpa, config),
                    display_pressure_value(snapshot.wheels.rear_right.pressure_kpa, config),
                ],
                pressure_unit_label(config),
            ),
            "brakes" => {
                let summary = wheel_summary(
                    "BRAKES",
                    [
                        display_temperature_value(snapshot.wheels.front_left.brake_temp_c, config),
                        display_temperature_value(snapshot.wheels.front_right.brake_temp_c, config),
                        display_temperature_value(snapshot.wheels.rear_left.brake_temp_c, config),
                        display_temperature_value(snapshot.wheels.rear_right.brake_temp_c, config),
                    ],
                    temperature_unit_label(config),
                );
                if options.show_bias {
                    format!(
                        "{summary}  {}",
                        brake_bias_summary(snapshot.vehicle.brake_bias_front_percent)
                    )
                } else {
                    summary
                }
            }
            "electronics" => electronics_summary(&snapshot),
            "energy" => match (
                snapshot
                    .vehicle
                    .state_of_charge_percent
                    .or(snapshot.vehicle.battery_charge_percent),
                snapshot.vehicle.virtual_energy_percent,
            ) {
                (Some(charge), Some(energy)) => {
                    format!("SOC {charge:.0}%  VE {energy:.0}%")
                }
                (Some(charge), None) => format!("SOC {charge:.0}%"),
                _ => "ENERGY --".to_string(),
            },
            "engine" => match (
                snapshot.vehicle.engine_water_temp_c,
                snapshot.vehicle.engine_oil_temp_c,
            ) {
                (Some(water), Some(oil)) => format!(
                    "W {}{}  O {}{}",
                    display_temperature_value(Some(water), config)
                        .unwrap_or_default()
                        .round(),
                    temperature_unit_label(config),
                    display_temperature_value(Some(oil), config)
                        .unwrap_or_default()
                        .round(),
                    temperature_unit_label(config)
                ),
                _ => "ENGINE --".to_string(),
            },
            "weather" => match (
                snapshot.session.ambient_temp_c,
                snapshot.session.track_temp_c,
            ) {
                (Some(ambient), Some(track)) => format!(
                    "AIR {}{}  TRACK {}{}",
                    display_temperature_value(Some(ambient), config)
                        .unwrap_or_default()
                        .round(),
                    temperature_unit_label(config),
                    display_temperature_value(Some(track), config)
                        .unwrap_or_default()
                        .round(),
                    temperature_unit_label(config)
                ),
                _ => "WEATHER --".to_string(),
            },
            "track_map" => "TRACK DATA --".to_string(),
            "damage" => {
                let wheel_damage = [
                    snapshot.wheels.front_left,
                    snapshot.wheels.front_right,
                    snapshot.wheels.rear_left,
                    snapshot.wheels.rear_right,
                ]
                .into_iter()
                .any(|wheel| wheel.flat == Some(true) || wheel.detached == Some(true));
                let dent_damage = snapshot
                    .vehicle
                    .dent_severity
                    .into_iter()
                    .flatten()
                    .any(|severity| severity > 0);
                if wheel_damage || snapshot.vehicle.body_detached == Some(true) || dent_damage {
                    "DAMAGE WARNING".to_string()
                } else if snapshot.vehicle.body_detached == Some(false)
                    || snapshot
                        .vehicle
                        .dent_severity
                        .iter()
                        .all(|value| *value == Some(0))
                {
                    "DAMAGE CLEAR".to_string()
                } else {
                    "DAMAGE --".to_string()
                }
            }
            "lap_history" => "LAP HISTORY".to_string(),
            _ => "--".to_string(),
        };
        let value_color = if id == "flags" {
            snapshot.session.flag.map_or_else(
                || widget_primary_color(config, widget_style),
                |flag| flag_color(config, flag),
            )
        } else if id == "electronics" && electronics_intervention_active(&snapshot) {
            colors(config).delta_loss
        } else {
            widget_primary_color(config, widget_style)
        };
        let title_height = if widget_style.is_some_and(|style| style.show_title) {
            let title = widget_style
                .and_then(|style| {
                    (!style.title_text.trim().is_empty()).then_some(style.title_text.as_str())
                })
                .unwrap_or(id);
            draw_text(
                hdc,
                area.x + padding,
                area.y + padding,
                widget_secondary_color(config, widget_style),
                title,
            );
            scale_px(config, 18)
        } else {
            0
        };
        draw_text(
            hdc,
            area.x + padding,
            area.y + padding + title_height,
            value_color,
            &value,
        );
        let detail_y = area.y + padding + title_height + scale_px(config, 22);
        let detail_color = widget_secondary_color(config, widget_style);
        match id {
            "position" => {
                if let Some(gap) = snapshot.session.gap_ahead_seconds {
                    draw_text(
                        hdc,
                        area.x + padding,
                        detail_y,
                        detail_color,
                        &format!("AHEAD {gap:+.3}s"),
                    );
                }
                if let Some(gap) = snapshot.session.gap_behind_seconds {
                    draw_text(
                        hdc,
                        area.x + padding,
                        detail_y + scale_px(config, 18),
                        detail_color,
                        &format!("BEHIND {gap:+.3}s"),
                    );
                }
            }
            "fuel" => {
                if let (Some(fuel), Some(capacity)) =
                    (snapshot.fuel_current_liters, snapshot.fuel_capacity_liters)
                {
                    draw_horizontal_meter(
                        hdc,
                        Area {
                            x: area.x + padding,
                            y: detail_y,
                            width: (area.width - padding * 2).max(scale_size(config, 40)),
                            height: scale_size(config, 8),
                        },
                        fuel / capacity,
                        colors(config).throttle,
                        detail_color,
                    );
                }
                let stats_y = detail_y + scale_size(config, 14);
                if options.show_average {
                    if let Some(average) = snapshot.fuel_average_lap_used {
                        draw_text(
                            hdc,
                            area.x + padding,
                            stats_y,
                            detail_color,
                            &format!("AVG {} /lap", display_fuel(average, config)),
                        );
                    }
                }
                if options.show_last_lap {
                    if let Some(last) = snapshot.fuel_last_lap_used {
                        draw_text(
                            hdc,
                            area.x + padding,
                            stats_y + scale_px(config, 18),
                            detail_color,
                            &format!("LAST {} /lap", display_fuel(last, config)),
                        );
                    }
                }
                if options.show_estimated_laps {
                    if let Some(remaining) = snapshot.fuel_estimated_laps_remaining {
                        draw_text(
                            hdc,
                            area.x + padding,
                            stats_y + scale_px(config, 36),
                            detail_color,
                            &format!("REMAIN {remaining:.1} laps"),
                        );
                    }
                }
            }
            "rpm" => {
                if let Some(max_rpm) = snapshot.vehicle.max_rpm {
                    draw_rpm_segments(
                        hdc,
                        Area {
                            x: area.x + padding,
                            y: detail_y,
                            width: (area.width - padding * 2).max(scale_size(config, 60)),
                            height: scale_size(config, 8),
                        },
                        snapshot.rpm,
                        max_rpm,
                        colors(config).reference,
                        detail_color,
                        options.shift_start_percent,
                        options.shift_warning_percent,
                        options.limiter_percent,
                        options.shift_segments,
                    );
                }
            }
            "tyres" => draw_four_wheel_detail(
                hdc,
                area,
                config,
                detail_y,
                detail_color,
                [
                    snapshot.wheels.front_left,
                    snapshot.wheels.front_right,
                    snapshot.wheels.rear_left,
                    snapshot.wheels.rear_right,
                ],
                false,
                options.show_wear,
                true,
                true,
                &options.tyre_temperature_mode,
            ),
            "brakes" => draw_four_wheel_detail(
                hdc,
                area,
                config,
                detail_y,
                detail_color,
                [
                    snapshot.wheels.front_left,
                    snapshot.wheels.front_right,
                    snapshot.wheels.rear_left,
                    snapshot.wheels.rear_right,
                ],
                true,
                false,
                options.show_brake_temperature,
                options.show_brake_pressure,
                "surface_average",
            ),
            "electronics" => {
                draw_text(
                    hdc,
                    area.x + padding,
                    detail_y,
                    detail_color,
                    &format!(
                        "TC SLIP {}/{}  CUT {}/{}",
                        option_number(snapshot.vehicle.tc_slip),
                        option_number(snapshot.vehicle.tc_slip_max),
                        option_number(snapshot.vehicle.tc_cut),
                        option_number(snapshot.vehicle.tc_cut_max)
                    ),
                );
                draw_text(
                    hdc,
                    area.x + padding,
                    detail_y + scale_px(config, 18),
                    detail_color,
                    &format!(
                        "MIG {} / {}  ARB F {}/{} R {}/{}",
                        option_number(snapshot.vehicle.migration),
                        option_number(snapshot.vehicle.migration_max),
                        option_number(snapshot.vehicle.front_anti_sway),
                        option_number(snapshot.vehicle.front_anti_sway_max),
                        option_number(snapshot.vehicle.rear_anti_sway),
                        option_number(snapshot.vehicle.rear_anti_sway_max)
                    ),
                );
                draw_text(
                    hdc,
                    area.x + padding,
                    detail_y + scale_px(config, 36),
                    detail_color,
                    &format!(
                        "WIPER {}  LIMITS {}",
                        option_number(snapshot.vehicle.wiper_state),
                        option_number(snapshot.vehicle.track_limit_steps)
                    ),
                );
            }
            "engine" => {
                draw_text(
                    hdc,
                    area.x + padding,
                    detail_y,
                    detail_color,
                    &format!(
                        "BOOST {} kPa",
                        option_decimal(snapshot.vehicle.turbo_boost_kpa)
                    ),
                );
                if snapshot.vehicle.overheating == Some(true) {
                    draw_text(
                        hdc,
                        area.x + padding,
                        detail_y + scale_px(config, 18),
                        colors(config).delta_loss,
                        "OVERHEAT",
                    );
                }
            }
            "energy" => {
                draw_text(
                    hdc,
                    area.x + padding,
                    detail_y,
                    detail_color,
                    &format!(
                        "REGEN {}  MTR RPM {}",
                        if snapshot.vehicle.hybrid_regen_active == Some(true) {
                            "ON"
                        } else if snapshot.vehicle.hybrid_regen_active == Some(false) {
                            "OFF"
                        } else {
                            "--"
                        },
                        option_decimal(snapshot.vehicle.electric_motor_rpm)
                    ),
                );
                draw_text(
                    hdc,
                    area.x + padding,
                    detail_y + scale_px(config, 18),
                    detail_color,
                    &format!(
                        "MTR TEMP {} C  STATE {}",
                        option_decimal(snapshot.vehicle.electric_motor_temp_c),
                        option_number(snapshot.vehicle.electric_motor_state)
                    ),
                );
            }
            "weather" => draw_text(
                hdc,
                area.x + padding,
                detail_y,
                detail_color,
                &format!(
                    "RAIN {}%  WET {}%",
                    option_percent(snapshot.session.rain_density),
                    option_percent(snapshot.session.track_wetness)
                ),
            ),
            "damage" => {
                let wheels = [
                    ("FL", snapshot.wheels.front_left),
                    ("FR", snapshot.wheels.front_right),
                    ("RL", snapshot.wheels.rear_left),
                    ("RR", snapshot.wheels.rear_right),
                ];
                let damaged = wheels
                    .into_iter()
                    .filter_map(|(label, wheel)| {
                        (wheel.flat == Some(true) || wheel.detached == Some(true)).then_some(label)
                    })
                    .collect::<Vec<_>>();
                let body = if snapshot.vehicle.body_detached == Some(true) {
                    " BODY"
                } else {
                    ""
                };
                let max_dent = snapshot.vehicle.dent_severity.into_iter().flatten().max();
                let message = if damaged.is_empty() && body.is_empty() {
                    max_dent.map_or_else(
                        || "WHEELS OK".to_string(),
                        |severity| format!("WHEELS OK DENT {severity}"),
                    )
                } else {
                    format!(
                        "DAMAGE{}{}{}",
                        body,
                        if damaged.is_empty() { "" } else { " WHEELS " },
                        damaged.join(" ")
                    )
                };
                draw_text(
                    hdc,
                    area.x + padding,
                    detail_y,
                    if damaged.is_empty() {
                        detail_color
                    } else {
                        colors(config).delta_loss
                    },
                    &message,
                );
                if let Some(magnitude) = snapshot.vehicle.last_impact_magnitude {
                    draw_text(
                        hdc,
                        area.x + padding,
                        detail_y + scale_px(config, 18),
                        detail_color,
                        &format!("IMPACT {magnitude:.1}"),
                    );
                }
            }
            _ => {}
        }
    }

    fn position_summary(snapshot: &TelemetrySnapshot) -> String {
        let Some(position) = snapshot.session.position else {
            return "POSITION --".to_string();
        };
        let overall = snapshot.session.total_vehicles.map_or_else(
            || format!("P{position}"),
            |total| format!("P{position}/{total}"),
        );
        let class_position = snapshot
            .field
            .iter()
            .find(|car| car.is_player || car.slot_id == snapshot.player_slot_id)
            .and_then(|player| {
                let class = player.vehicle_class.as_deref()?;
                let class_cars = snapshot
                    .field
                    .iter()
                    .filter(|car| car.vehicle_class.as_deref() == Some(class))
                    .collect::<Vec<_>>();
                let place = class_cars
                    .iter()
                    .filter_map(|car| car.place)
                    .filter(|place| *place <= position)
                    .count();
                (place > 0).then_some(format!(" C{place}/{}", class_cars.len()))
            })
            .unwrap_or_default();
        format!("{overall}{class_position}  L{}", snapshot.lap_number)
    }

    unsafe fn draw_relative_widget(
        hdc: HDC,
        snapshot: &TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
        padding: i32,
        style: Option<&crate::config::WidgetStyleConfig>,
        options: Option<&WidgetOptions>,
    ) {
        let title_color = widget_secondary_color(config, style);
        let text_color = widget_primary_color(config, style);
        let options = options.cloned().unwrap_or_default();
        draw_text(
            hdc,
            area.x + padding,
            area.y + padding,
            title_color,
            "RELATIVE",
        );
        let Some(relative) = relative_neighbors(
            &snapshot.field,
            snapshot.player_slot_id,
            options.same_class_only,
            snapshot.track_length_m,
        ) else {
            draw_text(
                hdc,
                area.x + padding,
                area.y + padding + scale_px(config, 20),
                text_color,
                "RELATIVE DATA --",
            );
            return;
        };
        let ahead_count = options.cars_ahead as usize;
        let behind_count = options.cars_behind as usize;
        let mut indexes = relative
            .ahead
            .iter()
            .take(ahead_count)
            .rev()
            .copied()
            .collect::<Vec<_>>();
        indexes.push(relative.player);
        indexes.extend(relative.behind.iter().take(behind_count).copied());
        draw_relative_rows(
            hdc,
            snapshot,
            config,
            area,
            padding,
            style,
            options,
            &indexes,
            relative.player,
        );
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_relative_rows(
        hdc: HDC,
        snapshot: &TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
        padding: i32,
        style: Option<&crate::config::WidgetStyleConfig>,
        options: WidgetOptions,
        indexes: &[usize],
        player_index: usize,
    ) {
        let text_color = widget_primary_color(config, style);
        for (row, index) in indexes.iter().copied().enumerate() {
            let car = &snapshot.field[index];
            let y = area.y + padding + scale_px(config, 20 + (row as i32 * 18));
            let marker = if car.is_player || car.slot_id == snapshot.player_slot_id {
                ">"
            } else {
                " "
            };
            let name = if options.show_driver {
                car.driver_name.as_deref().unwrap_or("UNKNOWN")
            } else {
                "CAR"
            };
            let car_name = if options.show_car {
                car.vehicle_name.as_deref().unwrap_or("--")
            } else {
                ""
            };
            let gap = if !options.show_gap {
                String::new()
            } else if car.is_player || car.slot_id == snapshot.player_slot_id {
                "0.000".to_string()
            } else {
                format_relative_gap(car, &snapshot.field[player_index])
            };
            draw_text(
                hdc,
                area.x + padding,
                y,
                text_color,
                &format!(
                    "{marker} {}{} {}{}{}{}{}",
                    if options.show_position {
                        format!("P{}", car.place.unwrap_or(0))
                    } else {
                        String::new()
                    },
                    name,
                    if options.show_car {
                        format!(" [{car_name}]")
                    } else {
                        String::new()
                    },
                    if options.show_class {
                        format!(" {}", car.vehicle_class.as_deref().unwrap_or("--"))
                    } else {
                        String::new()
                    },
                    gap,
                    if options.show_gap { "s" } else { "" },
                    if options.show_pit && car.in_pits {
                        " PIT"
                    } else {
                        ""
                    }
                ),
            );
        }
    }

    unsafe fn draw_lap_history_widget(
        hdc: HDC,
        snapshot: &TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
        padding: i32,
        style: Option<&crate::config::WidgetStyleConfig>,
        options: Option<&WidgetOptions>,
    ) {
        let title_color = widget_secondary_color(config, style);
        let text_color = widget_primary_color(config, style);
        let rows = options.map_or(8, |value| value.rows.clamp(1, 20) as usize);
        draw_text(
            hdc,
            area.x + padding,
            area.y + padding,
            title_color,
            "LAP HISTORY",
        );
        if snapshot.lap_history.is_empty() {
            draw_text(
                hdc,
                area.x + padding,
                area.y + padding + scale_px(config, 20),
                text_color,
                "NO COMPLETED LAPS",
            );
            return;
        }
        for (row, entry) in snapshot.lap_history.iter().rev().take(rows).enumerate() {
            let y = area.y + padding + scale_px(config, 20 + row as i32 * 18);
            let time = entry
                .time_seconds
                .map(lap_time)
                .unwrap_or_else(|| "--:--.---".to_string());
            let status = if !entry.valid {
                " INVALID"
            } else if entry
                .delta_to_best
                .is_some_and(|delta| delta.abs() < 0.0005)
            {
                " PB"
            } else {
                ""
            };
            let delta = entry
                .delta_to_best
                .map(|value| format!(" {value:+.3}"))
                .unwrap_or_default();
            draw_text(
                hdc,
                area.x + padding,
                y,
                text_color,
                &format!("L{:>3}  {time}{delta}{status}", entry.lap),
            );
        }
    }

    /// Formats a physical-relative row using official same-lap timing when
    /// available, and an explicit lap delta for traffic on another lap.
    fn format_relative_gap(
        car: &lmu_telemetry::VehicleScoringSnapshot,
        player: &lmu_telemetry::VehicleScoringSnapshot,
    ) -> String {
        let lap_delta = car.lap_number - player.lap_number;
        if lap_delta != 0 {
            return format!(
                "{}{}L",
                if lap_delta > 0 { "+" } else { "-" },
                lap_delta.abs()
            );
        }
        car.gap_to_leader_seconds
            .zip(player.gap_to_leader_seconds)
            .map(|(other, own)| format!("{:+.3}", other - own))
            .unwrap_or_else(|| "--".to_string())
    }

    unsafe fn draw_standings_widget(
        hdc: HDC,
        snapshot: &TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
        padding: i32,
        style: Option<&crate::config::WidgetStyleConfig>,
        options: Option<&WidgetOptions>,
    ) {
        let title_color = widget_secondary_color(config, style);
        let text_color = widget_primary_color(config, style);
        let options = options.cloned().unwrap_or_default();
        draw_text(
            hdc,
            area.x + padding,
            area.y + padding,
            title_color,
            "STANDINGS",
        );
        let player_class = snapshot
            .field
            .iter()
            .find(|car| car.is_player || car.slot_id == snapshot.player_slot_id)
            .and_then(|car| car.vehicle_class.as_deref());
        let mut cars: Vec<&_> = snapshot
            .field
            .iter()
            .filter(|car| !options.same_class_only || car.vehicle_class.as_deref() == player_class)
            .collect();
        cars.sort_by_key(|car| car.place.unwrap_or(i32::MAX));
        if cars.is_empty() {
            draw_text(
                hdc,
                area.x + padding,
                area.y + padding + scale_px(config, 20),
                text_color,
                "SCORING DATA --",
            );
            return;
        }
        let mut header = Vec::new();
        if options.show_position {
            header.push("POS");
        }
        if options.show_driver {
            header.push("DRIVER");
        }
        if options.show_car {
            header.push("CAR");
        }
        if options.show_class {
            header.push("CLASS");
        }
        if options.show_laps {
            header.push("LAPS");
        }
        if options.show_gap {
            header.push("GAP");
        }
        if options.show_last_lap {
            header.push("LAST");
        }
        if options.show_best_lap {
            header.push("BEST");
        }
        if options.show_pit {
            header.push("PIT");
        }
        draw_text(
            hdc,
            area.x + padding,
            area.y + padding + scale_px(config, 18),
            title_color,
            &header.join("  "),
        );
        for (row, car) in cars
            .iter()
            .take(options.rows.clamp(1, 20) as usize)
            .enumerate()
        {
            let y = area.y + padding + scale_px(config, 36 + (row as i32 * 18));
            let marker = if car.is_player || car.slot_id == snapshot.player_slot_id {
                ">"
            } else {
                " "
            };
            let name = if options.show_driver {
                car.driver_name.as_deref().unwrap_or("UNKNOWN")
            } else {
                "CAR"
            };
            let car_name = if options.show_car {
                car.vehicle_name.as_deref().unwrap_or("--")
            } else {
                ""
            };
            let lap = if options.show_laps && car.lap_number > 0 {
                format!("L{}", car.lap_number)
            } else if options.show_laps {
                "--".to_string()
            } else {
                String::new()
            };
            let gap = if options.show_gap {
                standings_gap(car)
            } else {
                String::new()
            };
            let last = car
                .last_lap_seconds
                .map(lap_time)
                .unwrap_or_else(|| "--:--.---".to_string());
            let best = car
                .best_lap_seconds
                .map(lap_time)
                .unwrap_or_else(|| "--:--.---".to_string());
            let mut columns = Vec::new();
            if options.show_position {
                columns.push(format!("P{}", car.place.unwrap_or(0)));
            }
            if options.show_driver {
                columns.push(name.to_string());
            }
            if options.show_car {
                columns.push(car_name.to_string());
            }
            if options.show_class {
                columns.push(car.vehicle_class.as_deref().unwrap_or("--").to_string());
            }
            if options.show_laps {
                columns.push(lap);
            }
            if options.show_gap {
                columns.push(gap);
            }
            if options.show_last_lap {
                columns.push(last);
            }
            if options.show_best_lap {
                columns.push(best);
            }
            if options.show_pit {
                columns.push(if car.in_pits { "PIT" } else { "--" }.to_string());
            }
            draw_text(
                hdc,
                area.x + padding,
                y,
                text_color,
                &format!("{marker} {}", columns.join("  ")),
            );
        }
    }

    fn standings_gap(car: &lmu_telemetry::VehicleScoringSnapshot) -> String {
        if let Some(laps) = car.laps_behind_leader.filter(|laps| *laps != 0) {
            return format!("{}{}L", if laps > 0 { "+" } else { "-" }, laps.abs());
        }
        car.gap_to_leader_seconds
            .map_or_else(|| "--".to_string(), |gap| format!("+{gap:.3}"))
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_four_wheel_detail(
        hdc: HDC,
        area: Area,
        config: &OverlayConfig,
        y: i32,
        color: u32,
        wheels: [lmu_telemetry::WheelData; 4],
        brake: bool,
        show_wear: bool,
        show_brake_temperature: bool,
        show_brake_pressure: bool,
        temperature_mode: &str,
    ) {
        let labels = ["FL", "FR", "RL", "RR"];
        for (index, wheel) in wheels.into_iter().enumerate() {
            let card_width = (area.width / 2 - scale_size(config, 12)).max(scale_size(config, 54));
            let x = area.x + scale_px(config, 6) + (index as i32 % 2) * (area.width / 2);
            let row = index as i32 / 2;
            let card = Area {
                x,
                y: y + row * scale_size(config, 30),
                width: card_width,
                height: scale_size(config, 26),
            };
            draw_widget_panel(hdc, card, config);
            let value = if brake {
                let mut values = vec![labels[index].to_string()];
                if show_brake_temperature {
                    values.push(format!(
                        "T {} {}",
                        option_decimal(display_temperature_value(wheel.brake_temp_c, config)),
                        temperature_unit_label(config)
                    ));
                }
                if show_brake_pressure {
                    values.push(format!(
                        "P {}%",
                        option_percent(wheel.brake_pressure_fraction)
                    ));
                }
                if values.len() == 1 {
                    values.push("--".to_string());
                }
                values.join("  ")
            } else if show_wear {
                format!(
                    "{}  {} {}  REM{}%",
                    labels[index],
                    option_decimal(display_pressure_value(wheel.pressure_kpa, config)),
                    pressure_unit_label(config),
                    wheel
                        .wear_percent
                        .map_or_else(|| "--".to_string(), |value| format!("{value:.0}"))
                )
            } else {
                format!(
                    "{}  {} {}  T{} {}",
                    labels[index],
                    option_decimal(display_pressure_value(wheel.pressure_kpa, config)),
                    pressure_unit_label(config),
                    wheel_temperature_text(wheel, config, temperature_mode),
                    temperature_unit_label(config)
                )
            };
            draw_text(
                hdc,
                card.x + scale_px(config, 4),
                card.y + scale_px(config, 5),
                color,
                &value,
            );
        }
    }

    fn wheel_surface_temperature(wheel: lmu_telemetry::WheelData) -> Option<f64> {
        let values = [
            wheel.surface_temp_left_c,
            wheel.surface_temp_center_c,
            wheel.surface_temp_right_c,
        ];
        let mut total = 0.0;
        let mut count = 0;
        for value in values.into_iter().flatten() {
            total += value;
            count += 1;
        }
        (count > 0).then_some(total / f64::from(count))
    }

    fn wheel_temperature_text(
        wheel: lmu_telemetry::WheelData,
        config: &OverlayConfig,
        mode: &str,
    ) -> String {
        let value = match mode {
            "carcass" => display_temperature_value(wheel.carcass_temp_c, config)
                .map(|value| format!("{value:.0}")),
            "inner_layer" => display_temperature_value(wheel.inner_temp_c, config)
                .map(|value| format!("{value:.0}")),
            "surface_lcr" => {
                let values = [
                    wheel.surface_temp_left_c,
                    wheel.surface_temp_center_c,
                    wheel.surface_temp_right_c,
                ];
                values.into_iter().flatten().next().is_some().then(|| {
                    values
                        .into_iter()
                        .map(|value| {
                            display_temperature_value(value, config)
                                .map_or_else(|| "--".to_string(), |value| format!("{value:.0}"))
                        })
                        .collect::<Vec<_>>()
                        .join("/")
                })
            }
            _ => wheel_surface_temperature(wheel)
                .and_then(|value| display_temperature_value(Some(value), config))
                .map(|value| format!("{value:.0}")),
        };
        value.unwrap_or_else(|| "--".to_string())
    }

    fn option_number(value: Option<u8>) -> String {
        value.map_or_else(|| "--".to_string(), |value| value.to_string())
    }

    fn electronics_summary(snapshot: &TelemetrySnapshot) -> String {
        let vehicle = snapshot.vehicle;
        let tc = vehicle.tc_active.map_or_else(
            || {
                vehicle
                    .tc_setting
                    .map_or_else(|| "TC --".to_string(), |value| format!("TC {value}"))
            },
            |active| {
                if active {
                    "TC ACTIVE".to_string()
                } else {
                    "TC READY".to_string()
                }
            },
        );
        let abs = vehicle.abs_active.map_or_else(
            || {
                vehicle
                    .abs_setting
                    .map_or_else(|| "ABS --".to_string(), |value| format!("ABS {value}"))
            },
            |active| {
                if active {
                    "ABS ACTIVE".to_string()
                } else {
                    "ABS READY".to_string()
                }
            },
        );
        let limiter = vehicle
            .speed_limiter_active
            .filter(|active| *active)
            .map(|_| "LIMITER".to_string());
        let mut parts = vec![tc, abs];
        if let Some(limiter) = limiter {
            parts.push(limiter);
        }
        parts.join("  ")
    }

    fn electronics_intervention_active(snapshot: &TelemetrySnapshot) -> bool {
        snapshot.vehicle.tc_active == Some(true)
            || snapshot.vehicle.abs_active == Some(true)
            || snapshot.vehicle.speed_limiter_active == Some(true)
    }

    fn option_decimal(value: Option<f64>) -> String {
        value
            .filter(|value| value.is_finite())
            .map_or_else(|| "--".to_string(), |value| format!("{value:.1}"))
    }
    fn option_percent(value: Option<f64>) -> String {
        value
            .filter(|value| value.is_finite())
            .map_or_else(|| "--".to_string(), |value| format!("{:.0}", value * 100.0))
    }

    fn display_fuel(value_liters: f64, config: &OverlayConfig) -> String {
        if !value_liters.is_finite() || value_liters < 0.0 {
            return "FUEL --".to_string();
        }
        if config.units.fuel == "gallons" {
            format!("{:.2} gal", value_liters * 0.2641720524)
        } else {
            format!("{value_liters:.1} L")
        }
    }

    fn display_pressure_value(value_kpa: Option<f64>, config: &OverlayConfig) -> Option<f64> {
        value_kpa
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| {
                if config.units.pressure == "psi" {
                    value * 0.1450377377
                } else {
                    value
                }
            })
    }

    fn pressure_unit_label(config: &OverlayConfig) -> &'static str {
        if config.units.pressure == "psi" {
            "psi"
        } else {
            "kPa"
        }
    }

    fn display_temperature_value(value_c: Option<f64>, config: &OverlayConfig) -> Option<f64> {
        value_c
            .filter(|value| value.is_finite())
            .map(|value| {
                if config.units.temperature == "fahrenheit" {
                    value * 9.0 / 5.0 + 32.0
                } else {
                    value
                }
            })
            .filter(|value| value.is_finite())
    }

    fn temperature_unit_label(config: &OverlayConfig) -> &'static str {
        if config.units.temperature == "fahrenheit" {
            "F"
        } else {
            "C"
        }
    }

    fn semantic_flag(flag: i32) -> String {
        let label = match flag {
            0 => "GREEN",
            1 => "BLUE",
            2 => "YELLOW",
            3 => "RED",
            4 => "BLACK",
            5 => "WHITE",
            6 => "BLUE",
            other => return format!("FLAG UNKNOWN ({other})"),
        };
        format!("FLAG {label}")
    }

    fn flag_color(config: &OverlayConfig, flag: i32) -> u32 {
        let colors = colors(config);
        match flag {
            0 => colors.coaching_positive,
            1 | 6 => colors.reference,
            2 => colors.coaching_warning,
            3 | 4 => colors.delta_loss,
            5 => colors.secondary_text,
            _ => colors.primary_text,
        }
    }

    unsafe fn draw_extra_widget_panel(
        hdc: HDC,
        area: Area,
        config: &OverlayConfig,
        widget_style: Option<&WidgetStyleConfig>,
    ) {
        let theme_colors = colors(config);
        let inherit_theme = widget_style.is_none_or(|style| style.inherit_theme);
        let show_background = widget_style.is_none_or(|style| style.show_background);
        let show_border = widget_style.is_none_or(|style| style.show_border);
        let background = if inherit_theme {
            theme_colors.background
        } else {
            parse_color(
                &widget_style.expect("style checked").background_color,
                theme_colors.background,
            )
        };
        let border = if inherit_theme {
            theme_colors.border
        } else {
            parse_color(
                &widget_style.expect("style checked").border_color,
                theme_colors.border,
            )
        };
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            queue_shape(d2d_backend::ShapeCommand::Rectangle {
                left: area.x as f32,
                top: area.y as f32,
                right: area.right() as f32,
                bottom: area.bottom() as f32,
                fill: show_background.then(|| widget_color(background)),
                stroke: show_border.then(|| widget_color(border)),
                stroke_width: widget_style
                    .map_or(config.style.line_thickness, |style| style.border_width)
                    .max(1) as f32,
                radius: widget_style
                    .map_or(config.style.border_radius, |style| style.border_radius)
                    .max(0) as f32,
            });
            return;
        }
        let rect = RECT {
            left: area.x,
            top: area.y,
            right: area.right(),
            bottom: area.bottom(),
        };
        if show_background {
            let brush = CreateSolidBrush(widget_color(background));
            FillRect(hdc, &rect, brush);
            DeleteObject(brush);
        }
        if show_border {
            let width = widget_style
                .map_or(config.style.line_thickness, |style| style.border_width)
                .max(1);
            let pen = CreatePen(PS_SOLID, width, widget_color(border));
            let old_pen = SelectObject(hdc, pen);
            let radius = widget_style
                .map_or(config.style.border_radius, |style| style.border_radius)
                .max(0);
            if radius > 0 {
                RoundRect(
                    hdc,
                    area.x,
                    area.y,
                    area.right(),
                    area.bottom(),
                    radius * 2,
                    radius * 2,
                );
            } else {
                Rectangle(hdc, area.x, area.y, area.right(), area.bottom());
            }
            SelectObject(hdc, old_pen);
            DeleteObject(pen);
        }
    }

    fn widget_primary_color(
        config: &OverlayConfig,
        widget_style: Option<&WidgetStyleConfig>,
    ) -> u32 {
        let theme_colors = colors(config);
        widget_style
            .filter(|style| !style.inherit_theme)
            .map_or(theme_colors.primary_text, |style| {
                parse_color(&style.primary_color, theme_colors.primary_text)
            })
    }

    fn widget_secondary_color(
        config: &OverlayConfig,
        widget_style: Option<&WidgetStyleConfig>,
    ) -> u32 {
        let theme_colors = colors(config);
        widget_style
            .filter(|style| !style.inherit_theme)
            .map_or(theme_colors.secondary_text, |style| {
                parse_color(&style.secondary_color, theme_colors.secondary_text)
            })
    }

    fn wheel_summary(label: &str, values: [Option<f64>; 4], unit: &str) -> String {
        if values.iter().any(Option::is_none) {
            return format!("{label} --");
        }
        format!(
            "{label} {:.0} {:.0} / {:.0} {:.0} {unit}",
            values[0].unwrap_or_default(),
            values[1].unwrap_or_default(),
            values[2].unwrap_or_default(),
            values[3].unwrap_or_default(),
        )
    }

    fn brake_bias_summary(value: Option<f64>) -> String {
        value.filter(|value| value.is_finite()).map_or_else(
            || "BIAS --".to_string(),
            |value| format!("BIAS {value:.1}% F"),
        )
    }

    unsafe fn draw_lap_timing_widget(
        hdc: HDC,
        snapshot: TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
    ) {
        let colors = colors(config);
        if config.widgets.lap_info {
            let lap_x = area.x + scale_px(config, 10);
            if let Some(progress) = snapshot.lap_progress {
                draw_text(
                    hdc,
                    lap_x,
                    area.y + scale_px(config, 8),
                    colors.secondary_text,
                    &format!("lap {:.1}%", progress * 100.0),
                );
            }
            draw_text(
                hdc,
                lap_x,
                area.y + scale_px(config, 30),
                colors.secondary_text,
                &format!("lap {} sector {}", snapshot.lap_number, snapshot.sector),
            );
        }
    }

    unsafe fn draw_input_widget(
        hdc: HDC,
        snapshot: TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
    ) {
        let colors = colors(config);
        if config.widgets.pedals {
            draw_bar(
                hdc,
                Area {
                    x: area.x + scale_px(config, 8),
                    y: area.y + scale_px(config, 8),
                    width: scale_size(config, 34),
                    height: (area.height - scale_size(config, 22)).max(scale_size(config, 42)),
                },
                snapshot.throttle,
                "THR",
                BarStyle {
                    fill: colors.throttle,
                    label: colors.secondary_text,
                    reference: colors.reference,
                    line_width: config.style.line_thickness,
                },
                config
                    .widgets
                    .ghost_inputs
                    .then_some(snapshot.reference_throttle)
                    .flatten(),
            );
            draw_bar(
                hdc,
                Area {
                    x: area.x + scale_px(config, 54),
                    y: area.y + scale_px(config, 8),
                    width: scale_size(config, 34),
                    height: (area.height - scale_size(config, 22)).max(scale_size(config, 42)),
                },
                snapshot.brake,
                "BRK",
                BarStyle {
                    fill: colors.brake,
                    label: colors.secondary_text,
                    reference: colors.reference,
                    line_width: config.style.line_thickness,
                },
                config
                    .widgets
                    .ghost_inputs
                    .then_some(snapshot.reference_brake)
                    .flatten(),
            );
            draw_bar(
                hdc,
                Area {
                    x: area.x + scale_px(config, 100),
                    y: area.y + scale_px(config, 8),
                    width: scale_size(config, 34),
                    height: (area.height - scale_size(config, 22)).max(scale_size(config, 42)),
                },
                snapshot.clutch,
                "CLT",
                BarStyle {
                    fill: colors.clutch,
                    label: colors.secondary_text,
                    reference: colors.reference,
                    line_width: config.style.line_thickness,
                },
                None,
            );
        }
        if config.widgets.steering {
            draw_center_bar(
                hdc,
                Area {
                    x: area.x + scale_px(config, 150),
                    y: area.y + scale_px(config, 24),
                    width: (area.width - scale_size(config, 160)).max(scale_size(config, 60)),
                    height: scale_size(config, 18),
                },
                snapshot.steering,
                colors.steering,
                colors.secondary_text,
            );
        }
    }

    unsafe fn draw_bar(
        hdc: HDC,
        area: Area,
        value: f64,
        label: &str,
        style: BarStyle,
        reference_value: Option<f64>,
    ) {
        let clamped = value.clamp(0.0, 1.0);
        let filled = (area.height as f64 * clamped).round() as i32;
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            queue_shape(d2d_backend::ShapeCommand::Rectangle {
                left: area.x as f32,
                top: area.y as f32,
                right: (area.x + area.width) as f32,
                bottom: (area.y + area.height) as f32,
                fill: None,
                stroke: Some(widget_color(0x00888888)),
                stroke_width: style.line_width.max(1) as f32,
                radius: 0.0,
            });
            queue_shape(d2d_backend::ShapeCommand::Rectangle {
                left: (area.x + 2) as f32,
                top: (area.y + area.height - filled + 2) as f32,
                right: (area.x + area.width - 2) as f32,
                bottom: (area.y + area.height - 2) as f32,
                fill: Some(widget_color(style.fill)),
                stroke: None,
                stroke_width: 0.0,
                radius: 0.0,
            });
            draw_text(
                hdc,
                area.x - 1,
                area.y + area.height + 8,
                style.label,
                label,
            );
            if let Some(reference_value) = reference_value {
                let reference_y = area.y + area.height
                    - (reference_value.clamp(0.0, 1.0) * area.height as f64).round() as i32;
                queue_shape(d2d_backend::ShapeCommand::Line {
                    x1: area.x as f32,
                    y1: reference_y as f32,
                    x2: (area.x + area.width) as f32,
                    y2: reference_y as f32,
                    color: widget_color(style.reference),
                    width: style.line_width.max(1) as f32,
                });
            }
            return;
        }
        let outline = CreatePen(PS_SOLID, style.line_width.max(1), widget_color(0x00888888));
        let old_pen = SelectObject(hdc, outline);
        Rectangle(
            hdc,
            area.x,
            area.y,
            area.x + area.width,
            area.y + area.height,
        );
        SelectObject(hdc, old_pen);
        DeleteObject(outline);

        let brush = CreateSolidBrush(widget_color(style.fill));
        let fill_rect = RECT {
            left: area.x + 2,
            top: area.y + area.height - filled + 2,
            right: area.x + area.width - 2,
            bottom: area.y + area.height - 2,
        };
        FillRect(hdc, &fill_rect, brush);
        DeleteObject(brush);
        draw_text(
            hdc,
            area.x - 1,
            area.y + area.height + 8,
            style.label,
            label,
        );

        if let Some(reference_value) = reference_value {
            let reference_y = area.y + area.height
                - (reference_value.clamp(0.0, 1.0) * area.height as f64).round() as i32;
            let reference_pen = CreatePen(
                PS_SOLID,
                style.line_width.max(1),
                widget_color(style.reference),
            );
            let old_pen = SelectObject(hdc, reference_pen);
            MoveToEx(hdc, area.x, reference_y, ptr::null_mut());
            LineTo(hdc, area.x + area.width, reference_y);
            SelectObject(hdc, old_pen);
            DeleteObject(reference_pen);
        }
    }

    unsafe fn draw_horizontal_meter(hdc: HDC, area: Area, value: f64, fill: u32, background: u32) {
        let ratio = value.clamp(0.0, 1.0);
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            queue_shape(d2d_backend::ShapeCommand::Rectangle {
                left: area.x as f32,
                top: area.y as f32,
                right: area.right() as f32,
                bottom: area.bottom() as f32,
                fill: Some(widget_color(background)),
                stroke: None,
                stroke_width: 0.0,
                radius: (area.height / 2) as f32,
            });
            queue_shape(d2d_backend::ShapeCommand::Rectangle {
                left: area.x as f32,
                top: area.y as f32,
                right: (area.x + (area.width as f64 * ratio) as i32) as f32,
                bottom: area.bottom() as f32,
                fill: Some(widget_color(fill)),
                stroke: None,
                stroke_width: 0.0,
                radius: (area.height / 2) as f32,
            });
            return;
        }
        let background_brush = CreateSolidBrush(widget_color(background));
        let rect = RECT {
            left: area.x,
            top: area.y,
            right: area.right(),
            bottom: area.bottom(),
        };
        FillRect(hdc, &rect, background_brush);
        DeleteObject(background_brush);
        let filled = RECT {
            right: area.x + (area.width as f64 * ratio) as i32,
            ..rect
        };
        let fill_brush = CreateSolidBrush(widget_color(fill));
        FillRect(hdc, &filled, fill_brush);
        DeleteObject(fill_brush);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_rpm_segments(
        hdc: HDC,
        area: Area,
        rpm: f64,
        max_rpm: f64,
        active_color: u32,
        inactive_color: u32,
        shift_start_percent: u8,
        shift_warning_percent: u8,
        limiter_percent: u8,
        segment_count: u8,
    ) {
        let ratio = if max_rpm > 0.0 {
            (rpm / max_rpm).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let segments = i32::from(segment_count.clamp(4, 20));
        let gap = 2;
        let segment_width = ((area.width - gap * (segments - 1)) / segments).max(2);
        let active = (ratio * segments as f64).ceil() as i32;
        for index in 0..segments {
            let left = area.x + index * (segment_width + gap);
            let right = (left + segment_width).min(area.right());
            let segment_ratio = (index + 1) as f64 / segments as f64;
            let start_ratio = f64::from(shift_start_percent) / 100.0;
            let warning_ratio = f64::from(shift_warning_percent) / 100.0;
            let limiter_ratio = f64::from(limiter_percent) / 100.0;
            let color = if index < active && segment_ratio >= start_ratio {
                if segment_ratio >= limiter_ratio {
                    0x000000FF
                } else if segment_ratio >= warning_ratio {
                    0x0000FFFF
                } else {
                    active_color
                }
            } else {
                inactive_color
            };
            if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
                queue_shape(d2d_backend::ShapeCommand::Rectangle {
                    left: left as f32,
                    top: area.y as f32,
                    right: right as f32,
                    bottom: area.bottom() as f32,
                    fill: Some(widget_color(color)),
                    stroke: None,
                    stroke_width: 0.0,
                    radius: 1.0,
                });
            } else {
                let brush = CreateSolidBrush(widget_color(color));
                let rect = RECT {
                    left,
                    top: area.y,
                    right,
                    bottom: area.bottom(),
                };
                FillRect(hdc, &rect, brush);
                DeleteObject(brush);
            }
        }
    }

    unsafe fn draw_center_bar(hdc: HDC, area: Area, value: f64, color: u32, label_color: u32) {
        let center = area.x + area.width / 2;
        let end = center + (value.clamp(-1.0, 1.0) * (area.width / 2) as f64).round() as i32;
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            queue_shape(d2d_backend::ShapeCommand::Line {
                x1: center as f32,
                y1: area.y as f32,
                x2: end as f32,
                y2: area.y as f32,
                color: widget_color(color),
                width: area.height.max(1) as f32,
            });
            draw_text(hdc, area.x, area.y + 20, label_color, "STEERING");
            return;
        }
        let pen = CreatePen(PS_SOLID, area.height, widget_color(color));
        let old_pen = SelectObject(hdc, pen);
        MoveToEx(hdc, center, area.y, ptr::null_mut());
        LineTo(hdc, end, area.y);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
        draw_text(hdc, area.x, area.y + 20, label_color, "STEERING");
    }

    unsafe fn draw_history(
        hdc: HDC,
        history: &RingBuffer<TelemetrySnapshot>,
        config: &OverlayConfig,
    ) {
        let colors = colors(config);
        let input_area = area_from_layout(&config.layout.inputs);
        let origin_x = input_area.x + scale_px(config, 150);
        let origin_y = input_area.y + scale_px(config, 52);
        let width = (input_area.width - scale_size(config, 160)).max(scale_size(config, 60));
        let height = scale_size(config, 34);
        draw_series(
            hdc,
            history,
            Area {
                x: origin_x,
                y: origin_y,
                width,
                height,
            },
            colors.throttle,
            config.style.line_thickness,
            |s| s.throttle,
        );
        draw_series(
            hdc,
            history,
            Area {
                x: origin_x,
                y: origin_y + scale_size(config, 42),
                width,
                height,
            },
            colors.brake,
            config.style.line_thickness,
            |s| s.brake,
        );
    }

    unsafe fn draw_delta_widget(
        hdc: HDC,
        snapshot: TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
    ) {
        let colors = colors(config);
        let x = area.x + scale_px(config, 10);
        let y = area.y + scale_px(config, 8);
        if let Some(delta) = snapshot.delta_seconds {
            let color = if delta <= 0.0 {
                colors.delta_gain
            } else if delta >= 0.01 {
                colors.delta_loss
            } else {
                colors.delta_neutral
            };
            draw_text(hdc, x, y, color, &format!("Delta {}", signed_time(delta)));
        } else {
            draw_text(hdc, x, y, colors.secondary_text, "Delta --");
        }

        if let Some(predicted) = snapshot.predicted_lap_seconds {
            draw_text(
                hdc,
                x,
                y + scale_size(config, 20),
                colors.secondary_text,
                &format!("Pred {}", lap_time(predicted)),
            );
        }

        if let Some(best) = snapshot.personal_best_seconds {
            draw_text(
                hdc,
                x + (area.width / 2).max(scale_size(config, 100)),
                y,
                colors.secondary_text,
                &format!("PB {}", lap_time(best)),
            );
        }

        if let Some(best) = snapshot.session_best_seconds {
            draw_text(
                hdc,
                x + (area.width / 2).max(scale_size(config, 100)),
                y + scale_size(config, 20),
                colors.secondary_text,
                &format!("SB {}", lap_time(best)),
            );
        }
    }

    unsafe fn draw_sectors_widget(
        hdc: HDC,
        snapshot: TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
    ) {
        let colors = colors(config);
        draw_text(
            hdc,
            area.x + scale_px(config, 10),
            area.y + scale_px(config, 8),
            colors.secondary_text,
            &format!("Sector {}", snapshot.sector),
        );
        let sectors = [
            (
                "S1",
                snapshot
                    .current_sector1_seconds
                    .or(snapshot.last_sector1_seconds),
                snapshot.best_sector1_seconds,
            ),
            (
                "S2",
                snapshot
                    .current_sector2_seconds
                    .or(snapshot.last_sector2_seconds),
                snapshot.best_sector2_seconds,
            ),
            (
                "S3",
                snapshot.last_sector3_seconds,
                snapshot.best_sector3_seconds,
            ),
        ];
        let mut x = area.x + scale_px(config, 10);
        for (label, current, best) in sectors {
            let delta = current.zip(best).map(|(current, best)| current - best);
            let color = delta.map_or(colors.secondary_text, |delta| {
                if delta < -0.01 {
                    colors.delta_gain
                } else if delta > 0.01 {
                    colors.delta_loss
                } else {
                    colors.delta_neutral
                }
            });
            draw_text(
                hdc,
                x,
                area.y + scale_px(config, 26),
                color,
                &format!("{label} {}", sector_time(current)),
            );
            x += (area.width / 3).max(scale_size(config, 52));
        }
    }

    unsafe fn draw_mini_sectors_widget(
        hdc: HDC,
        snapshot: TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
    ) {
        let colors = colors(config);
        if let Some(mini_sector) = snapshot.mini_sector_index {
            let delta = snapshot
                .mini_sector_delta_seconds
                .map(signed_time)
                .unwrap_or_else(|| "--".to_string());
            draw_text(
                hdc,
                area.x + scale_px(config, 10),
                area.y + scale_px(config, 8),
                colors.secondary_text,
                &format!("MS {}  {}", mini_sector + 1, delta),
            );
        } else {
            draw_text(
                hdc,
                area.x + scale_px(config, 10),
                area.y + scale_px(config, 8),
                colors.secondary_text,
                "MS --",
            );
        }
    }

    unsafe fn draw_coaching_widget(
        hdc: HDC,
        snapshot: TelemetrySnapshot,
        config: &OverlayConfig,
        area: Area,
    ) {
        let colors = colors(config);
        let mut y = area.y + scale_px(config, 8);
        let x = area.x + scale_px(config, 10);
        let mut hints = 0_u8;
        let max_hints = config.coaching.max_hints.max(1);
        if config.coaching.brake_timing {
            if let Some(hint) = snapshot
                .brake_hint_meters
                .filter(|hint| hint.abs() >= config.coaching.timing_deadband_m)
            {
                if hints < max_hints {
                    draw_text(
                        hdc,
                        x,
                        y,
                        timing_color(hint, colors),
                        &format!("BRAKE POINT {}", timing_hint(hint)),
                    );
                    hints += 1;
                    y += scale_size(config, 18);
                }
            }
        }
        if config.coaching.throttle_timing {
            if let Some(hint) = snapshot
                .throttle_hint_meters
                .filter(|hint| hint.abs() >= config.coaching.timing_deadband_m)
            {
                if hints < max_hints {
                    draw_text(
                        hdc,
                        x,
                        y,
                        timing_color(hint, colors),
                        &format!("THROTTLE POINT {}", timing_hint(hint)),
                    );
                    hints += 1;
                    y += scale_size(config, 18);
                }
            }
        }
        if config.coaching.input_match && hints < max_hints {
            if let Some(message) = input_coaching_message(snapshot.clone()) {
                draw_text(hdc, x, y, colors.reference, message);
                hints += 1;
                y += scale_size(config, 18);
            }
        }
        if config.coaching.speed {
            if let Some(speed_gap) = snapshot
                .speed_hint_kph
                .filter(|gap| gap.abs() >= config.coaching.speed_threshold_kph)
            {
                if hints < max_hints {
                    draw_text(
                        hdc,
                        x,
                        y,
                        if speed_gap > 0.0 {
                            colors.coaching_positive
                        } else {
                            colors.coaching_warning
                        },
                        &format!("{speed_gap:+.0} km/h ENTRY"),
                    );
                    hints += 1;
                    y += scale_size(config, 18);
                }
            }
        }
        if config.coaching.gear && hints < max_hints {
            if let Some(message) = gear_coaching_message(&snapshot) {
                draw_text(hdc, x, y, colors.coaching_warning, &message);
                hints += 1;
                y += scale_size(config, 18);
            }
        }
        if hints == 0 {
            let message = if snapshot.reference_lap_seconds.is_some() {
                "COACH READY  HOLD YOUR REFERENCE LINE"
            } else {
                "COACH WAITING FOR A VALID REFERENCE LAP"
            };
            draw_text(hdc, x, y, colors.secondary_text, message);
        }
    }

    unsafe fn draw_performance_monitor(hdc: HDC, state: &SharedState, config: &OverlayConfig) {
        let colors = colors(config);
        let area = area_from_layout(&config.layout.performance);
        draw_widget_panel(hdc, area, config);
        let ring_usage = state
            .history
            .lock()
            .ok()
            .map(|history| format!("{}/{}", history.len(), history.capacity()))
            .unwrap_or_else(|| "--".to_string());
        if let Ok(stats) = state.stats.lock() {
            let host_stats = state
                .shared_runtime
                .as_ref()
                .and_then(|runtime| runtime.host_stats.lock().ok().map(|stats| *stats))
                .unwrap_or(HostRuntimeStats {
                    telemetry_hz: stats.telemetry_hz,
                    acquisition_ms: stats.acquisition_ms,
                    skipped_samples: stats.skipped_samples,
                    ..HostRuntimeStats::default()
                });
            draw_text(
                hdc,
                area.x + scale_px(config, 8),
                area.y + scale_px(config, 2),
                colors.secondary_text,
                &format!(
                    "tel {} Hz  draw {} FPS  read {:.2} ms  draw {:.2} ms  skip {}  drop {}  ring {}",
                    host_stats.telemetry_hz,
                    stats.render_fps,
                    host_stats.acquisition_ms,
                    stats.render_ms,
                    host_stats.skipped_samples,
                    stats.dropped_frames,
                    ring_usage
                ),
            );
        }
    }

    unsafe fn edit_mode_hit_test(hwnd: HWND, lparam: LPARAM) -> Option<LRESULT> {
        let state = shared_state(hwnd)?;
        if !state.edit_mode.load(Ordering::Relaxed) {
            return None;
        }

        let mut point = POINT {
            x: loword_signed(lparam),
            y: hiword_signed(lparam),
        };
        ScreenToClient(hwnd, &mut point);

        let mut rect: RECT = zeroed();
        GetClientRect(hwnd, &mut rect);
        if state
            .config
            .lock()
            .ok()
            .and_then(|config| hit_widget(&config, point.x, point.y))
            .is_some()
        {
            return Some(HTCLIENT as LRESULT);
        }

        let near_right = point.x >= rect.right.saturating_sub(EDIT_HIT_MARGIN);
        let near_bottom = point.y >= rect.bottom.saturating_sub(EDIT_HIT_MARGIN);

        if near_right && near_bottom {
            Some(HTBOTTOMRIGHT as LRESULT)
        } else if near_right {
            Some(HTRIGHT as LRESULT)
        } else if near_bottom {
            Some(HTBOTTOM as LRESULT)
        } else {
            Some(HTCAPTION as LRESULT)
        }
    }

    fn loword_signed(value: LPARAM) -> i32 {
        (value as u32 & 0xffff) as i16 as i32
    }

    fn hiword_signed(value: LPARAM) -> i32 {
        ((value as u32 >> 16) & 0xffff) as i16 as i32
    }

    fn hit_widget(config: &OverlayConfig, x: i32, y: i32) -> Option<(WidgetId, Area)> {
        if config.layout.lock_all {
            return None;
        }

        widget_areas(config)
            .into_iter()
            .rev()
            .find(|(widget, area)| area.contains(x, y) && !widget_layout(config, *widget).locked)
    }

    fn widget_areas(config: &OverlayConfig) -> Vec<(WidgetId, Area)> {
        let mut areas: Vec<_> = [
            (WidgetId::Telemetry, &config.layout.telemetry),
            (WidgetId::Inputs, &config.layout.inputs),
            (WidgetId::LapTiming, &config.layout.lap_timing),
            (WidgetId::Timing, &config.layout.timing),
            (WidgetId::Sectors, &config.layout.sectors),
            (WidgetId::MiniSectors, &config.layout.mini_sectors),
            (WidgetId::Coaching, &config.layout.coaching),
            (WidgetId::Performance, &config.layout.performance),
        ]
        .into_iter()
        .filter(|(id, _)| widget_enabled(config, *id))
        .map(|(id, layout)| (id, area_from_layout(layout)))
        .collect();
        for id in EXTRA_WIDGET_IDS {
            if let Some(widget) = config
                .extra_widgets
                .get(*id)
                .filter(|widget| widget.enabled)
            {
                areas.push((WidgetId::Extra(id), area_from_layout(&widget.layout)));
            }
        }
        areas.sort_by_key(|(id, _)| widget_layout(config, *id).z_index);
        areas
    }

    fn widget_enabled(config: &OverlayConfig, widget: WidgetId) -> bool {
        match widget {
            WidgetId::Telemetry => config.widgets.title || config.widgets.speed_gear_rpm,
            WidgetId::Inputs => {
                config.widgets.pedals || config.widgets.steering || config.widgets.input_history
            }
            WidgetId::LapTiming => config.widgets.lap_info || config.widgets.lap_timing,
            WidgetId::Timing => config.widgets.delta_timing,
            WidgetId::Sectors => config.widgets.sectors,
            WidgetId::MiniSectors => config.widgets.mini_sector_widget,
            WidgetId::Coaching => config.widgets.coaching && config.coaching.mode != "off",
            WidgetId::Performance => config.widgets.performance_monitor,
            WidgetId::Extra(id) => config
                .extra_widgets
                .get(id)
                .is_some_and(|widget| widget.enabled),
        }
    }

    fn widget_overlay_id(widget: WidgetId) -> Option<&'static str> {
        match widget {
            WidgetId::Telemetry => Some("telemetry"),
            WidgetId::Inputs => Some("inputs"),
            WidgetId::LapTiming => Some("lap_timing"),
            WidgetId::Timing => Some("timing"),
            WidgetId::Sectors => Some("sectors"),
            WidgetId::MiniSectors => Some("mini_sectors"),
            WidgetId::Coaching => Some("coaching"),
            WidgetId::Performance => Some("performance"),
            WidgetId::Extra(id) => Some(id),
        }
    }

    fn area_from_layout(layout: &WidgetLayout) -> Area {
        Area {
            x: layout.x,
            y: layout.y,
            width: (f64::from(layout.width) * layout.scale).round() as i32,
            height: (f64::from(layout.height) * layout.scale).round() as i32,
        }
    }

    fn widget_layout(config: &OverlayConfig, widget: WidgetId) -> &WidgetLayout {
        match widget {
            WidgetId::Telemetry => &config.layout.telemetry,
            WidgetId::Inputs => &config.layout.inputs,
            WidgetId::LapTiming => &config.layout.lap_timing,
            WidgetId::Timing => &config.layout.timing,
            WidgetId::Sectors => &config.layout.sectors,
            WidgetId::MiniSectors => &config.layout.mini_sectors,
            WidgetId::Coaching => &config.layout.coaching,
            WidgetId::Performance => &config.layout.performance,
            WidgetId::Extra(id) => {
                &config
                    .extra_widgets
                    .get(id)
                    .expect("widget area only contains configured extra widgets")
                    .layout
            }
        }
    }

    fn widget_layout_mut(config: &mut OverlayConfig, widget: WidgetId) -> &mut WidgetLayout {
        match widget {
            WidgetId::Telemetry => &mut config.layout.telemetry,
            WidgetId::Inputs => &mut config.layout.inputs,
            WidgetId::LapTiming => &mut config.layout.lap_timing,
            WidgetId::Timing => &mut config.layout.timing,
            WidgetId::Sectors => &mut config.layout.sectors,
            WidgetId::MiniSectors => &mut config.layout.mini_sectors,
            WidgetId::Coaching => &mut config.layout.coaching,
            WidgetId::Performance => &mut config.layout.performance,
            WidgetId::Extra(id) => {
                &mut config
                    .extra_widgets
                    .get_mut(id)
                    .expect("widget area only contains configured extra widgets")
                    .layout
            }
        }
    }

    fn snap_widget_to_edges(
        layout: &mut WidgetLayout,
        window_width: i32,
        window_height: i32,
        snap_distance: i32,
    ) {
        let width = scaled_dimension(layout.width, layout.scale);
        let height = scaled_dimension(layout.height, layout.scale);
        if layout.x.abs() <= snap_distance {
            layout.x = 0;
        }
        if layout.y.abs() <= snap_distance {
            layout.y = 0;
        }
        let right_gap = window_width - (layout.x + width);
        if right_gap.abs() <= snap_distance {
            layout.x = window_width - width;
        }
        let bottom_gap = window_height - (layout.y + height);
        if bottom_gap.abs() <= snap_distance {
            layout.y = window_height - height;
        }
    }

    fn snap_widget_to_grid(layout: &mut WidgetLayout, grid_size: i32) {
        let grid_size = if matches!(grid_size, 5 | 10 | 20) {
            grid_size
        } else {
            10
        };
        layout.x = snap_i32(layout.x, grid_size);
        layout.y = snap_i32(layout.y, grid_size);
        layout.width = snap_i32(layout.width, grid_size).max(48);
        layout.height = snap_i32(layout.height, grid_size).max(20);
    }

    fn snap_widget_to_widgets(config: &mut OverlayConfig, widget: WidgetId) {
        let snap_distance = config.layout.snap_distance;
        let others = widget_areas(config)
            .into_iter()
            .filter(|(id, _)| *id != widget)
            .map(|(_, area)| area)
            .collect::<Vec<_>>();
        let layout = widget_layout_mut(config, widget);
        let area = area_from_layout(layout);

        let mut x_targets = Vec::with_capacity(others.len() * 4);
        let mut y_targets = Vec::with_capacity(others.len() * 4);
        for other in others {
            x_targets.extend([
                other.x,
                other.right(),
                other.x - area.width,
                other.right() - area.width,
            ]);
            y_targets.extend([
                other.y,
                other.bottom(),
                other.y - area.height,
                other.bottom() - area.height,
            ]);
        }
        let nearest = |value: i32, targets: &[i32]| {
            targets
                .iter()
                .copied()
                .min_by_key(|target| (target - value).abs())
                .unwrap_or(value)
        };
        let x_target = nearest(area.x, &x_targets);
        let y_target = nearest(area.y, &y_targets);
        if (x_target - area.x).abs() <= snap_distance {
            layout.x = x_target;
        }
        if (y_target - area.y).abs() <= snap_distance {
            layout.y = y_target;
        }
    }

    fn snap_i32(value: i32, grid_size: i32) -> i32 {
        ((value as f64 / f64::from(grid_size)).round() as i32) * grid_size
    }

    fn scaled_dimension(value: i32, scale: f64) -> i32 {
        (f64::from(value) * scale.clamp(0.5, 2.0)).round() as i32
    }

    fn constrain_widget_to_window(config: &mut OverlayConfig, widget: WidgetId) {
        let window_width = config.window.width;
        let window_height = config.window.height;
        let layout = widget_layout_mut(config, widget);
        let scale = layout.scale.clamp(0.5, 2.0);
        layout.width = layout
            .width
            .clamp(48, (f64::from(window_width) / scale).floor() as i32);
        layout.height = layout
            .height
            .clamp(20, (f64::from(window_height) / scale).floor() as i32);
        let width = scaled_dimension(layout.width, layout.scale);
        let height = scaled_dimension(layout.height, layout.scale);
        layout.x = layout.x.clamp(0, (window_width - width).max(0));
        layout.y = layout.y.clamp(0, (window_height - height).max(0));
    }

    unsafe fn draw_edit_handles(hdc: HDC, config: &OverlayConfig, selected: Option<WidgetId>) {
        let colors = colors(config);
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            for (widget, area) in widget_areas(config) {
                if widget_layout(config, widget).locked {
                    continue;
                }
                queue_shape(d2d_backend::ShapeCommand::Rectangle {
                    left: area.x as f32,
                    top: area.y as f32,
                    right: area.right() as f32,
                    bottom: area.bottom() as f32,
                    fill: None,
                    stroke: Some(widget_color(colors.reference)),
                    stroke_width: config.style.line_thickness.max(2) as f32,
                    radius: 0.0,
                });
                if selected == Some(widget) {
                    let right = area.right().saturating_sub(scale_size(config, 6));
                    let bottom = area.bottom().saturating_sub(scale_size(config, 6));
                    let step = scale_size(config, 5);
                    for index in 0..3 {
                        let inset = step * index;
                        queue_shape(d2d_backend::ShapeCommand::Line {
                            x1: (right - scale_size(config, 22) + inset) as f32,
                            y1: bottom as f32,
                            x2: right as f32,
                            y2: (bottom - scale_size(config, 22) + inset) as f32,
                            color: widget_color(colors.reference),
                            width: config.style.line_thickness.max(2) as f32,
                        });
                    }
                }
            }
            return;
        }
        let pen = CreatePen(
            PS_SOLID,
            config.style.line_thickness.max(2),
            colors.reference,
        );
        let old_pen = SelectObject(hdc, pen);

        for (widget, area) in widget_areas(config) {
            if widget_layout(config, widget).locked {
                continue;
            }
            Rectangle(hdc, area.x, area.y, area.right(), area.bottom());
            if selected == Some(widget) {
                let right = area.right().saturating_sub(scale_size(config, 6));
                let bottom = area.bottom().saturating_sub(scale_size(config, 6));
                let step = scale_size(config, 5);
                for index in 0..3 {
                    let inset = step * index;
                    MoveToEx(
                        hdc,
                        right - scale_size(config, 22) + inset,
                        bottom,
                        ptr::null_mut(),
                    );
                    LineTo(hdc, right, bottom - scale_size(config, 22) + inset);
                }
            }
        }

        SelectObject(hdc, old_pen);
        DeleteObject(pen);
    }

    unsafe fn draw_series(
        hdc: HDC,
        history: &RingBuffer<TelemetrySnapshot>,
        area: Area,
        color: u32,
        line_width: i32,
        value: impl Fn(TelemetrySnapshot) -> f64,
    ) {
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            let segment_count = history.len().saturating_sub(1).max(1) as f64;
            let mut previous = None;
            for (index, sample) in history.iter().cloned().enumerate() {
                let Some(before) = previous else {
                    previous = Some(sample);
                    continue;
                };
                let x1 = area.x + (((index - 1) as f64 / segment_count) * area.width as f64) as i32;
                let x2 = area.x + ((index as f64 / segment_count) * area.width as f64) as i32;
                let y1 = area.y + area.height
                    - (value(before).clamp(0.0, 1.0) * area.height as f64) as i32;
                let y2 = area.y + area.height
                    - (value(sample.clone()).clamp(0.0, 1.0) * area.height as f64) as i32;
                queue_shape(d2d_backend::ShapeCommand::Line {
                    x1: x1 as f32,
                    y1: y1 as f32,
                    x2: x2 as f32,
                    y2: y2 as f32,
                    color: widget_color(color),
                    width: line_width.max(1) as f32,
                });
                previous = Some(sample);
            }
            return;
        }
        let pen = CreatePen(PS_SOLID, line_width.max(1), widget_color(color));
        let old_pen = SelectObject(hdc, pen);
        let segment_count = history.len().saturating_sub(1).max(1) as f64;
        let mut previous = None;
        for (index, sample) in history.iter().cloned().enumerate() {
            let Some(before) = previous else {
                previous = Some(sample);
                continue;
            };

            let x1 = area.x + (((index - 1) as f64 / segment_count) * area.width as f64) as i32;
            let x2 = area.x + ((index as f64 / segment_count) * area.width as f64) as i32;
            let y1 =
                area.y + area.height - (value(before).clamp(0.0, 1.0) * area.height as f64) as i32;
            let y2 = area.y + area.height
                - (value(sample.clone()).clamp(0.0, 1.0) * area.height as f64) as i32;
            MoveToEx(hdc, x1, y1, ptr::null_mut());
            LineTo(hdc, x2, y2);
            previous = Some(sample);
        }
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
    }

    unsafe fn draw_text(hdc: HDC, x: i32, y: i32, color: u32, text: &str) {
        if NATIVE_TEXT_ENABLED.with(|state| state.get()) {
            NATIVE_TEXT_COMMANDS.with(|commands| {
                commands.borrow_mut().push(d2d_backend::TextCommand {
                    x,
                    y,
                    color: widget_color(color),
                    text: text.to_string(),
                    font_size: TEXT_RENDER_STATE.with(|state| state.get().0 as f32),
                    font_weight: TEXT_RENDER_STATE.with(|state| state.get().1),
                });
            });
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let face: Vec<u16> = "Segoe UI"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let (font_size, font_weight) = TEXT_RENDER_STATE.with(|state| state.get());
        let font = CreateFontW(
            -font_size,
            0,
            0,
            0,
            font_weight,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            face.as_ptr(),
        );
        let old_font = SelectObject(hdc, font);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, widget_color(color));
        TextOutW(hdc, x, y, wide.as_ptr(), wide.len() as i32);
        SelectObject(hdc, old_font);
        DeleteObject(font);
    }

    #[derive(Clone, Copy)]
    struct Colors {
        background: u32,
        border: u32,
        primary_text: u32,
        secondary_text: u32,
        throttle: u32,
        brake: u32,
        clutch: u32,
        steering: u32,
        delta_gain: u32,
        delta_loss: u32,
        delta_neutral: u32,
        reference: u32,
        coaching_warning: u32,
        coaching_positive: u32,
    }

    fn colors(config: &OverlayConfig) -> Colors {
        Colors {
            background: parse_color(&config.style.background, 0x00202020),
            border: parse_color(&config.style.border, 0x00666666),
            primary_text: parse_color(&config.style.primary_text, 0x00FFFFFF),
            secondary_text: parse_color(&config.style.secondary_text, 0x00D0D0D0),
            throttle: parse_color(&config.style.throttle, 0x0022DD44),
            brake: parse_color(&config.style.brake, 0x002244EE),
            clutch: parse_color(&config.style.clutch, 0x00DDDD22),
            steering: parse_color(&config.style.steering, 0x00EEEEEE),
            delta_gain: parse_color(&config.style.delta_gain, 0x0022DD44),
            delta_loss: parse_color(&config.style.delta_loss, 0x002244EE),
            delta_neutral: parse_color(&config.style.delta_neutral, 0x0057BCF2),
            reference: parse_color(&config.style.reference, 0x00AAAAAA),
            coaching_warning: parse_color(&config.style.coaching_warning, 0x0057BCF2),
            coaching_positive: parse_color(&config.style.coaching_positive, 0x0022DD44),
        }
    }

    fn signed_time(seconds: f64) -> String {
        format!("{seconds:+.3}")
    }

    fn sector_time(seconds: Option<f64>) -> String {
        seconds
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            .map(|seconds| format!("{seconds:.3}"))
            .unwrap_or_else(|| "--".to_string())
    }

    fn lap_time(seconds: f64) -> String {
        let minutes = (seconds / 60.0).floor() as u32;
        let seconds = seconds - f64::from(minutes) * 60.0;
        format!("{minutes}:{seconds:06.3}")
    }

    fn display_speed(speed_kph: f64, config: &OverlayConfig) -> f64 {
        if !speed_kph.is_finite() || speed_kph < 0.0 {
            0.0
        } else if config.units.speed == "mph" {
            speed_kph * 0.621_371
        } else {
            speed_kph
        }
    }

    fn speed_unit_label(config: &OverlayConfig) -> &'static str {
        if config.units.speed == "mph" {
            "mph"
        } else {
            "km/h"
        }
    }

    fn timing_hint(meters: f64) -> String {
        if !meters.is_finite() {
            return "BRAKE --".to_string();
        }
        if meters >= 0.0 {
            format!("{meters:.0}m LATE")
        } else {
            format!("{:.0}m EARLY", meters.abs())
        }
    }

    fn gear_suffix(gear: i32) -> &'static str {
        match gear {
            1 => "ST",
            2 => "ND",
            3 => "RD",
            _ => "TH",
        }
    }

    fn input_coaching_message(snapshot: TelemetrySnapshot) -> Option<&'static str> {
        if snapshot
            .reference_brake
            .is_some_and(|reference| snapshot.brake > reference + 0.12)
        {
            return Some("release brake");
        }

        if snapshot
            .reference_brake
            .is_some_and(|reference| snapshot.brake + 0.12 < reference)
        {
            return Some("brake more");
        }

        if snapshot
            .reference_throttle
            .is_some_and(|reference| snapshot.throttle + 0.12 < reference)
            && snapshot.brake < 0.08
        {
            return Some("more throttle");
        }

        if snapshot
            .reference_throttle
            .is_some_and(|reference| snapshot.throttle > reference + 0.12)
        {
            return Some("lift throttle");
        }

        if snapshot
            .reference_speed_kph
            .is_some_and(|reference| snapshot.speed_kph + 8.0 < reference)
        {
            return Some("carry speed");
        }

        if snapshot
            .reference_speed_kph
            .is_some_and(|reference| snapshot.speed_kph > reference + 8.0)
        {
            return Some("slow down");
        }

        if snapshot
            .reference_steering
            .is_some_and(|reference| snapshot.steering.abs() > reference.abs() + 0.12)
        {
            return Some("unwind steering");
        }

        None
    }

    fn gear_coaching_message(snapshot: &TelemetrySnapshot) -> Option<String> {
        let reference = snapshot.reference_gear?;
        let current = gear_number(snapshot.gear);
        if reference == current {
            return None;
        }
        let action = if reference < current {
            "SHIFT DOWN TO"
        } else {
            "SHIFT UP TO"
        };
        Some(format!("{action} {}", gear_label(reference)))
    }

    fn gear_label(gear: i32) -> String {
        match gear {
            -1 => "REVERSE".to_string(),
            0 => "NEUTRAL".to_string(),
            value => format!("{value}{}", gear_suffix(value)),
        }
    }

    fn gear_number(gear: telemetry_engine::Gear) -> i32 {
        match gear {
            telemetry_engine::Gear::Reverse => -1,
            telemetry_engine::Gear::Neutral => 0,
            telemetry_engine::Gear::Forward(value) => i32::from(value),
            telemetry_engine::Gear::Unknown(value) => value,
        }
    }

    fn timing_color(delta_meters: f64, colors: Colors) -> u32 {
        if delta_meters <= 0.0 {
            colors.delta_gain
        } else {
            colors.delta_loss
        }
    }

    fn scale_px(config: &OverlayConfig, value: i32) -> i32 {
        (f64::from(value) * config.style.scale).round() as i32
    }

    fn scale_size(config: &OverlayConfig, value: i32) -> i32 {
        scale_px(config, value).max(1)
    }

    fn text_font_height(config: &OverlayConfig) -> i32 {
        text_font_height_with_scale(config, 1.0)
    }

    fn text_font_height_with_scale(config: &OverlayConfig, widget_scale: f64) -> i32 {
        (config.style.font_size as f64 * config.style.scale * widget_scale)
            .round()
            .max(1.0) as i32
    }

    fn hotkey(value: &str) -> Option<(u32, u32)> {
        let binding = host_protocol::HotkeyBinding::parse(value)?;
        Some((binding.windows_modifiers(), binding.windows_key()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::config::OverlayLayerConfig;
        use telemetry_engine::{GamePhase, Gear, SessionKind};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT};

        #[test]
        fn scales_gdi_text_with_global_scale() {
            let mut config = OverlayConfig::default();
            config.style.font_size = 14;
            config.style.scale = 1.0;
            assert_eq!(text_font_height(&config), 14);
            config.style.scale = 1.5;
            assert_eq!(text_font_height(&config), 21);
            assert_eq!(text_font_height_with_scale(&config, 1.25), 26);
        }

        #[test]
        fn uses_visual_widget_size_for_edge_snapping() {
            let mut layout = WidgetLayout {
                x: 296,
                y: 160,
                width: 100,
                height: 40,
                scale: 1.5,
                ..WidgetLayout::default()
            };
            snap_widget_to_edges(&mut layout, 450, 300, 5);
            assert_eq!(layout.x, 300);
            assert_eq!(layout.y, 160);
        }

        #[test]
        fn scaled_dimension_is_clamped_to_supported_widget_scale() {
            assert_eq!(scaled_dimension(100, 0.25), 50);
            assert_eq!(scaled_dimension(100, 1.5), 150);
            assert_eq!(scaled_dimension(100, 3.0), 200);
        }

        #[test]
        fn zero_snap_distance_keeps_exact_edge_alignment() {
            let mut layout = WidgetLayout {
                x: 350,
                y: 260,
                width: 100,
                height: 40,
                ..WidgetLayout::default()
            };
            snap_widget_to_edges(&mut layout, 450, 300, 0);
            assert_eq!(layout.x, 350);
            assert_eq!(layout.y, 260);
        }

        #[test]
        fn widget_snapping_uses_the_closest_target_across_all_widgets() {
            let mut config = OverlayConfig::default();
            config.layout.snap_to_widgets = true;
            config.layout.snap_distance = 10;
            config.layout.telemetry.x = 100;
            config.layout.telemetry.y = 100;
            config.layout.inputs.x = 102;
            config.layout.inputs.y = 300;
            config.layout.lap_timing.x = 110;
            config.layout.lap_timing.y = 500;

            snap_widget_to_widgets(&mut config, WidgetId::Telemetry);

            assert_eq!(config.layout.telemetry.x, 102);
        }

        #[test]
        fn constrains_scaled_widget_position_to_window_bounds() {
            let mut config = OverlayConfig::default();
            config.window.width = 420;
            config.window.height = 220;
            config.layout.telemetry.x = 999;
            config.layout.telemetry.y = 999;
            config.layout.telemetry.width = 200;
            config.layout.telemetry.height = 100;
            config.layout.telemetry.scale = 1.5;

            constrain_widget_to_window(&mut config, WidgetId::Telemetry);

            assert_eq!(config.layout.telemetry.x, 120);
            assert_eq!(config.layout.telemetry.y, 70);

            config.layout.telemetry.width = 500;
            config.layout.telemetry.height = 300;
            constrain_widget_to_window(&mut config, WidgetId::Telemetry);
            assert_eq!(config.layout.telemetry.width, 280);
            assert_eq!(config.layout.telemetry.height, 146);
            assert_eq!(config.layout.telemetry.x, 0);
            assert_eq!(config.layout.telemetry.y, 1);
        }

        #[test]
        fn formats_direct_timing_hints() {
            assert_eq!(timing_hint(25.0), "25m LATE");
            assert_eq!(timing_hint(-12.0), "12m EARLY");
            assert_eq!(gear_suffix(1), "ST");
            assert_eq!(gear_suffix(3), "RD");
            assert_eq!(sector_time(Some(31.4567)), "31.457");
            assert_eq!(sector_time(None), "--");
        }

        #[test]
        fn parses_hotkey_modifiers() {
            assert_eq!(
                hotkey("Ctrl+Shift+F9"),
                Some((MOD_CONTROL | MOD_SHIFT, 0x78))
            );
            assert_eq!(hotkey("Alt+F10"), Some((MOD_ALT, 0x79)));
            assert_eq!(hotkey("Nope"), None);
        }

        #[test]
        fn widget_hit_areas_ignore_disabled_widgets() {
            let mut config = OverlayConfig::default();
            config.widgets = crate::config::WidgetConfig {
                title: false,
                speed_gear_rpm: false,
                pedals: true,
                steering: false,
                lap_info: false,
                lap_timing: false,
                sectors: false,
                mini_sector_widget: false,
                input_history: false,
                delta_timing: false,
                ghost_inputs: false,
                coaching: false,
                performance_monitor: false,
            };
            for widget in config.extra_widgets.values_mut() {
                widget.enabled = false;
            }

            let areas = widget_areas(&config);

            assert_eq!(areas.len(), 1);
            assert_eq!(areas[0].0, WidgetId::Inputs);
            assert!(hit_widget(&config, 20, 20).is_none());
        }

        #[test]
        fn runtime_layer_save_preserves_other_overlay_membership() {
            let mut full = OverlayConfig::default();
            full.normalize();
            full.overlays = vec![
                OverlayLayerConfig {
                    id: "main".to_string(),
                    name: "Main".to_string(),
                    widgets: vec!["telemetry".to_string(), "fuel".to_string()],
                    ..OverlayLayerConfig::default()
                },
                OverlayLayerConfig {
                    id: "coach".to_string(),
                    name: "Coach".to_string(),
                    widgets: vec!["coaching".to_string()],
                    ..OverlayLayerConfig::default()
                },
            ];
            let mut runtime = full.for_overlay_layer(Some("coach")).unwrap();
            runtime.widgets.coaching = true;
            runtime.layout.coaching.x = 320;
            runtime.extra_widgets.get_mut("fuel").unwrap().enabled = false;

            apply_runtime_layout_mutation(
                &mut full,
                Some("coach"),
                &runtime,
                Some(WidgetId::Coaching),
            );

            let main = full
                .overlays
                .iter()
                .find(|layer| layer.id == "main")
                .unwrap();
            let coach = full
                .overlays
                .iter()
                .find(|layer| layer.id == "coach")
                .unwrap();
            assert!(main.widgets.contains(&"fuel".to_string()));
            assert!(!full.extra_widgets["fuel"].enabled);
            assert_eq!(coach.layout_overrides["coaching"].x, 320);
        }

        #[test]
        fn narrow_runtime_layout_mutation_preserves_newer_global_settings() {
            let mut latest = OverlayConfig::default();
            latest.normalize();
            latest.style.theme = "settings-newer".to_string();
            latest.overlays[0].id = "coach".to_string();
            let mut runtime = latest.for_overlay_layer(Some("coach")).unwrap();
            runtime.style.theme = "stale-runtime".to_string();
            runtime.layout.coaching.x = 444;

            apply_runtime_layout_mutation(
                &mut latest,
                Some("coach"),
                &runtime,
                Some(WidgetId::Coaching),
            );

            assert_eq!(latest.style.theme, "settings-newer");
            assert_eq!(latest.overlays[0].layout_overrides["coaching"].x, 444);
        }

        #[test]
        fn runtime_window_mutation_preserves_newer_global_settings() {
            let mut latest = OverlayConfig::default();
            latest.normalize();
            latest.style.theme = "settings-newer".to_string();
            latest.overlays[0].id = "race".to_string();
            let mut runtime = latest.for_overlay_layer(Some("race")).unwrap();
            runtime.window.x = 420;
            runtime.window.y = 180;
            runtime.window.width = 900;
            runtime.window.height = 240;
            runtime.overlays = latest.overlays.clone();
            runtime.overlays[0].window = runtime.window.clone();

            apply_runtime_layout_mutation(&mut latest, Some("race"), &runtime, None);

            assert_eq!(latest.style.theme, "settings-newer");
            assert_eq!(latest.overlays[0].window.x, 420);
            assert_eq!(latest.overlays[0].window.y, 180);
            assert_eq!(latest.overlays[0].window.width, 900);
            assert_eq!(latest.overlays[0].window.height, 240);
        }

        #[test]
        fn picks_input_coaching_message_from_reference_gap() {
            let mut braking = snapshot();
            braking.brake = 0.4;
            braking.reference_brake = Some(0.1);
            assert_eq!(input_coaching_message(braking), Some("release brake"));

            let mut throttle = snapshot();
            throttle.throttle = 0.4;
            throttle.reference_throttle = Some(0.8);
            assert_eq!(input_coaching_message(throttle), Some("more throttle"));

            let mut speed = snapshot();
            speed.speed_kph = 180.0;
            speed.reference_speed_kph = Some(200.0);
            assert_eq!(input_coaching_message(speed), Some("carry speed"));

            let mut lift = snapshot();
            lift.throttle = 0.9;
            lift.reference_throttle = Some(0.5);
            assert_eq!(input_coaching_message(lift), Some("lift throttle"));

            let mut speed = snapshot();
            speed.speed_kph = 220.0;
            speed.reference_speed_kph = Some(200.0);
            assert_eq!(input_coaching_message(speed), Some("slow down"));

            let mut gear = snapshot();
            gear.gear = Gear::Forward(5);
            gear.reference_gear = Some(3);
            assert_eq!(
                gear_coaching_message(&gear),
                Some("SHIFT DOWN TO 3RD".to_string())
            );
        }

        #[test]
        fn blends_widget_colors_with_configured_opacity() {
            assert_eq!(blend_color(0x00FFFFFF, 0x00000000, 1.0), 0x00FFFFFF);
            assert_eq!(blend_color(0x00FFFFFF, 0x00000000, 0.5), 0x00808080);
            assert_eq!(blend_color(0x00112233, 0x00445566, 0.0), 0x00445566);
        }

        #[test]
        fn maps_flags_to_semantic_colors() {
            let config = OverlayConfig::default();
            assert_eq!(flag_color(&config, 0), colors(&config).coaching_positive);
            assert_eq!(flag_color(&config, 2), colors(&config).coaching_warning);
            assert_eq!(flag_color(&config, 3), colors(&config).delta_loss);
            assert_eq!(flag_color(&config, 255), colors(&config).primary_text);
        }

        #[test]
        fn converts_configured_display_units_from_normalized_si() {
            let mut config = OverlayConfig::default();
            assert_eq!(display_fuel(10.0, &config), "10.0 L");
            assert_eq!(display_pressure_value(Some(100.0), &config), Some(100.0));
            assert_eq!(display_temperature_value(Some(100.0), &config), Some(100.0));

            config.units.fuel = "gallons".to_string();
            config.units.pressure = "psi".to_string();
            config.units.temperature = "fahrenheit".to_string();
            assert_eq!(display_fuel(10.0, &config), "2.64 gal");
            assert!(
                (display_pressure_value(Some(100.0), &config).unwrap() - 14.5038).abs() < 0.001
            );
            assert_eq!(display_temperature_value(Some(100.0), &config), Some(212.0));
        }

        #[test]
        fn formats_standings_lap_gaps_without_double_signs() {
            let mut car = lmu_telemetry::VehicleScoringSnapshot {
                slot_id: 1,
                driver_name: None,
                vehicle_name: None,
                vehicle_class: None,
                place: None,
                lap_number: 1,
                lap_distance_m: None,
                current_sector: None,
                last_lap_seconds: None,
                best_lap_seconds: None,
                gap_to_next_seconds: None,
                gap_to_leader_seconds: None,
                laps_behind_next: None,
                laps_behind_leader: Some(-1),
                in_pits: false,
                in_garage: false,
                pit_state: None,
                finish_status: None,
                flag: None,
                is_player: false,
                world_position: None,
            };
            assert_eq!(standings_gap(&car), "-1L");
            car.laps_behind_leader = Some(2);
            assert_eq!(standings_gap(&car), "+2L");
        }

        #[test]
        fn formats_relative_time_and_lap_gaps_with_directional_signs() {
            let mut player = scoring_car(42, 5, "Hypercar", true);
            player.lap_number = 12;
            player.gap_to_leader_seconds = Some(10.0);

            let mut ahead = scoring_car(7, 4, "Hypercar", false);
            ahead.lap_number = 12;
            ahead.gap_to_leader_seconds = Some(8.25);
            assert_eq!(format_relative_gap(&ahead, &player), "-1.750");

            let mut behind = scoring_car(9, 6, "Hypercar", false);
            behind.lap_number = 12;
            behind.gap_to_leader_seconds = Some(10.75);
            assert_eq!(format_relative_gap(&behind, &player), "+0.750");

            let mut lap_ahead = scoring_car(11, 3, "Hypercar", false);
            lap_ahead.lap_number = 13;
            assert_eq!(format_relative_gap(&lap_ahead, &player), "+1L");

            let mut lap_behind = scoring_car(12, 7, "Hypercar", false);
            lap_behind.lap_number = 11;
            assert_eq!(format_relative_gap(&lap_behind, &player), "-1L");
        }

        #[test]
        fn formats_overall_and_class_position() {
            let mut sample = snapshot();
            sample.session.position = Some(5);
            sample.session.total_vehicles = Some(20);
            sample.field = std::sync::Arc::from(vec![
                scoring_car(1, 2, "Hypercar", false),
                scoring_car(42, 5, "Hypercar", true),
                scoring_car(7, 8, "LMP2", false),
            ]);
            assert_eq!(position_summary(&sample), "P5/20 C2/2  L1");
        }

        #[test]
        fn formats_active_electronics_states() {
            let mut sample = snapshot();
            sample.vehicle.tc_active = Some(true);
            sample.vehicle.abs_active = Some(false);
            sample.vehicle.speed_limiter_active = Some(true);
            assert_eq!(
                electronics_summary(&sample),
                "TC ACTIVE  ABS READY  LIMITER"
            );
            assert!(electronics_intervention_active(&sample));
        }

        #[test]
        fn formats_official_brake_bias_without_faking_unavailable_data() {
            assert_eq!(brake_bias_summary(Some(54.26)), "BIAS 54.3% F");
            assert_eq!(brake_bias_summary(None), "BIAS --");
        }

        fn scoring_car(
            slot_id: i32,
            place: i32,
            class: &str,
            is_player: bool,
        ) -> lmu_telemetry::VehicleScoringSnapshot {
            lmu_telemetry::VehicleScoringSnapshot {
                slot_id,
                driver_name: None,
                vehicle_name: None,
                vehicle_class: Some(class.to_string()),
                place: Some(place),
                lap_number: 1,
                lap_distance_m: None,
                current_sector: None,
                last_lap_seconds: None,
                best_lap_seconds: None,
                gap_to_next_seconds: None,
                gap_to_leader_seconds: None,
                laps_behind_next: None,
                laps_behind_leader: None,
                in_pits: false,
                in_garage: false,
                pit_state: None,
                finish_status: None,
                flag: None,
                is_player,
                world_position: None,
            }
        }

        fn snapshot() -> TelemetrySnapshot {
            TelemetrySnapshot {
                throttle: 1.0,
                brake: 0.0,
                clutch: 0.0,
                steering: 0.0,
                rpm: 7_000.0,
                gear: Gear::Forward(4),
                speed_kph: 200.0,
                lap_distance_m: Some(1_000.0),
                track_length_m: Some(5_000.0),
                lap_time_seconds: Some(10.0),
                lap_progress: Some(0.2),
                lap_number: 1,
                sector: 1,
                current_sector1_seconds: None,
                current_sector2_seconds: None,
                last_sector1_seconds: None,
                last_sector2_seconds: None,
                last_sector3_seconds: None,
                best_sector1_seconds: None,
                best_sector2_seconds: None,
                best_sector3_seconds: None,
                vehicle: lmu_telemetry::VehicleSystems::default(),
                wheels: lmu_telemetry::Wheels::default(),
                session: lmu_telemetry::SessionData::default(),
                session_elapsed_seconds: 10.0,
                session_kind: SessionKind::Practice,
                game_phase: GamePhase::GreenFlag,
                in_pits: false,
                in_garage: false,
                lap_invalidated: None,
                player_slot_id: 42,
                field: std::sync::Arc::from(Vec::new()),
                lap_history: std::sync::Arc::from(Vec::new()),
                delta_seconds: None,
                predicted_lap_seconds: None,
                session_best_seconds: None,
                personal_best_seconds: None,
                reference_lap_seconds: None,
                mini_sector_index: None,
                mini_sector_delta_seconds: None,
                brake_hint_meters: None,
                throttle_hint_meters: None,
                speed_hint_kph: None,
                reference_gear: None,
                reference_steering: None,
                reference_throttle: None,
                reference_brake: None,
                reference_speed_kph: None,
                fuel_current_liters: None,
                fuel_capacity_liters: None,
                fuel_last_lap_used: None,
                fuel_average_lap_used: None,
                fuel_estimated_laps_remaining: None,
            }
        }
    }
}

#[cfg(windows)]
pub use windows_overlay::TelemetryOverlay;

#[cfg(not(windows))]
pub struct TelemetryOverlay;

#[cfg(not(windows))]
impl TelemetryOverlay {
    pub fn new() -> Result<Self, OverlayError> {
        Err(OverlayError::UnsupportedPlatform)
    }

    pub fn with_config(_config: OverlayConfig) -> Result<Self, OverlayError> {
        Err(OverlayError::UnsupportedPlatform)
    }

    pub fn with_config_path(
        _config: OverlayConfig,
        _config_path: impl Into<std::path::PathBuf>,
    ) -> Result<Self, OverlayError> {
        Err(OverlayError::UnsupportedPlatform)
    }

    pub fn run<F>(self, _next_snapshot: F) -> Result<(), OverlayError>
    where
        F: FnMut() -> Option<TelemetrySnapshot> + Send + 'static,
    {
        Err(OverlayError::UnsupportedPlatform)
    }

    pub fn run_shared(
        self,
        _runtime: SharedRuntimeView,
        ready: Option<std::sync::mpsc::SyncSender<Result<(), String>>>,
    ) -> Result<(), OverlayError> {
        if let Some(ready) = ready {
            let _ = ready.send(Err("overlay rendering is only supported on Windows".into()));
        }
        Err(OverlayError::UnsupportedPlatform)
    }
}
