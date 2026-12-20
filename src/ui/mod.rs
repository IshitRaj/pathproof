//! Local loopback HTTP workbench API and DFA graph exporter.

pub mod graph;

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::analysis::{
    DEFAULT_WITNESS_LIMIT, DiffOptions, DiffReport, ExplainReport, LintOptions, LintReport,
    compare_rules, explain_path, lint_rules,
};
use crate::automata::{Alphabet, compile_ruleset};
use crate::dialect::Dialect;
use crate::error::{PathProofError, Result};
use crate::pattern::{ParseOptions, RuleSet};
use crate::{DEFAULT_MAX_STATES, VERSION};

pub use graph::{
    DfaGraph, GraphEdge, GraphNode, MAX_GRAPH_NODES, export_dfa_graph, export_ruleset_graph,
};

/// Default loopback TCP port for `pathproof ui` / `serve`.
pub const DEFAULT_PORT: u16 = 4173;

/// Hard cap on incoming HTTP request body size (512 KiB) to prevent unbounded reads.
pub const MAX_REQUEST_BODY_BYTES: usize = 512 * 1024;

/// Upper bound on witness count requested over the HTTP API.
pub const MAX_API_WITNESS_LIMIT: usize = 100;

/// Upper bound on DFA state budget accepted over the HTTP API.
pub const MAX_API_STATE_BUDGET: usize = 500_000;

/// Embedded offline workbench HTML served on `GET /`.
const INDEX_HTML: &str = include_str!("index.html");

/// Embedded offline workbench stylesheet served on `GET /styles.css`.
const STYLES_CSS: &str = include_str!("styles.css");

/// Embedded offline workbench client script served on `GET /app.js`.
const APP_JS: &str = include_str!("app.js");

/// Configuration for binding the local loopback HTTP workbench server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Preferred loopback port on `127.0.0.1` (`0` requests an OS-assigned ephemeral port).
    pub port: u16,
    /// When `true` and `port != 0` is busy, automatically fall back to `127.0.0.1:0`.
    pub allow_ephemeral_fallback: bool,
    /// Optional initial rule files preloaded from CLI arguments.
    pub initial: Option<InitialWorkspace>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            allow_ephemeral_fallback: true,
            initial: None,
        }
    }
}

/// Optional rule-file pair loaded from CLI arguments when launching the local server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitialWorkspace {
    /// Initial left rule-file text.
    pub left: String,
    /// Initial right rule-file text.
    pub right: String,
    /// Dialect for the initial left rule text.
    pub left_dialect: Dialect,
    /// Dialect for the initial right rule text.
    pub right_dialect: Dialect,
    /// Optional display label for the left source file.
    pub left_label: Option<String>,
    /// Optional display label for the right source file.
    pub right_label: Option<String>,
}

/// Built-in trap scenario returned by `GET /api/presets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preset {
    /// Stable machine identifier (e.g. `"docker-leak"`).
    pub id: String,
    /// Short human-readable title.
    pub name: String,
    /// One-sentence summary of the trap demonstrated by this preset.
    pub description: String,
    /// Dialect for the left rule editor.
    pub left_dialect: Dialect,
    /// Dialect for the right rule editor.
    pub right_dialect: Dialect,
    /// Left rule-file contents.
    pub left: String,
    /// Right rule-file contents.
    pub right: String,
    /// Suggested path to inspect in the live path tester.
    pub sample_path: String,
}

/// Response body for `GET /api/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    /// Readiness status (`"ok"`).
    pub status: String,
    /// Running `pathproof` crate version.
    pub version: String,
}

/// Response body for `GET /api/presets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetsResponse {
    /// Running `pathproof` crate version.
    pub version: String,
    /// The three built-in real-world trap scenarios.
    pub presets: Vec<Preset>,
    /// Optional rule files preloaded from CLI arguments.
    pub initial: Option<InitialWorkspace>,
}

