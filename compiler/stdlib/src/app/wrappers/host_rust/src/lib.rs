#[cfg(not(target_os = "linux"))]
compile_error!("the Rasmalai UI host supports Linux only; see requirements/30_RUST_INTEROP.md");

mod a11y;
mod gpu;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex, OnceLock};

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowAttributes};

thread_local! {
    static LOOPS: RefCell<BTreeMap<i64, EventLoop<()>>> = const { RefCell::new(BTreeMap::new()) };
}

impl<T: HostHandler + ?Sized> HostHandler for &mut T {
    fn on_frame(&mut self) {
        (**self).on_frame();
    }
    fn on_event(&mut self, kind: i64) {
        (**self).on_event(kind);
    }
    fn on_close(&mut self) {
        (**self).on_close();
    }
}

use a11y::A11yState;
use gpu::{GpuCore, Surface};

pub trait HostHandler {
    /// Build and present one frame.
    fn on_frame(&mut self);
    /// Handle one translated input or lifecycle event.
    fn on_event(&mut self, kind: i64);
    /// Handle a window close request.
    fn on_close(&mut self);
}

const CLOSE: i64 = 1;
const RESIZE: i64 = 2;
const POINTER_DOWN: i64 = 3;
const POINTER_UP: i64 = 4;
const POINTER_MOVE: i64 = 5;
const KEY_DOWN: i64 = 6;
const KEY_UP: i64 = 7;
const SURFACE_LOST: i64 = 8;
const SCROLL: i64 = 9;
const POINTER_LEAVE: i64 = 10;
const TEXT: i64 = 11;
const TEXT_MODE: i64 = 12;
const IME_PREEDIT: i64 = 14;
const IME_COMMIT: i64 = 15;
const IME_RESET: i64 = 17;
const GAMEPAD_AXIS: i64 = 18;
const GAMEPAD_BUTTON: i64 = 19;
const GAMEPAD_CONNECTED: i64 = 20;
const A11Y_ACTION: i64 = 21;
const A11Y_SET_VALUE: i64 = 22;
const SUSPENDED: i64 = 23;
const RESUMED: i64 = 24;
const TOUCH_DOWN: i64 = 25;
const TOUCH_MOVE: i64 = 26;
const TOUCH_UP: i64 = 27;
const TOUCH_CANCEL: i64 = 28;

struct PendingWindow {
    title: String,
    width: u32,
    height: u32,
    window: Option<Arc<Window>>,
    surface: Option<wgpu::Surface<'static>>,
    gpu: Option<&'static GpuCore>,
    surface_state: Option<Surface>,
}

struct Host {
    pending: PendingWindow,
    backend: i32,
    event_loop_addr: usize,
    width: u32,
    height: u32,
    generation: u32,
    closed: bool,
    exit_requested: bool,
    frame_due: bool,
    status: i64,
    a11y: A11yState,
    adapter: Option<accesskit_winit::Adapter>,
    clipboard: String,
    clipboard_gen: u32,
    text_buf: Vec<u8>,
    last_a: i64,
    last_b: i64,
    last_c: i64,
    gamepads: Vec<File>,
    gamepad_seen: bool,
    extras: Vec<PendingWindow>,
    event_window: i64,
}

static HOSTS: OnceLock<Mutex<BTreeMap<i64, Arc<Mutex<Host>>>>> = OnceLock::new();

fn hosts() -> &'static Mutex<BTreeMap<i64, Arc<Mutex<Host>>>> {
    HOSTS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn host(handle: i64) -> Option<Arc<Mutex<Host>>> {
    if handle <= 0 {
        return None;
    }
    hosts().lock().ok()?.get(&handle).cloned()
}

fn trace(message: &str) {
    if std::env::var_os("RNX_TRACE").is_some() {
        eprintln!("{message}");
    }
}

