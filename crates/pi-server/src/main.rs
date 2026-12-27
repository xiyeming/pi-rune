use pi_rune_server::config::{PolicyKind, ServerConfig};
use pi_rune_server::server::run_blocking;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env_token = std::env::var("PI_RUNE_SERVER_TOKEN").ok();
    match ServerConfig::from_args(&args, env_token) {
        Ok(None) => {
            println!("{}", ServerConfig::pub_usage());
        }
        Ok(Some(cfg)) => {
            if cfg.bind != "127.0.0.1" && cfg.bind != "::1" {
                eprintln!("[pi-rune-server] 提示：正在非回环地址 {} 监听。公网部署强烈建议保持 127.0.0.1 回环绑定 + Caddy/Nginx HTTPS 反向代理 + --behind-proxy。", cfg.bind);
            }
            if cfg.policy == PolicyKind::Auto {
                eprintln!("[pi-rune-server] 警告：--policy auto 关闭工具审批，模型可直接执行命令；仅建议在受信任内网或一次性隔离容器中启用。");
            }
            if !cfg.token_from_file && cfg.token.is_empty() {
                eprintln!("[pi-rune-server] 警告：令牌为空");
            }
            if let Err(e) = run_blocking(cfg) {
                eprintln!("[pi-rune-server] 启动失败: {e}");
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("参数错误: {e}\n\n{}", ServerConfig::pub_usage());
            std::process::exit(2);
        }
    }
}
