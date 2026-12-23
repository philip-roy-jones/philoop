//! Each open editor has its own event loop and browser context. The only
//! connection to the DAW is a pair of pipes carrying instance-local messages.
use super::{Launch, Update, MAX_MESSAGE};
use anyhow::{ensure, Context, Result};
use philoop_engine::pact::{spec::EditorFiles, MAX_BUNDLE_BYTES};
use std::{
    borrow::Cow,
    io::{self, BufRead, Read, Write},
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use wry::{
    http::{Request, Response},
    NewWindowResponse, PermissionResponse, WebViewBuilder,
};

const ENTRY: &str = "pact://localhost/index.html";
const POLICY: &str = "default-src 'none'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; \
    style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; \
    connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
    worker-src 'none'; object-src 'none'";

fn trusted(url: &str) -> bool {
    // EXTERNAL: Wry maps custom schemes to an HTTP origin on WebView2.
    url == ENTRY || (cfg!(windows) && url == "http://pact.localhost/index.html")
}

fn resource(files: &EditorFiles, req: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let uri = req.uri();
    let asset = uri
        .path()
        .strip_prefix('/')
        .and_then(|path| files.get(path));
    let response = Response::builder()
        .header("Content-Security-Policy", POLICY)
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .header("X-DNS-Prefetch-Control", "off")
        .header("Cache-Control", "no-store");
    match asset {
        Some((mime, data))
            if req.method() == "GET"
                && uri.scheme_str() == Some("pact")
                && uri.authority().is_some_and(|a| a == "localhost") =>
        {
            let content_type = if mime.starts_with("text/") {
                format!("{mime}; charset=utf-8")
            } else {
                mime.clone()
            };
            response
                .header("Content-Type", content_type)
                .body(Cow::Owned(data.clone()))
                .unwrap()
        }
        _ => response.status(404).body(Cow::Owned(Vec::new())).unwrap(),
    }
}

fn js_arg(value: &impl serde::Serialize) -> Result<String> {
    Ok(format!(
        "JSON.parse({})",
        serde_json::to_string(&serde_json::to_string(value)?)?
    ))
}

fn builder<'a>(launch: Launch, send: impl Fn(&str) + 'static) -> Result<WebViewBuilder<'a>> {
    let files = launch.editor.decode().map_err(anyhow::Error::msg)?;
    let script = format!(
        "{}({}, {});",
        include_str!("bridge.js"),
        js_arg(&launch.params)?,
        js_arg(&launch.view)?
    );
    let loaded = std::cell::Cell::new(false);
    Ok(WebViewBuilder::new()
        .with_incognito(true)
        .with_devtools(false)
        .with_clipboard(false)
        .with_general_autofill_enabled(false)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_navigation_handler(move |url| trusted(&url) && !loaded.replace(true))
        .with_custom_protocol("pact".into(), move |_, req| resource(&files, &req))
        .with_ipc_handler(move |req| {
            let body = req.body();
            if body.len() <= MAX_MESSAGE
                && trusted(&req.uri().to_string())
                && !body.contains(['\n', '\r'])
            {
                send(body);
            }
        })
        .with_initialization_script(script)
        .with_url(ENTRY))
}

pub(crate) fn run() -> Result<()> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .take((MAX_BUNDLE_BYTES * 2) as u64)
        .read_line(&mut line)?;
    ensure!(line.ends_with('\n'), "Missing editor package");
    let launch: Launch = serde_json::from_str(&line)?;
    drop(line);
    let event_loop = EventLoopBuilder::<Option<Update>>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(format!("{} — Philoop", launch.title))
        .with_inner_size(tao::dpi::LogicalSize::new(720., 440.))
        .build(&event_loop)?;
    let builder = builder(launch, |message| {
        let _ = writeln!(io::stdout().lock(), "{message}");
    })?;
    #[cfg(not(target_os = "linux"))]
    let view = builder.build(&window)?;
    #[cfg(target_os = "linux")]
    let view = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().context("Missing GTK container")?)?
    };
    let proxy = event_loop.create_proxy();
    std::thread::Builder::new()
        .name("editor-receive".into())
        .spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                let Ok(update) = serde_json::from_str(&line) else {
                    break;
                };
                if proxy.send_event(Some(update)).is_err() {
                    return;
                }
            }
            let _ = proxy.send_event(None);
        })
        .context("Starting editor input")?;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(None)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(Some(update)) => {
                if update.focus {
                    window.set_minimized(false);
                    window.set_focus();
                }
                if let Ok(data) = js_arg(&update) {
                    let _ = view.evaluate_script(&format!("window.__pactUpdate({data})"));
                }
            }
            _ => {}
        }
    })
}

#[cfg(test)]
mod tests;