fn evdev_code(code: KeyCode) -> i64 {
    match code {
        KeyCode::Escape => 1,
        KeyCode::Digit1 => 2,
        KeyCode::Digit2 => 3,
        KeyCode::Digit3 => 4,
        KeyCode::Digit4 => 5,
        KeyCode::Digit5 => 6,
        KeyCode::Digit6 => 7,
        KeyCode::Digit7 => 8,
        KeyCode::Digit8 => 9,
        KeyCode::Digit9 => 10,
        KeyCode::Digit0 => 11,
        KeyCode::Minus => 12,
        KeyCode::Equal => 13,
        KeyCode::Backspace => 14,
        KeyCode::Tab => 15,
        KeyCode::KeyQ => 16,
        KeyCode::KeyW => 17,
        KeyCode::KeyE => 18,
        KeyCode::KeyR => 19,
        KeyCode::KeyT => 20,
        KeyCode::KeyY => 21,
        KeyCode::KeyU => 22,
        KeyCode::KeyI => 23,
        KeyCode::KeyO => 24,
        KeyCode::KeyP => 25,
        KeyCode::BracketLeft => 26,
        KeyCode::BracketRight => 27,
        KeyCode::Enter | KeyCode::NumpadEnter => 28,
        KeyCode::ControlLeft => 29,
        KeyCode::KeyA => 30,
        KeyCode::KeyS => 31,
        KeyCode::KeyD => 32,
        KeyCode::KeyF => 33,
        KeyCode::KeyG => 34,
        KeyCode::KeyH => 35,
        KeyCode::KeyJ => 36,
        KeyCode::KeyK => 37,
        KeyCode::KeyL => 38,
        KeyCode::Semicolon => 39,
        KeyCode::Quote => 40,
        KeyCode::Backquote => 41,
        KeyCode::ShiftLeft => 42,
        KeyCode::Backslash => 43,
        KeyCode::KeyZ => 44,
        KeyCode::KeyX => 45,
        KeyCode::KeyC => 46,
        KeyCode::KeyV => 47,
        KeyCode::KeyB => 48,
        KeyCode::KeyN => 49,
        KeyCode::KeyM => 50,
        KeyCode::Comma => 51,
        KeyCode::Period => 52,
        KeyCode::Slash => 53,
        KeyCode::ShiftRight => 54,
        KeyCode::NumpadMultiply => 55,
        KeyCode::AltLeft => 56,
        KeyCode::Space => 57,
        KeyCode::CapsLock => 58,
        KeyCode::F1 => 59,
        KeyCode::F2 => 60,
        KeyCode::F3 => 61,
        KeyCode::F4 => 62,
        KeyCode::F5 => 63,
        KeyCode::F6 => 64,
        KeyCode::F7 => 65,
        KeyCode::F8 => 66,
        KeyCode::F9 => 67,
        KeyCode::F10 => 68,
        KeyCode::NumLock => 69,
        KeyCode::ScrollLock => 70,
        KeyCode::Numpad7 | KeyCode::Home => 71,
        KeyCode::Numpad8 | KeyCode::ArrowUp => 72,
        KeyCode::Numpad9 | KeyCode::PageUp => 73,
        KeyCode::NumpadSubtract => 74,
        KeyCode::Numpad4 | KeyCode::ArrowLeft => 75,
        KeyCode::Numpad5 => 76,
        KeyCode::Numpad6 | KeyCode::ArrowRight => 77,
        KeyCode::NumpadAdd => 78,
        KeyCode::Numpad1 | KeyCode::End => 79,
        KeyCode::Numpad2 | KeyCode::ArrowDown => 80,
        KeyCode::Numpad3 | KeyCode::PageDown => 81,
        KeyCode::Numpad0 | KeyCode::Insert => 82,
        KeyCode::NumpadDecimal | KeyCode::Delete => 83,
        KeyCode::ControlRight => 97,
        KeyCode::AltRight => 100,
        KeyCode::F11 => 87,
        KeyCode::F12 => 88,
        _ => 0,
    }
}

fn read_gamepads(state: &mut Host, emit: &mut dyn FnMut(i64, i64, i64, i64, Vec<u8>)) {
    let mut index = 0;
    while index < state.gamepads.len() {
        let mut buf = [0u8; 64];
        let n = {
            let file = &mut state.gamepads[index];
            file.read(&mut buf).unwrap_or(0)
        };
        let mut at = 0;
        while at + 8 <= n {
            let value = i16::from_ne_bytes([buf[at + 4], buf[at + 5]]);
            let kind = buf[at + 6];
            let number = buf[at + 7] as i64;
            if kind & 0x01 != 0 {
                emit(GAMEPAD_BUTTON, number, if value != 0 { 1 } else { 0 }, 0, Vec::new());
            } else if kind & 0x02 != 0 {
                emit(GAMEPAD_AXIS, number, value as i64, 0, Vec::new());
            }
            at += 8;
        }
        index += 1;
    }
}

