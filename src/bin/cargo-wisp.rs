//! `cargo wisp`: starts a new app, and puts an app on a web page.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const HELP: &str = "\
cargo wisp new NAME               a new app in the folder NAME
cargo wisp web [CARGO OPTIONS]    build the app for the web and serve it here
                                  (--example, --bin, -p and --features work as in cargo build)
    --out FOLDER                  write the page there instead of serving it
    --port N                      serve at this port (default 8080)

A `web` folder beside Cargo.toml replaces or adds to the files of the page.
";

/// The page around a program: what `cargo wisp web` puts beside `app.wasm`.
const PAGE: &[(&str, &[u8])] = &[
    ("page.js", include_bytes!("../../web/page.js")),
    ("wisp.js", include_bytes!("../../web/wisp.js")),
    ("wasi.js", include_bytes!("../../web/wasi.js")),
    ("Inter-Regular.ttf", include_bytes!("../../fonts/Inter-Regular.ttf")),
    ("Inter-Medium.ttf", include_bytes!("../../fonts/Inter-Medium.ttf")),
    ("Inter-SemiBold.ttf", include_bytes!("../../fonts/Inter-SemiBold.ttf")),
    ("Inter-Bold.ttf", include_bytes!("../../fonts/Inter-Bold.ttf")),
    ("NotoSansMono-Regular.ttf", include_bytes!("../../fonts/NotoSansMono-Regular.ttf")),
    ("LICENSE-fonts.txt", include_bytes!("../../fonts/LICENSE.txt")),
];

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // Cargo passes its own name for the command first.
    if args.first().is_some_and(|a| a == "wisp") {
        args.remove(0);
    }
    let done = match args.first().map(String::as_str) {
        Some("new") if args.len() == 2 => new(&args[1]),
        Some("web") => web(args.split_off(1)),
        Some("--version" | "-V") => {
            println!("cargo-wisp {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => {
            print!("{HELP}");
            Ok(())
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cargo wisp: {e}");
            ExitCode::FAILURE
        }
    }
}

fn failed(what: impl Into<String>) -> io::Error {
    io::Error::other(what.into())
}

fn new(path: &str) -> io::Result<()> {
    let dir = Path::new(path);
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let good = name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !good {
        return Err(failed(format!("`{name}` cannot be a package name: use letters, digits, - and _, beginning with a letter")));
    }
    if dir.exists() {
        return Err(failed(format!("{} already exists", dir.display())));
    }
    let fill = |text: &str| text.replace("{name}", name).replace("{wisp}", env!("CARGO_PKG_VERSION"));
    let files = [
        ("Cargo.toml", fill(include_str!("../../template/Cargo.toml.in"))),
        ("src/main.rs", include_str!("../../template/src/main.rs").into()),
        (".github/workflows/build.yml", fill(include_str!("../../template/.github/workflows/build.yml"))),
        (".gitignore", "/target\n".into()),
    ];
    for (file, text) in files {
        let to = dir.join(file);
        std::fs::create_dir_all(to.parent().unwrap_or(dir))?;
        std::fs::write(to, text)?;
    }
    println!("Made {path}. Run it:\n\n    cd {path}\n    cargo run\n\nIn a browser:\n\n    cargo wisp web");
    Ok(())
}

