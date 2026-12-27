//! `pi-client` — opens the window unless Rune's own tooling flags are present
//! (`--snap`, `--tree`, `--scene`, `--script`, `--video`, `--first-pixels`, `--list-scenes`),
//! which the binary forwards untouched. `-h` / `--help` prints usage and exits.

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::path::PathBuf;

const USAGE: &str = "\
pi-client — native desktop client for pi (pi --mode rpc)

Usage: pi-client [OPTIONS]

Options:
      --dir, -C <DIR>                   Open a workspace in <DIR> (default: current directory)
      --selftest                        Probe pi RPC install and exit without opening a window
      --serve                           Run headless remote-access web server without a GUI
      --port <PORT>                     Port for --serve (default: settings.json or 4179; 0 = ephemeral)
      --bind <IP>                       Bind address for --serve (default: settings.json or 127.0.0.1)
      --token <TOKEN>                   Token for --serve (fallback: saved token, then random)
      --precompile-script-plugins [DIR] Precompile PsychoScript plugins to .psbc and exit
  -h, --help                            Print this help and exit

--port, --bind and --token only take effect with --serve; missing values, invalid ports and
unknown value-less invocations of them fail with exit code 2 instead of silently opening a window.

Rune tooling flags (forwarded; snapshot runs do not spawn a pi child):
      --snap <PNG> --scene <NAME> [--size WxH]   Render a headless scene to an image
      --tree, --script, --video, --first-pixels, --list-scenes
";

#[derive(Debug, Default, PartialEq, Eq)]
struct Cli {
    dir: Option<PathBuf>,
    selftest: bool,
    serve: bool,
    serve_port: Option<u16>,
    serve_bind: Option<String>,
    serve_token: Option<String>,
    help: bool,
}

fn looks_like_flag(value: &str) -> bool {
    value.starts_with('-') && value.len() > 1
}

fn next_value(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    match it.next() {
        Some(value) if !looks_like_flag(&value) => Ok(value),
        _ => Err(format!("参数 {flag} 缺少有效值（运行 --help 查看帮助）")),
    }
}

fn parse_cli<I: IntoIterator<Item = String>>(args: I) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut saw_serve_only = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dir" | "-C" => cli.dir = Some(PathBuf::from(next_value(&mut it, &arg)?)),
            "--selftest" => cli.selftest = true,
            "--serve" => cli.serve = true,
            "--port" => {
                let raw = next_value(&mut it, "--port")?;
                let port = raw.parse::<u16>().map_err(|_| format!("--port 端口无效（需 0–65535 整数）: {raw}"))?;
                cli.serve_port = Some(port);
                saw_serve_only.push("--port");
            }
            "--bind" => {
                let v = next_value(&mut it, "--bind")?;
                v.parse::<std::net::IpAddr>().map_err(|_| format!("--bind 需为 IP 地址（如 127.0.0.1 / 0.0.0.0），收到 `{v}`"))?;
                cli.serve_bind = Some(v);
                saw_serve_only.push("--bind");
            }
            "--token" => {
                cli.serve_token = Some(next_value(&mut it, "--token")?);
                saw_serve_only.push("--token");
            }
            "-h" | "--help" => cli.help = true,
            // Rune tooling flags and their values are forwarded untouched.
            _ => {}
        }
    }
    if !cli.serve && !cli.help && !saw_serve_only.is_empty() {
        return Err(format!("{} 只能与 --serve 一起使用", saw_serve_only.join(", ")));
    }
    Ok(cli)
}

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
    // plugin `.js` modules to `.psbc` next to sources and exits without opening a window. Recognised
    // at any argument position (an optional directory argument must not look like another flag).
    if let Some(pos) = raw_args.iter().position(|arg| arg == "--precompile-script-plugins") {
        let path = raw_args
            .get(pos + 1)
            .and_then(|a| a.to_str())
            .filter(|s| !s.starts_with('-'));
        std::process::exit(pi_client_desktop::script_plugins::cli_precompile(path));
    }
    let raw_cli: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_cli(raw_cli.clone()) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("参数错误: {err}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if cli.help {
        println!("{USAGE}");
        return;
    }
    // Rune's own tooling flags decide it before they are forwarded: a snapshot run must not spawn
    // a `pi` child, or the picture depends on this machine's sessions and on a process starting.
    let tooling = raw_cli.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--snap" | "--tree" | "--scene" | "--script" | "--video" | "--first-pixels" | "--list-scenes"
        )
    });
    pi_client_desktop::TOOLING.store(tooling, std::sync::atomic::Ordering::Relaxed);
    // `--scene home --snap …`: the one scene that must not borrow the cwd as a project.
    let home = raw_cli.windows(2).any(|pair| pair[0] == "--scene" && pair[1] == "home");
    pi_client_desktop::FORCE_HOME.store(home, std::sync::atomic::Ordering::Relaxed);

    if cli.serve {
        pi_client_desktop::remote_web::run_cli(cli.dir, cli.serve_bind, cli.serve_port, cli.serve_token);
    }
    if cli.selftest {
        match pi_client_desktop::selftest(cli.dir) {
            Ok(summary) => println!("{summary}"),
            Err(error) => {
                eprintln!("selftest failed: {error}");
                std::process::exit(1);
            }
        }
        return;
    }

    pi_client_desktop::run(cli.dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, String> {
        parse_cli(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn valid_gui_selftest_and_serve_args_parse() {
        let gui = parse(&["-C", "~/proj", "--scene", "home", "--size", "560x760"]).unwrap();
        assert_eq!(gui.dir, Some(PathBuf::from("~/proj")));
        assert!(!gui.serve && !gui.selftest);

        let serve = parse(&["--serve", "--bind", "0.0.0.0", "--port", "0", "--token", "abc", "--dir", "/tmp"]).unwrap();
        assert!(serve.serve);
        assert_eq!(serve.serve_port, Some(0));
        assert_eq!(serve.serve_bind.as_deref(), Some("0.0.0.0"));

        assert!(parse(&["--help"]).unwrap().help);
    }

    #[test]
    fn missing_values_invalid_ports_and_orphan_serve_flags_are_errors() {
        assert!(parse(&["--dir"]).is_err(), "missing --dir value refused");
        assert!(parse(&["--dir", "--selftest"]).is_err(), "flag as --dir value refused");
        assert!(parse(&["--serve", "--port"]).is_err(), "missing --port refused");
        assert!(parse(&["--serve", "--port", "abc"]).is_err(), "non-numeric port refused");
        assert!(parse(&["--serve", "--port", "70000"]).is_err(), "out-of-range port refused");
        assert!(parse(&["--serve", "--bind", "localhost"]).is_err(), "non-IP bind refused");
        assert!(parse(&["--port", "4179"]).is_err(), "--port without --serve refused");
        assert!(parse(&["--token", "x"]).is_err(), "--token without --serve refused");
    }
}