fn emit(
    shared: &Arc<Mutex<Host>>,
    handler: &mut dyn HostHandler,
    kind: i64,
    a: i64,
    b: i64,
    c: i64,
    text: Vec<u8>,
) {
    if let Ok(mut state) = shared.lock() {
        state.last_a = a;
        state.last_b = b;
        state.last_c = c;
        state.text_buf = text;
        state.frame_due = true;
    }
    if kind == CLOSE {
        handler.on_close();
    } else {
        handler.on_event(kind);
    }
}

fn surface_format(surface: &wgpu::Surface<'static>, adapter: &wgpu::Adapter) -> wgpu::TextureFormat {
    let caps = surface.get_capabilities(adapter);
    caps.formats
        .iter()
        .copied()
        .find(|f| *f == wgpu::TextureFormat::Rgba8Unorm)
        .or_else(|| {
            caps.formats
                .iter()
                .copied()
                .find(|f| *f == wgpu::TextureFormat::Bgra8Unorm)
        })
        .or_else(|| caps.formats.first().copied())
        .unwrap_or(wgpu::TextureFormat::Bgra8Unorm)
}

fn create_window_surface(state: &mut Host, slot: &mut PendingWindow, el: &ActiveEventLoop) -> bool {
    let attrs = WindowAttributes::default()
        .with_title(slot.title.clone())
        .with_inner_size(PhysicalSize::new(slot.width.max(1), slot.height.max(1)));
    let Ok(window) = el.create_window(attrs) else {
        return false;
    };
    let window = Arc::new(window);
    let Ok(display) = window.display_handle() else {
        return false;
    };
    let Ok(handle) = window.window_handle() else {
        return false;
    };
    let raw_display = display.as_raw();
    let raw_window = handle.as_raw();
    let Some((core, Some(surface))) = gpu::open_resources(state.backend, Some((raw_display, raw_window))) else {
        return false;
    };
    let format = surface_format(&surface, &core.adapter);
    let size = window.inner_size();
    let width = size.width.max(1);
    let height = size.height.max(1);
    let Some(surface_state) = Surface::configure(&surface, &core.device, width, height, format) else {
        return false;
    };
    let adapter = accesskit_winit::Adapter::with_direct_handlers(
        el,
        &window,
        a11y::A11yActivation(Arc::clone(&state.a11y.full)),
        a11y::A11yActions(
            state
                .a11y
                .action_tx
                .take()
                .unwrap_or_else(|| std::sync::mpsc::channel().0),
        ),
        a11y::A11yDeactivation,
    );
    state.adapter = Some(adapter);
    state.width = width;
    state.height = height;
    state.generation = state.generation.wrapping_add(1);
    state.event_loop_addr = el as *const ActiveEventLoop as usize;
    slot.window = Some(window);
    slot.surface = Some(surface);
    slot.gpu = Some(Box::leak(Box::new(core)));
    slot.surface_state = Some(surface_state);
    true
}

struct App<H: HostHandler> {
    handle: i64,
    handler: H,
}