/// Request body for `POST /api/diff`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffApiRequest {
    /// Left rule-file text.
    pub left: String,
    /// Right rule-file text.
    pub right: String,
    /// Dialect for the left rule set.
    pub left_dialect: Dialect,
    /// Dialect for the right rule set.
    pub right_dialect: Dialect,
    /// Maximum distinguishing witnesses per direction (defaults to `5`).
    #[serde(default = "default_witness_limit")]
    pub limit: usize,
    /// Hard DFA state budget (defaults to `100_000`).
    #[serde(default = "default_max_states")]
    pub max_states: usize,
    /// Maximum exported graph nodes per difference DFA (defaults to and capped at `35`).
    #[serde(default = "default_max_nodes")]
    pub max_nodes: usize,
    /// When `true`, syntax hazards fail with a parse error (`422`) instead of warning.
    #[serde(default)]
    pub strict: bool,
}

/// Compact difference-DFA graphs accompanying a `POST /api/diff` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffGraphs {
    /// Trimmed difference DFA for `E_left \ E_right`.
    pub only_left: DfaGraph,
    /// Trimmed difference DFA for `E_right \ E_left`.
    pub only_right: DfaGraph,
}

/// Response body for `POST /api/diff`: full [`DiffReport`] plus difference-DFA graphs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffApiResponse {
    /// Exact equivalence report (flattened to top-level JSON fields).
    #[serde(flatten)]
    pub report: DiffReport,
    /// Bounded difference-DFA graphs for both directions.
    pub graphs: DiffGraphs,
}

/// Request body for `POST /api/lint`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintApiRequest {
    /// Rule-file text to lint.
    pub content: String,
    /// Dialect under which to lint `content`.
    pub dialect: Dialect,
    /// Hard DFA state budget (defaults to `100_000`).
    #[serde(default = "default_max_states")]
    pub max_states: usize,
    /// When `true`, syntax hazards fail with a parse error (`422`) instead of warning.
    #[serde(default)]
    pub strict: bool,
}

/// Request body for `POST /api/explain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainApiRequest {
    /// Left rule-file text.
    pub left: String,
    /// Right rule-file text.
    pub right: String,
    /// Dialect for the left rule set.
    pub left_dialect: Dialect,
    /// Dialect for the right rule set.
    pub right_dialect: Dialect,
    /// Normalized relative POSIX file path to evaluate against both rule sets.
    pub path: String,
    /// When `true`, syntax hazards fail with a parse error (`422`) instead of warning.
    #[serde(default)]
    pub strict: bool,
}

/// Response body for `POST /api/explain` (side-by-side traces).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplainApiResponse {
    /// Normalized relative path that was evaluated.
    pub path: String,
    /// Evaluation trace under the left rule set.
    pub left: ExplainReport,
    /// Evaluation trace under the right rule set.
    pub right: ExplainReport,
}

/// Request body for `POST /api/graph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphApiRequest {
    /// Rule-file text to compile and export.
    pub content: String,
    /// Dialect under which to compile `content`.
    pub dialect: Dialect,
    /// Hard DFA state budget (defaults to `100_000`).
    #[serde(default = "default_max_states")]
    pub max_states: usize,
    /// Maximum exported graph nodes (defaults to and capped at `35`).
    #[serde(default = "default_max_nodes")]
    pub max_nodes: usize,
    /// When `true`, syntax hazards fail with a parse error (`422`) instead of warning.
    #[serde(default)]
    pub strict: bool,
}

/// Response body for `POST /api/graph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphApiResponse {
    /// Dialect used to compile the rule set.
    pub dialect: Dialect,
    /// Exported bounded DFA graph of the effective excluded-file language.
    pub graph: DfaGraph,
}

/// Structured JSON error payload returned on non-2xx API responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    /// Human-readable error message.
    pub error: String,
    /// Stable machine-readable error code (e.g. `"bad_request"`, `"state_budget_exceeded"`).
    pub code: String,
}

/// Handle allowing another thread to cleanly stop a running [`WorkbenchServer`].
#[derive(Clone)]
pub struct ServerShutdown {
    server: Arc<Server>,
}

impl ServerShutdown {
    /// Unblocks the server's accept loop so [`WorkbenchServer::serve`] exits cleanly.
    pub fn stop(&self) {
        self.server.unblock();
    }
}

/// Synchronous local loopback HTTP server powering the `pathproof` workbench API.
pub struct WorkbenchServer {
    server: Arc<Server>,
    addr: SocketAddr,
    initial: Option<InitialWorkspace>,
}

