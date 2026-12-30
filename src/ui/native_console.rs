//! Some console hosts accept the VT flag but display escape sequences literally.
//! Test cursor positioning in an inactive buffer. Reuse it for direct character
//! output on such hosts, leaving the caller's screen and modes intact.
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};

use ratatui::{
    buffer::{Buffer, Cell},
    layout::Rect,
    style::{Color, Modifier},
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE},
    System::Console::{
        CHAR_INFO, CHAR_INFO_0, CONSOLE_CURSOR_INFO, CONSOLE_SCREEN_BUFFER_INFO,
        CONSOLE_TEXTMODE_BUFFER, COORD, CreateConsoleScreenBuffer, ENABLE_PROCESSED_OUTPUT,
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetConsoleScreenBufferInfo,
        SetConsoleActiveScreenBuffer, SetConsoleCursorInfo, SetConsoleMode, WriteConsoleOutputW,
        WriteConsoleW,
    },
};

use super::render::{
    AMBER, BASE, BLUE, BORDER, CORAL, DIM, FOCUS, GREEN, HEADER, MUTE, SHADE, VIOLET,
};

fn mode(handle: HANDLE) -> Option<u32> {
    let mut value = 0;
    // SAFETY: handle is a borrowed console handle and value is writable.
    (unsafe { GetConsoleMode(handle, &mut value) } != 0).then_some(value)
}

pub struct Modes([(HANDLE, Option<u32>); 2]);
impl Modes {
    pub fn save() -> Self {
        Self([io::stdin().as_raw_handle(), io::stdout().as_raw_handle()].map(|h| (h, mode(h))))
    }
}

impl Drop for Modes {
    fn drop(&mut self) {
        for (handle, original) in self.0 {
            if let Some(original) = original {
                // SAFETY: standard handles stay open for the application lifetime.
                unsafe { SetConsoleMode(handle, original) };
            }
        }
    }
}

fn info(handle: HANDLE) -> io::Result<CONSOLE_SCREEN_BUFFER_INFO> {
    let mut result = CONSOLE_SCREEN_BUFFER_INFO::default();
    // SAFETY: result has the layout required by this console API.
    if unsafe { GetConsoleScreenBufferInfo(handle, &mut result) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

fn enable_vt(handle: HANDLE) -> bool {
    let Some(flags) = mode(handle) else {
        return false;
    };
    let flags = flags | ENABLE_VIRTUAL_TERMINAL_PROCESSING | ENABLE_PROCESSED_OUTPUT;
    // SAFETY: handle is borrowed and the flag bits are valid output mode flags.
    unsafe { SetConsoleMode(handle, flags) != 0 }
}

fn understands_vt(handle: HANDLE) -> bool {
    let command = (*b"\x1b[1;2H").map(u16::from);
    let mut written = 0;
    if !enable_vt(handle) {
        return false;
    }
    // SAFETY: the hidden buffer is open for writing and command is UTF-16.
    let ok = unsafe {
        WriteConsoleW(
            handle,
            command.as_ptr(),
            command.len() as u32,
            &mut written,
            ptr::null(),
        )
    };
    ok != 0
        && written == command.len() as u32
        && info(handle).is_ok_and(|i| i.dwCursorPosition.X == 1 && i.dwCursorPosition.Y == 0)
}

pub struct Console {
    previous: HANDLE,
    active: OwnedHandle,
    buffer: Buffer,
    cells: Vec<CHAR_INFO>,
}

impl Console {
    pub fn fallback() -> io::Result<Option<Self>> {
        let previous = io::stdout().as_raw_handle();
        // SAFETY: null security attributes use defaults. No inheritable handles.
        let handle = unsafe {
            CreateConsoleScreenBuffer(
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                CONSOLE_TEXTMODE_BUFFER,
                ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            // Some pseudoterminals only expose a stream for VT output.
            return Ok(None);
        }
        // SAFETY: CreateConsoleScreenBuffer transferred a new, valid handle.
        let active = unsafe { OwnedHandle::from_raw_handle(handle) };
        if understands_vt(handle) && enable_vt(previous) {
            return Ok(None);
        }
        let hidden = CONSOLE_CURSOR_INFO {
            dwSize: 25,
            bVisible: 0,
        };
        // SAFETY: active owns the buffer and hidden contains a valid cursor size.
        unsafe { SetConsoleCursorInfo(handle, &hidden) };
        // SAFETY: active outlives the switch back to the original screen in Drop.
        if unsafe { SetConsoleActiveScreenBuffer(handle) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(Self {
            previous,
            active,
            buffer: Buffer::empty(Rect::default()),
            cells: Vec::new(),
        }))
    }

    pub fn draw(&mut self, render: impl FnOnce(&mut Buffer)) -> io::Result<()> {
        let handle = self.active.as_raw_handle();
        let mut region = info(handle)?.srWindow;
        let size = COORD {
            X: region
                .Right
                .saturating_sub(region.Left)
                .saturating_add(1)
                .max(1),
            Y: region
                .Bottom
                .saturating_sub(region.Top)
                .saturating_add(1)
                .max(1),
        };
        self.buffer
            .resize(Rect::new(0, 0, size.X as u16, size.Y as u16));
        self.buffer.reset();
        render(&mut self.buffer);
        self.cells.clear();
        self.cells.extend(self.buffer.content.iter().map(encode));
        // SAFETY: the array has exactly X * Y cells and starts at (0, 0). The
        // destination region is the current window, clipped by the OS on resize.
        if unsafe {
            WriteConsoleOutputW(
                handle,
                self.cells.as_ptr(),
                size,
                COORD::default(),
                &mut region,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: previous is the standard console handle, borrowed for this session.
        unsafe { SetConsoleActiveScreenBuffer(self.previous) };
    }
}

// Classic text buffers store a 16-color attribute and one UTF-16 unit per cell.
fn encode(cell: &Cell) -> CHAR_INFO {
    let fg = match cell.fg {
        BASE => 0,
        MUTE | BORDER | SHADE => 8,
        DIM => 7,
        GREEN => 10,
        BLUE => 11,
        CORAL => 12,
        VIOLET => 13,
        AMBER => 14,
        Color::Reset => 7,
        _ => 15,
    };
    let bg = match cell.bg {
        HEADER => 1,
        FOCUS => 3,
        GREEN => 10,
        AMBER => 14,
        BLUE => 11,
        VIOLET => 13,
        CORAL => 12,
        _ => 0,
    };
    let attributes = if cell.modifier.contains(Modifier::REVERSED) {
        (fg << 4) | bg
    } else {
        (bg << 4) | fg
    };
    let ch = cell.symbol().chars().next().unwrap_or(' ');
    let unit = u16::try_from(ch as u32).unwrap_or(0xfffd);
    CHAR_INFO {
        Char: CHAR_INFO_0 { UnicodeChar: unit },
        Attributes: attributes,
    }
}
