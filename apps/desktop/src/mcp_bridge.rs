//! Local stdio <-> legacy MCP SSE bridge.
//!
//! pi natively speaks stdio and streamable HTTP MCP servers, and rejects `type: "sse"`.
//! pi-rune keeps SSE usable by writing an SSE server into `mcp.json` as a stdio command that
//! launches this same binary with `--mcp-sse-bridge <url>`. The bridge opens the SSE stream,
//! waits for the server's `endpoint` event, forwards JSON-RPC lines from stdin as POSTs to that
//! endpoint, and writes SSE `message` events back to stdout as newline-delimited JSON-RPC.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const USER_AGENT: &str = concat!("pi-rune/", env!("CARGO_PKG_VERSION"));
const ENDPOINT_WAIT: Duration = Duration::from_secs(60);
const POST_TIMEOUT: Duration = Duration::from_secs(30);
const RECONNECT_DELAY: Duration = Duration::from_millis(500);

type Output = Arc<Mutex<Box<dyn Write + Send>>>;

struct Shared {
    base_url: String,
    headers: BTreeMap<String, String>,
    endpoint: Mutex<Option<String>>,
    endpoint_cv: Condvar,
    stop: Arc<AtomicBool>,
    output: Output,
}

/// Reads the JSON header map that [`crate::mcp::save_server`] passes in the environment.
pub fn headers_from_env() -> BTreeMap<String, String> {
    std::env::var(crate::mcp::SSE_HEADERS_ENV)
        .ok()
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
        .unwrap_or_default()
}

/// Runs the bridge until stdin closes, returning a process exit code.
pub fn run(url: &str, headers: BTreeMap<String, String>) -> i32 {
    let url = url.trim();
    if url.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
        eprintln!("pi-rune MCP SSE bridge: expected an http:// or https:// URL, got {url:?}");
        return 2;
    }
    let output: Output = Arc::new(Mutex::new(Box::new(io::stdout())));
    let stdin = io::stdin();
    let reader = stdin.lock();
    run_bridge(url, headers, reader, output, Arc::new(AtomicBool::new(false)));
    0
}

fn build_agent(base: &str, timeout: Option<Duration>) -> ureq::Agent {
    let mut config = net_trust::with_external_buffers(net_trust::agent_config_for(base));
    if let Some(timeout) = timeout {
        config = config.timeout_global(Some(timeout));
    }
    net_trust::build_agent(config.build())
}

fn run_bridge<R: Read>(
    url: &str,
    headers: BTreeMap<String, String>,
    input: R,
    output: Output,
    stop: Arc<AtomicBool>,
) {
    let shared = Arc::new(Shared {
        base_url: url.to_owned(),
        headers,
        endpoint: Mutex::new(None),
        endpoint_cv: Condvar::new(),
        stop: stop.clone(),
        output: output.clone(),
    });
    let sse_shared = shared.clone();
    let _ = std::thread::Builder::new()
        .name("mcp-sse-reader".into())
        .stack_size(512 * 1024)
        .spawn(move || sse_loop(&sse_shared));

    let agent = build_agent(url, Some(POST_TIMEOUT));
    let mut reader = BufReader::new(input);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let request = line.trim();
        if request.is_empty() {
            continue;
        }
        match wait_endpoint(&shared, ENDPOINT_WAIT) {
            None => write_error(&output, request, "MCP SSE endpoint not ready"),
            Some(endpoint) => post_message(&agent, &shared.headers, &endpoint, request, &output),
        }
    }
    stop.store(true, Ordering::Relaxed);
    shared.endpoint_cv.notify_all();
}

fn wait_endpoint(shared: &Shared, timeout: Duration) -> Option<String> {
    let deadline = Instant::now() + timeout;
    let mut guard = shared.endpoint.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(endpoint) = guard.clone() {
            return Some(endpoint);
        }
        if shared.stop.load(Ordering::Relaxed) {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let (next, result) = shared
            .endpoint_cv
            .wait_timeout(guard, deadline - now)
            .unwrap_or_else(|e| e.into_inner());
        guard = next;
        if result.timed_out() && guard.is_none() {
            return None;
        }
    }
}

fn post_message(
    agent: &ureq::Agent,
    headers: &BTreeMap<String, String>,
    endpoint: &str,
    request: &str,
    output: &Output,
) {
    let mut req = agent
        .post(endpoint)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("User-Agent", USER_AGENT);
    for (name, value) in headers {
        req = req.header(name, expand_env(value));
    }
    match req.send(request) {
        Ok(mut response) => {
            let status = response.status().as_u16();
            if status >= 400 {
                let body = response.body_mut().read_to_string().unwrap_or_default();
                write_error(
                    output,
                    request,
                    &format!("MCP SSE POST failed ({status}): {}", body.trim()),
                );
                return;
            }
            let content_type = response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            if content_type.contains("application/json") {
                let body = response.body_mut().read_to_string().unwrap_or_default();
                if !body.trim().is_empty() {
                    forward_json_line(output, body.trim());
                }
            }
        }
        Err(err) => write_error(output, request, &format!("MCP SSE POST failed: {err}")),
    }
}

