#![cfg(target_os = "linux")]

use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

struct Server(Child, String);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(root: &Sandbox) -> Server {
    let child = Command::new(env!("CARGO_BIN_EXE_wex-sp-parity"))
        .arg(&root.0)
        .args(["serve", "0"])
        .stdout(Stdio::piped())
        .spawn().unwrap();
    let mut server = Server(child, String::new());
    let mut line = String::new();
    BufReader::new(server.0.stdout.take().unwrap()).read_line(&mut line).unwrap();
    server.1 = line.trim().strip_prefix("listening http://").unwrap().to_owned();
    assert!(server.1.starts_with("127.0.0.1:"));
    server
}

fn request(server: &Server, method: &str, path: &str, host: &str, headers: &str, body: &str) -> (u16, Value) {
    let mut socket = TcpStream::connect(&server.1).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(socket, "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}", body.len()).unwrap();
    let mut raw = String::new();
    socket.read_to_string(&mut raw).unwrap();
    let (head, data) = raw.split_once("\r\n\r\n").unwrap();
    let code = head.split_ascii_whitespace().nth(1).unwrap().parse().unwrap();
    (code, serde_json::from_str(data).unwrap_or(Value::Null))
}

#[test]
fn loopback_api_keeps_existing_durable_semantics() {
    let root = Sandbox(std::env::temp_dir().join(format!("wex-http-test-{}", std::process::id())));
    fs::create_dir(&root.0).unwrap();
    let submit = "X-Wex-Local: 1\r\nContent-Type: application/json\r\n";
    let write = "X-Wex-Local: 1\r\n";
    let route = "/v1/tasks/sample";
    let result = "/v1/tasks/sample/result";
    let run = "/v1/tasks/sample/run";
    let server = start(&root);
    let host = &server.1;

    assert_eq!(request(&server, "GET", route, "wrong.test", "", "").0, 403);
    assert_eq!(request(&server, "GET", route, host, "Origin: https://example.test\r\n", "").0, 403);
    assert_eq!(request(&server, "PUT", route, host, "Content-Type: application/json\r\n", "{\"seed\":11}").0, 403);
    assert_eq!(request(&server, "GET", route, host, "", "").0, 404);
    assert_eq!(request(&server, "PUT", "/v1/tasks/BAD", host, submit, "{\"seed\":11}").0, 400);
    let first = request(&server, "PUT", route, host, submit, "{\"seed\":11}");
    assert_eq!(first.0, 200);
    assert_eq!(first.1["status"], "pending");
    assert_eq!(request(&server, "PUT", route, host, submit, "{\"seed\":11}"), first);
    assert_eq!(request(&server, "PUT", route, host, submit, "{\"seed\":12}").0, 409);
    assert_eq!(request(&server, "GET", result, host, "", "").0, 409);
    assert_eq!(request(&server, "GET", run, host, "", "").0, 405);
    assert_eq!(request(&server, "POST", run, host, write, "").1["status"], "completed");
    let expected = request(&server, "GET", result, host, "", "");
    assert_eq!(expected.0, 200);
    assert_eq!(expected.1["result"]["round"], 6);
    assert_eq!(expected.1["result"]["output"], 0.07504692277871072);

    // Restart the process and re-read the same completed record.
    drop(server);
    let server = start(&root);
    let host = &server.1;
    assert_eq!(request(&server, "GET", result, host, "", ""), expected);
    assert_eq!(request(&server, "POST", run, host, write, "").0, 409);
    assert_eq!(request(&server, "PUT", route, host, submit, "{\"seed\":11}").1["status"], "completed");

    // An unwritable temporary record must surface as an error, not a successful receipt.
    fs::create_dir(root.0.join(".task-write.tmp")).unwrap();
    assert_eq!(request(&server, "PUT", "/v1/tasks/no-save", host, submit, "{\"seed\":11}").0, 500);
    assert_eq!(request(&server, "GET", "/v1/tasks/no-save", host, "", "").0, 404);
}
