use super::MARKET_TITLE;
use anyhow::{Context, Result};
use eframe::egui;
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use std::{num::NonZeroIsize, path::PathBuf, sync::mpsc};
use windows_sys::{
    core::BOOL,
    Win32::{
        Foundation::{HWND, LPARAM, TRUE},
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{EnumThreadWindows, GetWindowTextW},
    },
};
use wry::{
    dpi::{PhysicalPosition, PhysicalSize},
    NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder,
};

enum Event {
    Download(PathBuf),
    DownloadFailed,
    ExternalLogin(String),
}

#[derive(Default)]
pub(super) struct Browser {
    webview: Option<WebView>,
    profile: Option<WebContext>,
    events: Option<mpsc::Receiver<Event>>,
    pending: Option<String>,
    url: Option<String>,
    last_bounds: Option<[i32; 4]>,
    message: Option<String>,
    download: Option<PathBuf>,
    failed: bool,
}

impl Browser {
    pub(super) fn navigate(&mut self, url: String) {
        self.url = Some(url.clone());
        self.pending = Some(url);
        self.failed = false;
        self.message = None;
    }

    pub(super) fn hide(&mut self) {
        self.url = None;
        self.pending = None;
        self.last_bounds = None;
        if let Some(view) = &self.webview {
            let _ = view.set_visible(false);
        }
    }

    pub(super) fn active(&self) -> bool {
        self.url.is_some()
    }

    fn create(
        &mut self,
        ctx: &egui::Context,
        window: &MarketWindow,
        url: &str,
        bounds: Rect,
    ) -> Result<()> {
        let profile = self.profile.get_or_insert_with(|| {
            WebContext::new(Some(crate::project_file::data_dir().join("market-webview")))
        });
        let (send, receive) = mpsc::channel();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        let notify = move |event| {
            let _ = send.send(event);
            ctx.request_repaint_of(viewport);
        };
        let navigate = notify.clone();
        let popup = notify.clone();
        let view = WebViewBuilder::new_with_web_context(profile)
            .with_url(url)
            .with_bounds(bounds)
            .with_navigation_handler(move |url| {
                if google_login(&url) {
                    navigate(Event::ExternalLogin(url));
                    false
                } else {
                    url.starts_with("https://") || url == "about:blank"
                }
            })
            .with_new_window_req_handler(move |url, _| {
                if google_login(&url) {
                    popup(Event::ExternalLogin(url));
                    NewWindowResponse::Deny
                } else if url.starts_with("https://") || url == "about:blank" {
                    NewWindowResponse::Allow
                } else {
                    NewWindowResponse::Deny
                }
            })
            .with_download_completed_handler(move |_, path, ok| {
                if let (Some(path), true) = (path, ok) {
                    notify(Event::Download(path));
                } else {
                    notify(Event::DownloadFailed);
                }
            })
            .build_as_child(window)
            .context("Не удалось запустить Microsoft Edge WebView2")?;
        self.webview = Some(view);
        self.events = Some(receive);
        Ok(())
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, ready: bool) -> Option<super::Action> {
        let mut action = None;
        if let Some(events) = &self.events {
            for event in events.try_iter() {
                match event {
                    Event::Download(path) => {
                        self.message = Some(format!(
                            "Скачано · {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        self.download = Some(path);
                    }
                    Event::DownloadFailed => self.message = Some("Скачивание не завершено".into()),
                    Event::ExternalLogin(url) => {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        self.message = Some("Вход Google продолжится в системном браузере.".into());
                    }
                }
            }
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui.button("Назад").clicked() {
                if let Some(view) = &self.webview {
                    let _ = view.go_back();
                }
            }
            if ui.button("Обновить").clicked() {
                if let Some(view) = &self.webview {
                    let _ = view.reload();
                }
            }
            if let Some(url) = self
                .webview
                .as_ref()
                .and_then(|view| view.url().ok())
                .or_else(|| self.url.clone())
            {
                ui.hyperlink_to("В системном браузере ↗", url);
            }
            if let Some(path) = &self.download {
                if crate::import::is_model_file(path) || crate::import::extension(path) == "zip" {
                    if ui
                        .add_enabled(ready, egui::Button::new("Добавить скачанное…"))
                        .clicked()
                    {
                        action = Some(super::Action::ImportPath(path.clone()));
                    }
                }
            }
        });
        if let Some(message) = &self.message {
            ui.label(message);
        }
        if self.failed {
            if let Some(url) = &self.url {
                ui.hyperlink_to("Продолжить в системном браузере ↗", url);
            }
            return action;
        }
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        let scale = ui.ctx().pixels_per_point();
        let [x, y, width, height] = rectangle_pixels(rect, scale);
        let bounds = Rect {
            position: PhysicalPosition::new(x, y).into(),
            size: PhysicalSize::new(width as u32, height as u32).into(),
        };
        if let Some(url) = self.pending.take() {
            let result = if let Some(view) = &self.webview {
                view.load_url(&url).map_err(anyhow::Error::from)
            } else if let Some(window) = market_window() {
                self.create(ui.ctx(), &window, &url, bounds)
            } else {
                self.pending = Some(url);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
                return action;
            };
            if let Err(error) = result {
                self.message = Some(format!("{error:#}"));
                self.failed = true;
                ui.ctx().request_repaint();
                return action;
            }
        }
        if let Some(view) = &self.webview {
            let pixels = [x, y, width, height];
            if self.last_bounds != Some(pixels) {
                let _ = view.set_bounds(bounds);
                let _ = view.set_visible(true);
                self.last_bounds = Some(pixels);
            }
        }
        action
    }
}

fn rectangle_pixels(rect: egui::Rect, scale: f32) -> [i32; 4] {
    [
        (rect.left() * scale).round() as i32,
        (rect.top() * scale).round() as i32,
        (rect.width() * scale).round().max(1.) as i32,
        (rect.height() * scale).round().max(1.) as i32,
    ]
}

fn google_login(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .is_some_and(|host| host.eq_ignore_ascii_case("accounts.google.com"))
}

struct MarketWindow(NonZeroIsize);

impl HasWindowHandle for MarketWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(self.0));
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

fn market_window() -> Option<MarketWindow> {
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> BOOL {
        let mut title = [0; 128];
        let count = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
        if count > 0
            && title[..count as usize]
                .iter()
                .copied()
                .eq(MARKET_TITLE.encode_utf16())
        {
            unsafe {
                *(data as *mut Option<MarketWindow>) =
                    NonZeroIsize::new(hwnd as isize).map(MarketWindow);
            }
            return 0;
        }
        TRUE
    }
    let mut result = None;
    unsafe {
        EnumThreadWindows(
            GetCurrentThreadId(),
            Some(find),
            &mut result as *mut _ as LPARAM,
        );
    }
    result
}