impl WorkbenchServer {
    /// Binds a `tiny_http` server strictly to `127.0.0.1:<port>`.
    ///
    /// When `config.allow_ephemeral_fallback` is `true` and the requested non-zero port is busy,
    /// retries on `127.0.0.1:0` so the user gets a working local URL without manual port hunting.
    pub fn bind(config: ServerConfig) -> Result<Self> {
        let server = match Server::http(("127.0.0.1", config.port)) {
            Ok(server) => server,
            Err(primary_err) if config.port != 0 && config.allow_ephemeral_fallback => {
                Server::http(("127.0.0.1", 0)).map_err(|fallback_err| {
                    PathProofError::InvalidInput(format!(
                        "failed to bind 127.0.0.1:{} ({primary_err}) and ephemeral fallback 127.0.0.1:0 ({fallback_err})",
                        config.port
                    ))
                })?
            }
            Err(err) => {
                return Err(PathProofError::InvalidInput(format!(
                    "failed to bind local server on 127.0.0.1:{}: {err}",
                    config.port
                )));
            }
        };

        let addr = server.server_addr().to_ip().ok_or_else(|| {
            PathProofError::InternalInvariant(
                "local HTTP server did not report an IP socket address".into(),
            )
        })?;

        Ok(Self {
            server: Arc::new(server),
            addr,
            initial: config.initial,
        })
    }

    /// Actual bound loopback socket address (including resolved ephemeral port).
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Base HTTP URL for this bound server (e.g. `http://127.0.0.1:4173`).
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Returns a shutdown handle that unblocks [`Self::serve`].
    #[must_use]
    pub fn shutdown_handle(&self) -> ServerShutdown {
        ServerShutdown {
            server: Arc::clone(&self.server),
        }
    }

    /// Runs the synchronous request loop until unblocked via [`ServerShutdown::stop`].
    pub fn serve(self) {
        for mut request in self.server.incoming_requests() {
            let response = dispatch_request(&mut request, self.initial.as_ref());
            // Client disconnects or broken pipes must never panic or terminate the server loop.
            let _ = request.respond(response);
        }
    }
}

/// Returns the three built-in real-world trap scenarios documented in SPEC §7.
#[must_use]
pub fn builtin_presets() -> Vec<Preset> {
    vec![
        Preset {
            id: "docker-leak".to_owned(),
            name: "Docker Secret Leak".to_owned(),
            description: "Unanchored .env in .gitignore vs root-anchored .env in .dockerignore leaks nested a/.env into Docker builds.".to_owned(),
            left_dialect: Dialect::GitIgnore,
            right_dialect: Dialect::DockerIgnore,
            left: "# Local environment secrets and dependencies\n.env\nnode_modules/\n".to_owned(),
            right: "# Local environment secrets and dependencies\n.env\nnode_modules/\n".to_owned(),
            sample_path: "a/.env".to_owned(),
        },
        Preset {
            id: "dead-negation".to_owned(),
            name: "Silent Dead Negation".to_owned(),
            description: "Git prunes dist/ and ignores !dist/manifest.json, while Docker re-includes the release manifest.".to_owned(),
            left_dialect: Dialect::GitIgnore,
            right_dialect: Dialect::DockerIgnore,
            left: "# Ignore build output while attempting to keep the release manifest\ndist/\n!dist/manifest.json\n".to_owned(),
            right: "# Ignore build output while keeping the release manifest\ndist/\n!dist/manifest.json\n".to_owned(),
            sample_path: "dist/manifest.json".to_owned(),
        },
        Preset {
            id: "glob-refactor".to_owned(),
            name: "Sneaky Glob Refactor".to_owned(),
            description: "Replacing src/*/mod.rs with src/**/mod.rs silently begins matching zero intermediate segments (src/mod.rs).".to_owned(),
            left_dialect: Dialect::Glob,
            right_dialect: Dialect::Glob,
            left: "# CI path filter before globstar refactor\nsrc/*/mod.rs\n".to_owned(),
            right: "# CI path filter after globstar refactor\nsrc/**/mod.rs\n".to_owned(),
            sample_path: "src/mod.rs".to_owned(),
        },
    ]
}

