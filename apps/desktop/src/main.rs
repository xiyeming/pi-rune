//! `pi-client` — opens the window unless Rune's own tooling flags are present
//! (`--snap`, `--tree`, `--script`, `--scene`), which the binary forwards untouched.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::path::PathBuf;

fn main() {
    // Hidden helper mode for the Windows AppContainer sandbox: the desktop launches its own
    // binary with `--pi-sandbox-helper ...` as a stdio proxy around the sandboxed pi child.
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if raw_args.get(1).is_some_and(|arg| arg == "--pi-sandbox-helper") {
        #[cfg(windows)]
        {
            std::process::exit(pi_sandbox_win::run_helper(&raw_args[2..]));
        }
        #[cfg(not(windows))]
        {
            eprintln!("pi-sandbox-helper is only used on Windows");
            std::process::exit(1);
        }
    }
    // MCP SSE bridge helper: pi launches this binary as a stdio MCP server when an SSE server is
    // configured, so it must not touch the GUI or the application preferences.
    if raw_args.get(1).is_some_and(|arg| arg == "--mcp-sse-bridge") {
        let url = raw_args.get(2).and_then(|arg| arg.to_str()).unwrap_or_default().to_owned();
        let headers = pi_client_desktop::mcp_bridge::headers_from_env();
        std::process::exit(pi_client_desktop::mcp_bridge::run(&url, headers));
    }
    // Offline bytecode precompiler: `pi-client --precompile-script-plugins [plugin-dir]` compiles
    // plugin `.js` modules to `.psbc` next to sources and exits without opening a window.
    if raw_args.get(1).is_some_and(|arg| arg == "--precompile-script-plugins") {
        let path = raw_args.get(2).and_then(|a| a.to_str());
        std::process::exit(pi_client_desktop::script_plugins::cli_precompile(path));
    }
    // Rune's own tooling flags decide it before they are forwarded: a snapshot run must not spawn
    // a `pi` child, or the picture depends on this machine's sessions and on a process starting.
    let tooling = std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--snap" | "--tree" | "--scene" | "--script" | "--video" | "--first-pixels" | "--list-scenes"
        )
    });
    pi_client_desktop::TOOLING.store(tooling, std::sync::atomic::Ordering::Relaxed);
    // `--scene home --snap …`: the one scene that must not borrow the cwd as a project.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = args.windows(2).any(|pair| pair[0] == "--scene" && pair[1] == "home");
    pi_client_desktop::FORCE_HOME.store(home, std::sync::atomic::Ordering::Relaxed);
    let mut dir = None;
    let mut selftest = false;
    let mut serve = false;
    let mut serve_port = None;
    let mut serve_bind = None;
    let mut serve_token = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dir" | "-C" => dir = args.next().map(PathBuf::from),
            "--selftest" => selftest = true,
            "--serve" => serve = true,
            "--port" => serve_port = args.next().and_then(|v| v.parse::<u16>().ok()),
            "--bind" => serve_bind = args.next(),
            "--token" => serve_token = args.next(),
            _ => {}
        }
    }
    if serve {
        pi_client_desktop::remote_web::run_cli(dir, serve_bind, serve_port, serve_token);
    }
    if selftest {
        match pi_client_desktop::selftest(dir) {
            Ok(summary) => println!("{summary}"),
            Err(error) => {
                eprintln!("selftest failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    pi_client_desktop::run(dir);
}