impl<H: HostHandler> ApplicationHandler for App<H> {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        let Some(shared) = host(self.handle) else {
            el.exit();
            return;
        };
        let (events, window) = {
            let Ok(mut state) = shared.lock() else {
                return;
            };
            let mut slot = std::mem::take(&mut state.pending);
            if create_window_surface(&mut state, &mut slot, el) {
                state.pending = slot;
            }
            let mut i = 0;
            while i < state.extras.len() {
                let mut extra = std::mem::take(&mut state.extras[i]);
                if create_window_surface(&mut state, &mut extra, el) {
                    state.extras[i] = extra;
                }
                i += 1;
            }
            state.frame_due = true;
            let window = state.pending.window.clone();
            let events = vec![
                (RESIZE, state.width as i64, state.height as i64, 0i64, Vec::new()),
                (RESUMED, 1, 0, 0, Vec::new()),
            ];
            (events, window)
        };
        if let Some(window) = window {
            window.request_redraw();
        }
        for (kind, a, b, c, text) in events {
            emit(&shared, &mut self.handler, kind, a, b, c, text);
        }
    }

    fn suspended(&mut self, _el: &ActiveEventLoop) {
        if let Some(shared) = host(self.handle) {
            emit(&shared, &mut self.handler, SUSPENDED, 1, 0, 0, Vec::new());
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: winit::window::WindowId, event: WindowEvent) {
        let Some(shared) = host(self.handle) else {
            return;
        };
        let mut events: Vec<(i64, i64, i64, i64, Vec<u8>)> = Vec::new();
        {
            let Ok(mut state) = shared.lock() else {
                return;
            };
            state.event_loop_addr = el as *const ActiveEventLoop as usize;
            let is_extra = state
                .extras
                .iter()
                .any(|w| w.window.as_ref().map(|x| x.id()) == Some(id));
            state.event_window = if is_extra {
                state
                    .extras
                    .iter()
                    .position(|w| w.window.as_ref().map(|x| x.id()) == Some(id))
                    .map(|at| (at + 1) as i64)
                    .unwrap_or(0)
            } else {
                0
            };
            {
                let adapter = state.adapter.take();
                if let (Some(mut adapter), Some(window)) = (adapter, state.pending.window.clone()) {
                    adapter.process_event(&window, &event);
                    state.adapter = Some(adapter);
                }
            }
            match &event {
                WindowEvent::CloseRequested | WindowEvent::Destroyed => {
                    events.push((CLOSE, 0, 0, 0, Vec::new()));
                }
                WindowEvent::Resized(size) => {
                    state.width = size.width.max(1);
                    state.height = size.height.max(1);
                    state.generation = state.generation.wrapping_add(1);
                    if let Some(gpu) = state.pending.gpu {
                        let surface = state.pending.surface.take();
                        let slot = state.pending.surface_state.take();
                        if let (Some(surface), Some(mut slot)) = (surface, slot) {
                            let format = surface_format(&surface, &gpu.adapter);
                            if let Some(next) = Surface::configure(
                                &surface,
                                &gpu.device,
                                state.width,
                                state.height,
                                format,
                            ) {
                                slot = next;
                            }
                            state.pending.surface = Some(surface);
                            state.pending.surface_state = Some(slot);
                        }
                    }
                    events.push((
                        RESIZE,
                        state.width as i64,
                        state.height as i64,
                        0,
                        Vec::new(),
                    ));
                }
                WindowEvent::KeyboardInput {
                    event:
                        KeyEvent {
                            physical_key,
                            state: key_state,
                            text,
                            ..
                        },
                    ..
                } => {
                    let PhysicalKey::Code(physical) = physical_key else {
                        return;
                    };
                    let code = evdev_code(*physical);
                    if code == 0 {
                        return;
                    }
                    match key_state {
                        ElementState::Pressed => {
                            events.push((KEY_DOWN, code, 0, 0, Vec::new()));
                            let bytes = text.as_ref().map(|t| t.as_bytes().to_vec()).unwrap_or_default();
                            if !bytes.is_empty() {
                                events.push((TEXT, bytes.len() as i64, 0, 0, bytes));
                            }
                        }
                        ElementState::Released => {
                            events.push((KEY_UP, code, 0, 0, Vec::new()));
                        }
                    }
                }
                WindowEvent::CursorMoved { position, .. } => {
                    events.push((
                        POINTER_MOVE,
                        position.x as i64,
                        position.y as i64,
                        0,
                        Vec::new(),
                    ));
                }
                WindowEvent::MouseInput { button, state: key_state, .. } => {
                    if matches!(button, MouseButton::Left | MouseButton::Right | MouseButton::Middle) {
                        let kind = match key_state {
                            ElementState::Pressed => POINTER_DOWN,
                            ElementState::Released => POINTER_UP,
                        };
                        events.push((kind, 0, 0, 0, Vec::new()));
                    }
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    let steps = match delta {
                        winit::event::MouseScrollDelta::LineDelta(_, y) => (y * 3.0) as i64,
                        winit::event::MouseScrollDelta::PixelDelta(pos) => (pos.y / 16.0) as i64,
                    };
                    events.push((SCROLL, steps, 0, 0, Vec::new()));
                }
                WindowEvent::CursorLeft { .. } => {
                    events.push((POINTER_LEAVE, 0, 0, 0, Vec::new()));
                }
                WindowEvent::Ime(ime) => match ime {
                    Ime::Enabled => events.push((TEXT_MODE, 1, 0, 0, Vec::new())),
                    Ime::Preedit(text, _) => {
                        let bytes = text.as_bytes().to_vec();
                        events.push((IME_PREEDIT, bytes.len() as i64, 0, 0, bytes));
                    }
                    Ime::Commit(text) => {
                        let bytes = text.as_bytes().to_vec();
                        events.push((IME_COMMIT, bytes.len() as i64, 0, 0, bytes));
                    }
                    Ime::Disabled => events.push((IME_RESET, 0, 0, 0, Vec::new())),
                },
                WindowEvent::Touch(touch) => {
                    let x = touch.location.x as i64;
                    let y = touch.location.y as i64;
                    let kind = match touch.phase {
                        winit::event::TouchPhase::Started => TOUCH_DOWN,
                        winit::event::TouchPhase::Moved => TOUCH_MOVE,
                        winit::event::TouchPhase::Ended => TOUCH_UP,
                        winit::event::TouchPhase::Cancelled => TOUCH_CANCEL,
                    };
                    events.push((kind, touch.id as i64, x, y, Vec::new()));
                }
                WindowEvent::ScaleFactorChanged { .. } => {
                    events.push((SURFACE_LOST, 0, 0, 0, Vec::new()));
                }
                WindowEvent::RedrawRequested => {
                    state.frame_due = true;
                }
                _ => {}
            }
        }
        for (kind, a, b, c, text) in events {
            emit(&shared, &mut self.handler, kind, a, b, c, text);
        }
        if let Ok(state) = shared.lock() {
            if state.exit_requested {
                el.exit();
            }
        };
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(shared) = host(self.handle) else {
            el.exit();
            return;
        };
        let (events, frame_due) = {
            let Ok(mut state) = shared.lock() else {
                return;
            };
            state.event_loop_addr = el as *const ActiveEventLoop as usize;
            let mut events: Vec<(i64, i64, i64, i64, Vec<u8>)> = Vec::new();
            for (node, action, bytes) in state.a11y.drain() {
                if action == 4 {
                    events.push((A11Y_SET_VALUE, node as i64, bytes.len() as i64, 0, bytes));
                } else {
                    events.push((A11Y_ACTION, node as i64, action as i64, 0, Vec::new()));
                }
            }
            let mut batches = Vec::new();
            read_gamepads(&mut state, &mut |kind, a, b, c, text| {
                batches.push((kind, a, b, c, text));
            });
            events.extend(batches);
            if !state.gamepad_seen && !state.gamepads.is_empty() {
                state.gamepad_seen = true;
                events.push((GAMEPAD_CONNECTED, 1, 0, 0, Vec::new()));
            }
            let frame_due = state.frame_due;
            state.frame_due = false;
            state.last_a = 0;
            (events, frame_due)
        };
        for (kind, a, b, c, text) in events {
            emit(&shared, &mut self.handler, kind, a, b, c, text);
        }
        let exit = shared.lock().map(|state| state.exit_requested).unwrap_or(true);
        if exit {
            el.exit();
            return;
        }
        if frame_due {
            self.handler.on_frame();
        }
        if shared.lock().map(|state| state.exit_requested).unwrap_or(true) {
            el.exit();
        }
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        if let Some(shared) = host(self.handle) {
            if let Ok(mut state) = shared.lock() {
                state.closed = true;
                state.adapter = None;
                drop_surface(&mut state.pending);
                let mut i = 0;
                while i < state.extras.len() {
                    drop_surface(&mut state.extras[i]);
                    i += 1;
                }
            }
        }
    }
}

