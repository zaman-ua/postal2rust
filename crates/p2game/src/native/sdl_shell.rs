//! The game in an SDL2 window, for displays without X11 or Wayland (handhelds running straight on
//! KMS/DRM, such as dArkOS on the RG353V). SDL is loaded at run time (`libSDL2-2.0.so.0`), so the
//! binary does not depend on it; gamepads still come from evdev (`p2input::pad`).
//!
//! Chosen when neither `DISPLAY` nor `WAYLAND_DISPLAY` is set, or with `P2GAME_SDL=1`.

use super::app::{App, Shell};
use p2gles::bridge::{ForeignGl, Surfaces};
use p2input::Key;
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Arc;

const SDL_INIT_VIDEO: u32 = 0x20;
const SDL_INIT_EVENTS: u32 = 0x4000;
const SDL_WINDOW_FULLSCREEN_DESKTOP: u32 = 0x1001;
const SDL_WINDOW_OPENGL: u32 = 0x2;
const SDL_WINDOWPOS_UNDEFINED: c_int = 0x1FFF_0000;

const GL_RED_SIZE: c_int = 0;
const GL_GREEN_SIZE: c_int = 1;
const GL_BLUE_SIZE: c_int = 2;
const GL_DOUBLEBUFFER: c_int = 5;
const GL_DEPTH_SIZE: c_int = 6;
const GL_STENCIL_SIZE: c_int = 7;
const GL_CONTEXT_MAJOR_VERSION: c_int = 17;
const GL_CONTEXT_MINOR_VERSION: c_int = 18;
const GL_CONTEXT_PROFILE_MASK: c_int = 21;
const GL_CONTEXT_PROFILE_ES: c_int = 4;

const SDL_QUIT: u32 = 0x100;
const SDL_WINDOWEVENT: u32 = 0x200;
const SDL_KEYDOWN: u32 = 0x300;
const SDL_KEYUP: u32 = 0x301;
const SDL_TEXTINPUT: u32 = 0x303;
const SDL_MOUSEMOTION: u32 = 0x400;
const SDL_MOUSEBUTTONDOWN: u32 = 0x401;
const SDL_MOUSEBUTTONUP: u32 = 0x402;
const SDL_MOUSEWHEEL: u32 = 0x403;
const WINDOWEVENT_FOCUS_LOST: u8 = 13;

type Window = *mut c_void;
type Context = *mut c_void;

/// The SDL functions the game uses.
struct Sdl {
    _lib: libloading::Library,
    init: unsafe extern "C" fn(u32) -> c_int,
    quit: unsafe extern "C" fn(),
    get_error: unsafe extern "C" fn() -> *const c_char,
    gl_set_attribute: unsafe extern "C" fn(c_int, c_int) -> c_int,
    create_window: unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, u32) -> Window,
    destroy_window: unsafe extern "C" fn(Window),
    gl_create_context: unsafe extern "C" fn(Window) -> Context,
    gl_delete_context: unsafe extern "C" fn(Context),
    gl_make_current: unsafe extern "C" fn(Window, Context) -> c_int,
    gl_get_proc_address: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    gl_swap_window: unsafe extern "C" fn(Window),
    gl_set_swap_interval: unsafe extern "C" fn(c_int) -> c_int,
    gl_get_drawable_size: unsafe extern "C" fn(Window, *mut c_int, *mut c_int),
    poll_event: unsafe extern "C" fn(*mut [u8; 56]) -> c_int,
    set_relative_mouse_mode: unsafe extern "C" fn(c_int) -> c_int,
    show_cursor: unsafe extern "C" fn(c_int) -> c_int,
    warp_mouse_in_window: unsafe extern "C" fn(Window, c_int, c_int),
    start_text_input: unsafe extern "C" fn(),
}

impl Sdl {
    fn load() -> Result<Sdl, String> {
        // SAFETY: loading the system SDL2 library; every symbol below is a C function of SDL 2.0.
        unsafe {
            let lib = ["libSDL2-2.0.so.0", "libSDL2.so"]
                .iter()
                .find_map(|n| libloading::Library::new(n).ok())
                .ok_or("libSDL2-2.0.so.0 not found")?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("{}: {e}", $name))?
                };
            }
            Ok(Sdl {
                init: sym!("SDL_Init"),
                quit: sym!("SDL_Quit"),
                get_error: sym!("SDL_GetError"),
                gl_set_attribute: sym!("SDL_GL_SetAttribute"),
                create_window: sym!("SDL_CreateWindow"),
                destroy_window: sym!("SDL_DestroyWindow"),
                gl_create_context: sym!("SDL_GL_CreateContext"),
                gl_delete_context: sym!("SDL_GL_DeleteContext"),
                gl_make_current: sym!("SDL_GL_MakeCurrent"),
                gl_get_proc_address: sym!("SDL_GL_GetProcAddress"),
                gl_swap_window: sym!("SDL_GL_SwapWindow"),
                gl_set_swap_interval: sym!("SDL_GL_SetSwapInterval"),
                gl_get_drawable_size: sym!("SDL_GL_GetDrawableSize"),
                poll_event: sym!("SDL_PollEvent"),
                set_relative_mouse_mode: sym!("SDL_SetRelativeMouseMode"),
                show_cursor: sym!("SDL_ShowCursor"),
                warp_mouse_in_window: sym!("SDL_WarpMouseInWindow"),
                start_text_input: sym!("SDL_StartTextInput"),
                _lib: lib,
            })
        }
    }

    fn error(&self) -> String {
        // SAFETY: SDL_GetError returns a valid C string owned by SDL.
        unsafe { CStr::from_ptr((self.get_error)()).to_string_lossy().into_owned() }
    }
}

