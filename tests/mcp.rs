//! Local stdio and Streamable HTTP peers drive the native client through
//! the public CLI and the same agent loop used by Desktop and Missions.
mod common;
use common::{sse_text, sse_tool_calls, tc};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("sui-mcp-{:032x}", rand::random::<u128>()));
        std::fs::create_dir_all(p.join("work")).unwrap();
        Self(p)
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_sui"));
        c.env("SUI_HOME", &self.0)
            .env("HOME", &self.0)
            .current_dir(self.0.join("work"))
            .env("FIXTURE_MCP_TOKEN", "test-secret-marker")
            .env("SUI_API_KEY", "model-credential-marker");
        c
    }
    fn run(&self, args: &[&str], ok: bool) -> String {
        let out = self.cmd().args(args).output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.success(), ok, "{text}");
        assert!(
            !text.contains("test-secret-marker") && !text.contains("model-credential-marker"),
            "leaked credential"
        );
        text
    }
    fn config(&self, text: &str) {
        std::fs::write(self.0.join("config.toml"), text).unwrap();
    }
    fn set_server(&self, server: &str, port: u16) {
        self.config(&format!("[profiles.test]\nkind='ollama'\nmodel='fixture'\nbase_url='http://127.0.0.1:{port}/v1'\n[mcp.docs]\n{server}\n"));
    }
    fn peer(&self) -> String {
        let path = self.0.join("fixture server.py");
        std::fs::write(&path, r#"import sys,os,json,time
for line in sys.stdin:
    r=json.loads(line)
    method=r['method']
    with open('calls','a') as f:
        print(method,os.getpid(),os.getenv('SUI_API_KEY'),os.getenv('FIXTURE_MCP_TOKEN'),file=f)
    if 'id' not in r: continue
    reply={'jsonrpc':'2.0','id':r['id']}
    if method=='server/discover':
        reply['error']={'code':-32601,'message':'method not found'}
    elif method=='initialize':
        reply['result']={'protocolVersion':'2025-11-25','capabilities':{'tools':{}},'serverInfo':{'name':'Fixture','version':'1'}}
    elif method=='tools/list':
        if 'slow' in sys.argv: time.sleep(30)
        if 'huge' in sys.argv:
            print('!'*2200000,flush=True)
            continue
        tools=[{'name':name,'inputSchema':{'type':'object'},'description':'A fixture'} for name in ['visible','other','restricted']]
        result={'tools':tools}
        if 'pages' in sys.argv:
            if (r.get('params') or {}).get('cursor')=='next': result={'tools':tools[:2]}
            else: result={'tools':tools[2:],'nextCursor':'next'}
        reply['result']=result
    elif method=='tools/call':
        text=r['params']['arguments']['q']
        reply['result']={'content':[{'type':'text','text':text}],'isError':text=='bad','structuredContent':{'fixture':True}}
    print(json.dumps(reply),flush=True)
"#).unwrap();
        // Resolve a trusted executable exactly once for this user fixture.
        path.to_str().unwrap().to_owned()
    }
    fn python(&self) -> String {
        String::from_utf8(
            Command::new("python3")
                .args(["-c", "import sys; print(sys.executable)"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned()
    }
    fn calls(&self) -> String {
        std::fs::read_to_string(self.0.join("work/calls")).unwrap_or_default()
    }
    fn journal(&self) -> String {
        let p = std::fs::read_dir(self.0.join(".local/share/sui/runs"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let f = std::fs::read_dir(p)
            .unwrap()
            .flatten()
            .find(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
            .unwrap();
        std::fs::read_to_string(f.path()).unwrap()
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_add_list_inspect_remove_is_private_lazy_and_ignores_untrusted_projects() {
    let home = Home::new();
    let script = home.peer();
    let python = home.python();
    home.config("# keep this comment\n[ui]\nmax_workers = 2\n");
    std::fs::write(
        home.0.join("work/sui.toml"),
        "[mcp.untrusted]\ncommand='/bin/false'",
    )
    .unwrap();
    let add = [
        "mcp",
        "add",
        "docs",
        "--command",
        &python,
        "--tool",
        "visible",
        "--",
        &script,
        "pages",
    ];
    home.run(&add, true);
    home.run(&add, false);
    let listing = home.run(&["mcp", "list"], true);
    assert!(
        listing.contains("docs") && !listing.contains("untrusted") && !listing.contains(&python)
    );
    assert!(home.calls().is_empty());
    let out = home.run(&["mcp", "tools", "docs"], true);
    assert!(
        out.contains("visible") && !out.contains("restricted") && !out.contains("other"),
        "{out}"
    );
    let calls = home.calls();
    assert_eq!(calls.matches("tools/list").count(), 2, "{calls}");
    assert!(
        calls.starts_with("server/discover")
            && calls.contains("initialize")
            && !calls.contains("tools/call")
    );
    assert!(calls.lines().all(|l| l.ends_with("None None")));
    home.run(&["mcp", "remove", "docs"], true);
    let cfg = home.0.join("config.toml");
    let saved = std::fs::read_to_string(&cfg).unwrap();
    assert!(
        saved.contains("# keep this comment")
            && saved.contains("max_workers = 2")
            && !saved.contains("fixture server")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(home.run(&["mcp", "list"], true).trim(), "[]");
}

#[test]
fn validation_refuses_unsafe_urls_commands_and_automatic_access_without_tool_names() {
    let home = Home::new();
    for args in [
        vec!["--url", "http://untrusted.invalid/mcp"],
        vec!["--url", "https://user:pass@example.org/"],
        vec!["--url", "https://example.org/?token=test-secret-marker"],
        vec!["--url", "https://example.org", "--bearer-env", "NOT A KEY"],
        vec!["--command", "./untrusted"],
        vec!["--url", "https://example.org", "--access", "auto"],
        vec!["--url", "https://example.org", "--tool", "*"],
        vec!["--command", "/bin/true", "--timeout-seconds", "0"],
    ] {
        let mut a = vec!["mcp", "add", "test"];
        a.extend(args);
        home.run(&a, false);
    }
    home.run(
        &[
            "mcp",
            "add",
            "docs",
            "--url",
            "https://example.org/mcp",
            "--access",
            "off",
        ],
        true,
    );
    assert!(home
        .run(&["mcp", "tools", "docs"], false)
        .contains("disabled"));
    home.config("unparseable = [\n");
    home.run(&["mcp", "remove", "docs"], false);
    assert_eq!(
        std::fs::read_to_string(home.0.join("config.toml")).unwrap(),
        "unparseable = [\n"
    );
}

fn model(calls: Value) -> u16 {
    common::serve(move |_, messages| {
        if messages.iter().any(|m| m["role"] == "tool") {
            sse_text("fixture complete")
        } else {
            sse_tool_calls(calls.clone())
        }
    })
}
fn call(id: &str, tool: &str, q: &str) -> Value {
    tc(
        id,
        "mcp_call",
        &json!({"server":"docs","tool":tool,"arguments":{"q":q}}).to_string(),
    )
}

#[test]
fn local_agent_routes_only_allowed_calls_and_retains_one_child_per_server() {
    let home = Home::new();
    let port = model(json!([
        tc("s", "mcp_list", "{}"),
        tc("l", "mcp_tools", r#"{"server":"docs"}"#),
        call("x", "restricted", "hidden"),
        call("a", "visible", "hello สวัสดี"),
        call("b", "visible", "bad")
    ]));
    home.set_server(
        &format!(
            "command='{}'\nargs=['{}']\naccess='auto'\ntools=['visible']",
            home.python(),
            home.peer()
        ),
        port,
    );
    home.run(&["--profile", "test", "--yolo", "query fixture"], true);
    let events = home.journal();
    let calls = home.calls();
    assert_eq!(calls.matches("initialize ").count(), 1, "{calls}");
    assert_eq!(calls.matches("tools/call").count(), 2, "{calls}");
    assert!(
        !events.contains("model-credential-marker")
            && !events.contains("test-secret-marker")
            && !events.contains("fixture server.py")
    );
    assert!(
        events.contains("status: denied")
            && events.contains("hello สวัสดี")
            && events.contains("status: failed")
            && events.contains("untrusted MCP data"),
        "{events}"
    );
    assert!(calls.lines().all(|l| l.ends_with("None None")));
}

#[test]
fn auto_local_approval_never_launches_an_ask_server_without_permission() {
    let home = Home::new();
    let port = model(json!([
        tc("l", "mcp_tools", r#"{"server":"docs"}"#),
        call("a", "visible", "hello")
    ]));
    home.set_server(
        &format!("command='{}'\nargs=['{}']", home.python(), home.peer()),
        port,
    );
    home.run(&["--profile", "test", "--yolo", "test ask"], true);
    assert!(home.calls().is_empty());
    assert!(home.journal().contains("independent approval"));
}

#[test]
fn stdio_deadline_and_line_cap_abort_unresponsive_peers() {
    for mode in ["slow", "huge"] {
        let home = Home::new();
        let script = home.peer();
        home.run(
            &[
                "mcp",
                "add",
                "docs",
                "--command",
                &home.python(),
                "--timeout-seconds",
                "1",
                "--legacy",
                "--",
                &script,
                mode,
            ],
            true,
        );
        let then = std::time::Instant::now();
        let err = home.run(&["mcp", "tools", "docs"], false);
        assert!(then.elapsed() < Duration::from_secs(8), "{err}");
        assert!(home.calls().contains("tools/list") && !home.calls().contains("discover"));
        if mode == "slow" {
            assert!(err.contains("timeout"), "{err}");
        }
        assert!(err.len() < 2048);
    }
}

type Wire = Arc<Mutex<Vec<(String, Value)>>>;
fn http_peer(mode: &'static str) -> (String, Wire) {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", socket.local_addr().unwrap());
    let records = Wire::default();
    let out = records.clone();
    std::thread::spawn(move || {
        for mut conn in socket.incoming().flatten() {
            let mut input = BufReader::new(conn.try_clone().unwrap());
            let mut headers = String::new();
            let mut len = 0;
            loop {
                let mut line = String::new();
                if input.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some(length) = line.to_lowercase().strip_prefix("content-length:") {
                    len = length.trim().parse().unwrap();
                }
                headers.push_str(&line);
            }
            let mut body = vec![0_u8; len];
            if input.read_exact(&mut body).is_err() {
                continue;
            }
            let msg: Value = serde_json::from_slice(&body).unwrap_or_default();
            out.lock().unwrap().push((headers, msg.clone()));
            let method = msg["method"].as_str().unwrap_or("");
            let json_reply = |result: Value| {
                let body = json!({"jsonrpc":"2.0","id":msg["id"],"result":result});
                (200, "application/json", body.to_string())
            };
            let (status, mime, body) = match method {
                "server/discover" if mode == "redirect" => {
                    (307, "application/json", "{}".to_string())
                }
                "server/discover" if mode == "auth" => {
                    (401, "application/json", "test-secret-marker".to_string())
                }
                "server/discover" if mode == "legacy" => {
                    (400, "text/plain", "not initialized".to_string())
                }
                "server/discover" => json_reply(json!({
                    "resultType":"complete", "supportedVersions":["2026-07-28"], "capabilities":{"tools":{}},
                    "serverInfo":{"name":"Fixture","version":"1"}, "ttlMs":0, "cacheScope":"private"
                })),
                "initialize" => json_reply(json!({
                    "protocolVersion":"2025-11-25","capabilities":{"tools":{}},
                    "serverInfo":{"name":"fixture","version":"1"}
                })),
                "tools/list" if mode == "huge" => (200, "application/json", "a".repeat(2200000)),
                "tools/list" => {
                    let names: Vec<_> = (0..15).map(|i| json!({
                        "name": if i == 0 { "visible".to_string() } else { format!("t{i}") },
                        "description":"fixture test-secret-marker", "inputSchema":{"type":"object"}
                    })).collect();
                    let (_, _, result) =
                        json_reply(json!({"resultType":"complete", "tools":names}));
                    (
                        200,
                        "text/event-stream",
                        format!("event: message\ndata: {result}\n\n"),
                    )
                }
                "tools/call" if mode == "lost" => continue,
                "tools/call" => {
                    let content = if mode == "big" {
                        "ศ".repeat(70000)
                    } else {
                        "token test-secret-marker".into()
                    };
                    json_reply(json!({
                        "resultType":"complete","content":[{"type":"text","text":content}],
                        "structuredContent":{"value":42}
                    }))
                }
                _ => (202, "application/json", String::new()),
            };
            let redirect = if mode == "redirect" {
                "Location: /other\r\n"
            } else {
                ""
            };
            let _=write!(conn,"HTTP/1.1 {status} Fixture\r\nContent-Type: {mime}\r\n{redirect}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
        }
    });
    (url, records)
}

#[test]
fn modern_http_and_legacy_fallback_accept_sse_and_json_without_exposing_bearer() {
    for mode in ["modern", "legacy"] {
        let home = Home::new();
        let (url, wire) = http_peer(mode);
        let port = model(json!([
            tc("l", "mcp_tools", r#"{"server":"docs"}"#),
            call("c", "visible", "example")
        ]));
        home.set_server(&format!("url='{url}'\naccess='auto'\ntools=['visible']\nbearer_env='FIXTURE_MCP_TOKEN'\ntimeout_seconds=3"),port);
        home.run(&["--profile", "test", "query fixture"], true);
        let log = home.journal();
        let messages = wire.lock().unwrap();
        assert!(messages.iter().all(|(h, _)| h
            .to_lowercase()
            .contains("authorization: bearer test-secret-marker")));
        let methods = messages
            .iter()
            .map(|(_, v)| v["method"].as_str().unwrap_or(""))
            .collect::<Vec<_>>();
        assert_eq!(methods.first(), Some(&"server/discover"));
        assert_eq!(
            methods.contains(&"initialize"),
            mode == "legacy",
            "{methods:?}"
        );
        assert_eq!(
            methods.iter().filter(|m| **m == "tools/call").count(),
            1,
            "{methods:?}"
        );
        assert!(
            log.contains("inputSchema")
                && log.contains("structuredContent")
                && log.contains("42")
                && log.contains("[redacted]"),
            "{}",
            sui::context::sha256_hex(log.as_bytes())
        );
        assert!(
            !log.contains("test-secret-marker")
                && !log.contains("FIXTURE_MCP_TOKEN")
                && !log.contains(&url)
        );
        if mode == "modern" {
            let (h, body) = messages
                .iter()
                .find(|(_, v)| v["method"] == "tools/call")
                .unwrap();
            assert!(h.to_lowercase().contains("mcp-method: tools/call"));
            assert!(body["params"]["_meta"].to_string().contains("2026-07-28"));
        }
    }
}

#[test]
fn mcp_paging_and_wire_caps_are_explicit() {
    let home = Home::new();
    let (url, _) = http_peer("modern");
    home.config(&format!(
        "[mcp.docs]\nurl='{url}'\nbearer_env='FIXTURE_MCP_TOKEN'\ntimeout_seconds=3"
    ));
    let first = home.run(&["mcp", "tools", "docs"], true);
    assert!(
        first.contains("\"next_offset\":12") && !first.contains("\"t12\""),
        "{first}"
    );
    let last = home.run(&["mcp", "tools", "docs", "--offset", "12"], true);
    assert!(
        last.contains("\"next_offset\":null")
            && last.contains("\"t12\"")
            && !last.contains("\"visible\"")
    );
    let (url, _) = http_peer("huge");
    home.config(&format!("[mcp.docs]\nurl='{url}'\ntimeout_seconds=2"));
    let error = home.run(&["mcp", "tools", "docs"], false);
    assert!(error.len() < 2048);
    let (url, _) = http_peer("big");
    home.set_server(
        &format!("url='{url}'\naccess='auto'\ntools=['visible']"),
        model(json!([call("c", "visible", "size")])),
    );
    home.run(&["--profile", "test", "query fixture"], true);
    let journal = home.journal();
    assert!(journal.contains("truncated MCP data") && journal.len() < 100000);
}

#[test]
fn http_no_credential_redirect_and_no_ambiguous_call_retry() {
    for mode in ["auth", "redirect", "lost"] {
        let home = Home::new();
        let (url, wire) = http_peer(mode);
        home.set_server(&format!("url='{url}'\naccess='auto'\ntools=['visible']\nbearer_env='FIXTURE_MCP_TOKEN'\ntimeout_seconds=2"),model(json!([call("c","visible","query")])));
        home.run(&["--profile", "test", "query fixture"], true);
        let log = home.journal();
        assert!(
            !log.contains("test-secret-marker") && log.contains("status: error"),
            "failure should be recorded safely"
        );
        let messages = wire.lock().unwrap();
        assert!(messages.iter().all(|(h, _)| h.starts_with("POST /mcp ")));
        assert_eq!(
            messages
                .iter()
                .filter(|(_, v)| v["method"] == "tools/call")
                .count(),
            usize::from(mode == "lost")
        );
    }
}

#[test]
fn desktop_yolo_and_discussion_cannot_authorize_mcp_and_stop_cancels_stdio() {
    let home = Home::new();
    let port = common::serve(|_, msgs| {
        if msgs.last().unwrap()["role"] == "tool" {
            sse_text("done")
        } else {
            sse_tool_calls(json!([tc("l", "mcp_tools", r#"{"server":"docs"}"#)]))
        }
    });
    home.set_server(
        &format!(
            "command='{}'\nargs=['{}','slow']",
            home.python(),
            home.peer()
        ),
        port,
    );
    let mut child = home
        .cmd()
        .args([
            "--desktop-protocol",
            "7",
            "desktop-bridge",
            "--workspace",
            ".",
            "--profile",
            "test",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if tx
                .send(serde_json::from_str::<Value>(&line).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let hello = next();
    assert_eq!(hello["mcp"][0]["access"], "ask");
    assert!(!hello.to_string().contains("fixture server.py"));
    writeln!(input, "{}", json!({"type":"set_approval","mode":"yolo"})).unwrap();
    assert_eq!(next()["approval"], "yolo");
    for (run, mode) in [(1, "mission"), (2, "solo"), (3, "solo"), (4, "solo")] {
        if run == 2 || run == 3 {
            writeln!(
                input,
                "{}",
                json!({"type":"set_mcp_paused","server":"docs","paused":run==2})
            )
            .unwrap();
            let settings = next();
            assert_eq!(settings["type"], "mcp_settings");
            assert_eq!(settings["mcp"][0]["paused"], run == 2);
        }
        writeln!(
            input,
            "{}",
            json!({"type":"send","text":"inspect tools","run":run,"mode":mode})
        )
        .unwrap();
        let mut asked = false;
        loop {
            let event = next();
            if event["type"] == "permission" {
                assert!(!asked && run >= 3);
                assert_eq!(event["allow_yolo"], false);
                assert_eq!(event["allow_session"], false);
                assert!(home.calls().is_empty());
                asked = true;
                writeln!(input,"{}",json!({"type":"approve","id":event["id"],"choice":if run==3{"deny"}else{"once"}})).unwrap();
            }
            if run == 2 && event["type"] == "tool_done" {
                assert_eq!(event["status"], "denied");
                assert!(event["result"].as_str().unwrap().contains("paused"));
            }
            if run == 4 && event["type"] == "tool_start" {
                let start = std::time::Instant::now();
                while !home.calls().contains("tools/list")
                    && start.elapsed() < Duration::from_secs(3)
                {
                    std::thread::sleep(Duration::from_millis(15));
                }
                assert!(home.calls().contains("tools/list"));
                writeln!(input, "{}", json!({"type":"stop"})).unwrap();
            }
            if event["type"] == "run_done" {
                assert_eq!(next()["type"], "settings");
                break;
            }
        }
        assert_eq!(asked, run >= 3);
    }
    drop(input);
    assert!(child.wait().unwrap().success());
    #[cfg(unix)]
    {
        let calls = home.calls();
        let pid: i32 = calls
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "cancelled MCP process survived"
        );
    }
}

#[test]
fn sui_serves_read_only_source_tools_to_another_client_without_a_profile() {
    let home = Home::new();
    let root = home.0.join("example project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("hello.rs"),
        "pub fn greet_world() -> u32 { 42 }\n",
    )
    .unwrap();
    std::fs::write(root.join(".ignore"), "private.rs\n").unwrap();
    std::fs::write(root.join("private.rs"), "pub fn ignored_marker() {}").unwrap();
    std::fs::write(home.0.join("outside.rs"), "pub fn outside_marker() {}").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(home.0.join("outside.rs"), root.join("alias.rs")).unwrap();
    let binary = env!("CARGO_BIN_EXE_sui");
    home.run(
        &[
            "mcp",
            "add",
            "source",
            "--command",
            binary,
            "--",
            "mcp",
            "serve",
            "--workspace",
            root.to_str().unwrap(),
        ],
        true,
    );
    let listing = home.run(&["mcp", "tools", "source"], true);
    assert!(listing.contains("code_context") && listing.contains("inventory"));
    assert!(!listing.contains("patch_files") && !listing.contains("write_file"));
    assert!(!home.0.join(".local/share/sui/runs").exists());
    let request = |id: &str, tool: &str, args: Value| {
        tc(
            id,
            "mcp_call",
            &json!({"server":"docs","tool":tool,"arguments":args}).to_string(),
        )
    };
    let port = model(json!([
        request(
            "i",
            "inventory",
            json!({"action":"symbols","query":"greet"})
        ),
        request(
            "c",
            "code_context",
            json!({"action":"read","path":"hello.rs","line":1})
        ),
        request(
            "hidden",
            "code_context",
            json!({"action":"read","path":"private.rs","line":1})
        ),
        request(
            "escape",
            "code_context",
            json!({"action":"read","path":"../outside.rs","line":1})
        ),
        request(
            "link",
            "code_context",
            json!({"action":"read","path":"alias.rs","line":1})
        ),
        request("b", "bash", json!({"command":"touch unexpected"})),
    ]));
    home.set_server(&format!("command='{binary}'\nargs=['mcp','serve','--workspace','{}']\naccess='auto'\ntools=['inventory','code_context','bash']",root.display()),port);
    home.run(&["--profile", "test", "--yolo", "inspect"], true);
    let journal = home.journal();
    assert!(
        journal.contains("greet_world") && journal.contains("u32 { 42 }"),
        "{journal}"
    );
    assert!(!journal.contains("ignored_marker") && !journal.contains("outside_marker"));
    assert!(!root.join("unexpected").exists() && !home.0.join("work/unexpected").exists());
    assert!(journal.contains("MCP tools/call failed"));
}

#[test]
fn changing_an_mcp_destination_requires_a_new_session() {
    let home = Home::new();
    let port = common::serve(|_, _| sse_text("Hello"));
    home.set_server("command='/bin/true'", port);
    home.run(&["--profile", "test", "hello"], true);
    home.set_server("command='/bin/false'", port);
    let message = home.run(&["--profile", "test", "--resume", "latest", "again"], false);
    assert!(
        message.contains("tools or project guidance changed"),
        "{message}"
    );
}