/// Executes the `POST /api/diff` domain logic, returning the full report and bounded difference graphs.
pub fn handle_diff(req: &DiffApiRequest) -> Result<DiffApiResponse> {
    validate_state_budget(req.max_states)?;

    let parse_opts = ParseOptions { strict: req.strict };
    let left_rules = RuleSet::parse(&req.left, req.left_dialect, parse_opts)?;
    let right_rules = RuleSet::parse(&req.right, req.right_dialect, parse_opts)?;

    let witness_limit = req.limit.min(MAX_API_WITNESS_LIMIT);
    let diff_opts = DiffOptions {
        witness_limit,
        max_states: req.max_states,
    };
    let report = compare_rules(&left_rules, &right_rules, diff_opts)?;

    // Build compact trimmed difference graphs bounded to <= MAX_GRAPH_NODES states.
    let node_cap = req.max_nodes.min(MAX_GRAPH_NODES);
    let alphabet = Alphabet::from_rulesets(&[&left_rules, &right_rules]);
    let left_compiled = compile_ruleset(&left_rules, &alphabet, req.max_states)?;
    let right_compiled = compile_ruleset(&right_rules, &alphabet, req.max_states)?;

    let only_left_dfa = left_compiled
        .excluded_files
        .difference(&right_compiled.excluded_files, req.max_states)?;
    let only_right_dfa = right_compiled
        .excluded_files
        .difference(&left_compiled.excluded_files, req.max_states)?;

    let graphs = DiffGraphs {
        only_left: export_dfa_graph(&only_left_dfa, &alphabet, node_cap),
        only_right: export_dfa_graph(&only_right_dfa, &alphabet, node_cap),
    };

    Ok(DiffApiResponse { report, graphs })
}

/// Executes the `POST /api/lint` domain logic.
pub fn handle_lint(req: &LintApiRequest) -> Result<LintReport> {
    validate_state_budget(req.max_states)?;

    let parse_opts = ParseOptions { strict: req.strict };
    let rules = RuleSet::parse(&req.content, req.dialect, parse_opts)?;

    lint_rules(
        &rules,
        LintOptions {
            max_states: req.max_states,
        },
    )
}

/// Executes the `POST /api/explain` domain logic, returning side-by-side traces.
pub fn handle_explain(req: &ExplainApiRequest) -> Result<ExplainApiResponse> {
    let parse_opts = ParseOptions { strict: req.strict };
    let left_rules = RuleSet::parse(&req.left, req.left_dialect, parse_opts)?;
    let right_rules = RuleSet::parse(&req.right, req.right_dialect, parse_opts)?;

    let left = explain_path(&left_rules, &req.path)?;
    let right = explain_path(&right_rules, &req.path)?;

    Ok(ExplainApiResponse {
        path: left.path.clone(),
        left,
        right,
    })
}

/// Executes the `POST /api/graph` domain logic for a single rule set.
pub fn handle_graph(req: &GraphApiRequest) -> Result<GraphApiResponse> {
    validate_state_budget(req.max_states)?;

    let parse_opts = ParseOptions { strict: req.strict };
    let rules = RuleSet::parse(&req.content, req.dialect, parse_opts)?;
    let node_cap = req.max_nodes.min(MAX_GRAPH_NODES);
    let graph = export_ruleset_graph(&rules, req.max_states, node_cap)?;

    Ok(GraphApiResponse {
        dialect: req.dialect,
        graph,
    })
}

const fn default_witness_limit() -> usize {
    DEFAULT_WITNESS_LIMIT
}

const fn default_max_states() -> usize {
    DEFAULT_MAX_STATES
}

const fn default_max_nodes() -> usize {
    MAX_GRAPH_NODES
}

fn validate_state_budget(max_states: usize) -> Result<()> {
    if max_states > MAX_API_STATE_BUDGET {
        return Err(PathProofError::InvalidInput(format!(
            "max_states ({max_states}) exceeds API ceiling ({MAX_API_STATE_BUDGET})"
        )));
    }
    Ok(())
}

struct HttpError {
    status: u16,
    code: &'static str,
    message: String,
    allow: Option<&'static str>,
}