/// The SDL window's GL context, handed to the thread that draws.
struct SdlGl {
    sdl: Arc<Sdl>,
    window: Window,
    context: Context,
}

// SAFETY: the window and context are only used by the drawing thread once handed over (the main
// thread released the context first); SDL's GL calls may be made from that thread.
unsafe impl Send for SdlGl {}

impl ForeignGl for SdlGl {
    fn make_current(&self) -> Result<(), String> {
        // SAFETY: valid window and context.
        if unsafe { (self.sdl.gl_make_current)(self.window, self.context) } != 0 {
            return Err(format!("SDL_GL_MakeCurrent: {}", self.sdl.error()));
        }
        Ok(())
    }
    fn proc_address(&self, name: &CStr) -> *const c_void {
        // SAFETY: a NUL-terminated name.
        unsafe { (self.sdl.gl_get_proc_address)(name.as_ptr()) as *const c_void }
    }
    fn swap(&self) {
        // SAFETY: valid window with a current GL context on this thread.
        unsafe { (self.sdl.gl_swap_window)(self.window) }
    }
    fn set_vsync(&self, on: bool) {
        // SAFETY: called with the context current.
        unsafe { (self.sdl.gl_set_swap_interval)(c_int::from(on)) };
    }
}

struct SdlShell<'a> {
    sdl: &'a Sdl,
    window: Window,
    quit: Cell<bool>,
}

impl Shell for SdlShell<'_> {
    fn size(&self) -> (u32, u32) {
        let (mut w, mut h) = (0, 0);
        // SAFETY: valid window, out pointers to locals.
        unsafe { (self.sdl.gl_get_drawable_size)(self.window, &mut w, &mut h) };
        (w.max(1) as u32, h.max(1) as u32)
    }
    fn apply_video(&self) {}
    fn warp_cursor(&self, x: f32, y: f32) {
        // SAFETY: valid window.
        unsafe { (self.sdl.warp_mouse_in_window)(self.window, x as c_int, y as c_int) };
    }
    fn grab(&self, on: bool) {
        // SAFETY: plain SDL calls.
        unsafe {
            (self.sdl.set_relative_mouse_mode)(c_int::from(on));
            (self.sdl.show_cursor)(c_int::from(!on));
        }
    }
    fn focused(&self) -> bool {
        true
    }
    fn exit(&self) {
        self.quit.set(true);
    }
    fn exiting(&self) -> bool {
        self.quit.get()
    }
}

/// Whether the game should open an SDL window instead of a winit one.
pub(super) fn wanted() -> bool {
    match std::env::var("P2GAME_SDL").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none(),
    }
}

fn int(e: &[u8; 56], at: usize) -> i32 {
    i32::from_ne_bytes([e[at], e[at + 1], e[at + 2], e[at + 3]])
}

/// SDL scancode (USB HID usage) to a UE2 key.
fn key_of_scancode(sc: i32) -> Option<Key> {
    let name = match sc {
        4..=29 => return Key::from_name(&((b'A' + (sc - 4) as u8) as char).to_string()),
        30..=38 => return Key::from_name(&((b'1' + (sc - 30) as u8) as char).to_string()),
        39 => "0",
        40 => "Enter",
        41 => "Escape",
        42 => "Backspace",
        43 => "Tab",
        44 => "Space",
        45 => "Minus",
        46 => "Equals",
        53 => "Tilde",
        58..=69 => return Key::function((sc - 57) as u8),
        74 => "Home",
        75 => "PageUp",
        76 => "Delete",
        77 => "End",
        78 => "PageDown",
        79 => "Right",
        80 => "Left",
        81 => "Down",
        82 => "Up",
        224 | 228 => "Ctrl",
        225 | 229 => "Shift",
        226 | 230 => "Alt",
        _ => return None,
    };
    Key::from_name(name)
}

