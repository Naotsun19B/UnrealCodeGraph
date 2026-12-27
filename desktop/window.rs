//! Startup preferences and the single-threaded WebView2 host.
use std::path::Path;
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, Result, ensure};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, CreateCoreWebView2EnvironmentWithOptions,
    ICoreWebView2Controller, ICoreWebView2Controller4,
};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::{Controls as controls, HiDpi, WindowsAndMessaging as messages};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, w};

use super::{Options, native};

/// Only the destination is shared between workspaces.
const FILE: &str = "ui-startup";
/// Accepted values for the next launch selector.
const MODES: [&str; 3] = ["ask", "window", "browser"];
/// Custom command identifiers must not overlap standard dialog buttons.
const WINDOW: i32 = 101;
/// Open the system browser.
const BROWSER: i32 = 102;

/// Keep the UI apartment alive until the user exits or closes the window.
pub(super) struct Host {
    /// A window handle is posted to, never dereferenced by the server.
    handle: usize,

    /// Join before process exit so the WebView can release its profile.
    worker: Option<thread::JoinHandle<Result<()>>>,
}

impl Host {
    /// A closed native window ends the server without a browser idle timeout.
    pub(super) fn finished(&self) -> bool {
        self.worker
            .as_ref()
            .is_none_or(thread::JoinHandle::is_finished)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if !self.finished() {
            // SAFETY: The only recipient is this process's top-level window.
            // It may already be closing, in which case no message is needed.
            let _ = unsafe {
                messages::PostMessageW(
                    Some(HWND(self.handle as _)),
                    messages::WM_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }

        if let Some(worker) = self.worker.take() {
            // The UI thread may already have unwound during shutdown.
            let _ = worker.join();
        }
    }
}

/// Ask again if the file is missing or has been edited incorrectly.
pub(super) fn saved(directory: &Path) -> &'static str {
    let choice = std::fs::read_to_string(directory.join(FILE));
    MODES
        .into_iter()
        .find(|mode| choice.as_deref().ok() == Some(*mode))
        .unwrap_or("ask")
}

/// Never persist a command line, path or URL from the UI.
pub(super) fn save(directory: &Path, mode: &str) -> Result<()> {
    ensure!(MODES.contains(&mode), "preference");
    std::fs::write(directory.join(FILE), mode).context("preference")
}

/// Match the saved UI language, using the Windows primary language on first launch.
fn is_japanese(language: &str) -> bool {
    // SAFETY: This query has no pointer arguments.
    language == "ja" || (language.is_empty() && unsafe { GetUserDefaultUILanguage() } & 0x3ff == 17)
}

/// Explicit CLI destinations apply only to the current invocation.
pub(super) fn choose(
    options: &Options,
    directory: &Path,
    language: &str,
) -> Result<Option<&'static str>> {
    if options.no_browser {
        return Ok(Some("url"));
    }

    if options.window || options.browser {
        return Ok(Some(if options.window { "window" } else { "browser" }));
    }

    let mode = saved(directory);
    if !options.choose && mode != "ask" {
        return Ok(Some(mode));
    }

    let is_japanese = is_japanese(language);
    let buttons = [
        controls::TASKDIALOG_BUTTON {
            nButtonID: WINDOW,
            pszButtonText: if is_japanese {
                w!("専用ウィンドウ")
            } else {
                w!("App window")
            },
        },
        controls::TASKDIALOG_BUTTON {
            nButtonID: BROWSER,
            pszButtonText: if is_japanese {
                w!("既定のブラウザー")
            } else {
                w!("Default browser")
            },
        },
    ];
    let dialog = controls::TASKDIALOGCONFIG {
        cbSize: size_of::<controls::TASKDIALOGCONFIG>() as u32,
        dwFlags: controls::TDF_USE_COMMAND_LINKS | controls::TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: w!("UnrealCodeGraph"),
        pszMainInstruction: if is_japanese {
            w!("どこで開きますか？")
        } else {
            w!("Open UnrealCodeGraph in…")
        },
        pszVerificationText: if is_japanese {
            w!("次回からもこの方法で開く")
        } else {
            w!("Remember my choice")
        },
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: WINDOW,
        ..Default::default()
    };
    let mut selected = 0;
    let mut should_remember = BOOL::default();
    // SAFETY: All strings and button descriptors outlive this modal call.
    unsafe {
        controls::TaskDialogIndirect(
            &dialog,
            Some(&mut selected),
            None,
            Some(&mut should_remember),
        )?
    };
    let choice = match selected {
        WINDOW => "window",
        BROWSER => "browser",
        _ => return Ok(None),
    };
    if should_remember.as_bool() {
        save(directory, choice)?;
    } else if mode != "ask" {
        save(directory, "ask")?;
    }
    Ok(Some(choice))
}