fn web(args: Vec<String>) -> io::Result<()> {
    let (mut out, mut port, mut build) = (None, 8080u16, Vec::new());
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(|| failed(format!("{a} needs a value")));
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(value()?)),
            "--port" => port = value()?.parse().map_err(|_| failed("--port needs a number"))?,
            _ => build.push(a),
        }
    }
    let program = compile(&build)?;
    let name = program.file_stem().and_then(|n| n.to_str()).unwrap_or("app").to_string();
    let serve_it = out.is_none();
    let out = out.unwrap_or_else(|| program.with_file_name(format!("{name}-web")));
    std::fs::create_dir_all(&out)?;
    for (file, bytes) in PAGE {
        std::fs::write(out.join(file), bytes)?;
    }
    std::fs::write(out.join("index.html"), include_str!("../../template/index.html").replace("{name}", &name))?;
    std::fs::copy(&program, out.join("app.wasm"))?;
    copy_into(Path::new("web"), &out)?;
    if !serve_it {
        println!("Wrote {}. Any web server can serve it.", out.display());
        return Ok(());
    }
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    println!("Serving {} at http://localhost:{port} (Ctrl+C stops it)", out.display());
    for s in listener.incoming().flatten() {
        let out = out.clone();
        std::thread::spawn(move || answer(s, &out));
    }
    Ok(())
}

/// Builds the package here for the web and finds the program.
fn compile(options: &[String]) -> io::Result<PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.args(["build", "--release", "--target", "wasm32-wasip1", "--message-format", "json-render-diagnostics"]);
    // Panic messages name source files. The page is for everyone; the name
    // of your home folder is not.
    if let Some(home) = std::env::home_dir().as_deref().and_then(Path::to_str) {
        command.arg("--config").arg(format!("target.wasm32-wasip1.rustflags=['--remap-path-prefix={home}=~']"));
    }
    let mut child = command
        .args(options)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut programs = Vec::new();
    for line in BufReader::new(child.stdout.take().expect("it is piped")).lines() {
        programs.extend(executable(&line?));
    }
    if !child.wait()?.success() {
        return Err(failed("the build failed. If the target is missing, this adds it: rustup target add wasm32-wasip1"));
    }
    match programs.len() {
        1 => Ok(programs.remove(0)),
        0 => Err(failed("there is no program here to build")),
        _ => Err(failed("there are several programs here: choose one with --bin or --example")),
    }
}

/// The program a line of cargo's messages says it built.
fn executable(line: &str) -> Option<PathBuf> {
    let from = line.split_once("\"executable\":\"")?.1;
    let mut path = String::new();
    let mut chars = from.chars();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => path.push(chars.next()?),
            c => path.push(c),
        }
    }
    path.ends_with(".wasm").then(|| path.into())
}

fn copy_into(from: &Path, to: &Path) -> io::Result<()> {
    let Ok(dir) = std::fs::read_dir(from) else { return Ok(()) };
    std::fs::create_dir_all(to)?;
    for e in dir {
        let e = e?;
        let to = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_into(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), to)?;
        }
    }
    Ok(())
}

fn answer(mut s: TcpStream, root: &Path) -> io::Result<()> {
    let mut head = Vec::new();
    let mut buf = [0u8; 4096];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 65536 {
        match s.read(&mut buf)? {
            0 => return Ok(()),
            n => head.extend_from_slice(&buf[..n]),
        }
    }
    let head = String::from_utf8_lossy(&head);
    let path = head.split(' ').nth(1).unwrap_or("/").split('?').next().unwrap_or("/").trim_start_matches('/');
    let path = if path.is_empty() || path.ends_with('/') { format!("{path}index.html") } else { path.to_string() };
    let kind = match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript",
        "css" => "text/css",
        "wasm" => "application/wasm",
        "ttf" => "font/ttf",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        _ => "application/octet-stream",
    };
    // Nothing outside the page's folder.
    let inside = path.split(['/', '\\']).all(|p| p != ".." && !p.contains(':'));
    let (status, body) = match std::fs::read(root.join(&path)) {
        Ok(b) if inside => ("200 OK", b),
        _ => ("404 Not Found", b"not found".to_vec()),
    };
    write!(s, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len())?;
    s.write_all(&body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_program_in_cargos_messages() {
        assert_eq!(executable(r#"{"reason":"compiler-artifact","executable":"C:\\a b\\x.wasm","fresh":false}"#), Some("C:\\a b\\x.wasm".into()));
        assert_eq!(executable(r#"{"reason":"compiler-artifact","executable":null}"#), None);
    }
}
