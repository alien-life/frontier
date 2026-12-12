//! frontier-server: `frontier-server --run-dir <dir> [sre_server's flags]` (src/config.rs). Runs in the foreground, logs to
//! `<dir>/server/server.jsonl`, writes `<dir>/server/ready` once listening, stops cleanly on SIGTERM / SIGINT (exit 0).

use std::collections::HashMap;

use frontier_server::{assemble, Options};
use frontier_shell::config;
use frontier_shell::fields;
use frontier_shell::{Core, Server};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env: HashMap<String, String> = std::env::vars().collect();
    let settings = match config::load(&args, &env) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("frontier-server: {e}");
            std::process::exit(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("frontier")
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("frontier-server: no runtime: {e}");
            std::process::exit(1);
        }
    };
    // game logic (instances, players) runs on its own runtime, apart from the I/O workers (ARCHITECTURE.md section 3)
    let logic = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("frontier-logic")
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("frontier-server: no logic runtime: {e}");
            std::process::exit(1);
        }
    };
    let logic_handle = logic.handle().clone();
    let code = rt.block_on(async move {
        let core = match Core::open(settings) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("frontier-server: cannot open the run directory: {e}");
                return 1;
            }
        };
        // R1-8: every panic (an actor's included) also goes to server.jsonl
        core.log.install_panic_hook();
        let assembly = assemble(
            &core,
            Options {
                logic: Some(logic_handle),
                ..Options::default()
            },
        );
        let services = assembly.services.clone();
        let server = match Server::start(core, services).await {
            Ok(s) => s,
            Err(e) => {
                eprintln!("frontier-server: failed to start: {e}");
                return 1;
            }
        };
        println!(
            "frontier-server: ready on {} (log: {})",
            server.funnel,
            server.log().path().display()
        );
        let signum = wait_for_signal().await;
        server
            .log()
            .write("signal", fields![("signum", signum), ("received", 1)]);
        // R1-9: the accounts book (and chat_cmd's queued files) written before the Store's last flush
        server.shutdown_with(assembly.flush_state()).await;
        0
    });
    drop(logic);
    std::process::exit(code);
}

#[cfg(unix)]
async fn wait_for_signal() -> i32 {
    use tokio::signal::unix::{signal, SignalKind};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        let _ = tokio::signal::ctrl_c().await;
        return 2;
    };
    tokio::select! {
        _ = term.recv() => 15,
        _ = int.recv() => 2,
    }
}

#[cfg(not(unix))]
async fn wait_for_signal() -> i32 {
    let _ = tokio::signal::ctrl_c().await;
    2
}