fn drop_surface(slot: &mut PendingWindow) {
    slot.surface_state = None;
    slot.surface = None;
    slot.gpu = None;
    slot.window = None;
}

impl Default for PendingWindow {
    fn default() -> Self {
        PendingWindow {
            title: String::new(),
            width: 1,
            height: 1,
            window: None,
            surface: None,
            gpu: None,
            surface_state: None,
        }
    }
}

pub fn host_abi_version() -> i64 {
    4
}

pub fn host_open(title: &str, width: i64, height: i64, backend: i64) -> i64 {
    if width <= 0 || height <= 0 {
        return 0;
    }
    let Ok(event_loop) = EventLoop::<()>::builder().build() else {
        return 0;
    };
    let handle = {
        let map = hosts().lock().ok();
        let Some(map) = map else {
            return 0;
        };
        let next = map.keys().copied().max().unwrap_or(0) + 1;
        next
    };
    let state = Host {
        pending: PendingWindow {
            title: title.to_string(),
            width: width as u32,
            height: height as u32,
            window: None,
            surface: None,
            gpu: None,
            surface_state: None,
        },
        backend: backend as i32,
        event_loop_addr: 0,
        width: width as u32,
        height: height as u32,
        generation: 0,
        closed: false,
        exit_requested: false,
        frame_due: true,
        status: 0,
        a11y: A11yState::new(),
        adapter: None,
        clipboard: String::new(),
        clipboard_gen: 0,
        text_buf: Vec::new(),
        last_a: 0,
        last_b: 0,
        last_c: 0,
        gamepads: opens_gamepads(),
        gamepad_seen: false,
        extras: Vec::new(),
        event_window: 0,
    };
    let Ok(mut map) = hosts().lock() else {
        return 0;
    };
    if map.contains_key(&handle) {
        return 0;
    }
    map.insert(handle, Arc::new(Mutex::new(state)));
    LOOPS.with(|loops| {
        if let Ok(mut loops) = loops.try_borrow_mut() {
            loops.insert(handle, event_loop);
        }
    });
    handle
}

