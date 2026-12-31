//! Ephemeral, authenticated loopback UI for a single trusted local workspace.
#![windows_subsystem = "windows"]

mod embed;
mod model;
mod native;
mod session;
mod window;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde_json::{Value, json};

/// Stop after the browser disappears, including after an interrupted launch.
const IDLE: Duration = Duration::from_secs(240);
/// Bound the time spent servicing an incomplete request.
const TIMEOUT: Duration = Duration::from_secs(2);
/// Only small local commands are expected.
const MAX_BYTES: u64 = 32768;

/// Launch options for the desktop shortcut and automated browser tests.
#[derive(Parser)]
struct Options {
    /// Open in a dedicated WebView2 window for this launch.
    #[arg(long, group = "launch")]
    window: bool,

    /// Open in the default browser for this launch.
    #[arg(long, group = "launch")]
    browser: bool,

    /// Ask again, ignoring a remembered startup choice.
    #[arg(long, group = "launch")]
    choose: bool,

    /// Use the same trusted database as the CLI.
    #[arg(long)]
    db: Option<PathBuf>,

    /// Print the private URL instead of opening the browser.
    #[arg(long, group = "launch")]
    no_browser: bool,

    /// Serve an isolated explorer over standard input and output.
    #[arg(long, requires_all = ["db", "label"], group = "launch")]
    embed: bool,

    /// Bind this embedded view to one existing index.
    #[arg(long, requires = "embed")]
    label: Option<String>,
}

/// Both transports render the same explorer without host-specific dependencies.
fn page(language: &str, theme: &str, is_embedded: bool) -> String {
    include_str!("index.html")
        .replace("__LANGUAGE__", language)
        .replace("__THEME__", theme)
        .replace("__HOST__", if is_embedded { "embedded" } else { "browser" })
        .replace(
            "<!--POLICY-->",
            if is_embedded { embed::POLICY } else { "" },
        )
        .replace("/*MESSAGES*/", include_str!("messages.json"))
        .replace("/*STYLE*/", include_str!("style.css"))
        .replace("/*APP*/", include_str!("app.js"))
        .replace("/*TRANSPORT*/", include_str!("transport.js"))
        .replace("/*EXPLORER*/", include_str!("explorer.js"))
        .replace("/*EVIDENCE*/", include_str!("evidence.js"))
        .replace("/*DIFFERENCE*/", include_str!("difference.js"))
        .replace("/*ACTIVITY*/", include_str!("activity.js"))
}

/// Verify host, origin and a secret never sent in a browser navigation request.
fn request(input: impl Read, host: &str, token: &str) -> Result<Option<Value>> {
    let mut reader = BufReader::new(input.take(MAX_BYTES));
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let is_page = line == "GET / HTTP/1.1\r\n";
    ensure!(is_page || line == "POST /api HTTP/1.1\r\n", "route");
    let mut headers = std::collections::HashMap::new();
    loop {
        line.clear();
        reader.read_line(&mut line)?;
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').context("invalid header")?;
        let key = name.to_ascii_lowercase();
        ensure!(
            headers.insert(key, value.trim().to_owned()).is_none(),
            "duplicate header"
        );
    }
    let header = |name: &str| headers.get(name).map(String::as_str).unwrap_or_default();
    ensure!(
        header("host") == host && !headers.contains_key("transfer-encoding"),
        "host"
    );
    if is_page {
        return Ok(None);
    }
    ensure!(
        header("origin") == format!("http://{host}") && header("x-ucg") == token,
        "session"
    );
    let length = header("content-length").parse::<usize>()?;
    ensure!(length <= MAX_BYTES as usize, "oversized request");
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

/// Each connection handles a single request. All assets are embedded in the binary.
fn serve(
    mut stream: TcpStream,
    host: &str,
    token: &str,
    session: &mut session::Session,
) -> Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let (status, mime, body) = match request(&stream, host, token) {
        Err(_) => ("403 Forbidden", "text/plain", String::new()),
        Ok(None) => (
            "200 OK",
            "text/html",
            page(session.language(), session.theme(), false),
        ),
        Ok(Some(command)) => {
            session.last = Instant::now();
            let value = session
                .handle(&command)
                .unwrap_or_else(|error| json!({"error":format!("{error:#}")}));
            ("200 OK", "application/json", value.to_string())
        }
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {mime}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; connect-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n{body}",
        body.len()
    )?;
    Ok(())
}