fn sse_loop(shared: &Arc<Shared>) {
    let agent = build_agent(&shared.base_url, None);
    while !shared.stop.load(Ordering::Relaxed) {
        let mut req = agent
            .get(&shared.base_url)
            .header("Accept", "text/event-stream")
            .header("Cache-Control", "no-cache")
            .header("User-Agent", USER_AGENT);
        for (name, value) in &shared.headers {
            req = req.header(name, expand_env(value));
        }
        match req.call() {
            Ok(mut response) => {
                let status = response.status().as_u16();
                if !(200..300).contains(&status) {
                    let body = response.body_mut().read_to_string().unwrap_or_default();
                    eprintln!(
                        "pi-rune MCP SSE bridge: GET {} returned {status}: {}",
                        shared.base_url,
                        body.trim()
                    );
                    sleep_unless_stopped(&shared.stop, RECONNECT_DELAY);
                    continue;
                }
                let mut reader = BufReader::new(response.body_mut().as_reader());
                let mut parser = SseParser::default();
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    if let Some((event, data)) = parser.feed_line(&line) {
                        handle_sse_event(shared, &event, &data);
                    }
                }
                if shared.stop.load(Ordering::Relaxed) {
                    break;
                }
                *shared.endpoint.lock().unwrap_or_else(|e| e.into_inner()) = None;
                eprintln!("pi-rune MCP SSE bridge: stream closed; reconnecting");
                sleep_unless_stopped(&shared.stop, RECONNECT_DELAY);
            }
            Err(err) => {
                eprintln!("pi-rune MCP SSE bridge: GET {} failed: {err}", shared.base_url);
                sleep_unless_stopped(&shared.stop, RECONNECT_DELAY);
            }
        }
    }
}

fn sleep_unless_stopped(stop: &AtomicBool, total: Duration) {
    let deadline = Instant::now() + total;
    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn handle_sse_event(shared: &Shared, event: &str, data: &str) {
    match event {
        "endpoint" => {
            let endpoint = data.trim();
            if endpoint.is_empty() {
                return;
            }
            let endpoint = resolve_endpoint(&shared.base_url, endpoint);
            *shared.endpoint.lock().unwrap_or_else(|e| e.into_inner()) = Some(endpoint);
            shared.endpoint_cv.notify_all();
        }
        "message" | "" => {
            let data = data.trim();
            if !data.is_empty() {
                forward_json_line(&shared.output, data);
            }
        }
        _ => {}
    }
}

fn forward_json_line(output: &Output, data: &str) {
    let line = match serde_json::from_str::<serde_json::Value>(data) {
        Ok(value) => serde_json::to_string(&value).unwrap_or_else(|_| data.replace('\n', " ")),
        Err(_) => data.replace(['\r', '\n'], " "),
    };
    if line.is_empty() {
        return;
    }
    let mut guard = output.lock().unwrap_or_else(|e| e.into_inner());
    let _ = guard.write_all(line.as_bytes());
    let _ = guard.write_all(b"\n");
    let _ = guard.flush();
}

fn write_error(output: &Output, request: &str, message: &str) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(request) else { return };
    let Some(id) = value.get("id").cloned() else { return };
    if id.is_null() {
        return;
    }
    let error = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": message },
    });
    if let Ok(line) = serde_json::to_string(&error) {
        forward_json_line(output, &line);
    }
}

/// Resolves the SSE `endpoint` event against the stream's URL (absolute, root-relative, or
/// path-relative).
fn resolve_endpoint(base: &str, endpoint: &str) -> String {
    if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
        return endpoint.to_owned();
    }
    let Some(scheme_end) = base.find("://").map(|idx| idx + 3) else {
        return endpoint.to_owned();
    };
    if let Some(rest) = endpoint.strip_prefix('/') {
        let origin_end = base[scheme_end..]
            .find('/')
            .map(|idx| scheme_end + idx)
            .unwrap_or(base.len());
        return format!("{}/{}", &base[..origin_end], rest);
    }
    let without_query = base.split(['?', '#']).next().unwrap_or(base);
    let base_end = if without_query.len() > scheme_end {
        without_query.rfind('/').map(|idx| idx + 1).unwrap_or(without_query.len())
    } else {
        without_query.len()
    };
    let prefix = if base_end > scheme_end { &without_query[..base_end] } else { &format!("{without_query}/") };
    format!("{prefix}{endpoint}")
}