/// Report initialization before the server starts accepting connections.
pub(super) fn start(url: &str, language: &str) -> Result<Option<Host>> {
    let (sender, receiver) = mpsc::channel();
    let address = url.to_owned();
    let worker = thread::spawn(move || {
        // SAFETY: This dedicated thread owns the COM apartment and all COM objects.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        let result = run(&address, sender);
        // SAFETY: run has released all apartment objects.
        unsafe { CoUninitialize() };
        result
    });
    if let Ok(handle) = receiver.recv() {
        return Ok(Some(Host {
            handle,
            worker: Some(worker),
        }));
    }

    let failure = worker.join().ok().and_then(Result::err);
    let prompt = if is_japanese(language) {
        "専用ウィンドウを起動できません。WebView2 ランタイムを確認してください。\n既定のブラウザーで開きますか？"
    } else {
        "Could not start the app window. Check WebView2 Runtime.\nOpen in your default browser?"
    };
    let text = HSTRING::from(format!(
        "{prompt}\n\n{}",
        failure.unwrap_or_else(|| anyhow::anyhow!("WebView2"))
    ));
    // SAFETY: Both strings live until the message box closes.
    let answer = unsafe {
        messages::MessageBoxW(
            None,
            &text,
            w!("UnrealCodeGraph"),
            messages::MB_YESNO | messages::MB_ICONWARNING,
        )
    };
    if answer == messages::IDYES {
        native::open(url)?;
        return Ok(None);
    }
    std::process::exit(0);
}

/// Initialize the installed runtime with a writable per-user profile.
fn create_view(parent: HWND) -> Result<ICoreWebView2Controller> {
    let profile =
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
            .join("UnrealCodeGraph")
            .join("WebView2");
    std::fs::create_dir_all(&profile)?;
    let folder = HSTRING::from(profile.as_os_str());
    let (sender, receiver) = mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            // SAFETY: The folder and completion handler remain valid during creation.
            unsafe {
                CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, None, &handler)
            }
            .map_err(Into::into)
        }),
        Box::new(move |status, environment| {
            status?;
            sender
                .send(environment)
                .map_err(|_| windows::core::Error::from_thread())
        }),
    )?;
    let environment = receiver.recv()?.context("WebView2 environment")?;

    let (sender, receiver) = mpsc::channel();
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            // SAFETY: The parent is still hidden and owned by this apartment.
            unsafe { environment.CreateCoreWebView2Controller(parent, &handler) }
                .map_err(Into::into)
        }),
        Box::new(move |status, controller| {
            status?;
            sender
                .send(controller)
                .map_err(|_| windows::core::Error::from_thread())
        }),
    )?;
    receiver.recv()?.context("WebView2 controller")
}