impl HttpError {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            allow: None,
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::new(400, "bad_request", message)
    }

    fn not_found(path: &str) -> Self {
        Self::new(404, "not_found", format!("unknown route '{path}'"))
    }

    fn method_not_allowed(method: &Method, allow: &'static str) -> Self {
        Self {
            status: 405,
            code: "method_not_allowed",
            message: format!("method '{method}' is not allowed; expected {allow}"),
            allow: Some(allow),
        }
    }

    fn payload_too_large() -> Self {
        Self::new(
            413,
            "payload_too_large",
            format!("request body exceeds maximum allowed size of {MAX_REQUEST_BODY_BYTES} bytes"),
        )
    }
}

fn dispatch_request(
    request: &mut Request,
    initial: Option<&InitialWorkspace>,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let path = request.url().split('?').next().unwrap_or("");
    let method = request.method().clone();

    match path {
        "/" => match method {
            Method::Get => asset_response(200, "text/html; charset=utf-8", INDEX_HTML),
            _ => error_response(HttpError::method_not_allowed(&method, "GET")),
        },
        "/styles.css" => match method {
            Method::Get => asset_response(200, "text/css; charset=utf-8", STYLES_CSS),
            _ => error_response(HttpError::method_not_allowed(&method, "GET")),
        },
        "/app.js" => match method {
            Method::Get => asset_response(200, "application/javascript; charset=utf-8", APP_JS),
            _ => error_response(HttpError::method_not_allowed(&method, "GET")),
        },
        "/api/health" => match method {
            Method::Get => json_response(
                200,
                &HealthResponse {
                    status: "ok".to_owned(),
                    version: VERSION.to_owned(),
                },
            ),
            _ => error_response(HttpError::method_not_allowed(&method, "GET")),
        },
        "/api/presets" => match method {
            Method::Get => json_response(
                200,
                &PresetsResponse {
                    version: VERSION.to_owned(),
                    presets: builtin_presets(),
                    initial: initial.cloned(),
                },
            ),
            _ => error_response(HttpError::method_not_allowed(&method, "GET")),
        },
        "/api/diff" => match method {
            Method::Post => handle_json_post(request, handle_diff),
            _ => error_response(HttpError::method_not_allowed(&method, "POST")),
        },
        "/api/lint" => match method {
            Method::Post => handle_json_post(request, handle_lint),
            _ => error_response(HttpError::method_not_allowed(&method, "POST")),
        },
        "/api/explain" => match method {
            Method::Post => handle_json_post(request, handle_explain),
            _ => error_response(HttpError::method_not_allowed(&method, "POST")),
        },
        "/api/graph" => match method {
            Method::Post => handle_json_post(request, handle_graph),
            _ => error_response(HttpError::method_not_allowed(&method, "POST")),
        },
        _ => error_response(HttpError::not_found(path)),
    }
}

fn handle_json_post<Req, Resp, F>(
    request: &mut Request,
    handler: F,
) -> Response<std::io::Cursor<Vec<u8>>>
where
    Req: DeserializeOwned,
    Resp: Serialize,
    F: FnOnce(&Req) -> Result<Resp>,
{
    let payload: Req = match read_json_body(request) {
        Ok(value) => value,
        Err(err) => return error_response(err),
    };

    match handler(&payload) {
        Ok(resp) => json_response(200, &resp),
        Err(err) => error_response(map_domain_error(err)),
    }
}