/// Bind only to IPv4 loopback and let Windows select an available port.
fn launch() -> Result<()> {
    let options = Options::try_parse()?;
    if options.embed {
        return embed::serve(
            options.db.context("missing database")?,
            options.label.context("missing label")?,
        );
    }
    let directory = PathBuf::from(std::env::var_os("USERPROFILE").context("USERPROFILE")?)
        .join(".unrealcodegraph");
    std::fs::create_dir_all(&directory)?;
    let mut session = session::Session::new(
        options
            .db
            .clone()
            .unwrap_or_else(|| directory.join("workspace.db")),
        directory.clone(),
    );
    let Some(mode) = window::choose(&options, &directory, session.language())? else {
        return Ok(());
    };
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let host = listener.local_addr()?.to_string();
    let token = native::token()?;
    let url = format!("http://{host}/#{token}");
    let window = match mode {
        "window" => window::start(&url, session.language(), session.theme())?,
        "url" => {
            println!("{url}");
            None
        }
        _ => {
            native::open(&url)?;
            None
        }
    };
    while session.active(window.is_none().then_some(IDLE)) {
        if window.as_ref().is_some_and(window::Host::finished) {
            session.stop_worker();
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                if let Err(error) = serve(stream, &host, &token, &mut session) {
                    eprintln!("Browser disconnected: {error}");
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Surface launch failures even without a terminal.
fn main() {
    if let Err(error) = launch() {
        if std::env::args_os().any(|argument| argument == "--embed") {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        let details = if error.to_string() == "missingEditor" {
            "Check your default browser. / 既定のブラウザーを確認してください。".to_owned()
        } else {
            format!("{error:#}")
        };
        native::error(&format!(
            "Could not start UnrealCodeGraph.\nUnrealCodeGraph を起動できませんでした。\n\n{details}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every static control and literal browser message needs matching bilingual parameters.
    #[test]
    fn checks_browser_translations() -> Result<()> {
        let catalog: Value = serde_json::from_str(include_str!("messages.json"))?;
        let parameters = regex::Regex::new(r"\{\w+\}")?;
        for (key, pair) in catalog.as_object().context("message catalog")? {
            let placeholders = |locale: &str| {
                let text = pair[locale].as_str().expect("missing translation");
                assert!(!text.trim().is_empty(), "{key} {locale}");
                let mut names = parameters
                    .find_iter(text)
                    .map(|item| item.as_str().to_owned())
                    .collect::<Vec<_>>();
                names.sort();
                names
            };
            assert_eq!(placeholders("en"), placeholders("ja"), "{key}");
        }
        let keys = regex::Regex::new(r#"(?:data-(?:text|placeholder|aria)=|\bt\()"(\w+)""#)?;
        for source in [
            include_str!("index.html"),
            include_str!("app.js"),
            include_str!("transport.js"),
            include_str!("explorer.js"),
            include_str!("evidence.js"),
            include_str!("difference.js"),
        ] {
            for key in keys.captures_iter(source) {
                assert!(catalog.get(&key[1]).is_some(), "missing {}", &key[1]);
            }
        }
        Ok(())
    }

    /// A foreign site must not be able to use the local command endpoint.
    #[test]
    fn rejects_cross_origin_wrong_token_and_foreign_host() {
        let valid = "POST /api HTTP/1.1\r\nHost: 127.0.0.1:42\r\nOrigin: http://127.0.0.1:42\r\nX-Ucg: secret\r\nContent-Length: 2\r\n\r\n{}";
        let parse = |input: &str| request(input.as_bytes(), "127.0.0.1:42", "secret");
        assert!(parse(valid).unwrap().is_some());
        for changed in [
            valid.replace("secret", "other"),
            valid.replace("http://127", "http://128"),
            valid.replace("Host: 127", "Host: 128"),
            valid.replace("2\r\n\r\n", "9999999\r\n\r\n"),
        ] {
            assert!(parse(&changed).is_err());
        }
    }
}