fn opens_gamepads() -> Vec<File> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/dev/input") else {
        return out;
    };
    for entry in dir.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("event") {
            continue;
        }
        if let Ok(file) = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(entry.path())
        {
            out.push(file);
        }
        if out.len() >= 8 {
            break;
        }
    }
    out
}

pub fn host_close(handle: i64) {
    if let Ok(mut map) = hosts().lock() {
        map.remove(&handle);
    }
}

pub fn host_address(handle: i64) -> i64 {
    handle
}

pub fn host_width(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    if state.closed { -1 } else { state.width as i64 }
}

pub fn host_height(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    if state.closed { -1 } else { state.height as i64 }
}

pub fn host_generation(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    state.generation as i64
}

pub fn host_event_a(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return 0 };
    let Ok(state) = shared.lock() else { return 0 };
    state.last_a
}

pub fn host_event_b(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return 0 };
    let Ok(state) = shared.lock() else { return 0 };
    state.last_b
}

pub fn host_event_c(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return 0 };
    let Ok(state) = shared.lock() else { return 0 };
    state.last_c
}

pub fn host_event_window(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return 0 };
    let Ok(state) = shared.lock() else { return 0 };
    state.event_window
}

pub fn host_text_byte(handle: i64, index: i64) -> i64 {
    let Some(shared) = host(handle) else { return 0 };
    let Ok(state) = shared.lock() else { return 0 };
    state.text_buf.get(index as usize).copied().map(|b| b as i64).unwrap_or(0)
}

pub fn host_request_frame(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    let mut state = state;
    state.frame_due = true;
    if let Some(window) = state.pending.window.as_ref() {
        window.request_redraw();
    }
    0
}

pub fn host_stop(handle: i64) {
    let Some(shared) = host(handle) else { return };
    let Ok(state) = shared.lock() else { return };
    let mut state = state;
    state.exit_requested = true;
    if state.event_loop_addr != 0 {
        let el = unsafe { &*(state.event_loop_addr as *const ActiveEventLoop) };
        el.exit();
    }
}