/// Expands `${NAME}` placeholders in header values from the bridge process environment.
fn expand_env(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find('}') {
            let name = &after[..end];
            match std::env::var(name) {
                Ok(value) => out.push_str(&value),
                Err(_) => {
                    out.push_str("${");
                    out.push_str(name);
                    out.push('}');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

#[derive(Default)]
struct SseParser {
    event: Option<String>,
    data: String,
}

impl SseParser {
    fn feed_line(&mut self, raw: &str) -> Option<(String, String)> {
        let line = raw.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if self.data.is_empty() {
                self.event = None;
                return None;
            }
            let event = self.event.take().unwrap_or_else(|| "message".to_owned());
            let data = std::mem::take(&mut self.data);
            return Some((event, data));
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::Duration;

    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn sse_parser_handles_endpoint_and_multiline_data() {
        let mut parser = SseParser::default();
        assert!(parser.feed_line(": comment\n").is_none());
        assert!(parser.feed_line("event: endpoint\n").is_none());
        assert!(parser.feed_line("data: /messages?session=1\n").is_none());
        let event = parser.feed_line("\n").unwrap();
        assert_eq!(event, ("endpoint".to_owned(), "/messages?session=1".to_owned()));
        assert!(parser.feed_line("event: message\n").is_none());
        assert!(parser.feed_line("data: {\"a\":\n").is_none());
        assert!(parser.feed_line("data: 1}\n").is_none());
        let event = parser.feed_line("\n").unwrap();
        assert_eq!(event, ("message".to_owned(), "{\"a\":\n1}".to_owned()));
    }

    #[test]
    fn resolves_relative_endpoint_urls() {
        assert_eq!(
            resolve_endpoint("https://example.com/sse", "https://other/x"),
            "https://other/x"
        );
        assert_eq!(
            resolve_endpoint("https://example.com/sse?x=1", "/messages?session=1"),
            "https://example.com/messages?session=1"
        );
        assert_eq!(
            resolve_endpoint("https://example.com/api/sse", "messages?session=1"),
            "https://example.com/api/messages?session=1"
        );
        assert_eq!(
            resolve_endpoint("http://127.0.0.1:9000/sse", "/messages"),
            "http://127.0.0.1:9000/messages"
        );
    }

    #[test]
    fn expands_header_env_vars() {
        // PATH is present on every supported platform; missing names stay literal.
        let path = std::env::var("PATH").unwrap_or_default();
        assert_eq!(expand_env("x ${PATH}"), format!("x {path}"));
        assert_eq!(expand_env("${PI_RUNE_MISSING_ENV}"), "${PI_RUNE_MISSING_ENV}");
    }

    fn read_request(stream: &mut TcpStream) -> String {
        let mut data = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = stream.read(&mut tmp).unwrap_or(0);
            if n == 0 {
                break;
            }
            data.extend_from_slice(&tmp[..n]);
            if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&data[..pos]).to_ascii_lowercase();
                let content_length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if data.len() >= pos + 4 + content_length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&data).into_owned()
    }

    #[test]
    fn bridge_forwards_stdin_posts_and_sse_responses() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (done_tx, done_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut sse, _) = listener.accept().expect("SSE GET connection");
            let request = read_request(&mut sse);
            assert!(request.starts_with("GET /sse"), "{request}");
            sse.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n",
            )
            .unwrap();
            sse.write_all(b"event: endpoint\ndata: /messages?session=bridge-test\n\n").unwrap();
            sse.flush().unwrap();

            let (mut post, _) = listener.accept().expect("POST connection");
            let request = read_request(&mut post);
            assert!(request.starts_with("POST /messages?session=bridge-test"), "{request}");
            assert!(request.contains("\"id\":1"), "{request}");
            post.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n").unwrap();
            post.flush().unwrap();

            sse.write_all(
                b"event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n",
            )
            .unwrap();
            sse.flush().unwrap();
            drop(sse);
            let _ = done_tx.send(());
        });

        let buffer = Arc::new(Mutex::new(Vec::new()));
        let output: Output = Arc::new(Mutex::new(Box::new(SharedBuf(buffer.clone()))));
        let input = io::Cursor::new(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n".to_vec(),
        );
        run_bridge(
            &format!("http://{addr}/sse"),
            BTreeMap::new(),
            input,
            output,
            Arc::new(AtomicBool::new(false)),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned();
            if text.contains("\"ok\":true") {
                break;
            }
            assert!(Instant::now() < deadline, "bridge produced no SSE response: {text:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
        server.join().unwrap();
    }
}