fn read_json_body<T: DeserializeOwned>(request: &mut Request) -> std::result::Result<T, HttpError> {
    if let Some(len) = request.body_length() {
        if len > MAX_REQUEST_BODY_BYTES {
            return Err(HttpError::payload_too_large());
        }
    }

    let read_limit = u64::try_from(MAX_REQUEST_BODY_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    if let Err(err) = request.as_reader().take(read_limit).read_to_end(&mut bytes) {
        return Err(HttpError::bad_request(format!(
            "failed to read request body: {err}"
        )));
    }
    if bytes.len() > MAX_REQUEST_BODY_BYTES {
        return Err(HttpError::payload_too_large());
    }

    let text = std::str::from_utf8(&bytes)
        .map_err(|err| HttpError::bad_request(format!("request body is not valid UTF-8: {err}")))?;

    serde_json::from_str(text)
        .map_err(|err| HttpError::bad_request(format!("malformed JSON payload: {err}")))
}

fn map_domain_error(err: PathProofError) -> HttpError {
    match err {
        PathProofError::StateBudgetExceeded { .. } => {
            HttpError::new(422, "state_budget_exceeded", err.to_string())
        }
        PathProofError::Parse { .. } => HttpError::new(422, "parse_error", err.to_string()),
        PathProofError::InvalidInput(_) | PathProofError::InvalidUtf8 { .. } => {
            HttpError::new(400, "invalid_input", err.to_string())
        }
        PathProofError::Io { .. } | PathProofError::InternalInvariant(_) => {
            HttpError::new(500, "internal_error", err.to_string())
        }
    }
}

fn asset_response(
    status: u16,
    content_type: &str,
    body: &str,
) -> Response<std::io::Cursor<Vec<u8>>> {
    let mut response =
        Response::from_data(body.as_bytes().to_vec()).with_status_code(StatusCode(status));
    add_header(&mut response, "Content-Type", content_type);
    add_header(&mut response, "Cache-Control", "no-store");
    add_header(&mut response, "X-Content-Type-Options", "nosniff");
    response
}

fn json_response<T: Serialize>(status: u16, value: &T) -> Response<std::io::Cursor<Vec<u8>>> {
    match serde_json::to_vec(value) {
        Ok(body) => {
            let mut response = Response::from_data(body).with_status_code(StatusCode(status));
            add_header(
                &mut response,
                "Content-Type",
                "application/json; charset=utf-8",
            );
            add_header(&mut response, "Cache-Control", "no-store");
            add_header(&mut response, "X-Content-Type-Options", "nosniff");
            response
        }
        Err(err) => error_response(HttpError::new(
            500,
            "serialization_error",
            format!("failed to serialize JSON response: {err}"),
        )),
    }
}

fn error_response(err: HttpError) -> Response<std::io::Cursor<Vec<u8>>> {
    let body = ApiErrorBody {
        error: err.message,
        code: err.code.to_owned(),
    };
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| {
        br#"{"error":"internal serialization failure","code":"internal_error"}"#.to_vec()
    });

    let mut response = Response::from_data(bytes).with_status_code(StatusCode(err.status));
    add_header(
        &mut response,
        "Content-Type",
        "application/json; charset=utf-8",
    );
    add_header(&mut response, "Cache-Control", "no-store");
    add_header(&mut response, "X-Content-Type-Options", "nosniff");
    if let Some(allow) = err.allow {
        add_header(&mut response, "Allow", allow);
    }
    if err.status == 413 {
        add_header(&mut response, "Connection", "close");
    }
    response
}

fn add_header(response: &mut Response<std::io::Cursor<Vec<u8>>>, name: &str, value: &str) {
    if let Ok(header) = Header::from_bytes(name.as_bytes(), value.as_bytes()) {
        response.add_header(header);
    }
}

#[cfg(test)]
mod tests {
    use crate::analysis::{IssueKind, SetRelation, Verdict};
    use crate::dialect::Dialect;
    use crate::error::PathProofError;

    use super::{
        APP_JS, DiffApiRequest, ExplainApiRequest, GraphApiRequest, INDEX_HTML, LintApiRequest,
        MAX_GRAPH_NODES, STYLES_CSS, builtin_presets, handle_diff, handle_explain, handle_graph,
        handle_lint,
    };

