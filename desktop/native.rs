//! Small Win32 boundary. Only the UI thread owns windows and GDI resources.

use std::path::PathBuf;
use std::ptr::{null, null_mut};

use anyhow::{Result, ensure};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi as gdi;
use windows_sys::Win32::UI::Controls::{self as controls, Dialogs as dialogs};
use windows_sys::Win32::UI::HiDpi as dpi;
use windows_sys::Win32::UI::Input::KeyboardAndMouse as keys;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use super::Id;

/// Forward notifications through the queue to avoid re-entering mutable application state.
const COMMAND: u32 = wm::WM_APP + 1;

/// Defer resizing until every control has been created.
const RESIZE: u32 = wm::WM_APP + 2;

/// Background and foreground colors use Windows BGR order.
const SURFACE: u32 = 0x241c17;

/// Text in the source pane.
const INK: u32 = 0xefe8db;

/// Highlighted section titles.
const ACCENT: u32 = 0xbbdd61;

/// A stable ID maps to exactly one native child.
#[derive(Clone, Copy)]
pub(super) struct Window(HWND);

/// Fonts remain alive until the window is destroyed.
pub(super) struct Surface {
    /// Top-level window.
    pub(super) root: Window,

    /// Body, title and source fonts.
    fonts: [gdi::HFONT; 3],

    /// Logical pixel scaling.
    scale: f64,
}

/// Only process UI commands after the original notification has returned.
pub(super) enum Event {
    /// A command ID and native notification code.
    Control(usize, u32),

    /// Current logical client size.
    Resize(i32, i32),

    /// Deliver background work.
    Tick,

    /// Run the focused search.
    Search,

    /// Request shutdown.
    Close,
}

/// Convert UTF-8 to a temporary null-terminated Windows string.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Window procedure never stores a pointer to application state.
unsafe extern "system" fn procedure(
    handle: HWND,
    message: u32,
    word: WPARAM,
    data: LPARAM,
) -> LRESULT {
    // SAFETY: Windows supplies valid handles for the duration of each notification.
    unsafe {
        match message {
            wm::WM_COMMAND => {
                wm::PostMessageW(handle, COMMAND, word, 0);
                0
            }
            wm::WM_SIZE => {
                wm::PostMessageW(handle, RESIZE, 0, 0);
                0
            }
            wm::WM_CLOSE => {
                wm::PostMessageW(handle, COMMAND, Id::Close as usize, 0);
                0
            }
            wm::WM_DRAWITEM => {
                let item = &*(data as *const controls::DRAWITEMSTRUCT);
                let mut bounds = item.rcItem;
                let is_primary = item.CtlID == Id::Search as u32 || item.CtlID == Id::Add as u32;
                let is_disabled = item.itemState & controls::ODS_DISABLED != 0;
                let (fill, ink) = if is_disabled {
                    (0x302820, 0x988776)
                } else if item.itemState & controls::ODS_SELECTED != 0 {
                    (0x846129, INK)
                } else if is_primary {
                    (ACCENT, SURFACE)
                } else {
                    (0x514136, INK)
                };
                let context = item.hDC;
                let saved = gdi::SaveDC(context);
                gdi::SetDCBrushColor(context, fill);
                gdi::FillRect(context, &bounds, gdi::GetStockObject(gdi::DC_BRUSH));
                gdi::SetBkMode(context, gdi::TRANSPARENT as i32);
                gdi::SetTextColor(context, ink);
                let mut caption = wide(&Window(item.hwndItem).text());
                gdi::DrawTextW(
                    context,
                    caption.as_mut_ptr(),
                    -1,
                    &mut bounds,
                    gdi::DT_CENTER | gdi::DT_VCENTER | gdi::DT_SINGLELINE | gdi::DT_NOPREFIX,
                );
                if item.itemState & controls::ODS_FOCUS != 0 {
                    gdi::DrawFocusRect(context, &bounds);
                }
                gdi::RestoreDC(context, saved);
                1
            }
            wm::WM_GETMINMAXINFO => {
                let limits = &mut *(data as *mut wm::MINMAXINFO);
                let resolution = dpi::GetDpiForWindow(handle) as i32;
                limits.ptMinTrackSize.x = 880 * resolution / 96;
                limits.ptMinTrackSize.y = 600 * resolution / 96;
                0
            }
            wm::WM_CTLCOLORSTATIC | wm::WM_CTLCOLORLISTBOX | wm::WM_CTLCOLOREDIT => {
                let context = word as gdi::HDC;
                let identifier = wm::GetDlgCtrlID(data as HWND);
                let is_heading = [
                    Id::Title,
                    Id::ScopeTitle,
                    Id::AddTitle,
                    Id::ResultTitle,
                    Id::SourceTitle,
                    Id::Status,
                ]
                .iter()
                .any(|item| *item as i32 == identifier);
                let color = if message == wm::WM_CTLCOLORSTATIC
                    && identifier != Id::Source as i32
                    && identifier != Id::Location as i32
                {
                    SURFACE
                } else {
                    0x382e26
                };
                gdi::SetBkColor(context, color);
                gdi::SetTextColor(context, if is_heading { ACCENT } else { INK });
                gdi::SetDCBrushColor(context, color);
                gdi::GetStockObject(gdi::DC_BRUSH) as isize
            }
            _ => wm::DefWindowProcW(handle, message, word, data),
        }
    }
}