/// Runs the game in a fullscreen SDL window until it quits.
pub(super) fn run(mut app: App) -> Result<App, (App, String)> {
    let sdl = match Sdl::load() {
        Ok(s) => Arc::new(s),
        Err(e) => return Err((app, e)),
    };
    // SAFETY: SDL calls in the documented order on the main thread.
    let (window, context) = unsafe {
        if (sdl.init)(SDL_INIT_VIDEO | SDL_INIT_EVENTS) != 0 {
            let e = format!("SDL_Init: {}", sdl.error());
            return Err((app, e));
        }
        for (a, v) in [
            (GL_CONTEXT_PROFILE_MASK, GL_CONTEXT_PROFILE_ES),
            (GL_CONTEXT_MAJOR_VERSION, 3),
            (GL_CONTEXT_MINOR_VERSION, 0),
            (GL_RED_SIZE, 8),
            (GL_GREEN_SIZE, 8),
            (GL_BLUE_SIZE, 8),
            (GL_DEPTH_SIZE, 24),
            (GL_STENCIL_SIZE, 8),
            (GL_DOUBLEBUFFER, 1),
        ] {
            (sdl.gl_set_attribute)(a, v);
        }
        let title = c"Postal 2 Rust";
        let window = (sdl.create_window)(
            title.as_ptr(),
            SDL_WINDOWPOS_UNDEFINED,
            SDL_WINDOWPOS_UNDEFINED,
            0,
            0,
            SDL_WINDOW_OPENGL | SDL_WINDOW_FULLSCREEN_DESKTOP,
        );
        if window.is_null() {
            let e = format!("SDL_CreateWindow: {}", sdl.error());
            (sdl.quit)();
            return Err((app, e));
        }
        let context = (sdl.gl_create_context)(window);
        if context.is_null() {
            let e = format!("SDL_GL_CreateContext: {}", sdl.error());
            (sdl.destroy_window)(window);
            (sdl.quit)();
            return Err((app, e));
        }
        // The drawing thread makes it current.
        (sdl.gl_make_current)(window, std::ptr::null_mut());
        (sdl.show_cursor)(0);
        (sdl.start_text_input)();
        (window, context)
    };
    let shell = SdlShell { sdl: &sdl, window, quit: Cell::new(false) };
    let size = shell.size();
    println!("sdl: fullscreen {}x{}", size.0, size.1);
    let surfaces = Surfaces::foreign(Box::new(SdlGl { sdl: sdl.clone(), window, context }), size, crate::draw::video::video().vsync);
    if let Err(e) = app.open(surfaces) {
        super::fail(&format!("cannot start OpenGL ES 3.0 on the SDL window: {e}"));
    }
    let mut event = [0u8; 56];
    while !shell.quit.get() {
        // SAFETY: SDL_PollEvent fills one 56-byte SDL_Event.
        while unsafe { (sdl.poll_event)(&mut event) } != 0 {
            let kind = u32::from_ne_bytes([event[0], event[1], event[2], event[3]]);
            let input = &mut app.input;
            if input.piloted() && kind != SDL_QUIT {
                continue;
            }
            match kind {
                SDL_QUIT => shell.quit.set(true),
                SDL_WINDOWEVENT if event[12] == WINDOWEVENT_FOCUS_LOST => input.focus_lost(),
                SDL_KEYDOWN | SDL_KEYUP if event[13] == 0 => {
                    if let Some(key) = key_of_scancode(int(&event, 16)) {
                        input.button(key, kind == SDL_KEYDOWN);
                    }
                }
                SDL_TEXTINPUT => {
                    let text = &event[12..44];
                    let n = text.iter().position(|&b| b == 0).unwrap_or(text.len());
                    for c in String::from_utf8_lossy(&text[..n]).chars() {
                        input.typed(c);
                    }
                }
                SDL_MOUSEMOTION => {
                    input.cursor = Some((int(&event, 20) as f32, int(&event, 24) as f32));
                    input.motion(int(&event, 28) as f32, int(&event, 32) as f32);
                }
                SDL_MOUSEBUTTONDOWN | SDL_MOUSEBUTTONUP => {
                    let key = match event[16] {
                        1 => Some(Key::LEFT_MOUSE),
                        2 => Some(Key::MIDDLE_MOUSE),
                        3 => Some(Key::RIGHT_MOUSE),
                        _ => None,
                    };
                    if let Some(key) = key {
                        input.button(key, kind == SDL_MOUSEBUTTONDOWN);
                    }
                }
                SDL_MOUSEWHEEL => input.scroll(int(&event, 20) as f32, false),
                _ => {}
            }
        }
        if shell.quit.get() {
            break;
        }
        app.frame(&shell);
    }
    // GL before the window.
    app.close();
    // SAFETY: the drawing thread is gone; the context and window are no longer used.
    unsafe {
        (sdl.gl_delete_context)(context);
        (sdl.destroy_window)(window);
        (sdl.quit)();
    }
    Ok(app)
}