fn render_into(state: &mut Host, list: &[u8], damage: &[i32]) -> i32 {
    let commands = match scene::parse(list) {
        Ok(commands) => commands,
        Err(code) => return code,
    };
    let Some(gpu) = state.pending.gpu else {
        return -3;
    };
    let Some(window) = state.pending.window.as_ref() else {
        return -3;
    };
    let Some(surface) = state.pending.surface.as_ref() else {
        return -3;
    };
    let Some(slot) = state.pending.surface_state.as_mut() else {
        return -3;
    };
    let width = slot.config.width.max(1);
    let height = slot.config.height.max(1);
    let mut rects = Vec::with_capacity(damage.len() / 4);
    for r in damage.chunks_exact(4) {
        let x = r[0].max(0).min(width as i32);
        let y = r[1].max(0).min(height as i32);
        let x1 = r[0].saturating_add(r[2]).max(0).min(width as i32);
        let y1 = r[1].saturating_add(r[3]).max(0).min(height as i32);
        if x1 > x && y1 > y {
            rects.push((x, y, x1 - x, y1 - y));
        }
    }
    if rects.is_empty() {
        return 0;
    }
    let full = rects.len() == 1
        && rects[0].0 <= 0
        && rects[0].1 <= 0
        && rects[0].0 + rects[0].2 >= width as i32
        && rects[0].1 + rects[0].3 >= height as i32;
    let frame = match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(frame)
        | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
        wgpu::CurrentSurfaceTexture::Outdated
        | wgpu::CurrentSurfaceTexture::Validation => return -4,
        wgpu::CurrentSurfaceTexture::Lost => return -4,
        wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return 1,
    };
    if full {
        if gpu::render_commands(
            gpu,
            &commands,
            &slot.target_view,
            width,
            height,
            vello::kurbo::Affine::IDENTITY,
        )
        .is_err()
        {
            return -5;
        }
    } else {
        for rect in &rects {
            let w = rect.2.max(1) as u32;
            let h = rect.3.max(1) as u32;
            let (scratch, view) = gpu::make_target_format(&gpu.device, w, h, slot.config.format);
            if gpu::render_commands(
                gpu,
                &commands,
                &view,
                w,
                h,
                vello::kurbo::Affine::translate((-(rect.0 as f64), -(rect.1 as f64))),
            )
            .is_err()
            {
                return -5;
            }
            let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            encoder.copy_texture_to_texture(
                scratch.as_image_copy(),
                wgpu::TexelCopyTextureInfo {
                    texture: &slot.target,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: rect.0.max(0) as u32,
                        y: rect.1.max(0) as u32,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            gpu.queue.submit(Some(encoder.finish()));
        }
    }
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_texture(
        slot.target.as_image_copy(),
        frame.texture.as_image_copy(),
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit(Some(encoder.finish()));
    gpu.queue.present(frame);
    let _ = gpu.device.poll(wgpu::PollType::Poll);
    let _ = window;
    0
}

pub fn host_present(handle: i64, list: &[u8], damage: &[i32]) -> i64 {
    let Some(state) = host(handle) else {
        return -1;
    };
    let mut state = match state.lock() {
        Ok(state) => state,
        Err(_) => return -1,
    };
    render_into(&mut state, list, damage) as i64
}

pub fn host_present_window(
    handle: i64,
    id: i64,
    list: &[u8],
    damage: &[i32],
) -> i64 {
    let Some(state) = host(handle) else {
        return -1;
    };
    let mut state = match state.lock() {
        Ok(state) => state,
        Err(_) => return -1,
    };
    if id <= 0 {
        return render_into(&mut state, list, damage) as i64;
    }
    let at = id as usize - 1;
    if at >= state.extras.len() {
        return -5;
    }
    let extra = std::mem::take(&mut state.extras[at]);
    let primary = std::mem::replace(&mut state.pending, extra);
    let rc = render_into(&mut state, list, damage);
    let active = std::mem::replace(&mut state.pending, primary);
    state.extras[at] = active;
    rc as i64
}

pub fn host_capture(handle: i64, out: &mut [u8]) -> i64 {
    let Some(state) = host(handle) else {
        return -1;
    };
    let state = match state.lock() {
        Ok(state) => state,
        Err(_) => return -1,
    };
    let Some(gpu) = state.pending.gpu else {
        return -2;
    };
    let Some(slot) = state.pending.surface_state.as_ref() else {
        return -2;
    };
    let w = slot.config.width;
    let h = slot.config.height;
    let need = (w as i64) * (h as i64) * 4;
    if (out.len() as i64) < need {
        return -need;
    }
    gpu::readback(&gpu.device, &gpu.queue, &slot.target, w, h, out) as i64
}

pub fn host_render_offscreen(w: i64, h: i64, list: &[u8], out: &mut [u8]) -> i64 {
    if w <= 0 || h <= 0 {
        return -1;
    }
    let commands = match scene::parse(list) {
        Ok(commands) => commands,
        Err(code) => return code as i64,
    };
    let Some(core) = gpu::core(0) else {
        return -3;
    };
    let (texture, view) = gpu::make_target(&core.device, w as u32, h as u32);
    if gpu::render_commands(
        core,
        &commands,
        &view,
        w as u32,
        h as u32,
        vello::kurbo::Affine::IDENTITY,
    )
    .is_err()
    {
        return -5;
    }
    gpu::readback(&core.device, &core.queue, &texture, w as u32, h as u32, out) as i64
}

pub fn host_register_font(id: i64, name: &str, data: &[u8]) -> i64 {
    scene::register_font(id as u32, name, data) as i64
}

pub fn host_frame_packet(handle: i64, data: &[u8]) -> i64 {
    let _ = handle;
    if data.len() < 48 {
        return -1;
    }
    let read = |at: usize| -> Option<u32> {
        let bytes = data.get(at..at + 4)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    let magic = match read(0) {
        Some(value) => value,
        None => return -1,
    };
    let version = match read(4) {
        Some(value) => value,
        None => return -1,
    };
    if magic != 424242 || version != 1 {
        return -1;
    }
    read(8).unwrap_or(0) as i64
}

pub fn host_a11y(handle: i64, data: &[u8]) -> i64 {
    let Some(state) = host(handle) else {
        return -1;
    };
    let mut state = match state.lock() {
        Ok(state) => state,
        Err(_) => return -1,
    };
    let (count, update) = state.a11y.update(data);
    if let Some(update) = update {
        if let Some(adapter) = state.adapter.as_mut() {
            adapter.update_if_active(|| update);
        }
    }
    count as i64
}

pub fn host_set_cursor(handle: i64, shape: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let state = match shared.lock() {
        Ok(state) => state,
        Err(_) => return -1,
    };
    if !(0..=4).contains(&shape) {
        return -1;
    }
    let cursor = match shape {
        1 => winit::window::CursorIcon::Text,
        2 => winit::window::CursorIcon::Pointer,
        3 => winit::window::CursorIcon::Crosshair,
        4 => winit::window::CursorIcon::NwseResize,
        _ => winit::window::CursorIcon::Default,
    };
    if let Some(window) = state.pending.window.as_ref() {
        window.set_cursor(cursor);
    }
    0
}

pub fn host_ime_enable(handle: i64, x: i64, y: i64, w: i64, h: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    let Some(window) = state.pending.window.as_ref() else {
        return -1;
    };
    window.set_ime_allowed(true);
    let _ = (x, y, w, h);
    0
}

pub fn host_ime_disable(handle: i64) {
    let Some(shared) = host(handle) else { return };
    if let Ok(state) = shared.lock() {
        if let Some(window) = state.pending.window.as_ref() {
            window.set_ime_allowed(false);
        }
    };
}

pub fn host_pointer_capture(handle: i64, mode: i64) -> i64 {
    let _ = handle;
    if mode == 0 {
        0
    } else {
        -1
    }
}

pub fn host_clipboard_set(handle: i64, text: &str) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    let mut state = state;
    state.clipboard = text.to_string();
    state.clipboard_gen = state.clipboard_gen.wrapping_add(1);
    state.last_a = state.clipboard_gen as i64;
    0
}

pub fn host_clipboard_get(handle: i64, out: &mut [u8]) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    let text = state.clipboard.as_bytes();
    let n = text.len().min(out.len());
    out[..n].copy_from_slice(&text[..n]);
    n as i64
}

pub fn host_open_window(handle: i64, title: &str, w: i64, h: i64) -> i64 {
    let Some(shared) = host(handle) else {
        return -1;
    };
    let mut state = match shared.lock() {
        Ok(state) => state,
        Err(_) => return -1,
    };
    if state.extras.len() >= 16 {
        return -2;
    }
    if state.pending.window.is_none() {
        return -3;
    }
    state.extras.push(PendingWindow {
        title: title.to_string(),
        width: w.max(1) as u32,
        height: h.max(1) as u32,
        window: None,
        surface: None,
        gpu: None,
        surface_state: None,
    });
    state.extras.len() as i64
}

pub fn host_window_count(handle: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    1 + state.extras.len() as i64
}

pub fn host_window_width(handle: i64, id: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    if id <= 0 {
        return state.width as i64;
    }
    state
        .extras
        .get(id as usize - 1)
        .map(|s| s.surface_state.as_ref().map(|v| v.config.width as i64).unwrap_or(-1))
        .unwrap_or(-1)
}

pub fn host_window_height(handle: i64, id: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    if id <= 0 {
        return state.height as i64;
    }
    state
        .extras
        .get(id as usize - 1)
        .map(|s| s.surface_state.as_ref().map(|v| v.config.height as i64).unwrap_or(-1))
        .unwrap_or(-1)
}

pub fn host_window_generation(handle: i64, id: i64) -> i64 {
    let Some(shared) = host(handle) else { return -1 };
    let Ok(state) = shared.lock() else { return -1 };
    if id <= 0 {
        return state.generation as i64;
    }
    if state.extras.get(id as usize - 1).is_some() {
        state.generation as i64
    } else {
        -1
    }
}

pub fn host_run<H: HostHandler>(handle: i64, handler: &mut H) -> i64 {
    let Some(shared) = host(handle) else {
        return -1;
    };
    let event_loop = LOOPS.with(|loops| {
        let Ok(mut loops) = loops.try_borrow_mut() else {
            return None;
        };
        loops.remove(&handle)
    });
    let Some(event_loop) = event_loop else {
        return -1;
    };
    let mut app = App { handle, handler };
    let result = event_loop.run_app(&mut app);
    trace(&format!("winit loop exited: {result:?}"));
    let status = match shared.lock() {
        Ok(state) => state.status,
        Err(_) => -1,
    };
    status
}

pub fn host_set_status(handle: i64, status: i64) {
    let Some(shared) = host(handle) else { return };
    if let Ok(state) = shared.lock() {
        let mut state = state;
        state.status = status;
    };
}