impl Surface {
    /// Create a DPI-aware workspace. The caller decides when to show it.
    pub(super) fn new() -> Result<Self> {
        // SAFETY: The class and title strings live through registration and creation.
        unsafe {
            dpi::SetProcessDpiAwarenessContext(dpi::DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
            let scale = dpi::GetDpiForSystem() as f64 / 96.0;
            let name = wide("UnrealCodeGraphDesktop");
            let class = wm::WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hCursor: wm::LoadCursorW(null_mut(), wm::IDC_ARROW),
                hbrBackground: gdi::CreateSolidBrush(SURFACE),
                lpszClassName: name.as_ptr(),
                ..Default::default()
            };
            ensure!(wm::RegisterClassW(&class) != 0, "cannot register desktop");
            let handle = wm::CreateWindowExW(
                0,
                name.as_ptr(),
                wide("UnrealCodeGraph").as_ptr(),
                wm::WS_OVERLAPPEDWINDOW | wm::WS_CLIPCHILDREN,
                wm::CW_USEDEFAULT,
                wm::CW_USEDEFAULT,
                ((1160.0 * scale) as i32).min(wm::GetSystemMetrics(wm::SM_CXSCREEN)),
                ((760.0 * scale) as i32).min(wm::GetSystemMetrics(wm::SM_CYSCREEN)),
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            ensure!(!handle.is_null(), "cannot create window");
            let font = |family: &str, size: f64, weight: i32| {
                gdi::CreateFontW(
                    -(size * scale).round() as i32,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    5,
                    0,
                    wide(family).as_ptr(),
                )
            };
            let fonts = [
                font("Yu Gothic UI", 16., 500),
                font("Segoe UI", 26., 650),
                font("Consolas", 16., 400),
            ];
            ensure!(
                wm::SetTimer(handle, 1, 100, None) != 0,
                "cannot start timer"
            );
            Ok(Self {
                root: Window(handle),
                fonts,
                scale,
            })
        }
    }

    /// Child controls are owned by their parent and destroyed with it.
    pub(super) fn add(&self, id: Id, class: &str, text: &str, style: u32) -> Result<()> {
        let is_label = class == "STATIC";
        // SS_PATHELLIPSIS keeps the filename visible in the database header.
        let style = if matches!(id, Id::Database) {
            style | 0x4000
        } else {
            style
        };
        let flags = if is_label {
            0x80
        } else if class == "BUTTON" {
            wm::WS_TABSTOP | wm::BS_OWNERDRAW as u32
        } else {
            wm::WS_TABSTOP
        };
        // SAFETY: Windows copies the strings synchronously and uses the integer as a child ID.
        unsafe {
            let handle = wm::CreateWindowExW(
                0,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                wm::WS_CHILD | wm::WS_VISIBLE | style | flags,
                0,
                0,
                1,
                1,
                self.root.0,
                id as usize as wm::HMENU,
                null_mut(),
                null(),
            );
            ensure!(!handle.is_null(), "cannot create {class}");
            let index = match id {
                Id::Title => 1,
                Id::Source => 2,
                _ => 0,
            };
            wm::SendMessageW(handle, wm::WM_SETFONT, self.fonts[index] as usize, 0);
            if class == "EDIT" {
                wm::SendMessageW(
                    handle,
                    controls::EM_SETMARGINS,
                    1,
                    (8. * self.scale) as isize,
                );
            }
        }
        Ok(())
    }

    /// Startup can omit WM_SIZE when the window was created hidden.
    pub(super) fn size(&self) -> (i32, i32) {
        let mut bounds = RECT::default();
        // SAFETY: The rectangle is writable for the duration of the call.
        unsafe {
            wm::GetClientRect(self.root.0, &mut bounds);
        }
        (
            (bounds.right as f64 / self.scale) as i32,
            (bounds.bottom as f64 / self.scale) as i32,
        )
    }

    /// Position controls in logical pixels.
    pub(super) fn place(&self, id: Id, left: i32, top: i32, width: i32, height: i32) {
        let pixels = |value: i32| (value as f64 * self.scale).round() as i32;
        // SAFETY: The handle is owned by this surface.
        unsafe {
            wm::MoveWindow(
                self.root.child(id).0,
                pixels(left),
                pixels(top),
                pixels(width),
                pixels(height),
                1,
            );
        }
    }

    /// Dispatch native controls and handle Enter from the query field.
    pub(super) fn next(&self) -> Event {
        // SAFETY: No native callback borrows application state.
        unsafe {
            let mut message = wm::MSG::default();
            loop {
                if wm::GetMessageW(&mut message, null_mut(), 0, 0) <= 0 {
                    return Event::Close;
                }
                if message.hwnd == self.root.0 {
                    match message.message {
                        COMMAND => {
                            return Event::Control(
                                message.wParam & 0xffff,
                                (message.wParam >> 16) as u32,
                            );
                        }
                        RESIZE => {
                            let (width, height) = self.size();
                            return Event::Resize(width, height);
                        }
                        wm::WM_TIMER => return Event::Tick,
                        _ => {}
                    }
                }

                if message.message == wm::WM_KEYDOWN
                    && message.wParam == keys::VK_RETURN as usize
                    && message.hwnd == self.root.child(Id::Query).0
                {
                    return Event::Search;
                }

                if wm::IsDialogMessageW(self.root.0, &message) == 0 {
                    wm::TranslateMessage(&message);
                    wm::DispatchMessageW(&message);
                }
            }
        }
    }
}

impl Drop for Surface {
    /// The main window owns the child controls that borrow these fonts.
    fn drop(&mut self) {
        // SAFETY: This runs once on the thread that created the window.
        unsafe {
            wm::DestroyWindow(self.root.0);
            for font in self.fonts {
                gdi::DeleteObject(font);
            }
        }
    }
}

impl Window {
    /// Resolve a stable child identifier.
    pub(super) fn child(self, id: Id) -> Window {
        // SAFETY: The parent remains owned by Surface.
        Window(unsafe { wm::GetDlgItem(self.0, id as i32) })
    }

