use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use pathproof::Dialect;
use pathproof::ui::{
    InitialWorkspace, MAX_REQUEST_BODY_BYTES, ServerConfig, ServerShutdown, WorkbenchServer,
};
use serde_json::{Value, json};

struct TestServer {
    addr: SocketAddr,
    shutdown: ServerShutdown,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start(initial: Option<InitialWorkspace>) -> Self {
        let server = WorkbenchServer::bind(ServerConfig {
            port: 0,
            allow_ephemeral_fallback: false,
            initial,
        })
        .expect("failed to bind ephemeral loopback server");
        let addr = server.addr();
        let shutdown = server.shutdown_handle();
        let handle = thread::spawn(move || server.serve());

        Self {
            addr,
            shutdown,
            handle: Some(handle),
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.stop();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|err| panic!("invalid JSON body: {err}\nbody:\n{}", self.body))
    }
}

fn send_raw_http(addr: SocketAddr, request_bytes: &[u8]) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).expect("failed to connect to loopback test server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set_read_timeout failed");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("set_write_timeout failed");

    stream
        .write_all(request_bytes)
        .expect("failed to write HTTP request");
    stream.flush().expect("failed to flush HTTP request");

    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let text = String::from_utf8(raw).expect("HTTP response should be valid UTF-8");

    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response:\n{text}"));
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("missing HTTP status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .expect("missing status code")
        .parse::<u16>()
        .expect("status code should be numeric");

    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }

    HttpResponse {
        status,
        headers,
        body: body.to_owned(),
    }
}

fn http_request(addr: SocketAddr, method: &str, path: &str, body: &[u8]) -> HttpResponse {
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(body);
    send_raw_http(addr, &req)
}

fn post_json(addr: SocketAddr, path: &str, payload: &Value) -> HttpResponse {
    let body = serde_json::to_vec(payload).expect("serialize request");
    http_request(addr, "POST", path, &body)
}