/// Resize the WebView even during a modal drag or a monitor transition.
unsafe extern "system" fn procedure(
    handle: HWND,
    message: u32,
    first: WPARAM,
    second: LPARAM,
) -> LRESULT {
    // SAFETY: User data points to the live controller on this thread or is zero.
    unsafe {
        let pointer = messages::GetWindowLongPtrW(handle, messages::GWLP_USERDATA)
            as *const ICoreWebView2Controller;
        if let Some(controller) = pointer.as_ref() {
            match message {
                messages::WM_SIZE => {
                    // Transient resize failures are retried at the next layout.
                    let _ = resize(handle, controller);
                }
                messages::WM_MOVE => {
                    // The control may already be closing.
                    let _ = controller.NotifyParentWindowPositionChanged();
                }
                messages::WM_SETFOCUS => {
                    // Focus may be unavailable while minimized.
                    let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
                messages::WM_DPICHANGED => {
                    // Windows supplies a suggested screen rectangle for the new display.
                    let bounds = &*(second.0 as *const RECT);
                    let _ = messages::SetWindowPos(
                        handle,
                        None,
                        bounds.left,
                        bounds.top,
                        bounds.right - bounds.left,
                        bounds.bottom - bounds.top,
                        messages::SWP_NOZORDER | messages::SWP_NOACTIVATE,
                    );
                }
                messages::WM_CLOSE => {
                    messages::PostQuitMessage(0);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        messages::DefWindowProcW(handle, message, first, second)
    }
}

/// Fit the current client area without covering the OS title bar.
fn resize(handle: HWND, controller: &ICoreWebView2Controller) -> Result<()> {
    let mut bounds = RECT::default();
    // SAFETY: Both the controller and its parent live on this thread.
    unsafe {
        messages::GetClientRect(handle, &mut bounds)?;
        controller.SetBounds(bounds)?;
    }
    Ok(())
}

/// The same authenticated local page powers both standalone destinations.
fn run(url: &str, ready: mpsc::Sender<usize>) -> Result<()> {
    // SAFETY: All Windows and COM calls stay on the owning STA. The controller
    // pointer is removed before the controller goes out of scope.
    unsafe {
        HiDpi::SetThreadDpiAwarenessContext(HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None)?.into();
        let class = messages::WNDCLASSW {
            hInstance: instance,
            lpszClassName: w!("UnrealCodeGraph"),
            lpfnWndProc: Some(procedure),
            hCursor: messages::LoadCursorW(None, messages::IDC_ARROW)?,
            ..Default::default()
        };
        ensure!(messages::RegisterClassW(&class) != 0, "window class");
        let handle = messages::CreateWindowExW(
            Default::default(),
            class.lpszClassName,
            class.lpszClassName,
            messages::WS_OVERLAPPEDWINDOW | messages::WS_CLIPCHILDREN,
            messages::CW_USEDEFAULT,
            messages::CW_USEDEFAULT,
            messages::CW_USEDEFAULT,
            messages::CW_USEDEFAULT,
            None,
            None,
            Some(instance),
            None,
        )?;
        let controller = create_view(handle)?;
        // Dropping a file or a URL must not replace the authenticated workspace.
        controller
            .cast::<ICoreWebView2Controller4>()?
            .SetAllowExternalDrop(false)?;
        resize(handle, &controller)?;
        controller.SetIsVisible(true)?;
        let webview = controller.CoreWebView2()?;
        webview.Navigate(&HSTRING::from(url))?;
        messages::SetWindowLongPtrW(
            handle,
            messages::GWLP_USERDATA,
            std::ptr::from_ref(&controller) as isize,
        );
        // ShowWindow returns the previous visibility.
        let _ = messages::ShowWindow(handle, messages::SW_SHOW);
        ready.send(handle.0 as usize)?;
        let mut event = messages::MSG::default();
        while messages::GetMessageW(&mut event, None, 0, 0).0 > 0 {
            // Some messages have no character translation.
            let _ = messages::TranslateMessage(&event);
            messages::DispatchMessageW(&event);
        }
        messages::SetWindowLongPtrW(handle, messages::GWLP_USERDATA, 0);
        controller.Close()?;
        messages::DestroyWindow(handle)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    /// Command line overrides must never change the user's next launch.
    #[test]
    fn overrides_a_remembered_choice_once() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let directory = folder.path();
        assert_eq!(saved(directory), "ask");
        for mode in ["browser", "window"] {
            save(directory, mode)?;
            let options = Options::try_parse_from(["desktop"])?;
            assert_eq!(choose(&options, directory, "")?, Some(mode));
            for (flag, target) in [
                ("--browser", "browser"),
                ("--window", "window"),
                ("--no-browser", "url"),
            ] {
                let options = Options::try_parse_from(["desktop", flag])?;
                assert_eq!(choose(&options, directory, "")?, Some(target));
                assert_eq!(saved(directory), mode);
            }
        }
        assert!(save(directory, "unknown").is_err());
        assert_eq!(saved(directory), "window");
        std::fs::write(directory.join(FILE), "unknown")?;
        assert_eq!(saved(directory), "ask");
        Ok(())
    }

    /// Embedded clients must never accidentally trigger desktop UI.
    #[test]
    fn rejects_conflicting_launch_modes() {
        for flag in ["--browser", "--window", "--choose", "--no-browser"] {
            assert!(
                Options::try_parse_from([
                    "desktop", flag, "--embed", "--label", "Game", "--db", "game.db"
                ])
                .is_err()
            );
        }
        assert!(Options::try_parse_from(["desktop", "--window", "--browser"]).is_err());
    }
}
