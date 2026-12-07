//! D-Bus client against a private `dbus-daemon` (skipped when the daemon is
//! not installed). Two connections: one owns a name and echoes calls back,
//! the other calls it and waits for a signal.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;
use wisp::dbus::{Connection, Kind, Message, Value};

const T: Duration = Duration::from_secs(5);

#[test]
fn echo_service_and_signal_on_private_bus() {
    let Ok(mut daemon) = Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        eprintln!("dbus-daemon not installed; skipping");
        return;
    };
    let mut addr = String::new();
    BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut addr).unwrap();
    let addr = addr.trim().to_string();

    let mut server = Connection::open(&addr).unwrap();
    assert!(server.unique_name.starts_with(':'));
    let bus = |m: &str, body| Message::call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", m, body);
    let r = server.call(bus("RequestName", vec![Value::str("org.wisp.Echo"), Value::U32(4)]), T).unwrap();
    assert_eq!(r.body, vec![Value::U32(1)]); // primary owner

    let handle = std::thread::spawn(move || {
        loop {
            let m = server.recv(T).unwrap().expect("no call arrived");
            if m.kind == Kind::Call && m.member.as_deref() == Some("Echo") {
                server.send(&Message::reply_to(&m, m.body.clone())).unwrap();
                server.send(&Message::signal("/echo", "org.wisp.Echo", "Done", vec![Value::str("bye")])).unwrap();
                return;
            }
        }
    });

    let mut client = Connection::open(&addr).unwrap();
    client.add_match("type='signal',path='/echo'").unwrap();
    let body = vec![
        Value::str("ünïcode"),
        Value::Bool(true),
        Value::I16(-3),
        Value::U64(u64::MAX),
        Value::F64(-2.5),
        Value::Path("/a/b".into()),
        Value::Array("as".into(), vec![Value::Array("s".into(), vec![Value::str("x")]), Value::Array("s".into(), vec![])]),
        Value::dict_sv(vec![("k", Value::U32(9)), ("nested", Value::dict_sv(vec![("deep", Value::Byte(7))]))]),
        Value::Struct(vec![Value::Byte(1), Value::Array("(us)".into(), vec![Value::Struct(vec![Value::U32(0), Value::str("*.png")])])]),
    ];
    let r = client.call(Message::call("org.wisp.Echo", "/echo", "org.wisp.Echo", "Echo", body.clone()), T).unwrap();
    assert_eq!(r.body, body);
    let sig = client.wait_signal("/echo", "Done", T).unwrap().expect("signal");
    assert_eq!(sig.body, vec![Value::str("bye")]);
    handle.join().unwrap();

    // Errors come back as Err with the D-Bus error name.
    let e = client.call(Message::call("org.wisp.Nobody", "/", "org.x", "M", vec![]), T).unwrap_err();
    assert!(e.to_string().contains("ServiceUnknown"), "{e}");

    let _ = daemon.kill();
    let _ = daemon.wait();
}

/// The portal file-chooser flow against a fake portal: request path from
/// `handle_token`, signal subscription, `Response` decoding, URI → path.
#[test]
fn file_dialog_through_fake_portal() {
    let Ok(mut daemon) = Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        eprintln!("dbus-daemon not installed; skipping");
        return;
    };
    let mut addr = String::new();
    BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut addr).unwrap();
    let addr = addr.trim().to_string();

    let mut portal = Connection::open(&addr).unwrap();
    let take = Message::call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName", vec![Value::str("org.freedesktop.portal.Desktop"), Value::U32(4)]);
    portal.call(take, T).unwrap();
    let fake = std::thread::spawn(move || {
        loop {
            let m = portal.recv(T).unwrap().expect("no request");
            if m.member.as_deref() != Some("OpenFile") {
                continue;
            }
            assert_eq!(m.body[1].as_str(), Some("Pick one"));
            let opts = &m.body[2];
            assert_eq!(opts.get("multiple"), Some(&Value::Bool(true)));
            let token = opts.get("handle_token").and_then(|v| v.as_str()).unwrap().to_string();
            let sender = m.sender.clone().unwrap().trim_start_matches(':').replace('.', "_");
            let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
            portal.send(&Message::reply_to(&m, vec![Value::Path(path.clone())])).unwrap();
            let uris = Value::Array("s".into(), vec![Value::str("file:///tmp/a%20b.png"), Value::str("file:///tmp/c.txt")]);
            let resp = Message::signal(&path, "org.freedesktop.portal.Request", "Response", vec![Value::U32(0), Value::dict_sv(vec![("uris", uris)])]);
            portal.send(&resp).unwrap();
            return;
        }
    });
    let mut c = Connection::open(&addr).unwrap();
    let picked = wisp::desktop::FileDialog::new().title("Pick one").filter("Images", &["*.png"]).multiple(true).open_on(&mut c).unwrap();
    assert_eq!(picked, vec![std::path::PathBuf::from("/tmp/a b.png"), std::path::PathBuf::from("/tmp/c.txt")]);
    fake.join().unwrap();
    let _ = daemon.kill();
    let _ = daemon.wait();
}

/// Read-only calls to the real session's services (run with `--ignored`
/// inside a desktop session). Shows nothing on screen.
#[test]
#[ignore]
fn real_session_services_answer() {
    let mut c = Connection::session().unwrap();
    let info = c
        .call(Message::call("org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "GetServerInformation", vec![]), T)
        .unwrap();
    println!("notification server: {:?}", info.body);
    assert_eq!(info.body.len(), 4);
    let get = Message::call(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.DBus.Properties",
        "Get",
        vec![Value::str("org.freedesktop.portal.FileChooser"), Value::str("version")],
    );
    let v = c.call(get, T).unwrap();
    println!("file chooser portal version: {:?}", v.body);
    assert!(v.body[0].as_u32().is_some());
}
