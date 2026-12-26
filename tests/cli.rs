//! The built program, run the way the installer and scripts run it: `--once`, `--version`,
//! and bad arguments.

#[path = "../src/testkit.rs"]
mod testkit;

use std::io::Write;
use std::process::{Command, Stdio};
use testkit::{FakeQbit, Style, TempDir};

const EXE: &str = env!("CARGO_BIN_EXE_port-sync");

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(EXE).args(args).output().expect("run port-sync");
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// The password file the installer writes: DPAPI on Windows (via Windows PowerShell, as
/// install.ps1 does it), plain text elsewhere.
fn write_password(t: &TempDir, plain: &str) {
    let file = t.state().join("qbit-pass.txt");
    if cfg!(windows) {
        let cmd = format!(
            "ConvertTo-SecureString '{}' -AsPlainText -Force | ConvertFrom-SecureString | Set-Content -LiteralPath '{}'",
            plain,
            file.display()
        );
        // A PowerShell 7 host may export its own modules to Windows PowerShell
        // 5.1. Let the child resolve its built-in security module itself.
        let ok = Command::new("powershell.exe")
            .env_remove("PSModulePath")
            .args(["-NoProfile", "-NonInteractive", "-Command", &cmd])
            .status()
            .unwrap();
        assert!(ok.success());
    } else {
        std::fs::write(file, plain).unwrap();
    }
}

fn once(t: &TempDir, url: &str) -> (i32, String, String) {
    let logs = t.logs().display().to_string();
    let state = t.state().display().to_string();
    run(&["--once", "--qbit-url", url, "--proton-logs", &logs, "--state-dir", &state, "--adapter", ""])
}

#[test]
fn version() {
    let want = format!("port-sync {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(run(&["--version"]).1.replace('\r', ""), want);
    assert_eq!(run(&["-Version"]).1.replace('\r', ""), want, "the 2.x spelling");
}

#[test]
fn help_and_bad_arguments() {
    let (code, out, _) = run(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("--once"));
    assert!(out.contains("status window"));
    assert!(out.contains("--mcp"), "{}", out);
    let (code, _, err) = run(&["--bogus"]);
    assert_eq!(code, 2);
    assert!(err.starts_with("[x] "));
    assert!(err.contains("unknown option: --bogus"), "{}", err);
}

#[test]
fn once_exits_1_with_nothing_to_sync() {
    let t = TempDir::new("cli1");
    std::fs::write(t.logs().join("client-logs.txt"), "Status updated to Disconnected\r\n").unwrap();
    let (code, out, _) = once(&t, "http://127.0.0.1:1");
    assert_eq!(code, 1);
    assert!(out.contains(&format!("[port-sync] port-sync {} watching {}", env!("CARGO_PKG_VERSION"), t.logs().display())), "{}", out);
    assert!(out.contains("[i] Waiting"));
    assert!(out.contains("[port-sync] no forwarded port in the Proton VPN log yet - waiting"), "{}", out);
}

#[test]
fn once_syncs_and_exits_0() {
    let q = FakeQbit::start("cli-pass", 49160, Style::V4);
    let t = TempDir::new("cli2");
    write_password(&t, "cli-pass");
    std::fs::write(t.logs().join("client-logs.txt"), "Port pair 48213->48213\r\n").unwrap();
    let (code, out, err) = once(&t, &q.url);
    assert_eq!(code, 0, "{}{}", out, err);
    assert!(out.contains("[ok] In sync on port 48213"));
    assert!(out.contains("[port-sync] listening port updated: 49160 -> 48213"), "{}", out);
    let log = std::fs::read_to_string(t.state().join("sync.log")).unwrap();
    assert_eq!(log.lines().count(), 2, "{}", log);
    assert!(log.ends_with("listening port updated: 49160 -> 48213\r\n"));
    assert_eq!(q.state.lock().unwrap().listen_port, 48213);

    // Again: already correct, still 0.
    let (code, out, _) = once(&t, &q.url);
    assert_eq!(code, 0);
    assert!(out.contains("listening port already correct: 48213"), "{}", out);
}

#[test]
fn once_exits_1_when_the_login_is_rejected() {
    let q = FakeQbit::start("right", 49160, Style::V5);
    let t = TempDir::new("cli3");
    write_password(&t, "wrong");
    std::fs::write(t.logs().join("client-logs.txt"), "Port pair 48213->48213\r\n").unwrap();
    let (code, out, _) = once(&t, &q.url);
    assert_eq!(code, 1);
    assert!(out.contains("[x] Sync failed"));
    assert!(out.contains("Web UI login rejected"), "{}", out);
    // Run by hand or by a script, it tries again whatever was refused before.
    q.state.lock().unwrap().password = "wrong".into();
    let (code, out, _) = once(&t, &q.url);
    assert_eq!(code, 0, "{}", out);
}

#[test]
fn mcp_over_pipes() {
    let t = TempDir::new("cli-mcp");
    std::fs::write(t.state().join("config.json"), "{\"mcp\": false}").unwrap();
    let state = t.state().display().to_string();
    let mut child = Command::new(EXE)
        .args(["--mcp", "--state-dir", &state])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run port-sync --mcp");
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}"#,
        "",
        "{bad",
    ];
    child.stdin.take().unwrap().write_all((input.join("\r\n") + "\r\n").as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap().replace('\r', "");
    let replies: Vec<serde_json::Value> =
        stdout.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|_| panic!("not JSON on stdout: {:?}", l))).collect();
    assert_eq!(replies.len(), 4, "{}", stdout);
    for r in &replies {
        assert_eq!(r["jsonrpc"], "2.0", "{}", r);
    }
    let ids: Vec<&serde_json::Value> = replies.iter().map(|r| &r["id"]).collect();
    assert_eq!(ids, [&serde_json::json!(1), &serde_json::json!(2), &serde_json::json!(3), &serde_json::Value::Null]);
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "port-sync");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 10);
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(
        replies[2]["result"]["content"][0]["text"],
        "AI access is off in Port Sync. Turn it on in the status window or the tray menu."
    );
    assert_eq!(replies[3]["error"]["code"], -32700);
}