    #[test]
    fn embedded_frontend_assets_are_self_contained_offline_and_xss_safe() {
        assert!(INDEX_HTML.contains("<!doctype html>"));
        assert!(INDEX_HTML.contains("/styles.css"));
        assert!(INDEX_HTML.contains("/app.js"));
        assert!(INDEX_HTML.contains("id=\"dfa-svg\""));
        assert!(INDEX_HTML.contains("id=\"preset-buttons\""));
        assert!(INDEX_HTML.contains("id=\"explain-form\""));
        assert!(INDEX_HTML.contains("id=\"lint-section\""));

        assert!(!STYLES_CSS.trim().is_empty());
        assert!(!APP_JS.trim().is_empty());

        for (name, asset) in [
            ("index.html", INDEX_HTML),
            ("styles.css", STYLES_CSS),
            ("app.js", APP_JS),
        ] {
            let lower = asset.to_ascii_lowercase();
            assert!(
                !lower.contains("http://") && !lower.contains("https://"),
                "embedded asset {name} must not reference external http(s) URLs"
            );
        }

        for forbidden_sink in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
        ] {
            assert!(
                !APP_JS.contains(forbidden_sink),
                "app.js must not use DOM XSS sink {forbidden_sink}"
            );
        }
    }

    fn must_ok<T, E: std::fmt::Display>(res: std::result::Result<T, E>) -> T {
        match res {
            Ok(val) => val,
            Err(err) => panic!("unexpected error: {err}"),
        }
    }

    #[test]
    fn builtin_presets_cover_all_three_spec_scenarios() {
        let presets = builtin_presets();
        assert_eq!(presets.len(), 3);
        assert_eq!(presets[0].id, "docker-leak");
        assert_eq!(presets[1].id, "dead-negation");
        assert_eq!(presets[2].id, "glob-refactor");

        for preset in &presets {
            let diff = must_ok(handle_diff(&DiffApiRequest {
                left: preset.left.clone(),
                right: preset.right.clone(),
                left_dialect: preset.left_dialect,
                right_dialect: preset.right_dialect,
                limit: 5,
                max_states: crate::DEFAULT_MAX_STATES,
                max_nodes: MAX_GRAPH_NODES,
                strict: false,
            }));

            assert_eq!(diff.report.verdict, Verdict::NotEquivalent);
        }
    }

    #[test]
    fn diff_handler_returns_report_and_bounded_difference_graphs() {
        let req = DiffApiRequest {
            left: ".env\n".to_owned(),
            right: ".env\n".to_owned(),
            left_dialect: Dialect::GitIgnore,
            right_dialect: Dialect::DockerIgnore,
            limit: 3,
            max_states: crate::DEFAULT_MAX_STATES,
            max_nodes: MAX_GRAPH_NODES,
            strict: false,
        };

        let resp = must_ok(handle_diff(&req));
        assert_eq!(resp.report.verdict, Verdict::NotEquivalent);
        assert_eq!(resp.report.relation, SetRelation::RightSubsetOfLeft);
        assert_eq!(
            resp.graphs.only_left.shortest_witness.as_deref(),
            Some("a/.env")
        );
        assert!(resp.graphs.only_right.nodes.is_empty());

        // Flattened JSON preserves top-level DiffReport fields alongside `graphs`.
        let json = must_ok(serde_json::to_value(&resp));
        assert_eq!(json["verdict"], "not_equivalent");
        assert_eq!(json["graphs"]["only_left"]["shortest_witness"], "a/.env");
    }

    #[test]
    fn lint_explain_and_graph_handlers_work_and_enforce_limits() {
        let lint = must_ok(handle_lint(&LintApiRequest {
            content: "dist/\n!dist/manifest.json\n".to_owned(),
            dialect: Dialect::GitIgnore,
            max_states: crate::DEFAULT_MAX_STATES,
            strict: false,
        }));
        assert_eq!(lint.issues.len(), 1);
        assert_eq!(lint.issues[0].kind, IssueKind::DeadNegationPruned);

        let explain = must_ok(handle_explain(&ExplainApiRequest {
            left: "dist/\n!dist/manifest.json\n".to_owned(),
            right: "dist/\n!dist/manifest.json\n".to_owned(),
            left_dialect: Dialect::GitIgnore,
            right_dialect: Dialect::DockerIgnore,
            path: "dist/manifest.json".to_owned(),
            strict: false,
        }));
        assert!(explain.left.excluded);
        assert!(!explain.right.excluded);

        let graph = must_ok(handle_graph(&GraphApiRequest {
            content: "abcdefghijklmnopqrst\n".to_owned(),
            dialect: Dialect::Glob,
            max_states: crate::DEFAULT_MAX_STATES,
            max_nodes: 4,
            strict: false,
        }));
        assert!(graph.graph.truncated);
        assert_eq!(graph.graph.nodes.len(), 4);

        // State budget exceeded propagates cleanly.
        let budget_err = handle_graph(&GraphApiRequest {
            content: "src/**/mod.rs\n".to_owned(),
            dialect: Dialect::Glob,
            max_states: 2,
            max_nodes: MAX_GRAPH_NODES,
            strict: false,
        });
        assert!(matches!(
            budget_err,
            Err(PathProofError::StateBudgetExceeded { limit: 2 })
        ));
    }
}