#[test]
fn serves_embedded_workbench_assets_health_and_presets_with_initial_workspace() {
    let initial = InitialWorkspace {
        left: ".env\n".to_owned(),
        right: ".env\n".to_owned(),
        left_dialect: Dialect::GitIgnore,
        right_dialect: Dialect::DockerIgnore,
        left_label: Some(".gitignore".to_owned()),
        right_label: Some(".dockerignore".to_owned()),
    };
    let srv = TestServer::start(Some(initial));

    let root = http_request(srv.addr, "GET", "/", b"");
    assert_eq!(root.status, 200);
    assert_eq!(
        root.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(root.header("cache-control"), Some("no-store"));
    assert_eq!(root.header("x-content-type-options"), Some("nosniff"));
    assert!(root.body.contains("pathproof"));
    assert!(root.body.contains("href=\"/styles.css\""));
    assert!(root.body.contains("src=\"/app.js\""));
    assert!(root.body.contains("id=\"dfa-svg\""));
    assert!(root.body.contains("id=\"preset-buttons\""));
    assert!(root.body.contains("id=\"explain-form\""));
    assert!(root.body.contains("id=\"lint-section\""));

    let css = http_request(srv.addr, "GET", "/styles.css", b"");
    assert_eq!(css.status, 200);
    assert_eq!(css.header("content-type"), Some("text/css; charset=utf-8"));
    assert!(css.body.contains("--font-mono"));
    assert!(css.body.contains(".dfa-svg"));

    let js = http_request(srv.addr, "GET", "/app.js", b"");
    assert_eq!(js.status, 200);
    assert_eq!(
        js.header("content-type"),
        Some("application/javascript; charset=utf-8")
    );
    assert!(js.body.contains("/api/presets"));
    assert!(js.body.contains("/api/diff"));
    assert!(js.body.contains("/api/lint"));
    assert!(js.body.contains("/api/explain"));
    assert!(js.body.contains("/api/graph"));

    // Strictly 100% offline: no external http(s) asset/CDN URLs anywhere in served frontend code.
    for (route, body) in [
        ("/", &root.body),
        ("/styles.css", &css.body),
        ("/app.js", &js.body),
    ] {
        let lower = body.to_ascii_lowercase();
        assert!(
            !lower.contains("http://") && !lower.contains("https://"),
            "served asset {route} must not contain external http(s) URLs"
        );
    }
    assert!(
        !js.body.contains("innerHTML"),
        "served app.js must not use innerHTML"
    );
    assert!(
        !js.body.contains(".trim()"),
        "served app.js must preserve leading/trailing whitespace in tested paths"
    );
    for helper in [
        "clearDiffOutput(",
        "clearExplainOutput(",
        "clearLintOutput(",
        "clearGraphOutput(",
    ] {
        assert!(
            js.body.contains(helper),
            "served app.js must clear stale outputs on API error via {helper}"
        );
    }

    // Embedded static routes reject non-GET methods with 405 + Allow: GET.
    for route in ["/", "/styles.css", "/app.js"] {
        let resp = http_request(srv.addr, "POST", route, b"{}");
        assert_eq!(resp.status, 405, "expected 405 for POST {route}");
        assert_eq!(resp.header("allow"), Some("GET"));
    }

    let health = http_request(srv.addr, "GET", "/api/health", b"");
    assert_eq!(health.status, 200);
    let health_json = health.json();
    assert_eq!(health_json["status"], "ok");
    assert_eq!(health_json["version"], pathproof::VERSION);

    let presets = http_request(srv.addr, "GET", "/api/presets?v=1", b"");
    assert_eq!(presets.status, 200);
    let presets_json = presets.json();
    assert_eq!(presets_json["presets"].as_array().map(Vec::len), Some(3));
    assert_eq!(presets_json["presets"][0]["id"], "docker-leak");
    assert_eq!(presets_json["presets"][1]["id"], "dead-negation");
    assert_eq!(presets_json["presets"][2]["id"], "glob-refactor");
    assert_eq!(presets_json["initial"]["left_label"], ".gitignore");
    assert_eq!(presets_json["initial"]["right_dialect"], "dockerignore");
}

#[test]
fn api_diff_lint_explain_and_graph_happy_paths() {
    let srv = TestServer::start(None);

    // 1. POST /api/diff (Docker secret leak: small non-truncated diff graph)
    let diff = post_json(
        srv.addr,
        "/api/diff",
        &json!({
            "left": ".env\n",
            "right": ".env\n",
            "left_dialect": "gitignore",
            "right_dialect": "dockerignore",
            "limit": 3
        }),
    );
    assert_eq!(diff.status, 200);
    let diff_json = diff.json();
    assert_eq!(diff_json["verdict"], "not_equivalent");
    assert_eq!(diff_json["relation"], "right_subset_of_left");
    assert_eq!(diff_json["only_left_witnesses"][0]["path"], "a/.env");
    assert_eq!(
        diff_json["graphs"]["only_left"]["shortest_witness"],
        "a/.env"
    );
    assert_eq!(diff_json["graphs"]["only_left"]["truncated"], false);
    assert_eq!(
        diff_json["graphs"]["only_right"]["nodes"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );

    // Larger multi-rule diff stays capped at <= MAX_GRAPH_NODES with graceful truncation.
    let larger_diff = post_json(
        srv.addr,
        "/api/diff",
        &json!({
            "left": ".env\nnode_modules/\n",
            "right": ".env\nnode_modules/\n",
            "left_dialect": "gitignore",
            "right_dialect": "dockerignore",
            "limit": 3
        }),
    );
    assert_eq!(larger_diff.status, 200);
    let larger_json = larger_diff.json();
    assert_eq!(larger_json["only_left_witnesses"][0]["path"], "a/.env");
    assert_eq!(
        larger_json["graphs"]["only_left"]["shortest_witness"],
        "a/.env"
    );
    let larger_nodes = larger_json["graphs"]["only_left"]["nodes"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(usize::MAX);
    assert!(larger_nodes <= pathproof::MAX_GRAPH_NODES);

    // 2. POST /api/lint (dead pruned negation)
    let lint = post_json(
        srv.addr,
        "/api/lint",
        &json!({
            "content": "dist/\n!dist/manifest.json\n",
            "dialect": "gitignore"
        }),
    );
    assert_eq!(lint.status, 200);
    let lint_json = lint.json();
    assert_eq!(lint_json["dialect"], "gitignore");
    assert_eq!(lint_json["issues"][0]["kind"], "dead_negation_pruned");
    assert_eq!(lint_json["issues"][0]["witness"], "dist/manifest.json");

    // 3. POST /api/explain (side-by-side Git vs Docker)
    let explain = post_json(
        srv.addr,
        "/api/explain",
        &json!({
            "left": "dist/\n!dist/manifest.json\n",
            "right": "dist/\n!dist/manifest.json\n",
            "left_dialect": "gitignore",
            "right_dialect": "dockerignore",
            "path": "dist/manifest.json"
        }),
    );
    assert_eq!(explain.status, 200);
    let explain_json = explain.json();
    assert_eq!(explain_json["path"], "dist/manifest.json");
    assert_eq!(explain_json["left"]["excluded"], true);
    assert_eq!(explain_json["left"]["pruned_ancestor"]["dir"], "dist");
    assert_eq!(explain_json["right"]["excluded"], false);

    // 4. POST /api/graph (readable labels + node truncation cap)
    let graph = post_json(
        srv.addr,
        "/api/graph",
        &json!({
            "content": "abcdefghijklmnopqrst\n",
            "dialect": "glob",
            "max_nodes": 5
        }),
    );
    assert_eq!(graph.status, 200);
    let graph_json = graph.json();
    assert_eq!(graph_json["dialect"], "glob");
    assert_eq!(graph_json["graph"]["truncated"], true);
    assert_eq!(graph_json["graph"]["total_live_states"], 21);
    assert_eq!(
        graph_json["graph"]["nodes"].as_array().map(Vec::len),
        Some(5)
    );
}

#[test]
fn rejects_malformed_json_invalid_utf8_invalid_paths_methods_and_unknown_routes() {
    let srv = TestServer::start(None);

    // Malformed JSON -> 400
    let bad_json = http_request(srv.addr, "POST", "/api/diff", b"{not valid json");
    assert_eq!(bad_json.status, 400);
    assert_eq!(bad_json.json()["code"], "bad_request");

    // Invalid UTF-8 body -> 400
    let bad_utf8 = http_request(srv.addr, "POST", "/api/lint", &[0xFF, 0xFE, 0xFD]);
    assert_eq!(bad_utf8.status, 400);
    assert_eq!(bad_utf8.json()["code"], "bad_request");

    // Invalid path in /api/explain -> 400
    let bad_path = post_json(
        srv.addr,
        "/api/explain",
        &json!({
            "left": ".env\n",
            "right": ".env\n",
            "left_dialect": "gitignore",
            "right_dialect": "dockerignore",
            "path": "../escape"
        }),
    );
    assert_eq!(bad_path.status, 400);
    assert_eq!(bad_path.json()["code"], "invalid_input");

    // Strict parse error -> 422
    let strict_parse = post_json(
        srv.addr,
        "/api/lint",
        &json!({
            "content": "[unclosed\n",
            "dialect": "gitignore",
            "strict": true
        }),
    );
    assert_eq!(strict_parse.status, 422);
    assert_eq!(strict_parse.json()["code"], "parse_error");

    // Unknown route -> 404
    let not_found = http_request(srv.addr, "GET", "/api/nonexistent", b"");
    assert_eq!(not_found.status, 404);
    assert_eq!(not_found.json()["code"], "not_found");

    // Unsupported HTTP method -> 405 + Allow header
    let wrong_method = http_request(srv.addr, "GET", "/api/diff", b"");
    assert_eq!(wrong_method.status, 405);
    assert_eq!(wrong_method.json()["code"], "method_not_allowed");
    assert_eq!(wrong_method.header("allow"), Some("POST"));

    let post_presets = http_request(srv.addr, "POST", "/api/presets", b"{}");
    assert_eq!(post_presets.status, 405);
    assert_eq!(post_presets.header("allow"), Some("GET"));
}

#[test]
fn enforces_body_size_cap_state_budget_and_client_disconnect_resilience() {
    let srv = TestServer::start(None);

    // 1. Oversized Content-Length payload -> 413
    let oversized_len = MAX_REQUEST_BODY_BYTES + 1;
    let oversized_req = format!(
        "POST /api/lint HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {oversized_len}\r\n\r\n",
        srv.addr
    );
    let too_large = send_raw_http(srv.addr, oversized_req.as_bytes());
    assert_eq!(too_large.status, 413);
    assert_eq!(too_large.json()["code"], "payload_too_large");

    // 2. Oversized chunked payload (no Content-Length) -> 413
    let chunk_data = vec![b'a'; MAX_REQUEST_BODY_BYTES + 16];
    let mut chunked_req = format!(
        "POST /api/lint HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n{:X}\r\n",
        srv.addr,
        chunk_data.len()
    )
    .into_bytes();
    chunked_req.extend_from_slice(&chunk_data);
    chunked_req.extend_from_slice(b"\r\n0\r\n\r\n");
    let too_large_chunked = send_raw_http(srv.addr, &chunked_req);
    assert_eq!(too_large_chunked.status, 413);
    assert_eq!(too_large_chunked.json()["code"], "payload_too_large");

    // 3. StateBudgetExceeded across /api/diff, /api/lint, and /api/graph -> 422
    let diff_budget = post_json(
        srv.addr,
        "/api/diff",
        &json!({
            "left": "src/*/mod.rs\n",
            "right": "src/**/mod.rs\n",
            "left_dialect": "glob",
            "right_dialect": "glob",
            "max_states": 2
        }),
    );
    assert_eq!(diff_budget.status, 422);
    assert_eq!(diff_budget.json()["code"], "state_budget_exceeded");

    let lint_budget = post_json(
        srv.addr,
        "/api/lint",
        &json!({
            "content": "dist/\n!dist/manifest.json\n",
            "dialect": "gitignore",
            "max_states": 2
        }),
    );
    assert_eq!(lint_budget.status, 422);
    assert_eq!(lint_budget.json()["code"], "state_budget_exceeded");

    let graph_budget = post_json(
        srv.addr,
        "/api/graph",
        &json!({
            "content": "src/**/mod.rs\n",
            "dialect": "glob",
            "max_states": 2
        }),
    );
    assert_eq!(graph_budget.status, 422);
    assert_eq!(graph_budget.json()["code"], "state_budget_exceeded");

    // 4. Premature client disconnect / partial raw write must not crash the server.
    {
        let mut partial = TcpStream::connect(srv.addr).expect("connect failed");
        let _ =
            partial.write_all(b"POST /api/diff HTTP/1.1\r\nContent-Length: 50\r\n\r\n{\"left\":");
    }

    let health = http_request(srv.addr, "GET", "/api/health", b"");
    assert_eq!(health.status, 200);
    assert_eq!(health.json()["status"], "ok");
}

#[test]
fn falls_back_to_ephemeral_port_when_requested_port_is_busy() {
    let occupant = TcpListener::bind(("127.0.0.1", 0)).expect("bind occupant");
    let occupied_port = occupant.local_addr().expect("local_addr").port();

    let server = WorkbenchServer::bind(ServerConfig {
        port: occupied_port,
        allow_ephemeral_fallback: true,
        initial: None,
    })
    .expect("should fall back to ephemeral port");
    let addr = server.addr();
    assert_ne!(addr.port(), occupied_port);
    assert_eq!(addr.ip().to_string(), "127.0.0.1");

    let shutdown = server.shutdown_handle();
    let handle = thread::spawn(move || server.serve());

    let health = http_request(addr, "GET", "/api/health", b"");
    assert_eq!(health.status, 200);
    assert_eq!(health.json()["status"], "ok");

    shutdown.stop();
    handle.join().expect("server thread panicked");
    drop(occupant);
}