    /// A startup regression previously left children at their initial one-pixel size.
    #[cfg(test)]
    pub(super) fn has_layout(self) -> bool {
        let mut bounds = RECT::default();
        // SAFETY: Windows writes the rectangle while this control is alive.
        unsafe {
            wm::GetClientRect(self.0, &mut bounds);
        }
        bounds.right > 1 && bounds.bottom > 1
    }

    /// Display the completed window.
    pub(super) fn show(self) {
        // SAFETY: Called with the live top-level window.
        unsafe {
            wm::ShowWindow(self.0, wm::SW_SHOW);
        }
    }

    /// Read a Unicode control caption.
    pub(super) fn text(self) -> String {
        // SAFETY: The length includes space for the terminating null.
        unsafe {
            let mut buffer = vec![0u16; wm::GetWindowTextLengthW(self.0) as usize + 1];
            let count = wm::GetWindowTextW(self.0, buffer.as_mut_ptr(), buffer.len() as i32);
            String::from_utf16_lossy(&buffer[..count as usize])
        }
    }

    /// Set display text without interpreting markup.
    pub(super) fn set(self, text: &str) {
        // SAFETY: The control copies the buffer during the call.
        unsafe {
            wm::SetWindowTextW(self.0, wide(text).as_ptr());
        }
    }

    /// Keep the marked line visible while retaining scrollable context above it.
    pub(super) fn show_excerpt(self, text: &str) {
        /// Number of preceding lines visible above the match.
        const LEADING_LINES: usize = 3;

        self.set(text);
        if let Some(target) = text.lines().position(|line| line.starts_with('>')) {
            // SAFETY: The multiline edit takes numeric scroll distances.
            unsafe {
                let first = wm::SendMessageW(self.0, controls::EM_GETFIRSTVISIBLELINE, 0, 0);
                wm::SendMessageW(
                    self.0,
                    controls::EM_LINESCROLL,
                    0,
                    target.saturating_sub(LEADING_LINES) as isize - first,
                );
            }
        }
    }

    /// Read the scroll position for the native preview test.
    #[cfg(test)]
    pub(super) fn first_line(self) -> isize {
        // SAFETY: This query takes no pointers.
        unsafe { wm::SendMessageW(self.0, controls::EM_GETFIRSTVISIBLELINE, 0, 0) }
    }

    /// Toggle commands while the worker owns a snapshot.
    pub(super) fn enable(self, is_enabled: bool) {
        // SAFETY: Only child controls are enabled or disabled.
        unsafe {
            keys::EnableWindow(self.0, is_enabled.into());
        }
    }

    /// Copy the displayed path through the native read-only edit control.
    pub(super) fn copy_text(self) {
        // SAFETY: The edit control owns the selection and writes the Windows clipboard.
        unsafe {
            wm::SendMessageW(self.0, controls::EM_SETSEL, 0, -1);
            wm::SendMessageW(self.0, wm::WM_COPY, 0, 0);
            wm::SendMessageW(self.0, controls::EM_SETSEL, 0, 0);
        }
    }

    /// Set the search focus.
    pub(super) fn focus(self) {
        // SAFETY: All windows belong to the same UI thread.
        unsafe {
            keys::SetFocus(self.0);
        }
    }

    /// Send a list command without exposing pointers to the caller.
    pub(super) fn list(self, message: u32, index: usize) -> usize {
        // SAFETY: These list operations use only numeric parameters.
        unsafe { wm::SendMessageW(self.0, message, index, 0) as usize }
    }

    /// Append a copied string to a native list.
    pub(super) fn append(self, text: &str, is_combo: bool) {
        let message = if is_combo {
            wm::CB_ADDSTRING
        } else {
            wm::LB_ADDSTRING
        };
        // SAFETY: Neither control is owner-drawn, so the text is copied.
        unsafe {
            wm::SendMessageW(self.0, message, 0, wide(text).as_ptr() as isize);
        }
    }

    /// Keep the working directory stable when choosing an existing file.
    pub(super) fn pick(self, filter: &str) -> Option<PathBuf> {
        let filter = wide(filter);
        let mut buffer = vec![0u16; 32768];
        let mut options = dialogs::OPENFILENAMEW {
            lStructSize: size_of::<dialogs::OPENFILENAMEW>() as u32,
            hwndOwner: self.0,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: buffer.as_mut_ptr(),
            nMaxFile: buffer.len() as u32,
            Flags: dialogs::OFN_FILEMUSTEXIST | dialogs::OFN_NOCHANGEDIR | dialogs::OFN_EXPLORER,
            ..Default::default()
        };
        // SAFETY: Both the filter and the output buffer live through the modal call.
        if unsafe { dialogs::GetOpenFileNameW(&mut options) } == 0 {
            return None;
        }
        let end = buffer.iter().position(|unit| *unit == 0)?;
        Some(PathBuf::from(String::from_utf16_lossy(&buffer[..end])))
    }
}

/// Show startup errors even when launched without a terminal.
pub(super) fn error(message: &str) {
    // SAFETY: MessageBox copies both strings for the duration of this call.
    unsafe {
        wm::MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("UnrealCodeGraph").as_ptr(),
            wm::MB_ICONERROR,
        );
    }
}
